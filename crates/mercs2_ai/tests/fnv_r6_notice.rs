//! The walk over the stimulus records and the reactions to what happened (`mind`), against the exe's bytes. The specs beside
//! the vectors files say what stands in for the callees the port does not have.

use mercs2_ai::mind::{consider, is_players, react, walk, walk_list, Heeding, Known, MindEvent, Notices, Reacts, Thinker};
use mercs2_ai::stimulus::{Looks, Record, Store};
use mercs2_core::glam::Vec3;
use support::*;

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    pub fn load(name: &str, function: u32) -> Vectors {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fn_vectors").join(name);
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let v = Vectors::parse(&text).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(v.header("function"), Some(format!("0x{function:08x}").as_str()), "{name}: function");
        assert_eq!(v.header("image_sha256"), Some("8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba"), "{name}: image");
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "{name} case {}: {}", c.index, c.detail);
        }
        v
    }

    /// The index of the argument `name` in the header's `args:` line.
    fn arg(v: &Vectors, name: &str) -> usize {
        let line = v.header("args").expect("an args line");
        line.split(',').position(|a| a.split(':').next() == Some(name)).unwrap_or_else(|| panic!("no argument {name}"))
    }

    /// The index of the capture `name` in the header's `captures:` line.
    pub fn capture(v: &Vectors, name: &str) -> usize {
        let line = v.header("captures").expect("a captures line");
        line.split(',').position(|a| a == name).unwrap_or_else(|| panic!("no capture {name}"))
    }

    pub fn input<'a>(v: &Vectors, c: &'a Case, name: &str) -> &'a [u8] {
        &c.inputs[arg(v, name)]
    }

    pub fn output<'a>(v: &Vectors, c: &'a Case, name: &str) -> &'a [u8] {
        &c.outputs[capture(v, name)]
    }

    pub fn word(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
    }

    pub fn float(b: &[u8], at: usize) -> f32 {
        f32::from_bits(word(b, at))
    }

    pub fn put(b: &mut [u8], at: usize, w: u32) {
        b[at..at + 4].copy_from_slice(&w.to_le_bytes());
    }

    /// The stubs a case called, in order.
    pub fn called(v: &Vectors, c: &Case) -> Vec<String> {
        let calls = v.calls(c.index as usize, capture(v, "calls")).expect("calls decode");
        calls.into_iter().map(|x| x.stub).collect()
    }
}

/// The words of a `Known` the walk and the reactions read or write, from its bytes.
fn known_of(b: &[u8]) -> Known {
    Known {
        flags: word(b, 0),
        flags2: word(b, 4),
        velocity: Vec3::new(float(b, 0x28), float(b, 0x2C), float(b, 0x30)),
        amount: float(b, 0x34),
        blamed: word(b, 0x38),
        guid: word(b, 0x40),
        owner: word(b, 0x44),
        source: word(b, 0x48),
        distance: float(b, 0x5C),
        sensed: float(b, 0x64),
        heard: float(b, 0x6C),
        seen: float(b, 0x70),
        unseen: float(b, 0x8C),
        memory_left: float(b, 0x90),
        at_98: float(b, 0x98),
        threat: float(b, 0xC4),
        at_e4: float(b, 0xE4),
        flags_e8: word(b, 0xE8),
        ..Known::default()
    }
}

/// A record with the words `0x574170` reads.
fn record_of(b: &[u8]) -> Record {
    Record { flags: word(b, 0), flags2: word(b, 4), id: word(b, 0x40) as i32, owner: word(b, 0x44), source: word(b, 0x48), bits: word(b, 0x4C), ..Record::default() }
}

/// The agent of the spec of `0x574170`: what the port calls, and what it was told.
struct One {
    entries: Vec<Known>,
    calls: Vec<String>,
    mark: u32,
    sense: bool,
    suspect: bool,
    sensed: Vec<(i32, bool, bool)>,
    suspected: u32,
}

impl Notices for One {
    fn known(&mut self, _: u32) -> Option<usize> {
        None
    }
    fn entry(&mut self, at: usize) -> &mut Known {
        &mut self.entries[at]
    }
    fn lose(&mut self, _: usize) {
        self.calls.extend(["lose_a", "lose_b", "lose_c"].map(String::from));
    }
    fn moved(&mut self, _: usize) {
        self.calls.push("moved".into());
    }
    fn told(&mut self, _: usize) {
        self.calls.push("told".into());
    }
    fn suspected(&mut self, _: usize) -> bool {
        self.suspected += 1;
        self.suspect
    }
    fn sense(&mut self, record: &Record, close: bool, first: bool) -> Option<&mut u32> {
        self.sensed.push((record.id, close, first));
        self.sense.then_some(&mut self.mark)
    }
    fn senses_made(&mut self) -> u32 {
        0
    }
}

