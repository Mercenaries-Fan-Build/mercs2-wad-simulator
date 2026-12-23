//! The behaviour schedulers, scores and the flee behaviours against the exe's own bytes: each test reads the vectors file
//! that `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the
//! same inputs to the port's item, and compares what the exe captured, and the calls it made, bit for bit.
//!
//! In the specs the virtual slots and callees are small functions that append `(tag, value)` pairs to a log; [`Fake`]
//! appends the same pairs, with the same tags, when the port makes the same call.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file and check it is for `function` and for the image above.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// Every case, each of which returned.
    pub fn all_returned(v: &Vectors) -> &[Case] {
        assert!(!v.cases.is_empty() && v.cases.iter().all(|c| c.end == End::Returned), "a case did not return");
        &v.cases
    }

    /// The little-endian word at `off` of a captured buffer.
    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    pub fn float(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }

    pub fn put(b: &mut [u8], off: usize, w: u32) {
        b[off..off + 4].copy_from_slice(&w.to_le_bytes());
    }

    /// The addresses the harness gives the pool buffers (`inout` and `heap` arguments, in declaration order): the first at
    /// `0x0E000100`, each next one `size + 0x100` on, rounded up to 16 (`run_case` in `fn_vectors.rs`).
    pub fn pool(sizes: &[usize]) -> Vec<u32> {
        let mut next = 0x0E00_0100u32;
        sizes
            .iter()
            .map(|s| {
                let at = next;
                next = (next + *s as u32 + 0x100 + 0xF) & !0xF;
                at
            })
            .collect()
    }

    /// The f32 an x87 register holding one of the scores (0, 1 or 3: all exact) is.
    pub fn st0(b: &[u8]) -> f32 {
        let mantissa = u64::from_le_bytes(b[..8].try_into().expect("an 80-bit value"));
        let top = u16::from_le_bytes([b[8], b[9]]);
        if mantissa == 0 && top == 0 {
            return 0.0;
        }
        assert!(top & 0x8000 == 0 && mantissa >> 63 == 1, "not a positive normal number");
        (mantissa as f64 * 2f64.powi(i32::from(top) - 16383 - 63)) as f32
    }

    /// Equal float words. An invalid operation gives `0xFFC00000` on the x86 exe and `0x7FC00000` from the same Rust on
    /// arm64, which is what the tests run on. On a row with a signalling NaN among the float inputs, the exe's x87 moves
    /// run in an emulator that keeps the signalling bit where a processor quiets it, so there the bit is set on both
    /// sides before comparing.
    pub fn same(exe: u32, port: u32, signalling_row: bool) -> bool {
        let quiet = |w: u32| if signalling_row && f32::from_bits(w).is_nan() { w | 0x0040_0000 } else { w };
        quiet(exe) == quiet(port) || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }

    pub fn signalling(w: u32) -> bool {
        f32::from_bits(w).is_nan() && w & 0x0040_0000 == 0
    }
}

use mercs2_ai::behaviours::{
    choose_again, cower_score, enter_node, fake_dead_score, first_able, flee_body, flee_enter, flee_score, flee_timers, keep_or_weighted,
    leave_group, leave_node, panic_score, path_enter, path_leave, path_score, run_in_dir_body, run_in_dir_enter, run_in_dir_leave,
    run, run_in_dir_score, start_all, tick_group, tick_leaf, Bystander, GivenUp, Tree, CHOSEN, RUNNING,
};
use mercs2_ai::mind::Command;
use mercs2_ai::reactor::{Actor, Behaviour, Behaviours, Path, Reactor};
use mercs2_core::random::Lcg;
use mercs2_formats::hash::pandemic_hash_m2;
use support::{all_returned, float, load, pool, put, same, signalling, st0, word};

/// What one node's poked functions answer.
#[derive(Clone, Copy, Default)]
struct Answers {
    score: f32,
    may: u32,
    update: u32,
    body: u32,
}

#[derive(Default)]
struct Fake {
    actor: Actor,
    clock: f32,
    rng: Option<Lcg>,
    log: Vec<(u32, u32)>,
    /// The emulator's address of each node, what the exe's functions log as `this`.
    addresses: Vec<u32>,
    answers: Vec<Answers>,
    /// The `+0x3C` of the node answers no (`0x77CB30`).
    never_finished: bool,
    position: Option<[f32; 3]>,
    bars: bool,
}

impl Fake {
    fn record(&mut self, tag: u32, node: usize) {
        let at = self.addresses[node];
        self.log.push((tag, at));
    }
}

