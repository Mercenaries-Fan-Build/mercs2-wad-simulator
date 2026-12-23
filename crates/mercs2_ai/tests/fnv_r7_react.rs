//! What a soldier does about what he has noticed (`mind`): how he feels about an entry, against the exe's bytes. The specs
//! beside the vectors files say what stands in for the callees the port does not have.

use mercs2_ai::mind::{deed_code, deed_worth, held_by, mind_at, player_flag, pushes_aside, report, tell_standing, weigh_deed, Goal, Judges, Judging, Known, MindEvent, Minding, Minds, PlayerSlot, Report};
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

    pub fn input<'a>(v: &Vectors, c: &'a Case, name: &str) -> &'a [u8] {
        let line = v.header("args").expect("an args line");
        let at = line.split(',').position(|a| a.split(':').next() == Some(name)).unwrap_or_else(|| panic!("no argument {name}"));
        &c.inputs[at]
    }

    pub fn capture(v: &Vectors, name: &str) -> usize {
        let line = v.header("captures").expect("a captures line");
        line.split(',').position(|a| a == name).unwrap_or_else(|| panic!("no capture {name}"))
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

    /// The NaN an invalid operation gives: `0xFFC00000` on x86, which is what the exe writes, and `0x7FC00000` on the arm64
    /// machine the tests run on, for the same Rust. Where the exe's buffer holds the first and the port's the second at the
    /// same word, the port's is taken as the first; nothing else is loosened.
    pub fn host_nan(exe: &[u8], port: &mut [u8]) {
        for at in (0..port.len() / 4 * 4).step_by(4) {
            if word(exe, at) == 0xFFC0_0000 && word(port, at) == 0x7FC0_0000 {
                put(port, at, 0xFFC0_0000);
            }
        }
    }
}

/// The words of a `Known` the feelings read and write, from its bytes (as far as `b` reaches).
fn entry_of(b: &[u8]) -> Known {
    let at = |o: usize| if o + 4 <= b.len() { word(b, o) } else { 0 };
    let real = |o: usize| f32::from_bits(at(o));
    Known {
        flags: at(0),
        flags2: at(4),
        guid: at(0x40),
        source: at(0x48),
        relation: real(0xA0),
        at_a4: real(0xA4),
        at_ac: real(0xAC),
        at_e4: real(0xE4),
        flags_e8: at(0xE8),
        ..Known::default()
    }
}

/// The player records of the manager in `b`.
fn players_of(b: &[u8], case: u32) -> Vec<PlayerSlot> {
    let count = word(b, 0x4BC) as i32;
    assert!(count <= 2, "case {case}: {count} player records");
    (0..count.max(0) as usize).map(|i| PlayerSlot { guid: word(b, 0x414 + 0x54 * i), second: word(b, 0x45C + 0x54 * i), flags: word(b, 0x464 + 0x54 * i) }).collect()
}

/// What `0x56DDF0` was given in each call of a case.
fn told(v: &mercs2_formats::fn_vectors::Vectors, index: u32) -> Vec<u32> {
    let calls = v.calls(index as usize, capture(v, "calls")).expect("calls decode");
    calls.into_iter().map(|c| word(&c.args[0].bytes, 0)).collect()
}

/// The callees of `0x573940`, answering as the specs poke them and keeping what they got.
#[derive(Default)]
struct Mindfulness {
    ruling: u32,
    may: bool,
    events: Vec<MindEvent>,
    goals: Vec<(Goal, bool)>,
}

impl Minds for Mindfulness {
    fn post(&mut self, event: MindEvent) {
        self.events.push(event);
    }
    fn may_look_round(&mut self) -> bool {
        self.may
    }
    fn ruling_kind(&mut self) -> u32 {
        self.ruling
    }
    fn push(&mut self, goal: Goal, aside: bool) {
        self.goals.push((goal, aside));
    }
}

fn report_of(b: &[u8]) -> Report {
    Report { at_0: float(b, 0), at_4: float(b, 4), weight: float(b, 8), at_c: float(b, 0xC), at_10: b[0x10], taken: b[0x11], at_13: b[0x13], by: word(b, 0x14), of: word(b, 0x18) }
}

