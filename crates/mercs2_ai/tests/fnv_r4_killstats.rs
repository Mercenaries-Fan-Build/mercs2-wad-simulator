//! Who is blamed for a hit (`mercs2_ai::stimulus`, `0x589A50` and what it calls) against the exe's own bytes: each test reads
//! the vectors file that `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`),
//! feeds the same inputs to the port's item, and compares what the exe captured bit for bit.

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

    /// Every case of the file, all of which must have returned, and at least `least` of them.
    pub fn all_returned(v: &Vectors, least: usize) -> &[Case] {
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "a case did not return");
        assert!(v.cases.len() >= least, "{} cases, {least} expected", v.cases.len());
        &v.cases
    }

    /// The little-endian word at `off` of a captured buffer.
    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    pub fn float(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }

    pub fn floats<const N: usize>(b: &[u8], off: usize) -> [f32; N] {
        std::array::from_fn(|i| float(b, off + 4 * i))
    }

    /// The ten bytes `st0` is captured as, for a value the x87 holds at 53 bits.
    pub fn extended(x: f64) -> [u8; 10] {
        let bits = x.to_bits();
        let sign = (bits >> 63) as u16;
        let exp = ((bits >> 52) & 0x7FF) as i32;
        let frac = bits & 0x000F_FFFF_FFFF_FFFF;
        let (e, m) = match exp {
            0x7FF => (0x7FFF, 0x8000_0000_0000_0000 | (frac << 11)),
            0 if frac == 0 => (0, 0),
            0 => {
                let up = frac.leading_zeros();
                (16383 - 1022 - (up as i32 - 11), frac << up)
            }
            _ => (exp - 1023 + 16383, 0x8000_0000_0000_0000 | (frac << 11)),
        };
        let mut out = [0u8; 10];
        out[..8].copy_from_slice(&m.to_le_bytes());
        out[8..].copy_from_slice(&(e as u16 | (sign << 15)).to_le_bytes());
        out
    }

    /// Whether a float input word is a signalling NaN.
    pub fn signalling(w: u32) -> bool {
        w & 0x7F80_0000 == 0x7F80_0000 && w & 0x007F_FFFF != 0 && w & 0x0040_0000 == 0
    }

    /// Whether the exe's `st0` and the port's value agree. Bit for bit, with two exceptions. The NaN an invalid operation
    /// gives is the negative quiet NaN on any x86 processor and the positive one on the arm64 machine the tests run on, for
    /// the same Rust: the exe's negative and the port's positive compare equal (main, 2026-12-22). And where a float input
    /// is a signalling NaN (`snan`), the emulator keeps its bits where a processor quiets them, so the quiet bit of a NaN is
    /// set on both sides (main, 2026-12-21).
    pub fn same_st0(exe: &[u8], port: f64, snan: bool) -> bool {
        const X86_INVALID: [u8; 10] = [0, 0, 0, 0, 0, 0, 0, 0xC0, 0xFF, 0xFF];
        const ARM_INVALID: [u8; 10] = [0, 0, 0, 0, 0, 0, 0, 0xC0, 0xFF, 0x7F];
        let quiet = |mut b: [u8; 10]| {
            let nan = u16::from_le_bytes([b[8], b[9]]) & 0x7FFF == 0x7FFF && b[..8] != [0, 0, 0, 0, 0, 0, 0, 0x80];
            if snan && nan {
                b[7] |= 0x40;
            }
            b
        };
        let Ok(exe) = <[u8; 10]>::try_from(exe) else { return false };
        let (exe, port) = (quiet(exe), quiet(extended(port)));
        exe == port || (exe == X86_INVALID && port == ARM_INVALID)
    }
}

use std::cell::{Cell, RefCell};

use mercs2_ai::search::ObjectBox;
use mercs2_ai::stimulus::{pick_suspect, BlameMemo, BlameWorld, Hit, HitWorld, IdPool, Judging, Places, Record, Scorer, Store, Transform};
use mercs2_core::glam::{Quat, Vec3};
use support::{all_returned, float, floats, load, same_st0, signalling, word};