impl Tree for Fake {
    fn actor(&mut self) -> &mut Actor {
        &mut self.actor
    }
    fn clock(&self) -> f32 {
        self.clock
    }
    fn rng(&mut self) -> &mut Lcg {
        self.rng.as_mut().expect("the case has a generator")
    }
    fn score(&mut self, node: usize) -> f32 {
        self.record(1, node);
        self.answers[node].score
    }
    fn choose(&mut self, node: usize, dt: f32) -> bool {
        self.record(2, node);
        self.log.push((3, dt.to_bits()));
        self.answers[node].may & 0xFF != 0
    }
    fn update(&mut self, node: usize, dt: f32) -> u32 {
        self.record(4, node);
        self.log.push((3, dt.to_bits()));
        self.answers[node].update
    }
    fn enter(&mut self, node: usize) {
        self.record(6, node);
    }
    fn leave(&mut self, node: usize) {
        self.record(7, node);
    }
    fn enter_hook(&mut self, node: usize) {
        self.record(0x0B, node);
    }
    fn leave_hook(&mut self, node: usize) {
        self.record(0x0C, node);
    }
    fn body(&mut self, node: usize, dt: f32) -> u32 {
        self.record(5, node);
        self.log.push((3, dt.to_bits()));
        self.answers[node].body
    }
    fn finished(&mut self, node: usize, _child: usize) -> Option<u32> {
        if self.never_finished {
            None
        } else {
            Some(choose_again(self, node))
        }
    }
    fn unlink(&mut self, child: usize) {
        self.record(8, child);
        self.record(9, child);
    }
    fn free(&mut self, child: usize) {
        self.record(0x0A, child);
    }
    fn position(&mut self, guid: u32) -> Option<[f32; 3]> {
        self.log.push((0x10, guid));
        self.position
    }
    fn bars_cower(&mut self, guid: u32) -> bool {
        self.log.push((0x0F, guid));
        self.bars
    }
    fn delete(&mut self, guid: u32) {
        self.log.push((0x0D, guid));
    }
    fn flee_within(&mut self, at: [f32; 3], radius: f32, force: bool) {
        self.log.extend(at.map(|c| (0x11, c.to_bits())));
        self.log.push((0x12, radius.to_bits()));
        self.log.push((0x13, u32::from(force)));
    }
    fn watch_panic(&mut self, guid: u32) {
        self.log.push((0x14, guid));
    }
    fn command(&mut self, guid: u32, command: Command) {
        let Command::Move(to) = command else { panic!("not a move order: {command:?}") };
        self.log.extend([(0x16, guid), (0x16, 1)]);
        self.log.extend(to.to_array().map(|c| (0x16, c.to_bits())));
        self.log.push((0x16, 0));
    }
    fn unported(&mut self, address: u32, _what: &str) {
        let guid = self.actor.guid;
        match address {
            0x0059_6BD0 => self.log.push((0x0E, guid)),
            0x0059_6C70 => self.log.push((0x15, guid)),
            other => panic!("unexpected unported address 0x{other:08X}"),
        }
    }
}

/// The pairs of a captured log.
fn pairs(log: &[u8]) -> Vec<(u32, u32)> {
    let n = word(log, 0) as usize;
    assert!(n <= (log.len() - 4) / 8, "the log overflowed: {n}");
    (0..n).map(|i| (word(log, 4 + 8 * i), word(log, 8 + 8 * i))).collect()
}

fn periods(node: &[u8], at: usize) -> [f32; 4] {
    [float(node, at), float(node, at + 4), float(node, at + 8), float(node, at + 12)]
}

/// The port's node of a captured 0xA0-byte one.
fn node_of(b: &[u8], parent: Option<usize>) -> Behaviour {
    Behaviour {
        parent,
        name: word(b, 0x24),
        since: float(b, 0x28),
        flags: word(b, 0x2C),
        periods: periods(b, 0x30),
        phase: float(b, 0x40),
        score_periods: periods(b, 0x44),
        score_time: float(b, 0x54),
        answer: b[0x58] != 0,
        ..Behaviour::default()
    }
}

/// The exe's node is the node before the call with the port's words where the port writes.
fn assert_node(port: &Behaviour, before: &[u8], exe: &[u8], what: &str) {
    let mut expected = before.to_vec();
    put(&mut expected, 0x2C, port.flags);
    for (off, value) in [(0x28, port.since), (0x40, port.phase), (0x54, port.score_time)] {
        let e = word(exe, off);
        put(&mut expected, off, if same(e, value.to_bits(), false) { e } else { value.to_bits() });
    }
    expected[0x58] = u8::from(port.answer);
    assert_eq!(expected, exe, "{what}");
}