fn put_report(b: &mut [u8], r: &Report) {
    for (at, w) in [(0, r.at_0.to_bits()), (4, r.at_4.to_bits()), (8, r.weight.to_bits()), (0xC, r.at_c.to_bits()), (0x14, r.by), (0x18, r.of)] {
        put(b, at, w);
    }
    (b[0x10], b[0x11], b[0x13]) = (r.at_10, r.taken, r.at_13);
}

#[test]
fn fn_0056f7a0_report() {
    let v = load("0056f7a0.vec", 0x0056_F7A0);
    for c in &v.cases {
        let w = |name: &str| word(input(&v, c, name), 0);
        let b = input(&v, c, "r");
        let mut r = report_of(b);
        let got = report(&mut r, f32::from_bits(w("weight")), w("by"), f32::from_bits(w("a")), w("of"), w("b") as u8);
        assert_eq!(got, output(&v, c, "eax")[0] != 0, "case {}", c.index);
        let mut want = b.to_vec();
        put_report(&mut want, &r);
        assert_eq!(output(&v, c, "out:r"), want, "case {} record", c.index);
    }
}

#[test]
fn fn_00570420_pushes_aside() {
    let v = load("00570420.vec", 0x0057_0420);
    for c in &v.cases {
        let b = input(&v, c, "agent");
        assert_eq!(pushes_aside(float(b, 0x7BC), b[0x7C4]), word(output(&v, c, "eax"), 0) == 1, "case {}", c.index);
    }
}

#[test]
fn fn_00573940_mind_at() {
    let v = load("00573940.vec", 0x0057_3940);
    for c in &v.cases {
        let (agent, killed, at, g) = (input(&v, c, "agent"), input(&v, c, "killer"), input(&v, c, "at"), input(&v, c, "g"));
        let marked = input(&v, c, "mark");
        let mut me = Minding {
            own: word(agent, 8),
            flags_c: word(agent, 0xC),
            at_7bc: float(agent, 0x7BC),
            at_7c4: agent[0x7C4],
            eyes: std::array::from_fn(|i| float(agent, 0x7E0 + 4 * i)),
            at_c6c: agent[0xC6C],
            report: report_of(&agent[0x1660..]),
            alert: float(agent, 0x1730),
        };
        let mut world = Mindfulness { ruling: word(agent, if g[0] != 0 { 0x2A4 } else { 0x10 }), may: g[1] != 0, ..Mindfulness::default() };
        let mut mark = (word(agent, 0x174C) != 0).then(|| Known { thinks: word(marked, 0x14), guid: word(marked, 0x40), at_b4: float(marked, 0xB4), at_c0: float(marked, 0xC0), ..Known::default() });
        let mut killer = (!killed.is_empty()).then(|| Known {
            pos: Vec3::new(float(killed, 8), float(killed, 0xC), float(killed, 0x10)),
            threat: float(killed, 0xC4),
            at_d4: float(killed, 0xD4),
            at_e4: float(killed, 0xE4),
            flags_e8: word(killed, 0xE8),
            ..Known::default()
        });
        let was = mark.map(|m| m.thinks);
        mind_at(&mut me, &mut world, mark.as_mut(), killer.as_mut(), Vec3::new(float(at, 0), float(at, 4), float(at, 8)));

        let mut want = agent.to_vec();
        put(&mut want, 0x1730, me.alert.to_bits());
        put_report(&mut want[0x1660..], &me.report);
        host_nan(output(&v, c, "this"), &mut want);
        assert_eq!(output(&v, c, "this"), want, "case {} agent", c.index);
        if let Some(k) = killer {
            let mut want = killed.to_vec();
            for (o, w) in [(0xC4, k.threat.to_bits()), (0xD4, k.at_d4.to_bits()), (0xE8, k.flags_e8)] {
                put(&mut want, o, w);
            }
            assert_eq!(output(&v, c, "out:killer"), want, "case {} killer", c.index);
        }
        let mut want = marked.to_vec();
        if let Some(m) = mark.filter(|m| Some(m.thinks) != was) {
            for (o, x) in [(8, m.pos.x), (0xC, m.pos.y), (0x10, m.pos.z), (0x50, m.facing.x), (0x54, m.facing.y), (0x58, m.facing.z), (0x5C, m.distance), (0x60, m.flat), (0xC0, m.at_c0)] {
                put(&mut want, o, x.to_bits());
            }
            put(&mut want, 0x14, m.thinks);
        }
        host_nan(output(&v, c, "out:mark"), &mut want);
        assert_eq!(output(&v, c, "out:mark"), want, "case {} mark", c.index);

        let calls = v.calls(c.index as usize, capture(&v, "calls")).expect("calls decode");
        let order: Vec<&str> = calls.iter().map(|x| x.stub.as_str()).collect();
        let mut expected = vec!["post"; world.events.len()];
        expected.extend(vec!["push"; world.goals.len()]);
        assert_eq!(order, expected, "case {} calls", c.index);
        for call in calls {
            if call.stub == "post" {
                let (o, e) = (&call.args[0].bytes, &world.events[0]);
                let words = [(0, e.first), (4, e.second), (8, e.args[0]), (0xC, e.args[1]), (0x10, e.args[2]), (0x1C, e.zero), (0x20, e.value.to_bits()), (0x24, e.more[0]), (0x28, e.more[1])];
                for (at, w) in words {
                    assert_eq!(word(o, at), w, "case {} event +{at:#x}", c.index);
                }
                assert_eq!((o[0x2C], o[0x2D] & 1 != 0), (e.zero_byte, e.flag), "case {} event", c.index);
                continue;
            }
            let (o, (goal, aside)) = (&call.args[1].bytes, world.goals[0]);
            let at = goal.at.expect("a place");
            let words = [(0, goal.kind), (4, goal.target), (8, goal.weight.to_bits()), (0xC, goal.keep.to_bits()), (0x10, at.x.to_bits()), (0x14, at.y.to_bits()), (0x18, at.z.to_bits()), (0x1C, goal.seats as u32)];
            for (off, w) in words {
                assert_eq!(word(o, off), w, "case {} goal +{off:#x}", c.index);
            }
            assert!(goal.along.is_none() && goal.drop_height == 0.0 && o[0x20..0x34].iter().all(|&b| b == 0), "case {} goal rest", c.index);
            assert_eq!([o[0x34], o[0x35]], [u8::from(goal.running), u8::from(goal.marked)], "case {} goal marks", c.index);
            assert_eq!(call.args[2..].iter().map(|a| a.word).collect::<Vec<_>>(), [u32::from(aside), 0, u32::MAX, u32::MAX], "case {} push", c.index);
        }
    }
}