/// A world of the answers one case gives; what a case does not give is absent.
#[derive(Default)]
struct World {
    projectiles: Vec<u32>,
    stimulus_rows: Vec<(u32, [f32; 2])>,
    boxes: Vec<(u32, ObjectBox)>,
    damage_key: Option<(u32, u32)>,
    labels: Option<(u32, Vec<u32>)>,
    rows: Vec<(u32, [f32; 8])>,
    transforms: Vec<(u32, Transform)>,
    relations: [f32; 4],
    velocity: Option<[f32; 3]>,
    asked_rows: Cell<u32>,
    asked_relations: RefCell<Vec<(u32, u32)>>,
    asked_velocity: RefCell<Vec<u32>>,
    asked_boxes: RefCell<Vec<u32>>,
}

impl Places for World {
    fn transform(&self, guid: u32) -> Option<Transform> {
        self.transforms.iter().find(|(g, _)| *g == guid).map(|(_, t)| *t)
    }

    fn stimulus_row(&self, guid: u32) -> Option<[f32; 2]> {
        self.stimulus_rows.iter().find(|(g, _)| *g == guid).map(|(_, r)| *r)
    }
}

impl HitWorld for World {
    fn object_box(&self, guid: u32) -> Option<ObjectBox> {
        self.asked_boxes.borrow_mut().push(guid);
        self.boxes.iter().find(|(g, _)| *g == guid).map(|(_, b)| *b)
    }
}

impl BlameWorld for World {
    fn has_projectile_physics(&self, guid: u32) -> bool {
        self.projectiles.contains(&guid)
    }

    fn damage_key(&self, guid: u32) -> Option<u32> {
        self.damage_key.filter(|(g, _)| *g == guid).map(|(_, k)| k)
    }

    fn has_label(&self, guid: u32, label: u32) -> bool {
        self.labels.as_ref().is_some_and(|(g, all)| *g == guid && all.contains(&label))
    }

    fn suspects(&self) -> Vec<(u32, [f32; 8])> {
        self.asked_rows.set(self.asked_rows.get() + 1);
        self.rows.clone()
    }

    fn relation(&self, of: u32, toward: u32) -> f32 {
        self.asked_relations.borrow_mut().push((of, toward));
        self.relations[(toward & 3) as usize]
    }

    fn velocity(&self, guid: u32) -> Option<[f32; 3]> {
        self.asked_velocity.borrow_mut().push(guid);
        self.velocity
    }
}

/// The three slot windows the cache specs give (keys, then `{value, stamp}` pairs): `(first slot, keys input, pairs input)`.
fn memo_from(windows: &[(usize, &[u8], &[u8])]) -> BlameMemo {
    let mut m = BlameMemo::default();
    for (first, keys, pairs) in windows {
        for i in 0..keys.len() / 4 {
            m.keys[first + i] = word(keys, 4 * i);
            m.values[first + i] = word(pairs, 8 * i);
            m.stamps[first + i] = word(pairs, 8 * i + 4);
        }
    }
    m
}

fn window_keys(m: &BlameMemo, first: usize, bytes: usize) -> Vec<u8> {
    (first..first + bytes / 4).flat_map(|s| m.keys[s].to_le_bytes()).collect()
}

fn window_pairs(m: &BlameMemo, first: usize, bytes: usize) -> Vec<u8> {
    (first..first + bytes / 8).flat_map(|s| [m.values[s], m.stamps[s]]).flat_map(u32::to_le_bytes).collect()
}