/// A choice's vectors (`005937a0.yaml`): args self, dt, vt, p, c0..c3, a, (seed,) log; captures eax, p, c0..c3, (seed,) log.
fn check_choice(text: &str, function: &str, seeded: bool, choose: fn(&mut Fake, usize, f32) -> bool) {
    let v = load(text, function);
    let at = pool(&[0x40, 0xA0, 0xA0, 0xA0, 0xA0, 0xA0, 0x98]);
    let (mut yes, mut no, mut cached, mut taken) = (0, 0, 0, [0; 4]);
    for c in all_returned(&v) {
        let a = &c.inputs[8];
        let mut fake = Fake {
            addresses: at[1..6].to_vec(),
            answers: (3..8).map(|i| Answers { score: float(&c.inputs[i], 0x90), may: word(&c.inputs[i], 0x94), ..Answers::default() }).collect(),
            rng: seeded.then(|| Lcg::new(word(&c.inputs[9], 0))),
            ..Fake::default()
        };
        fake.actor.lod = word(a, 0x74);
        fake.actor.near_view = a[0x78];
        fake.actor.behaviours.all = (0..5).map(|i| node_of(&c.inputs[3 + i], (i > 0).then_some(0))).collect();
        let due = word(&c.inputs[3], 0x54);
        let answer = choose(&mut fake, 0, c.input_f32(1));
        assert_eq!(u32::from(answer), c.output_u32(0) & 0xFF, "case {}: the answer", c.index);
        for i in 0..5 {
            assert_node(&fake.actor.behaviours.all[i], &c.inputs[3 + i], &c.outputs[1 + i], &format!("case {}: node {i}", c.index));
        }
        if seeded {
            assert_eq!(fake.rng.expect("seeded").state, word(&c.outputs[6], 0), "case {}: the generator", c.index);
        }
        let log = pairs(&c.outputs[if seeded { 7 } else { 6 }]);
        assert_eq!(fake.log, log, "case {}: the calls", c.index);
        if fake.log.is_empty() && f32::from_bits(due) != fake.actor.behaviours.all[0].score_time {
            cached += 1;
        }
        if answer {
            yes += 1;
        } else {
            no += 1;
        }
        for (count, child) in taken.iter_mut().zip(&fake.actor.behaviours.all[1..]) {
            *count += u32::from(child.flags & CHOSEN != 0);
        }
    }
    assert!(yes > 0 && no > 0 && cached > 0 && taken.iter().all(|&t| t > 0), "{yes} {no} {cached} {taken:?}");
}

#[test]
fn fn_005937a0_start_all() {
    check_choice(include_str!("fn_vectors/005937a0.vec"), "0x005937a0", false, start_all);
}

#[test]
fn fn_005928b0_first_able() {
    check_choice(include_str!("fn_vectors/005928b0.vec"), "0x005928b0", false, first_able);
}

#[test]
fn fn_00593300_keep_or_weighted() {
    check_choice(include_str!("fn_vectors/00593300.vec"), "0x00593300", true, keep_or_weighted);
}

/// `00592b50.yaml`: args self, dt, vt, p, c0..c3, a, log. The exe's x87 pushes the time it passes on, so a signalling
/// `dt` arrives quietened.
#[test]
fn fn_00592b50_tick_group() {
    let v = load(include_str!("fn_vectors/00592b50.vec"), "0x00592b50");
    let at = pool(&[0x40, 0xA0, 0xA0, 0xA0, 0xA0, 0xA0, 0x98]);
    let (mut zero, mut nonzero, mut entered, mut left, mut discarded) = (0, 0, 0, 0, 0);
    for c in all_returned(&v) {
        let mut fake = Fake {
            addresses: at[1..6].to_vec(),
            answers: (3..8)
                .map(|i| Answers { may: word(&c.inputs[i], 0x94), update: word(&c.inputs[i], 0x98), body: word(&c.inputs[i], 0x9C), ..Answers::default() })
                .collect(),
            never_finished: word(&c.inputs[2], 0x3C) == 0x0077_CB30,
            ..Fake::default()
        };
        fake.actor.lod = word(&c.inputs[8], 0x74);
        fake.actor.behaviours.all = (0..5).map(|i| node_of(&c.inputs[3 + i], (i > 0).then_some(0))).collect();
        let answer = tick_group(&mut fake, 0, c.input_f32(1));
        assert_eq!(answer, c.output_u32(0), "case {}: the answer", c.index);
        for i in 0..5 {
            assert_node(&fake.actor.behaviours.all[i], &c.inputs[3 + i], &c.outputs[1 + i], &format!("case {}: node {i}", c.index));
        }
        assert_eq!(fake.log, pairs(&c.outputs[6]), "case {}: the calls", c.index);
        zero += u32::from(answer == 0);
        nonzero += u32::from(answer != 0);
        entered += fake.log.iter().filter(|p| p.0 == 6).count();
        left += fake.log.iter().filter(|p| p.0 == 7).count();
        discarded += fake.log.iter().filter(|p| p.0 == 0x0A).count();
    }
    assert!(zero > 0 && nonzero > 0 && entered > 0 && left > 0 && discarded > 0);
}