/// The callees of `0x5770A0`, answering as the spec pokes them and keeping what they got.
struct Bench {
    entries: Vec<(u32, Known)>,
    record: Option<(u32, u32)>,
    factor: Option<f32>,
    feels: f32,
    side: u32,
    players: Vec<PlayerSlot>,
    quiet: bool,
    rates: [(u32, f32); 8],
    told: Vec<u32>,
    counted: Vec<[u32; 3]>,
}

impl Judges for Bench {
    fn known(&mut self, guid: u32) -> Option<&mut Known> {
        self.entries.iter_mut().find(|e| e.0 == guid).map(|e| &mut e.1)
    }
    fn record(&mut self, _: u32) -> Option<(u32, u32)> {
        self.record
    }
    fn factor(&mut self, _: u32) -> Option<f32> {
        self.factor
    }
    fn feeling_for(&mut self, _: u32) -> f32 {
        self.feels
    }
    fn side_of(&mut self, _: u32) -> u32 {
        self.side
    }
    fn flagged(&mut self, guid: u32) -> bool {
        player_flag(&self.players, guid)
    }
    fn quiet(&mut self) -> bool {
        self.quiet
    }
    fn standing_changed(&mut self, who: u32) {
        self.told.push(who);
    }
    fn rates(&mut self) -> [(u32, f32); 8] {
        self.rates
    }
    fn count(&mut self, code: u32, side: u32, amount: f32) {
        self.counted.push([side, amount.to_bits(), code]);
    }
}

#[test]
fn fn_00577060_deed_code() {
    let v = load("00577060.vec", 0x0057_7060);
    for c in &v.cases {
        let got = deed_code(word(input(&v, c, "kind"), 0), input(&v, c, "person")[0] != 0);
        assert_eq!(got, word(output(&v, c, "eax"), 0), "case {}", c.index);
    }
}