#[test]
fn fn_0058c9e0_memo_get() {
    let v = load(include_str!("fn_vectors/0058c9e0.vec"), "0x0058c9e0");
    for c in all_returned(&v, 15) {
        let i = &c.inputs;
        let mut m = memo_from(&[(0, &i[2], &i[5]), (0x10, &i[3], &i[6]), (0xFC, &i[4], &i[7])]);
        let got = m.get(c.input_u32(0), word(&i[8], 0));
        assert_eq!(c.outputs[0][0] != 0, got.is_some(), "case {}: al", c.index);
        assert_eq!(c.outputs[1], got.map_or(i[1].clone(), |x| x.to_le_bytes().to_vec()), "case {}: out", c.index);
        for (o, first) in [(2, 0), (3, 0x10), (4, 0xFC)] {
            assert_eq!(c.outputs[o], window_keys(&m, first, c.outputs[o].len()), "case {}: keys {first}", c.index);
        }
        for (o, first) in [(5, 0), (6, 0x10), (7, 0xFC)] {
            assert_eq!(c.outputs[o], window_pairs(&m, first, c.outputs[o].len()), "case {}: pairs {first}", c.index);
        }
        assert_eq!(word(&c.outputs[8], 0), word(&i[8], 0), "case {}: clock", c.index);
    }
}

#[test]
fn fn_0058ca40_memo_put() {
    let v = load(include_str!("fn_vectors/0058ca40.vec"), "0x0058ca40");
    for c in all_returned(&v, 80) {
        let i = &c.inputs;
        let windows = [(0x10, &i[2][..], &i[3][..]), (0xFC, &i[4][..], &i[6][..]), (0, &i[5][..], &i[7][..])];
        let mut m = memo_from(&windows);
        m.count = word(&i[8], 4);
        let mut clock = word(&i[8], 0);
        let key = c.input_u32(0);
        m.put(key, word(&i[1], 0), &mut clock);
        // the whole of both tables
        assert_eq!(c.outputs[0], window_keys(&m, 0, 4 * BlameMemo::SLOTS), "case {}: keys", c.index);
        assert_eq!(c.outputs[1], window_pairs(&m, 0, 8 * BlameMemo::SLOTS), "case {}: pairs", c.index);
        assert_eq!((word(&c.outputs[2], 0), word(&c.outputs[2], 4)), (clock, m.count), "case {}: clock, count", c.index);
    }
}

fn suspect_at(b: &[u8]) -> Transform {
    Transform { pos: floats(b, 0), stamp: word(b, 0x0C), rot: floats(b, 0x10) }
}

fn hit_at(h: &[u8]) -> Hit {
    Hit {
        at: floats(h, 0),
        way: floats(h, 0x0C),
        target: word(h, 0x18),
        instigator: word(h, 0x1C),
        source: word(h, 0x20),
        parent: word(h, 0x24),
        amount: float(h, 0x28),
        kind: word(h, 0x2C),
    }
}

/// Whether any of the float words is a signalling NaN.
fn any_signalling(buffers: &[&[u8]]) -> bool {
    buffers.iter().any(|b| (0..b.len() / 4).any(|i| signalling(word(b, 4 * i))))
}

#[test]
fn fn_005899c0_score_near() {
    let v = load(include_str!("fn_vectors/005899c0.vec"), "0x005899c0");
    for c in all_returned(&v, 280) {
        let [this, s, source, h, back] = [0, 1, 2, 3, 4].map(|i| &c.inputs[i][..]);
        let scorer = Scorer::Near { full: float(this, 4), none: float(this, 8) };
        let mut hit = hit_at(h);
        hit.source = word(source, 0);
        let got = scorer.score(&World::default(), &suspect_at(s), &hit, floats(back, 0));
        let snan = any_signalling(&[&this[4..], &s[..12], &h[..12]]);
        assert!(same_st0(&c.outputs[0], got, snan), "case {}: exe {:02x?}, port {got}", c.index, c.outputs[0]);
    }
}

#[test]
fn fn_00589620_score_up_the_line() {
    let v = load(include_str!("fn_vectors/00589620.vec"), "0x00589620");
    for c in all_returned(&v, 500) {
        let [this, s, source, h, back] = [0, 1, 2, 3, 4].map(|i| &c.inputs[i][..]);
        let scorer = Scorer::UpTheLine { falloff: float(this, 4), cone: float(this, 8) };
        let mut hit = hit_at(h);
        hit.source = word(source, 0);
        let got = scorer.score(&World::default(), &suspect_at(s), &hit, floats(back, 0));
        let snan = any_signalling(&[&this[4..], &s[..12], &s[16..32], &h[..12], back]);
        assert!(same_st0(&c.outputs[0], got, snan), "case {}: exe {:02x?}, port {got}", c.index, c.outputs[0]);
    }
}