/// `00592600.yaml`: args self, dt, vt, p, a, log.
#[test]
fn fn_00592600_tick_leaf() {
    let v = load(include_str!("fn_vectors/00592600.vec"), "0x00592600");
    let at = pool(&[0x40, 0xA0, 0x98]);
    let (mut ran, mut waited) = (0, 0);
    for c in all_returned(&v) {
        let p = &c.inputs[3];
        let mut fake = Fake { addresses: vec![at[1]], answers: vec![Answers { body: word(p, 0x9C), ..Answers::default() }], ..Fake::default() };
        fake.actor.lod = word(&c.inputs[4], 0x74);
        fake.actor.behaviours.all = vec![node_of(p, None)];
        let answer = tick_leaf(&mut fake, 0, c.input_f32(1));
        assert_eq!(answer, c.output_u32(0), "case {}", c.index);
        let mut expected = p.clone();
        let exe = word(&c.outputs[1], 0x40);
        let port = fake.actor.behaviours.all[0].phase.to_bits();
        put(&mut expected, 0x40, if same(exe, port, false) { exe } else { port });
        assert_eq!(expected, c.outputs[1], "case {}: the node", c.index);
        // The x87 push of the time quietens a signalling NaN.
        let mut log = pairs(&c.outputs[2]);
        let mut own = fake.log.clone();
        if signalling(c.input_u32(1)) {
            for pair in log.iter_mut().chain(own.iter_mut()).filter(|p| p.0 == 3) {
                pair.1 |= 0x0040_0000;
            }
        }
        assert_eq!(own, log, "case {}: the calls", c.index);
        ran += u32::from(!fake.log.is_empty());
        waited += u32::from(fake.log.is_empty());
    }
    assert!(ran > 0 && waited > 0);
}

/// `00592210.yaml` / `00592ae0.yaml`: args self, vt, p, clock, log.
fn check_enter(text: &str, function: &str) {
    let v = load(text, function);
    let at = pool(&[0x40, 0xA0]);
    for c in all_returned(&v) {
        let p = &c.inputs[2];
        let mut fake = Fake { addresses: vec![at[1]], clock: float(&c.inputs[3], 0), ..Fake::default() };
        fake.actor.behaviours.all = vec![node_of(p, None)];
        enter_node(&mut fake, 0);
        assert_node(&fake.actor.behaviours.all[0], p, &c.outputs[0], &format!("case {}", c.index));
        assert_eq!(fake.log, pairs(&c.outputs[1]), "case {}: the calls", c.index);
    }
}

#[test]
fn fn_00592210_enter_node() {
    check_enter(include_str!("fn_vectors/00592210.vec"), "0x00592210");
}

#[test]
fn fn_00592ae0_enter_node_of_a_group() {
    check_enter(include_str!("fn_vectors/00592ae0.vec"), "0x00592ae0");
}

/// `00592350.yaml`: args self, vt, p, log.
#[test]
fn fn_00592350_leave_node() {
    let v = load(include_str!("fn_vectors/00592350.vec"), "0x00592350");
    let at = pool(&[0x40, 0xA0]);
    for c in all_returned(&v) {
        let p = &c.inputs[2];
        let mut fake = Fake { addresses: vec![at[1]], ..Fake::default() };
        fake.actor.behaviours.all = vec![node_of(p, None)];
        leave_node(&mut fake, 0);
        assert_node(&fake.actor.behaviours.all[0], p, &c.outputs[0], &format!("case {}", c.index));
        assert_eq!(fake.log, pairs(&c.outputs[1]), "case {}: the calls", c.index);
    }
}