#[test]
fn fn_00588b90_held_by() {
    let v = load("00588b90.vec", 0x0058_8B90);
    for c in &v.cases {
        let b = input(&v, c, "entry");
        let got = held_by(word(b, 0), word(b, 0x48));
        assert_eq!(got.unwrap_or(0), word(output(&v, c, "eax"), 0), "case {}", c.index);
        assert_eq!(u8::from(got.is_some()), output(&v, c, "out:flag")[0], "case {} flag", c.index);
    }
}

#[test]
fn fn_00575b40_deed_worth() {
    let v = load("00575b40.vec", 0x0057_5B40);
    for c in &v.cases {
        let table = input(&v, c, "rates");
        let rates: [(u32, f32); 8] = std::array::from_fn(|i| (word(table, 8 * i), float(table, 8 * i + 4)));
        let got = deed_worth(&rates, word(input(&v, c, "side"), 0), word(input(&v, c, "code"), 0), float(input(&v, c, "weight"), 0));
        let mut got = got.to_le_bytes();
        host_nan(output(&v, c, "xmm0_lo32"), &mut got);
        assert_eq!(got[..], output(&v, c, "xmm0_lo32")[..], "case {}", c.index);
    }
}

#[test]
fn fn_005770a0_weigh_deed() {
    let v = load("005770a0.vec", 0x0057_70A0);
    for c in &v.cases {
        let get = |name: &str| input(&v, c, name);
        let (agent, doer, victim, rec, answers) = (get("agent"), get("doer"), get("victim"), get("rec"), get("answers"));
        let (by, whom) = (word(get("by"), 0), word(get("whom"), 0));
        let me = Judging { own: word(agent, 8), second: word(agent, 0xFF4), side: word(agent, 0x17E0), at_c6c: agent[0xC6C], bits_17dc: word(agent, 0x17DC) };
        let entry = |b: &[u8]| Known { side: word(b, 0xA8), at_b0: word(b, 0xB0), ..entry_of(b) };
        let mut entries = Vec::new();
        if word(agent, 0x824) != 0 {
            entries.push((by, entry(doer)));
        }
        if word(answers, 4) != 0 {
            entries.push((whom, entry(victim)));
        }
        let table = get("rates");
        let mut bench = Bench {
            entries,
            record: (word(answers, 8) != 0).then(|| (word(rec, 0), word(rec, 0x48))),
            factor: (word(answers, 0) != 0).then(|| float(get("row"), 0)),
            feels: float(answers, 12),
            side: word(answers, 16),
            players: players_of(get("mgr"), c.index),
            quiet: get("quiet")[0] != 0,
            rates: std::array::from_fn(|i| (word(table, 8 * i), float(table, 8 * i + 4))),
            told: Vec::new(),
            counted: Vec::new(),
        };
        let got = weigh_deed(&me, &mut bench, by, whom, word(get("kind"), 0), float(get("weight"), 0));
        assert_eq!(got, output(&v, c, "eax")[0] != 0, "case {}", c.index);
        assert_eq!(bench.told, told(&v, c.index), "case {} told", c.index);
        for (name, guid, before) in [("out:doer", by, doer), ("out:victim", whom, victim)] {
            let mut want = before.to_vec();
            if let Some((_, k)) = bench.entries.iter().find(|e| e.0 == guid) {
                put(&mut want, 0xB0, k.at_b0);
                put(&mut want, 0xE4, k.at_e4.to_bits());
            }
            host_nan(output(&v, c, name), &mut want);
            assert_eq!(output(&v, c, name), want, "case {} {name}", c.index);
        }
        let mut want = [0; 0x10];
        for (i, count) in bench.counted.iter().enumerate() {
            for (j, w) in count.iter().enumerate() {
                put(&mut want, 4 * j, *w);
            }
            put(&mut want, 0xC, i as u32 + 1);
        }
        host_nan(output(&v, c, "mem:0x017CB000:0x10"), &mut want);
        assert_eq!(output(&v, c, "mem:0x017CB000:0x10"), want, "case {} counted", c.index);
    }
}