/// A store holding `records`, each in the lists named, in that order.
fn store_of(records: &[(Record, &[usize])]) -> Store {
    let mut store = Store::default();
    for (want, lists) in records {
        for &list in *lists {
            let id = store.alloc(false).expect("a record");
            *store.record_mut(id).expect("it") = Record { list: -1, ..*want };
            store.move_to_list(id, list);
        }
    }
    store
}

/// An agent who keeps what reaches `0x574170`, as the code in its place in the specs of the walk does: the entry's guid (0
/// for none), the record's id and the byte. He answers as the spec's words say.
#[derive(Default)]
struct Walker {
    known: Vec<(u32, usize)>,
    entries: Vec<Known>,
    answers: [bool; 4],
    asked: Vec<[u32; 3]>,
    made: u32,
}

impl Notices for Walker {
    fn known(&mut self, guid: u32) -> Option<usize> {
        self.known.iter().find(|k| k.0 == guid).map(|k| k.1)
    }
    fn entry(&mut self, at: usize) -> &mut Known {
        &mut self.entries[at]
    }
    fn consider(&mut self, _: &Heeding, record: &Record, known: Option<usize>, close: bool, _: &mut u32) -> bool {
        let guid = known.map_or(0, |at| self.entries[at].guid);
        self.asked.push([guid, record.id as u32, u32::from(close)]);
        self.answers.get(self.asked.len() - 1).copied().unwrap_or(false)
    }
    // the rest is reached only from `consider`
    fn lose(&mut self, _: usize) {
        unreachable!("consider is replaced");
    }
    fn moved(&mut self, _: usize) {
        unreachable!("consider is replaced");
    }
    fn told(&mut self, _: usize) {
        unreachable!("consider is replaced");
    }
    fn suspected(&mut self, _: usize) -> bool {
        unreachable!("consider is replaced");
    }
    fn sense(&mut self, _: &Record, _: bool, _: bool) -> Option<&mut u32> {
        unreachable!("consider is replaced");
    }
    fn senses_made(&mut self) -> u32 {
        self.made
    }
}

/// The words the code in place of `0x574170` kept.
fn asked_in(log: &[u8], count: u32) -> Vec<[u32; 3]> {
    assert!(count <= 8, "{count} calls");
    (0..count as usize).map(|i| [word(log, 12 * i), word(log, 12 * i + 4), u32::from(word(log, 12 * i + 8) != 0)]).collect()
}

#[test]
fn fn_00574030_walk_list() {
    let v = load("00574030.vec", 0x0057_4030);
    assert_eq!(v.cases.len(), 30);
    for c in &v.cases {
        let agent = input(&v, c, "agent");
        let list = word(input(&v, c, "list"), 0) as usize;
        let r1 = record_of(input(&v, c, "r1"));
        let r2 = record_of(input(&v, c, "r2"));
        let store = store_of(&[(r1, &[0, 2]), (r2, &[0, 2, 3])]);
        // the table at +0xA28 has key 1 at index 1 and key 2 at index 2
        let mut world = Walker::default();
        for (at, key) in [word(agent, 0xA2C), word(agent, 0xA30)].into_iter().enumerate() {
            if key != 0 {
                world.known.push((key, at));
            }
        }
        world.entries = ["k1", "k2"].map(|k| Known { guid: word(input(&v, c, k), 0x40), ..Known::default() }).to_vec();
        let heed = Heeding {
            own: word(agent, 8),
            reject: [word(agent, 0x7D0), word(agent, 0x7D4)],
            require: [word(agent, 0x7D8), word(agent, 0x7DC)],
            wary: word(agent, 0x17DC) & 0x80 != 0,
            ..Heeding::default()
        };
        let close = word(input(&v, c, "byte"), 0) & 0xFF != 0;
        let mut found = 0;
        walk_list(&heed, &mut world, &store, list, close, &mut found);

        let count = word(output(&v, c, "mem:0x017CB0F0:4"), 0);
        assert_eq!(world.asked, asked_in(output(&v, c, "mem:0x017CB100:0x30"), count), "case {} records", c.index);
    }
}