/// `00592af0.yaml`: args self, vt, p, c0..c2, log.
#[test]
fn fn_00592af0_leave_group() {
    let v = load(include_str!("fn_vectors/00592af0.vec"), "0x00592af0");
    let at = pool(&[0x40, 0xA0, 0xA0, 0xA0, 0xA0]);
    let mut discarded = 0;
    for c in all_returned(&v) {
        let mut fake = Fake { addresses: at[1..].to_vec(), ..Fake::default() };
        fake.actor.behaviours.all = (0..4).map(|i| node_of(&c.inputs[2 + i], (i > 0).then_some(0))).collect();
        leave_group(&mut fake, 0);
        for i in 0..4 {
            assert_node(&fake.actor.behaviours.all[i], &c.inputs[2 + i], &c.outputs[i], &format!("case {}: node {i}", c.index));
        }
        assert_eq!(fake.log, pairs(&c.outputs[4]), "case {}: the calls", c.index);
        discarded += fake.log.iter().filter(|p| p.0 == 0x0A).count();
    }
    assert!(discarded > 0);
}

/// `00592fb0.yaml`: args self, child, out, vt, p, o, log.
#[test]
fn fn_00592fb0_choose_again() {
    let v = load(include_str!("fn_vectors/00592fb0.vec"), "0x00592fb0");
    let at = pool(&[0x40, 0xA0, 4]);
    let (mut yes, mut no) = (0, 0);
    for c in all_returned(&v) {
        let p = &c.inputs[4];
        let mut fake =
            Fake { addresses: vec![at[1]], answers: vec![Answers { may: word(p, 0x94), update: word(p, 0x98), ..Answers::default() }], ..Fake::default() };
        let answer = choose_again(&mut fake, 0);
        assert_eq!((c.output_u32(0) & 0xFF, answer), (1, word(&c.outputs[1], 0)), "case {}", c.index);
        assert_eq!(fake.log, pairs(&c.outputs[2]), "case {}: the calls", c.index);
        if word(p, 0x94) == 0 {
            no += 1;
        } else {
            yes += 1;
        }
    }
    assert!(yes > 0 && no > 0);
}

/// A score's vectors: the node is the first argument, ST0 the answer.
fn check_score(text: &str, function: &str, score: impl Fn(&[Vec<u8>]) -> f32) {
    let v = load(text, function);
    let (mut zero, mut above) = (0, 0);
    for c in all_returned(&v) {
        let exe = st0(&c.outputs[0]);
        assert_eq!(score(&c.inputs).to_bits(), exe.to_bits(), "case {}", c.index);
        zero += u32::from(exe == 0.0);
        above += u32::from(exe > 0.0);
    }
    assert!(zero > 0 && above > 0);
}

#[test]
fn fn_00597ed0_fake_dead_score() {
    check_score(include_str!("fn_vectors/00597ed0.vec"), "0x00597ed0", |i| fake_dead_score(float(&i[0], 0x70)));
}

#[test]
fn fn_00596f50_cower_score() {
    check_score(include_str!("fn_vectors/00596f50.vec"), "0x00596f50", |i| cower_score(float(&i[1], 0), float(&i[0], 0x70)));
}

#[test]
fn fn_005971e0_panic_score() {
    check_score(include_str!("fn_vectors/005971e0.vec"), "0x005971e0", |i| panic_score(float(&i[1], 0), float(&i[0], 0x84)));
}

#[test]
fn fn_005974c0_run_in_dir_score() {
    check_score(include_str!("fn_vectors/005974c0.vec"), "0x005974c0", |i| run_in_dir_score(word(&i[0], 0x70)));
}

#[test]
fn fn_00594a20_path_score() {
    check_score(include_str!("fn_vectors/00594a20.vec"), "0x00594a20", |i| {
        path_score(&Path { count: word(&i[0], 0x3B8) as i32, at_3c0: word(&i[0], 0x3C0), ..Path::default() })
    });
}

#[test]
fn fn_00597860_flee_score() {
    let v = load(include_str!("fn_vectors/00597860.vec"), "0x00597860");
    let (mut zero, mut drawn) = (0, 0);
    for c in all_returned(&v) {
        let mut rng = Lcg::new(word(&c.inputs[1], 0));
        let score = flee_score(word(&c.inputs[0], 0x2C), word(&c.inputs[0], 0x70), &mut rng);
        assert_eq!(score.to_bits(), st0(&c.outputs[0]).to_bits(), "case {}", c.index);
        assert_eq!(rng.state, word(&c.outputs[1], 0), "case {}: the generator", c.index);
        zero += u32::from(score == 0.0);
        drawn += u32::from(rng.state != word(&c.inputs[1], 0) && score > 0.0);
    }
    assert!(zero > 0 && drawn > 0);
}