#[test]
fn fn_00591950_player_flag() {
    let v = load("00591950.vec", 0x0059_1950);
    for c in &v.cases {
        let got = player_flag(&players_of(input(&v, c, "mgr"), c.index), word(input(&v, c, "guid"), 0));
        assert_eq!(got, output(&v, c, "eax")[0] != 0, "case {}", c.index);
    }
}

#[test]
fn fn_0056e340_counts() {
    let v = load("0056e340.vec", 0x0056_E340);
    for c in &v.cases {
        let players = players_of(input(&v, c, "mgr"), c.index);
        let got = entry_of(input(&v, c, "k")).counts(|g| player_flag(&players, g));
        assert_eq!(got, output(&v, c, "eax")[0] != 0, "case {}", c.index);
    }
}

#[test]
fn fn_005679f0_felt() {
    let v = load("005679f0.vec", 0x0056_79F0);
    for c in &v.cases {
        let players = players_of(input(&v, c, "mgr"), c.index);
        let got = entry_of(input(&v, c, "k")).felt(|g| player_flag(&players, g));
        assert_eq!(got.to_bits(), word(output(&v, c, "xmm0_lo32"), 0), "case {}", c.index);
    }
}

#[test]
fn fn_00589430_is_flagged_player() {
    let v = load("00589430.vec", 0x0058_9430);
    for c in &v.cases {
        let players = players_of(input(&v, c, "mgr"), c.index);
        let got = entry_of(input(&v, c, "k")).is_flagged_player(|g| player_flag(&players, g));
        assert_eq!(got, output(&v, c, "eax")[0] != 0, "case {}", c.index);
    }
}

#[test]
fn fn_0056b1e0_tell_standing() {
    let v = load("0056b1e0.vec", 0x0056_B1E0);
    for c in &v.cases {
        let f = |name: &str| float(input(&v, c, name), 0);
        let mut got = Vec::new();
        tell_standing(word(input(&v, c, "who"), 0), f("old"), f("new"), input(&v, c, "quiet")[0] != 0, |w| got.push(w));
        assert_eq!(got, told(&v, c.index), "case {}", c.index);
    }
}

/// `0x56EBB0`, `0x56E7D0` and `0x56E260` alike: the entry after `run`, and who was told.
fn feeling_rows(name: &str, function: u32, run: impl Fn(&mut Known, &mercs2_formats::fn_vectors::Vectors, &mercs2_formats::fn_vectors::Case, &mut Vec<u32>)) {
    let v = load(name, function);
    for c in &v.cases {
        let b = input(&v, c, "k");
        let mut k = entry_of(b);
        let mut got = Vec::new();
        run(&mut k, &v, c, &mut got);
        assert_eq!(got, told(&v, c.index), "case {} told", c.index);
        let mut want = b.to_vec();
        put(&mut want, 0xA0, k.relation.to_bits());
        put(&mut want, 0xE4, k.at_e4.to_bits());
        host_nan(output(&v, c, "out:k"), &mut want);
        assert_eq!(output(&v, c, "out:k"), want, "case {} entry", c.index);
    }
}

#[test]
fn fn_0056ebb0_set_feeling() {
    feeling_rows("0056ebb0.vec", 0x0056_EBB0, |k, v, c, got| {
        let quiet = input(v, c, "quiet")[0] != 0;
        k.set_feeling(float(input(v, c, "value"), 0), word(input(v, c, "who"), 0), quiet, |w| got.push(w));
    });
}

#[test]
fn fn_0056e7d0_set_relation() {
    feeling_rows("0056e7d0.vec", 0x0056_E7D0, |k, v, c, got| {
        let quiet = input(v, c, "quiet")[0] != 0;
        k.set_relation(float(input(v, c, "value"), 0), word(input(v, c, "who"), 0), quiet, |w| got.push(w));
    });
}

#[test]
fn fn_0056e260_change_feeling() {
    feeling_rows("0056e260.vec", 0x0056_E260, |k, v, c, got| {
        let quiet = input(v, c, "quiet")[0] != 0;
        let players = players_of(input(v, c, "mgr"), c.index);
        let who = word(input(v, c, "who"), 0);
        k.change_feeling(float(input(v, c, "delta"), 0), who, |g| player_flag(&players, g), quiet, |w| got.push(w));
    });
}