#[test]
fn fn_00573e70_walk() {
    let v = load("00573e70.vec", 0x0057_3E70);
    assert_eq!(v.cases.len(), 30);
    for c in &v.cases {
        let agent = input(&v, c, "agent");
        let close = word(input(&v, c, "byte"), 0) & 0xFF != 0;
        let dt = float(input(&v, c, "dt"), 0);
        // the slots' entries, then the one in the table at +0xA28
        let buffers = ["k0", "k1", "k3", "k2"];
        let mut world = Walker { entries: buffers.map(|b| known_of(input(&v, c, b))).to_vec(), made: word(input(&v, c, "senses"), 0), ..Walker::default() };
        let answers = input(&v, c, "answers");
        world.answers = std::array::from_fn(|i| word(answers, 4 * i) & 0xFF != 0);
        if word(agent, 0xA3C) != 0 {
            world.known.push((word(agent, 0xA3C), 3));
        }
        // the three records the table holds, out of every list's reach (bit 1 of +0x4C off), and a marker in each list
        let mut store = Store::default();
        store.system.start();
        // (the table's keys are the specs'; a record's own +0x40 is the case's)
        for (name, key) in [("r0", 0x101), ("r1", 0x102), ("r2", 0x105)] {
            let id = store.alloc(false).expect("a record");
            store.insert(id, 0, 0, key, 0.0);
            let r = store.record_mut(id).expect("it");
            (r.bits, r.id) = (0, word(input(&v, c, name), 0x40) as i32);
        }
        for list in 0..4 {
            let id = store.alloc(false).expect("a record");
            *store.record_mut(id).expect("it") = Record { id: 0x200 + list as i32, owner: 1, bits: 2, list: -1, ..Record::default() };
            store.move_to_list(id, list);
        }
        let mut heed = Heeding::default();
        heed.slots[0] = Some(0);
        heed.slots[1] = Some(1);
        heed.slots[6] = Some(2);
        let mut looks = Looks::at(std::array::from_fn(|i| float(agent, 0xC48 + 4 * i)));
        let walked = walk(&heed, &mut world, &store, &mut looks, dt, close);

        // what the exe asked about from the slots, then a marker for each list its walk ran
        let count = word(output(&v, c, "mem:0x017CB0F0:4"), 0);
        let mut want = asked_in(output(&v, c, "mem:0x017CB100:0x60"), count);
        for call in v.calls(c.index as usize, capture(&v, "calls")).expect("calls decode") {
            assert_eq!(call.stub, "lists", "case {}", c.index);
            want.push([0, 0x200 + call.args[1].word, u32::from(call.args[0].word & 0xFF != 0)]);
        }
        assert_eq!(world.asked, want, "case {} calls", c.index);

        let mut want = agent.to_vec();
        put(&mut want, 0x818, walked.first);
        put(&mut want, 0x81C, walked.found);
        for (i, t) in looks.timers().into_iter().enumerate() {
            put(&mut want, 0xC48 + 4 * i, t.to_bits());
        }
        assert_eq!(output(&v, c, "out:agent"), want, "case {} agent", c.index);
        for (name, k) in buffers.into_iter().zip(&world.entries) {
            let mut want = input(&v, c, name).to_vec();
            put(&mut want, 0xE8, k.flags_e8);
            assert_eq!(output(&v, c, &format!("out:{name}")), want, "case {} {name}", c.index);
        }
    }
}

/// The callees of a reaction, answering and keeping what they got as the code in their places in the specs does.
#[derive(Default)]
struct Callees {
    known_dir: bool,
    feeling: f32,
    noman: u32,
    riders: Vec<u32>,
    entries: Vec<(u32, Known)>,
    way: Vec<([u32; 3], u32)>,
    asked: Vec<u32>,
    felt: Vec<u32>,
    places: Vec<[u32; 3]>,
    events: Vec<MindEvent>,
    sides: Vec<[u32; 4]>,
    men: Vec<(String, u32)>,
}

impl Callees {
    /// `0x6CDB70` as the spec answers it, and the stub that is given the man.
    fn man(&mut self, stub: &str, guid: u32) -> bool {
        let has = guid != self.noman;
        if has {
            self.men.push((stub.to_string(), (guid << 12) + 0x3A8));
        }
        has
    }
}