#[test]
fn fn_005978d0_flee_enter() {
    let v = load(include_str!("fn_vectors/005978d0.vec"), "0x005978d0");
    for c in all_returned(&v) {
        let node = &c.inputs[0];
        let mut port = Behaviour { at_70: word(node, 0x70), at_74: word(node, 0x74), ..Behaviour::default() };
        let mut rng = Lcg::new(word(&c.inputs[1], 0));
        flee_enter(&mut port, &mut rng);
        let mut expected = node.clone();
        put(&mut expected, 0x70, port.at_70);
        put(&mut expected, 0x74, port.at_74);
        assert_eq!(expected, c.outputs[0], "case {}", c.index);
        assert_eq!(rng.state, word(&c.outputs[1], 0), "case {}: the generator", c.index);
    }
}

/// The words of a "Flee" node `0x597A50` uses.
fn flee_node(b: &[u8]) -> Behaviour {
    Behaviour { since: float(b, 0x28), at_74: word(b, 0x74), at_78: word(b, 0x78), at_7c: word(b, 0x7C), at_80: b[0x80], ..Behaviour::default() }
}

/// The exe's node is the node before with the port's `+0x78`, `+0x7C` and `+0x80`.
fn assert_flee_node(port: &Behaviour, before: &[u8], exe: &[u8], case: u32) {
    let mut expected = before.to_vec();
    for (off, w) in [(0x78, port.at_78), (0x7C, port.at_7c)] {
        let e = word(exe, off);
        put(&mut expected, off, if same(e, w, false) { e } else { w });
    }
    expected[0x80] = port.at_80;
    assert_eq!(expected, exe, "case {case}: the node");
}

/// `00597a50.yaml`: args self, dt, p, a, clock, log.
#[test]
fn fn_00597a50_flee_timers() {
    let v = load(include_str!("fn_vectors/00597a50.vec"), "0x00597a50");
    let (mut no, mut deleted, mut scattered) = (0, 0, 0);
    for c in all_returned(&v) {
        let (p, a) = (&c.inputs[2], &c.inputs[3]);
        let mut port = flee_node(p);
        let given = flee_timers(&mut port, a[0x78], word(a, 0x74), float(&c.inputs[4], 0), c.input_f32(1));
        assert_flee_node(&port, p, &c.outputs[0], c.index);
        let guid = word(a, 0x70);
        let calls = match given {
            GivenUp::No => vec![],
            GivenUp::Delete => vec![(0x0D, guid)],
            GivenUp::Scatter => vec![(0x0E, guid)],
        };
        assert_eq!(calls, pairs(&c.outputs[1]), "case {}: the calls", c.index);
        match given {
            GivenUp::No => no += 1,
            GivenUp::Delete => deleted += 1,
            GivenUp::Scatter => scattered += 1,
        }
    }
    assert!(no > 0 && deleted > 0 && scattered > 0);
}

/// `00597930.yaml`: args self, dt, p, a, keys, values, cower, clock, bars, at, log.
#[test]
fn fn_00597930_flee_body() {
    let v = load(include_str!("fn_vectors/00597930.vec"), "0x00597930");
    let (mut going, mut done, mut barred) = (0, 0, 0);
    for c in all_returned(&v) {
        let (p, a, cower, at) = (&c.inputs[2], &c.inputs[3], &c.inputs[6], &c.inputs[9]);
        let mut fake = Fake {
            clock: float(&c.inputs[7], 0),
            bars: c.inputs[8][0] != 0,
            position: (at[12] != 0).then(|| [float(at, 0), float(at, 4), float(at, 8)]),
            ..Fake::default()
        };
        fake.actor.guid = word(a, 0x70);
        fake.actor.lod = word(a, 0x74);
        fake.actor.near_view = a[0x78];
        let other = Behaviour { at_70: word(cower, 0x70), ..Behaviour::default() };
        fake.actor.behaviours =
            Behaviours { keys: vec![word(&c.inputs[4], 0)], values: vec![Some(1)], missing: None, all: vec![flee_node(p), other] };
        let answer = flee_body(&mut fake, 0, c.input_f32(1));
        assert_eq!(answer, c.output_u32(0), "case {}", c.index);
        assert_flee_node(&fake.actor.behaviours.all[0], p, &c.outputs[1], c.index);
        let mut expected = cower.clone();
        put(&mut expected, 0x70, fake.actor.behaviours.all[1].at_70);
        assert_eq!(expected, c.outputs[2], "case {}: Cower", c.index);
        barred += u32::from(expected != *cower);
        assert_eq!(fake.log, pairs(&c.outputs[3]), "case {}: the calls", c.index);
        going += u32::from(answer == 0);
        done += u32::from(answer == 1);
    }
    assert!(going > 0 && done > 0 && barred > 0);
}