#[test]
fn fn_00589820_score_behind() {
    let v = load(include_str!("fn_vectors/00589820.vec"), "0x00589820");
    let mut moved = 0;
    for c in all_returned(&v, 430) {
        let i = &c.inputs;
        let (s, h, back, g, obj, vel) = (&i[1][..], &i[3][..], &i[4][..], &i[5][..], &i[6][..], &i[8][..]);
        let mut hit = hit_at(h);
        hit.source = c.input_u32(2);
        let has_object = word(g, 0) != 0 && (word(obj, 0x50) as i32) > 0;
        let world = World { velocity: has_object.then(|| floats(vel, 0)), ..World::default() };
        let got = Scorer::Behind.score(&world, &suspect_at(s), &hit, floats(back, 0));
        let snan = any_signalling(&[&s[..12], &h[..12], back, vel]);
        assert!(same_st0(&c.outputs[0], got, snan), "case {}: exe {:02x?}, port {got}", c.index, c.outputs[0]);
        let asked = world.asked_velocity.borrow();
        assert_eq!(word(&c.outputs[1], 0), asked.first().copied().unwrap_or(0), "case {}: the guid asked for", c.index);
        moved += asked.len();
    }
    assert!(moved > 20, "{moved} cases reach the velocity");
}

#[test]
fn fn_0058a140_pick_suspect() {
    let v = load(include_str!("fn_vectors/0058a140.vec"), "0x0058a140");
    let mut picked = 0;
    for c in all_returned(&v, 220) {
        let i = &c.inputs;
        let (h, sc, w, count, keys, rows, tr, rel) = (&i[0], &i[1], &i[2], word(&i[3], 0), &i[6], &i[8], &i[9], &i[10]);
        assert!(count <= 4, "case {}: count {count}", c.index);
        let scorer = match word(sc, 0) {
            0x00BB_3E78 => Scorer::Near { full: float(sc, 4), none: float(sc, 8) },
            0x00BB_3E68 => Scorer::UpTheLine { falloff: float(sc, 4), cone: float(sc, 8) },
            other => panic!("case {}: vtable {other:#x}", c.index),
        };
        let mut world = World { relations: floats(rel, 0), ..World::default() };
        for k in 0..count as usize {
            let guid = word(keys, 4 * k);
            if guid == u32::MAX {
                continue;
            }
            world.rows.push((guid, floats(rows, 32 * k)));
            let at = 0x24 * (guid & 3) as usize;
            if tr[at] != 0 {
                world.transforms.push((guid, suspect_at_record(&tr[at + 4..at + 36])));
            }
        }
        let who = pick_suspect(&world, &hit_at(h), &scorer, &floats(w, 0));
        assert_eq!(c.output_u32(0), who, "case {}: eax", c.index);
        let log = &c.outputs[1];
        let asked = world.asked_relations.borrow();
        assert_eq!(word(log, 0) as usize, asked.len(), "case {}: relations asked", c.index);
        for (n, (of, toward)) in asked.iter().enumerate() {
            assert_eq!((word(log, 4 + 8 * n), word(log, 8 + 8 * n)), (*of, *toward), "case {}: relation {n}", c.index);
        }
        picked += usize::from(who != 0);
    }
    assert!(picked > 60, "{picked} cases pick someone");
}

/// The 32 bytes `0x665AF0` leaves: position, counter, rotation.
fn suspect_at_record(b: &[u8]) -> Transform {
    Transform { pos: floats(b, 0), stamp: word(b, 0x0C), rot: floats(b, 0x10) }
}