impl Reacts for Callees {
    fn direction_known(&mut self, way: [f32; 3], source: u32) -> bool {
        self.way.push((way.map(f32::to_bits), source));
        self.known_dir
    }
    fn known(&mut self, guid: u32) -> Option<Known> {
        self.asked.push(guid);
        self.entries.iter().find(|e| e.0 == guid).map(|e| e.1)
    }
    fn feels(&mut self, of: &Known) -> f32 {
        self.felt.push(of.guid);
        self.feeling
    }
    fn suspect(&mut self, at: Vec3) {
        self.places.push(at.to_array().map(f32::to_bits));
    }
    fn shooter_shows(&mut self, owner: u32) -> bool {
        self.man("shooter", owner)
    }
    fn riders(&mut self, _: u32) -> Vec<u32> {
        self.riders.clone()
    }
    fn rider_shows(&mut self, rider: u32) {
        self.man("rider", rider);
    }
    fn post(&mut self, event: MindEvent) {
        self.events.push(event);
    }
    fn sides(&mut self, by: u32, whom: u32, kind: u32, weight: f32) {
        self.sides.push([by, whom, kind, weight.to_bits()]);
    }
}

#[test]
fn fn_005773b0_react() {
    let mut rows = 0;
    for name in ["005773b0.vec", "005773b0_b.vec"] {
        let v = load(name, 0x0057_73B0);
        for c in &v.cases {
            rows += 1;
            let (agent, kb, g, who) = (input(&v, c, "agent"), input(&v, c, "k"), input(&v, c, "g"), input(&v, c, "who"));
            let riders = word(who, 0x18);
            assert!(riders <= 2, "{name} case {}: {riders} riders", c.index);
            let entry = |b: &str| {
                let b = input(&v, c, b);
                Known { guid: word(b, 0x40), pos: Vec3::new(float(b, 8), float(b, 12), float(b, 16)), ..Known::default() }
            };
            let mut world = Callees {
                known_dir: word(g, 0) as i32 >= 0,
                feeling: float(g, 4),
                noman: word(g, 8),
                riders: [word(who, 0x10), word(who, 0x14)][..riders as usize].to_vec(),
                entries: vec![(word(who, 4), entry("e_owner")), (word(who, 0xC), entry("e_blamed"))],
                ..Callees::default()
            };
            let mut me = Thinker { own: word(agent, 8), at_1010: word(agent, 0x1010), at_c6c: agent[0xC6C], bits_17dc: word(agent, 0x17DC) };
            let mut k = known_of(kb);
            react(&mut me, &mut world, &mut k);

            let log = output(&v, c, "mem:0x017CB000:0xB8");
            let at = |o: usize| word(log, o);
            let case = format!("{name} case {}", c.index);
            assert_eq!(world.way.len() as u32, at(0x24), "{case}: 0x5548B0");
            if let Some(&(way, source)) = world.way.first() {
                assert_eq!((way, source, 1), ([at(0x10), at(0x14), at(0x18)], at(0x1C), at(0x20)), "{case}: way");
            }
            assert_eq!(world.events.len() as u32, at(0x54), "{case}: 0x56AF60");
            if let Some(e) = world.events.first() {
                let got = [e.second, e.first, e.value.to_bits(), e.args[0], e.args[1], e.args[2], e.more[0], e.more[1], u32::from(e.flag)];
                assert_eq!(got, std::array::from_fn(|i| at(0x30 + 4 * i)), "{case}: event");
            }
            let asked: Vec<u32> = (0..at(0x60).min(8) as usize).map(|i| at(0x64 + 4 * i)).collect();
            assert_eq!(world.asked, asked, "{case}: 0x56EDE0");
            assert_eq!(world.felt.len() as u32, at(0x84), "{case}: 0x5679F0");
            if let Some(&guid) = world.felt.first() {
                assert_eq!(guid, at(0x80), "{case}: felt");
            }
            assert_eq!(world.places.len() as u32, at(0x9C), "{case}: 0x573940");
            if let Some(&p) = world.places.first() {
                assert_eq!(p, [at(0x90), at(0x94), at(0x98)], "{case}: place");
            }
            assert_eq!(world.sides.len() as u32, at(0xB0), "{case}: 0x5770A0");
            if let Some(&s) = world.sides.first() {
                assert_eq!(s, [at(0xA0), at(0xA4), at(0xA8), at(0xAC)], "{case}: sides");
            }
            let men: Vec<(String, u32)> = v.calls(c.index as usize, capture(&v, "calls")).expect("calls decode").into_iter().map(|x| (x.stub, x.args[0].word)).collect();
            assert_eq!(world.men, men, "{case}: disguises");

            let mut want = agent.to_vec();
            put(&mut want, 0x17DC, me.bits_17dc);
            assert_eq!(output(&v, c, "this"), want, "{case}: agent");
            let mut want = kb.to_vec();
            put(&mut want, 0x90, k.memory_left.to_bits());
            put(&mut want, 0x98, k.at_98.to_bits());
            put(&mut want, 0xC4, k.threat.to_bits());
            put(&mut want, 0xE8, k.flags_e8);
            assert_eq!(output(&v, c, "out:k"), want, "{case}: entry");
        }
    }
    assert_eq!(rows, 60);
}