/// `005974f0.yaml`: args self, p, a, keys, values, follower, at, log. The exe asks for the position twice.
#[test]
fn fn_005974f0_run_in_dir_enter() {
    let v = load(include_str!("fn_vectors/005974f0.vec"), "0x005974f0");
    let (mut found, mut not) = (0, 0);
    for c in all_returned(&v) {
        let (p, a, follower, at) = (&c.inputs[1], &c.inputs[2], &c.inputs[5], &c.inputs[6]);
        let position = (at[12] != 0).then(|| [float(at, 0), float(at, 4), float(at, 8)]);
        let snan = [0, 4, 8].iter().any(|&o| signalling(word(at, o))) || [0x74, 0x78, 0x7C].iter().any(|&o| signalling(word(p, o)));
        let mut fake = Fake { position, ..Fake::default() };
        fake.actor.guid = word(a, 0x70);
        let node = Behaviour { at_74: word(p, 0x74), at_78: word(p, 0x78), at_7c: word(p, 0x7C), ..Behaviour::default() };
        fake.actor.behaviours =
            Behaviours { keys: vec![word(&c.inputs[3], 0)], values: vec![Some(1)], missing: None, all: vec![node, Behaviour::default()] };
        assert_eq!(word(&c.inputs[3], 0), pandemic_hash_m2("PathFollower"));
        fake.actor.path = Path { count: word(follower, 0x3B8) as i32, cursor: word(follower, 0x3BC), at_3c0: word(follower, 0x3C0), ..Path::default() };
        run_in_dir_enter(&mut fake, 0);

        let exe = &c.outputs[0];
        let path = &fake.actor.path;
        for i in 0..2 {
            for k in 0..3 {
                let (e, own) = (word(exe, 0x78 + 12 * i + 4 * k), path.points[i][k].to_bits());
                assert!(same(e, own, snan), "case {}: point {i} axis {k}: exe {e:08X} port {own:08X}", c.index);
            }
        }
        // Everything but the 64 points and flags, which are the copy of the exe's stack record.
        let mut expected = follower.clone();
        expected[0x78..0x3B8].copy_from_slice(&exe[0x78..0x3B8]);
        put(&mut expected, 0x3B8, path.count as u32);
        put(&mut expected, 0x3BC, path.cursor);
        put(&mut expected, 0x3C0, path.at_3c0);
        assert_eq!(&expected, exe, "case {}: the follower", c.index);
        assert_eq!(&exe[0x378..0x37A], &path.flags[..2], "case {}: the flags", c.index);
        assert_eq!(&c.outputs[1], p, "case {}: the node is not written", c.index);
        let guid = word(a, 0x70);
        assert_eq!(pairs(&c.outputs[2]), [(0x10, guid); 2], "case {}: the exe's calls", c.index);
        assert_eq!(fake.log, [(0x10, guid)], "case {}: the port's call", c.index);
        found += u32::from(position.is_some());
        not += u32::from(position.is_none());
    }
    assert!(found > 0 && not > 0);
}

/// `00597680.yaml`: args self, dt, p, a, clock, log.
#[test]
fn fn_00597680_run_in_dir_body() {
    let v = load(include_str!("fn_vectors/00597680.vec"), "0x00597680");
    let (mut going, mut done) = (0, 0);
    for c in all_returned(&v) {
        let mut fake = Fake { clock: float(&c.inputs[4], 0), ..Fake::default() };
        fake.actor.guid = word(&c.inputs[3], 0x70);
        fake.actor.behaviours.all = vec![Behaviour { since: float(&c.inputs[2], 0x28), ..Behaviour::default() }];
        let answer = run_in_dir_body(&mut fake, 0);
        assert_eq!(answer, c.output_u32(0), "case {}", c.index);
        assert_eq!(fake.log, pairs(&c.outputs[1]), "case {}: the calls", c.index);
        going += u32::from(answer == 0);
        done += u32::from(answer == 1);
    }
    assert!(going > 0 && done > 0);
}

#[test]
fn fn_00597670_run_in_dir_leave() {
    let v = load(include_str!("fn_vectors/00597670.vec"), "0x00597670");
    for c in all_returned(&v) {
        let mut port = Behaviour { at_70: word(&c.inputs[0], 0x70), ..Behaviour::default() };
        run_in_dir_leave(&mut port);
        let mut expected = c.inputs[0].clone();
        put(&mut expected, 0x70, port.at_70);
        assert_eq!(expected, c.outputs[0], "case {}", c.index);
    }
}