#[test]
fn fn_00589a50_blame() {
    let v = load(include_str!("fn_vectors/00589a50.vec"), "0x00589a50");
    let mut picks = 0;
    for c in all_returned(&v, 44) {
        let i = &c.inputs;
        let (h, g, row, clock) = (&i[0], &i[1], &i[2], &i[7]);
        let n = word(g, 16) as usize;
        assert!(n <= 4, "case {}: {n} labels", c.index);
        let who = word(g, 20);
        let world = World {
            projectiles: vec![word(g, 0)],
            damage_key: (word(g, 8) != 0).then(|| (word(g, 4), word(row, 0))),
            labels: Some((word(g, 12), (0..n).map(|k| word(g, 32 + 4 * k)).collect())),
            rows: if who == 0 { Vec::new() } else { vec![(who, [1.0; 8])] },
            ..World::default()
        };
        let mut store = Store::default();
        store.blamed = memo_from(&[(0, &i[3], &i[5]), (0x10, &i[4], &i[6])]);
        store.frames = word(clock, 0);
        store.blamed.count = word(clock, 4);
        let hit = hit_at(h);
        let got = store.blame(&world, &hit);
        assert_eq!(c.output_u32(0), got, "case {}: eax", c.index);

        let calls = v.calls(c.index as usize, 1).expect("the calls decode");
        let exe_picks: Vec<_> = calls.iter().filter(|k| k.stub == "pick").collect();
        assert_eq!(exe_picks.len(), world.asked_rows.get() as usize, "case {}: calls of 0x58A140", c.index);
        if let [pick] = exe_picks[..] {
            picks += 1;
            assert_eq!(pick.args[0].bytes, *h, "case {}: the hit", c.index);
            let object = &pick.args[1].bytes;
            let judging = Judging::of(&world, &hit).expect("a judging, since the port picked");
            let (vtable, two) = match judging.scorer {
                Scorer::UpTheLine { falloff, cone } => (0x00BB_3E68, Some((falloff, cone))),
                Scorer::Behind => (0x00BB_3E70, None),
                Scorer::Near { full, none } => (0x00BB_3E78, Some((full, none))),
            };
            assert_eq!(word(object, 0), vtable, "case {}: the scorer", c.index);
            if let Some((a, b)) = two {
                assert_eq!((word(object, 4), word(object, 8)), (a.to_bits(), b.to_bits()), "case {}: the scorer's floats", c.index);
            }
            let weights: Vec<u8> = judging.weights.iter().flat_map(|w| w.to_bits().to_le_bytes()).collect();
            assert_eq!(pick.args[2].bytes, weights, "case {}: the weights", c.index);
        }

        let m = &store.blamed;
        for (o, first) in [(2, 0), (3, 0x10)] {
            assert_eq!(c.outputs[o], window_keys(m, first, 16), "case {}: keys {first}", c.index);
        }
        for (o, first) in [(4, 0), (5, 0x10)] {
            assert_eq!(c.outputs[o], window_pairs(m, first, 32), "case {}: pairs {first}", c.index);
        }
        assert_eq!((word(&c.outputs[6], 0), word(&c.outputs[6], 4)), (store.frames, m.count), "case {}: clock, count", c.index);
    }
    assert!(picks > 30, "{picks} cases pick");
}

#[test]
fn fn_005441a0_own_call() {
    let v = load(include_str!("fn_vectors/005441a0.vec"), "0x005441a0");
    let mut yes = 0;
    for c in all_returned(&v, 90) {
        assert_eq!(c.output_u32(0), u32::from(Record::is_own_call(c.input_u32(0))), "case {}", c.index);
        yes += c.output_u32(0);
    }
    assert!(yes >= 3, "{yes} cases answer 1");
}

/// A store whose system has its id pool, holding the record of `id` (a person's own: its id is its guid) with these flags.
fn store_with_own_record(id: u32, present: bool, flags: u32, flags2: u32) -> Store {
    let mut store = Store::default();
    store.system.pool = Some(IdPool::new());
    if present {
        let at = store.alloc(false).expect("a record");
        store.insert(at, 0, 0, i32::try_from(id).expect("a small id"), 0.0);
        let r = store.record_mut(at).expect("the record");
        (r.flags, r.flags2) = (flags, flags2);
    }
    store
}