#[test]
fn fn_0056e830_feeling() {
    let v = load("0056e830.vec", 0x0056_E830);
    for c in &v.cases {
        let got = known_of(input(&v, c, "k")).feeling();
        assert_eq!(got.to_bits(), word(output(&v, c, "xmm0_lo32"), 0), "case {}", c.index);
    }
}

#[test]
fn fn_005441d0_is_players() {
    let v = load("005441d0.vec", 0x0054_41D0);
    for c in &v.cases {
        assert_eq!(is_players(word(input(&v, c, "flags2"), 0)), output(&v, c, "eax")[0] != 0, "case {}", c.index);
    }
}

#[test]
fn fn_00588b20_linked() {
    let v = load("00588b20.vec", 0x0058_8B20);
    for c in &v.cases {
        let k = input(&v, c, "k");
        let entry = Known { flags: word(k, 0), flags2: word(k, 4), source: word(k, 0x48), ..Known::default() };
        assert_eq!(entry.linked(), word(output(&v, c, "eax"), 0), "case {}", c.index);
    }
}

#[test]
fn fn_00574170_consider() {
    let v = load("00574170.vec", 0x0057_4170);
    assert_eq!(v.cases.len(), 35);
    for c in &v.cases {
        let (kb, agent, g) = (input(&v, c, "k"), input(&v, c, "agent"), input(&v, c, "g"));
        let has = !kb.is_empty();
        let s0 = known_of(input(&v, c, "s0"));
        let mut world = One {
            entries: vec![if has { known_of(kb) } else { Known::default() }, s0],
            calls: Vec::new(),
            mark: word(g, 0x74),
            sense: word(g, 0) != 0,
            suspect: word(g, 4) != 0,
            sensed: Vec::new(),
            suspected: 0,
        };
        let mut slots = [None; 7];
        slots[0] = Some(1);
        let heed = Heeding { own: word(agent, 8), wary: word(agent, 0x17DC) & 0x80 != 0, slots, ..Heeding::default() };
        let mut found = word(agent, 0x81C);
        let close = word(input(&v, c, "byte"), 0) & 0xFF != 0;
        let there = consider(&heed, &mut world, &record_of(input(&v, c, "r")), has.then_some(0), close, &mut found);

        assert_eq!(there, output(&v, c, "eax")[0] != 0, "case {} al", c.index);
        assert_eq!(world.calls, called(&v, c), "case {} calls", c.index);
        let seen = output(&v, c, "mem:0x017CB010:0x30");
        assert_eq!(world.suspected, word(seen, 4), "case {} 0x589430", c.index);
        assert_eq!(world.sensed.len() as u32, word(seen, 0x28), "case {} 0x5808E0", c.index);
        if let Some(&(id, close, first)) = world.sensed.first() {
            assert_eq!((id as u32, close, first), (word(seen, 0x1C), seen[0x24] != 0, seen[0x14] != 0), "case {} sense", c.index);
        }
        assert_eq!(world.mark, word(output(&v, c, "mem:0x017CB074:4"), 0), "case {} mark", c.index);
        let mut want = agent.to_vec();
        put(&mut want, 0x81C, found);
        assert_eq!(output(&v, c, "out:agent"), want, "case {} agent", c.index);
        if has {
            let k = world.entries[0];
            let mut want = kb.to_vec();
            put(&mut want, 0x64, k.sensed.to_bits());
            put(&mut want, 0x6C, k.heard.to_bits());
            put(&mut want, 0x70, k.seen.to_bits());
            assert_eq!(output(&v, c, "out:k"), want, "case {} entry", c.index);
        }
    }
}