#[test]
fn fn_00594a60_path_enter() {
    let v = load(include_str!("fn_vectors/00594a60.vec"), "0x00594a60");
    for c in all_returned(&v) {
        let node = &c.inputs[0];
        let mut path = Path { push: [float(node, 0x4D0), float(node, 0x4D4), float(node, 0x4D8)], share: float(node, 0x4DC), ..Path::default() };
        path_enter(&mut path);
        let mut expected = node.clone();
        for (i, f) in [path.push[0], path.push[1], path.push[2], path.share].into_iter().enumerate() {
            put(&mut expected, 0x4D0 + 4 * i, f.to_bits());
        }
        assert_eq!(expected, c.outputs[0], "case {}", c.index);
    }
}

/// Port only, no vectors: the functions above wired as the exe wires them ([`run`] over a person [`Actor::new`] builds).
/// A person told to flee from a vehicle enters "Flee" and "RunInDir", which lays a path 10 m long; "PathFollower" starts
/// on the next frame; after 2 s the run ends, and with it the flight.
#[test]
fn a_person_told_to_flee_runs_and_stops() {
    struct Street;
    impl Bystander for Street {
        fn position(&self, guid: u32) -> Option<[f32; 3]> {
            (guid == 7).then_some([1.0, 0.0, 2.0])
        }
        fn health(&self, _guid: u32) -> Option<f32> {
            Some(100.0)
        }
        fn bars_cower(&self, _guid: u32) -> bool {
            false
        }
        fn delete(&mut self, guid: u32) {
            panic!("0x{guid:08X} was deleted")
        }
        fn command(&mut self, _guid: u32, _command: Command) {}
    }
    let mut rng = Lcg::game();
    let mut reactor = Reactor::default();
    reactor.actors.push(Actor::new(7, 0.0, &mut rng));
    let mut street = Street;
    let step = 0.05;
    run(&mut reactor, 0, 0.0, &mut rng, &mut street);

    let names = ["HighLevel", "Flee", "RunInDir", "PathFollower", "Cower", "RunInPanic"];
    let nodes = names.map(|n| reactor.actors[0].behaviours.of(pandemic_hash_m2(n)).expect("a person has the node"));
    let running = |r: &Reactor, i: usize| r.actors[0].behaviours.all[nodes[i]].flags & RUNNING != 0;
    let flee = nodes[1];
    let street_positions = |g: u32| (g == 7).then_some([1.0, 0.0, 2.0]);
    // The vehicle comes along +z from below him.
    reactor.actors[0].flee_from(flee, [0.0, 0.0, 12.0], [1.0, 0.0, -3.0], reactor.clock, &street_positions);

    let mut frames = Vec::new();
    for _ in 0..100 {
        reactor.clock += step;
        run(&mut reactor, 0, step, &mut rng, &mut street);
        frames.push([1, 2, 3, 4, 5].map(|i| running(&reactor, i)));
    }
    let started = frames.iter().position(|f| f[1]).expect("RunInDir was entered");
    assert!(frames[started][0] && !frames[started][2], "with Flee, before PathFollower: {:?}", frames[started]);
    assert!(frames[started + 1][2], "PathFollower starts on the next frame");
    assert!(frames.iter().all(|f| !f[3] && !f[4]), "Cower and RunInPanic are barred");

    let path = &reactor.actors[0].path;
    assert_eq!((path.count, path.points[0]), (2, [1.0, 0.0, 2.0]));
    let step_taken: Vec<f32> = (0..3).map(|k| path.points[1][k] - path.points[0][k]).collect();
    assert!((step_taken.iter().map(|c| c * c).sum::<f32>() - 100.0).abs() < 0.001 && step_taken[1] == 0.0, "{step_taken:?}");

    let over = frames.iter().enumerate().position(|(i, f)| i > started && !f[1]).expect("the run ends");
    let seconds = (over - started) as f32 * step;
    assert!((2.0..2.5).contains(&seconds), "ran {seconds} s");
    assert!(!frames[over][0], "the flight ends with it: Flee left");
    assert!(reactor.logged.contains(&0x0059_4AF0), "PathFollower's body is what would move him");
}

/// `00594a90.yaml`: args self, p, a, log.
#[test]
fn fn_00594a90_path_leave() {
    let v = load(include_str!("fn_vectors/00594a90.vec"), "0x00594a90");
    for c in all_returned(&v) {
        let mut fake = Fake::default();
        fake.actor.guid = word(&c.inputs[2], 0x70);
        path_leave(&mut fake);
        assert_eq!(fake.log, pairs(&c.outputs[0]), "case {}", c.index);
    }
}