/// The 0x30 bytes of a hit.
fn hit_bytes(h: &Hit) -> Vec<u8> {
    let f = |v: [f32; 3]| v.map(f32::to_bits);
    let [ax, ay, az] = f(h.at);
    let [wx, wy, wz] = f(h.way);
    [ax, ay, az, wx, wy, wz, h.target, h.instigator, h.source, h.parent, h.amount.to_bits(), h.kind].iter().flat_map(|w| w.to_le_bytes()).collect()
}

#[test]
fn fn_0058a610_hear_hits() {
    let v = load(include_str!("fn_vectors/0058a610.vec"), "0x0058a610");
    let mut heard = 0;
    for c in all_returned(&v, 50) {
        let i = &c.inputs;
        let (n, msgs, client, waiting, keys, vals) = (&i[1], &i[2], &i[4], &i[5], &i[6], &i[7]);
        let count = word(n, 0) as usize;
        assert!(count <= 2, "case {}: {count} messages", c.index);
        let slots: Vec<[u8; 64]> = (0..count).map(|k| std::array::from_fn(|b| msgs[64 * k + b])).collect();
        let has_record = word(keys, 0) == 0x6EF3_7200 && word(vals, 0) != 0;
        let mut store = store_with_own_record(0x200, has_record, 2, 0);
        let waiting = if client[0] != 0 { 0 } else { word(waiting, 0) as i32 };
        let mut hits = Vec::new();
        // the exe tests the low byte of the argument
        store.hear_hits(waiting, c.input_u32(0) & 0xFF != 0, &slots, &mut |_, hit| hits.push(hit_bytes(hit)));
        let exe: Vec<Vec<u8>> = v.calls(c.index as usize, 0).expect("the calls decode").into_iter().map(|k| k.args[0].bytes.clone()).collect();
        assert_eq!(exe, hits, "case {}: the hits", c.index);
        assert_eq!(word(&c.outputs[1], 0) as usize, count, "case {}: the queue is drained", c.index);
        heard += hits.len();
    }
    assert!(heard > 20, "{heard} hits made");
}

/// The record from its 0x98 bytes, the node left out.
fn record_of(b: &[u8]) -> Record {
    let v3 = |o| floats::<3>(b, o);
    Record {
        flags: word(b, 0x00),
        flags2: word(b, 0x04),
        at: v3(0x08),
        stamp: word(b, 0x14),
        rot: floats(b, 0x18),
        sound: v3(0x28),
        amount: float(b, 0x34),
        blamed: word(b, 0x38),
        word_3c: float(b, 0x3C),
        id: word(b, 0x40) as i32,
        owner: word(b, 0x44),
        source: word(b, 0x48),
        bits: word(b, 0x4C),
        kind: word(b, 0x50),
        list: word(b, 0x54) as i32,
        seen: float(b, 0x58),
        heard: float(b, 0x5C),
        age: float(b, 0x60),
        life: float(b, 0x64),
        centre: v3(0x68),
        centred: b[0x74],
        timers: v3(0x78),
        live: b[0x84],
    }
}

/// Whether the record's word at `+o` is a float: `+0x08..+0x10`, `+0x18..+0x30`, `+0x34`, `+0x3C`, `+0x58..+0x70`,
/// `+0x78..+0x80`. The others are integers, among them who is blamed at `+0x38`.
fn record_float(o: usize) -> bool {
    matches!(o, 0x08..=0x10 | 0x18..=0x34 | 0x3C | 0x58..=0x70 | 0x78..=0x80)
}

/// A float word as the signalling-NaN rule compares it: the quiet bit of a NaN set, on a row with a signalling NaN input.
fn quieted(w: u32, snan: bool) -> u32 {
    if snan && f32::from_bits(w).is_nan() {
        w | 0x0040_0000
    } else {
        w
    }
}

#[test]
fn fn_0058a3e0_hear_hit() {
    let v = load(include_str!("fn_vectors/0058a3e0.vec"), "0x0058a3e0");
    let (mut made, mut boxed, mut blown) = (0, 0, 0);
    for c in all_returned(&v, 145) {
        let i = &c.inputs;
        let (h, g, rec, other, keys, vals) = (&i[0], &i[1], &i[2], &i[3], &i[4], &i[5]);
        let hit = hit_at(h);
        let row = word(g, 8);
        let bounds = |o: usize| Vec3::from_array(floats(g, o));
        let object = ObjectBox { pos: Vec3::ZERO, quat: Quat::IDENTITY, min: bounds(0x20), max: bounds(0x2C) };
        let blamed = word(g, 0x18);
        let world = World {
            projectiles: vec![word(g, 0), word(g, 4)],
            stimulus_rows: vec![(row, [1.0, 1.0])],
            boxes: if word(g, 0x0C) != 0 { vec![(hit.target, object)] } else { Vec::new() },
            transforms: vec![(hit.target, Transform { pos: [0.0; 3], stamp: 0, rot: [0.0, 0.0, 0.0, 1.0] })],
            // a `DamageKey` whose scorer takes the one suspect whatever stands where
            damage_key: Some((hit.source, 0xCE27_C791)),
            rows: if blamed == 0 { Vec::new() } else { vec![(blamed, [1.0; 8])] },
            ..World::default()
        };
        let has_record = word(keys, 0) == 0x6EF3_7200 && word(vals, 0) != 0;
        let own = || store_with_own_record(hit.target, has_record, word(other, 0), word(other, 4));
        let calls = v.calls(c.index as usize, 1).expect("the calls decode");
        let make: Vec<_> = calls.iter().filter(|k| k.stub == "make").collect();
        // `0x589A50` is called once for a record made, with the hit as it came
        let blame: Vec<_> = calls.iter().filter(|k| k.stub == "blame").collect();
        assert_eq!(blame.len(), usize::from(c.output_u32(0) != 0), "case {}: calls of 0x589A50", c.index);
        assert!(blame.iter().all(|k| k.args[0].bytes == *h), "case {}: the hit blamed", c.index);
        if make.is_empty() {
            assert_eq!(own().hear_hit(&world, false, &hit), None, "case {}: nothing is made", c.index);
            assert_eq!(c.output_u32(0), 0, "case {}: eax", c.index);
            assert_eq!((word(&c.outputs[3], 0), world.asked_boxes.borrow().len()), (0, 0), "case {}: no box", c.index);
            continue;
        }
        let want = hit.making(&world);
        let asked = world.asked_boxes.borrow().first().copied().unwrap_or(0);
        assert_eq!(word(&c.outputs[3], 0), asked, "case {}: the guid whose box is asked for", c.index);
        let args: Vec<u32> = make[0].args.iter().map(|a| a.word).collect();
        let snan = any_signalling(&[&h[12..24], &h[40..44], &rec[0x5C..0x60]]);
        assert_eq!((args[0], args[1], args[2]), (want.guid, want.flags, want.flags2), "case {}: the record asked for", c.index);
        assert!(args[3] == want.range.to_bits() || (args[3] == 0xFFC0_0000 && want.range.to_bits() == 0x7FC0_0000), "case {}: range exe {:08x}, port {}", c.index, args[3], want.range);
        assert_eq!(args[4] != 0, want.row.is_some(), "case {}: row", c.index);
        boxed += usize::from(want.range != 1.0);

        let failed = c.output_u32(0) == 0;
        // the exe's maker failing is the port's maker on a client
        assert_eq!(own().hear_hit(&world, failed, &hit).is_some(), !failed, "case {}: a record", c.index);
        if failed {
            continue;
        }
        let mut store = own();
        let at = store.alloc(false).expect("a record");
        *store.record_mut(at).expect("the record") = record_of(rec);
        store.write_hit(&world, at, &hit);
        let got = store.record(at).expect("the record");
        let port = got.to_bytes();
        for o in (0..0x88).step_by(4) {
            let loosened = snan && record_float(o);
            assert_eq!(quieted(word(&c.outputs[2], o), loosened), quieted(word(&port, o), loosened), "case {}: record +{o:#x}", c.index);
        }
        made += 1;
        blown += usize::from(got.amount == 100.0 && hit.amount != 100.0);
    }
    assert!(made > 100 && boxed > 80 && blown >= 2, "{made} made, {boxed} sized by a box, {blown} blown up");
}

