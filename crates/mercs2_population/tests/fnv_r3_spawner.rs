//! The exe's own bytes against the port's public items of `mercs2_population`, for the functions of job `r3_spawner`: how
//! the game builds its spawners. Each test reads the vectors file `mercs2_probe fn-vectors` wrote for one exe function
//! (`tests/fn_vectors/<va>*.yaml` -> `*.vec`), feeds every row's inputs to the port's item and compares every captured
//! output bit for bit.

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

    /// Every row of the file, after checking that each of them returned.
    pub fn rows(v: &Vectors) -> &[Case] {
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row of the exe run returned");
        assert!(!v.cases.is_empty());
        &v.cases
    }

    /// The little-endian word at `off` of a captured buffer.
    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// The little-endian f32 at `off` of a captured buffer.
    pub fn float(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }

    /// Whether the word is a signalling NaN.
    pub fn signalling(w: u32) -> bool {
        w & 0x7F80_0000 == 0x7F80_0000 && w & 0x007F_FFFF != 0 && w & 0x0040_0000 == 0
    }

    /// Whether an f32 the exe wrote and one the port computed are the same, under the two allowances of main's brief
    /// (BRIEF_LANE.md): an invalid operation gives `0xFFC00000` on any x86 processor and `0x7FC00000` on the arm64
    /// machine the tests run on; and on a row whose inputs hold a signalling NaN (`quiet`), where the emulator keeps the
    /// bits a processor quiets, both NaNs are compared quieted.
    pub fn same_f32(exe: u32, port: u32, quiet: bool) -> bool {
        let q = |w: u32| if quiet && f32::from_bits(w).is_nan() { w | 0x0040_0000 } else { w };
        q(exe) == q(port) || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }
}

use mercs2_formats::fn_vectors::{Case, MarkKind};
use mercs2_formats::spawner_record::SpawnerRecord;
use mercs2_core::random::Lcg;
use mercs2_population::adjust::{bucket_records, SpawnerAdjust, SpawnerBuckets, BUCKET_CAP};
use mercs2_population::lists::KeySet;
use mercs2_population::spawner::{activate_no_model, SpawnerCreators};
use mercs2_population::runtime_spawner::{EffectTransform,RespawnArray,RuntimeSpawner, SpawnOwner, SpawnTransform, SpawnerUnits, StampedTransform, UnitArrayList};
use support::{float, load, rows, same_f32, signalling, word};

/// The RuntimeSpawner block the exe's functions take (0x94 bytes), mapped to the port's fields.
fn spawner_of(b: &[u8]) -> RuntimeSpawner {
    RuntimeSpawner {
        position: [float(b, 0x00), float(b, 0x04), float(b, 0x08)],
        rotation: [float(b, 0x10), float(b, 0x14), float(b, 0x18), float(b, 0x1C)],
        spawner_name: word(b, 0x20),
        owner: word(b, 0x24),
        hard_point: word(b, 0x28),
        unit_list: word(b, 0x2C),
        door: word(b, 0x30),
        squad_name: word(b, 0x34),
        path: word(b, 0x38),
        wakeup_effect: word(b, 0x3C),
        unit_array: None,
        window_prop: word(b, 0x54),
        unit: word(b, 0x40),
        released_unit: word(b, 0x50),
        unit_timer: float(b, 0x58),
        node_key: word(b, 0x48) as i32,
        seat: word(b, 0x4C) as i32,
        cycle: float(b, 0x5C),
        wakeup: float(b, 0x60),
        throttle: float(b, 0x64),
        throttle_acc: float(b, 0x68),
        seconds_per_cycle: float(b, 0x6C),
        escape_radius: float(b, 0x70),
        active_radius: float(b, 0x74),
        skip_chance: float(b, 0x78),
        not_active_chance: float(b, 0x7C),
        deactivate_chance: float(b, 0x80),
        ramp: float(b, 0x84),
        radius_type: b[0x88],
        state: b[0x89],
        spawner_type: b[0x8A],
        group: b[0x8B],
        path_count: b[0x8D],
        weighting: b[0x8E],
        max_skips: b[0x8F] as i8,
        max_no_skips: b[0x90] as i8,
        skip_run: b[0x91] as i8,
        no_skip_run: b[0x92] as i8,
        flags: b[0x93],
    }
}

/// The words of a 0x20-byte transform block as the port's answer writes it over `before`.
fn transform_words(t: &StampedTransform, before: &[u8]) -> [u32; 8] {
    let mut w: [u32; 8] = std::array::from_fn(|i| word(before, 4 * i));
    let EffectTransform { position, rotation } = t.at;
    for i in 0..3 {
        w[i] = position[i].to_bits();
    }
    w[3] = t.serial;
    for i in 0..4 {
        w[4 + i] = rotation[i].to_bits();
    }
    w
}

/// What the spec's two routines answer: the owner transform of `base` and the hardpoint matrix of `hp`; and the words
/// they record.
struct Owner<'a> {
    base: &'a [u8],
    hp: &'a [u8],
    log: [u32; 3],
}

impl SpawnOwner for Owner<'_> {
    fn owner_frame(&mut self, owner: u32) -> Option<StampedTransform> {
        self.log[0] = owner;
        (self.base[0] != 0).then(|| {
            let f = |off| float(self.base, off);
            StampedTransform {
                at: EffectTransform { position: [f(0x04), f(0x08), f(0x0C)], rotation: [f(0x14), f(0x18), f(0x1C), f(0x20)] },
                serial: word(self.base, 0x10),
            }
        })
    }
    fn hardpoint_matrix(&mut self, owner: u32, hash: u32) -> Option<[f32; 16]> {
        self.log[1] = owner;
        self.log[2] = hash;
        (word(self.hp, 0) != 0).then(|| std::array::from_fn(|i| float(self.hp, 4 + 4 * i)))
    }
}

/// The three `mulps` of the library's `D3DXVec3TransformNormal` (y, x, z terms) on its aligned-matrix path, which
/// `0x824C00` takes: the destination of each is the vector's component.
const TRANSFORM_MULPS: [u32; 3] = [0x6CC9_F638, 0x6CC9_F645, 0x6CC9_F658];

/// `FUN_004E3CD0` with `0x665AF0` and `0x6886A0` answered from the case: `RuntimeSpawner::spawn_transform` on every row of
/// `004e3cd0.vec`: `al`, the whole transform block, and which of the two callees were asked with what.
///
/// A row the vectors file marks `sse-two-nans` at one of [`TRANSFORM_MULPS`] is not the processor's answer there: the
/// emulator keeps the larger significand, SSE keeps the destination's NaN. On such a row, with the local y NaN, each
/// position word is compared with the listing's answer and never with the run's: the local y, quieted (the y term is the destination of
/// both `addps`, and `0x824C64` / `0x4E3D97` keep it through the two later sums).
#[test]
fn fn_004e3cd0_spawn_transform() {
    let v = load(include_str!("fn_vectors/004e3cd0.vec"), "0x004e3cd0");
    let (mut no_owner, mut path, mut ignore, mut missing, mut built) = (0, 0, 0, 0, 0);
    let mut by_listing = 0;
    for c in rows(&v) {
        let (out, block, base, hp) = (&c.inputs[0], &c.inputs[1], &c.inputs[2], &c.inputs[3]);
        let s = spawner_of(block);
        let mut world = Owner { base, hp, log: [0; 3] };
        let got = s.spawn_transform(word(out, 0x0C), &mut world);
        let (al, words) = match got {
            SpawnTransform::NoOwner => (0, std::array::from_fn(|i| word(out, 4 * i))),
            SpawnTransform::NoHardPoint(t) => (0, transform_words(&t, out)),
            SpawnTransform::Built(t) => (1, transform_words(&t, out)),
        };
        assert_eq!(c.output_u32(0) & 0xFF, al, "case {}: al", c.index);
        let quiet = out.chunks(4).chain(block[..0x20].chunks(4)).chain(base[4..].chunks(4)).chain(hp[4..].chunks(4)).any(|b| signalling(word(b, 0)));
        for (i, w) in words.iter().enumerate() {
            let exe = word(&c.outputs[1], 4 * i);
            // the word at +0x0C is an integer
            let same = if i == 3 { exe == *w } else { same_f32(exe, *w, quiet) };
            let marked = v.marks(c.index).iter().any(|m| m.kind == MarkKind::SseTwoNans && TRANSFORM_MULPS.contains(&m.at));
            let y = word(block, 4);
            if i < 3 && marked && f32::from_bits(y).is_nan() {
                assert_eq!(*w, y | 0x0040_0000, "case {}: transform word {i}: the listing's NaN, port {w:#010x}", c.index);
                by_listing += 1;
                continue;
            }
            assert!(same, "case {}: transform word {i}: exe {exe:#010x} port {w:#010x}", c.index);
        }
        for (i, w) in world.log.iter().enumerate() {
            assert_eq!(word(&c.outputs[2], 4 * i), *w, "case {}: callee word {i}", c.index);
        }
        assert_eq!(c.outputs[3], *block, "case {}: the spawner is not written", c.index);
        match got {
            SpawnTransform::NoOwner => no_owner += 1,
            SpawnTransform::NoHardPoint(_) => missing += 1,
            SpawnTransform::Built(_) if s.flags & 0x20 != 0 => path += 1,
            SpawnTransform::Built(_) if s.flags & 0x01 != 0 => ignore += 1,
            SpawnTransform::Built(_) => built += 1,
        }
    }
    // rows 38 and 374, three words each at most
    assert!(by_listing <= 6,"position words compared with the listing's answer: {by_listing}");
    assert!(no_owner > 0 && path > 0 && ignore > 0 && missing > 0 && built > 0, "{no_owner} {path} {ignore} {missing} {built}");
}

/// One call of a stubbed callee: the stub's index in the spec, its plain argument words and the bytes behind its pointer
/// argument.
type Call = (u32, Vec<u32>, Vec<u8>);

/// The calls a `calls` capture holds. `layout[stub]` says, per argument, how many bytes follow the argument's word; an
/// argument with bytes is a pointer, whose own word is the emulator's address and is dropped.
fn calls(bytes: &[u8], layout: &[&[usize]]) -> Vec<Call> {
    let n = word(bytes, 0) as usize;
    let mut at = 4;
    let mut out = Vec::new();
    for _ in 0..n {
        let stub = word(bytes, at);
        at += 8;
        let (mut words, mut behind) = (Vec::new(), Vec::new());
        for &len in layout[stub as usize] {
            if len == 0 {
                words.push(word(bytes, at));
            }
            behind.extend_from_slice(&bytes[at + 4..at + 4 + len]);
            at += 4 + len;
        }
        out.push((stub, words, behind));
    }
    assert_eq!(at, bytes.len(), "the calls capture is read to its end");
    out
}

/// The link event record `0x4239F0` is handed: the zero position, the kind, the object, the target, two zero words and
/// two zero bytes.
fn record(kind: u32, object: u32, target: u32) -> Vec<u8> {
    let mut b: Vec<u8> = [0, 0, 0, kind, object, target, 0, 0].iter().flat_map(|w| w.to_le_bytes()).collect();
    b.extend_from_slice(&[0, 0]);
    b
}

/// The callees of the release path as the specs stub them, recording each call with the spec's stub index.
struct Release {
    /// `0x648D80`'s slot, the two table words the exe then reads give the seat.
    seat: i32,
    entrance: u32,
    /// The stub index of `0x648D80`, `0x535A30`, `0x4239F0`, the container's virtual and `0x5087E0` in the spec.
    ids: [u32; 5],
    calls: Vec<Call>,
}

impl SpawnerUnits for Release {
    fn health_cur(&mut self, _handle: u32) -> Option<f32> {
        unreachable!("the release path asks for no health")
    }
    fn rider_seat(&mut self, handle: u32) -> i32 {
        self.calls.push((self.ids[0], vec![handle, 0x00DF_8458, u32::MAX], Vec::new()));
        self.seat
    }
    fn exit_entrance(&mut self, seat: i32) -> u32 {
        self.calls.push((self.ids[1], vec![seat as u32], Vec::new()));
        self.entrance
    }
    fn post_link_event(&mut self, kind: u32, object: u32, target: u32) {
        self.calls.push((self.ids[2], Vec::new(), record(kind, object, target)));
    }
    fn erase_exhaustion_bags(&mut self, owner: u32) {
        self.calls.push((self.ids[3], vec![0x00DF_9710, owner], Vec::new()));
    }
    fn unported(&mut self, va: u32, args: &[u32]) {
        assert_eq!(va, 0x5087E0, "the one unported callee of the release path");
        self.calls.push((self.ids[4], args.to_vec(), Vec::new()));
    }
}

/// The record at `b` as `0x4E3130` reads it: SpawnerName `+0x20`, PathCount `+0x63`, IgnoreModel `+0x64`,
/// WindowSpawner `+0x68`. The other fields are not read and stay 0.
fn record_of(b: &[u8]) -> SpawnerRecord {
    SpawnerRecord {
        position: [0.0; 3],
        rotation: [0.0; 4],
        spawner_name: word(b, 0x20),
        hard_point: 0,
        door: 0,
        unit_list: 0,
        squad_name: 0,
        seconds_per_cycle: 0.0,
        escape_radius: 0.0,
        active_radius: 0.0,
        path_spacing: 0.0,
        wakeup_effect: 0,
        unit_list_weighting: 0,
        radius_type: 0,
        default_state: 0,
        spawner_type: 0,
        group: 0,
        skip_percent_chance: 0,
        max_skips: 0,
        max_no_skips: 0,
        chance_not_active: 0,
        chance_to_deactivate: 0,
        wakeup_fixed_countdown: 0,
        wakeup_random_countdown: 0,
        path_count: b[0x63],
        ignore_model: word(b, 0x64),
        window_spawner: word(b, 0x68),
        traffic_spawner: 0,
    }
}

/// `FUN_004E3130` with the record cursor walking the case's records: `adjust::bucket_records` on every row of
/// `004e3130.vec`: the name table and, per family, the count and the records appended.
#[test]
fn fn_004e3130_bucket_records() {
    let v = load(include_str!("fn_vectors/004e3130.vec"), "0x004e3130");
    let (mut unnamed, mut held, mut full) = (0, 0, 0);
    let mut appended = [0usize; 4];
    for c in rows(&v) {
        let h = &c.inputs[0];
        let n = word(&c.inputs[10], 4) as usize;
        assert!(n <= 6, "case {}: the spec's six records", c.index);
        let records: Vec<SpawnerRecord> = (0..6).map(|i| record_of(&c.inputs[15][0x70 * i..0x70 * (i + 1)])).collect();
        let base = word(&c.outputs[9], 0);
        let mut names = KeySet {
            keys: (0..128).map(|i| word(h, 0x208 + 4 * i)).collect(),
            values: (0..128).map(|i| word(h, 8 + 4 * i) as usize).collect(),
            count: word(h, 0) as i32,
        };
        // each list starts with as many records as its count word says
        let filler = records[0];
        let held_before: [usize; 4] = std::array::from_fn(|k| {
            let held = word(&c.inputs[1 + 2 * k], 0) as usize;
            assert!(held <= BUCKET_CAP, "case {}: a list count of the spec", c.index);
            held
        });
        let mut out = SpawnerBuckets {
            no_model: vec![&filler; held_before[0]],
            window: vec![&filler; held_before[1]],
            hardpoint: vec![&filler; held_before[2]],
            path: vec![&filler; held_before[3]],
        };
        let before = names.clone();
        bucket_records(&records[..n], &mut names, &mut out).expect("the table has room");

        assert_eq!(names.count as u32, word(&c.outputs[0], 0), "case {}: the name count", c.index);
        assert_eq!(word(&c.outputs[0], 4), word(h, 4), "case {}: the zero word", c.index);
        for i in 0..128 {
            assert_eq!(names.values[i] as u32, word(&c.outputs[0], 8 + 4 * i), "case {}: flag {i}", c.index);
            assert_eq!(names.keys[i], word(&c.outputs[0], 0x208 + 4 * i), "case {}: key {i}", c.index);
        }
        for (k, list) in [&out.no_model, &out.window, &out.hardpoint, &out.path].into_iter().enumerate() {
            assert_eq!(list.len() as u32, word(&c.outputs[1 + 2 * k], 0), "case {}: list {k} count", c.index);
            for i in 0..BUCKET_CAP {
                let exe = word(&c.outputs[2 + 2 * k], 4 * i);
                let port = if i >= held_before[k] && i < list.len() {
                    let at = records.iter().position(|r| std::ptr::eq(r, list[i])).expect("an appended record is one given");
                    base + 0x70 * at as u32
                } else {
                    word(&c.inputs[2 + 2 * k], 4 * i)
                };
                assert_eq!(port, exe, "case {}: list {k} word {i}", c.index);
            }
            appended[k] += list.len() - held_before[k];
        }
        unnamed += records[..n].iter().filter(|r| r.spawner_name == 0).count();
        held += records[..n].iter().filter(|r| r.spawner_name != 0 && before.get(r.spawner_name).is_some_and(|x| x != 0)).count();
        full += held_before.iter().filter(|&&h| h == BUCKET_CAP).count();
    }
    assert!(unnamed > 0 && held > 0 && full > 0 && appended.iter().all(|&a| a > 0), "{unnamed} {held} {full} {appended:?}");
}

/// The record at `b` as `0x4E4840` and the `0x4E2480` it calls read it: UnitList `+0x2C`, DefaultState `+0x50`,
/// SpawnerType `+0x54`, SpawnerGroup `+0x58`, ChanceNotActive `+0x5F`, then [`record_of`]'s.
fn activation_record(b: &[u8]) -> SpawnerRecord {
    SpawnerRecord {
        unit_list: word(b, 0x2C),
        default_state: word(b, 0x50),
        spawner_type: word(b, 0x54),
        group: word(b, 0x58),
        chance_not_active: b[0x5F],
        ..record_of(b)
    }
}

/// The creators and the uniqueness test as the specs stub them: stub 0 `0x4E4AF0`, 1 `0x4E4F70`, 2 `0x4E4DC0`,
/// 3 `0x4E4E50`, each call with the argument words the port's call stands for.
struct Creators {
    unique: bool,
    /// The record buffer's words cannot be compared (an emulator address): the tweak pointer can only be null or not.
    calls: Vec<(u32, u32, bool)>,
}

impl SpawnerCreators for Creators {
    fn is_unique(&mut self, owner: u32, _record: &SpawnerRecord) -> bool {
        self.calls.push((0, owner, false));
        self.unique
    }
    fn create_path(&mut self, _record: &SpawnerRecord, owner: u32, tweak: Option<&SpawnerAdjust>) {
        self.calls.push((1, owner, tweak.is_some()));
    }
    fn spawn_once(&mut self, _record: &SpawnerRecord, owner: u32) {
        self.calls.push((2, owner, false));
    }
    fn create_no_model(&mut self, _record: &SpawnerRecord, owner: u32, tweak: Option<&SpawnerAdjust>) {
        self.calls.push((3, owner, tweak.is_some()));
    }
}

/// `FUN_004E4840` with `0x4E4AF0` and the three creators stubbed and `0x4E2480` run as the exe's code, in the three specs
/// (a tweak, no tweak, a spawner of the name already there): `spawner::activate_no_model` on every row: the calls and the
/// random state.
#[test]
fn fn_004e4840_activate_no_model() {
    let specs = [
        ("tweak", include_str!("fn_vectors/004e4840_tweak.vec"), true, true),
        ("record", include_str!("fn_vectors/004e4840_record.vec"), false, true),
        ("there", include_str!("fn_vectors/004e4840_there.vec"), false, false),
    ];
    let mut reached = [0usize; 4];
    let (mut silent, mut drew, mut off_by_tweak) = (0, 0, 0);
    for (name, text, has_tweak, unique) in specs {
        let v = load(text, "0x004e4840");
        for c in rows(&v) {
            let owner = c.input_u32(0);
            let record = activation_record(&c.inputs[1]);
            let tweak = has_tweak.then(|| {
                let b = &c.inputs[2];
                let mut t = SpawnerAdjust { state_mask: b[0], chance_not_active_mask: b[1], ..SpawnerAdjust::default() };
                t.state.copy_from_slice(&b[0x05..0x0D]);
                t.chance_not_active.copy_from_slice(&b[0x0D..0x15]);
                t
            });
            // the random state is the last input
            let seed = word(c.inputs.last().expect("the random state"), 0);
            let mut rng = Lcg::new(seed);
            let mut world = Creators { unique, calls: Vec::new() };
            activate_no_model(&record, tweak.as_ref(), owner, &mut rng, &mut world);
            assert_eq!(rng.state, word(&c.outputs[1], 0), "{name} case {}: the random state", c.index);
            // stub 0 has the record and the owner; 1 and 3 the record, the owner and the tweak; 2 the record and the owner
            let exe = exe_creator_calls(&c.outputs[0]);
            assert_eq!(world.calls, exe, "{name} case {}: the calls", c.index);
            for &(stub, _, _) in &world.calls {
                reached[stub as usize] += 1;
            }
            silent += usize::from(world.calls.is_empty());
            drew += usize::from(rng.state != seed);
            off_by_tweak += usize::from(tweak.is_some() && world.calls.is_empty() && record.default_state != 0);
        }
    }
    assert!(reached.iter().all(|&n| n > 0) && silent > 0 && drew > 0 && off_by_tweak > 0, "{reached:?} {silent} {drew} {off_by_tweak}");
}

/// The creator stubs' calls of a `calls` capture: the stub, the owner and whether a tweak pointer was passed.
fn exe_creator_calls(bytes: &[u8]) -> Vec<(u32, u32, bool)> {
    let n = word(bytes, 0) as usize;
    let mut at = 4;
    let mut out = Vec::new();
    for _ in 0..n {
        let stub = word(bytes, at);
        at += 8;
        let words = if stub == 1 || stub == 3 { 3 } else { 2 };
        let tweak = words == 3 && word(bytes, at + 8) != 0;
        out.push((stub, word(bytes, at + 4), tweak));
        at += 4 * words;
    }
    assert_eq!(at, bytes.len(), "the calls capture is read to its end");
    out
}

/// `FUN_004E2C10` with `0x648D80`, `0x535A30` and `0x4239F0` stubbed, in the three specs (a seat with an entrance, no
/// rider slot, no entrance): `RuntimeSpawner::post_released` on every row.
#[test]
fn fn_004e2c10_post_released() {
    let specs: [(&str, &str, i32, u32); 3] = [
        ("seat", include_str!("fn_vectors/004e2c10_seat.vec"), 2, 0x00AB_C123),
        ("noseat", include_str!("fn_vectors/004e2c10_noseat.vec"), -1, 0x00AB_C123),
        ("noentrance", include_str!("fn_vectors/004e2c10_noentrance.vec"), 2, 0),
    ];
    let (mut posted, mut no_unit, mut no_seat, mut no_entrance) = (0, 0, 0, 0);
    for (name, text, slot, entrance) in specs {
        let v = load(text, "0x004e2c10");
        for c in rows(&v) {
            let block = &c.inputs[0];
            // the seat is `[[0xDF844C] + [[0xDF846C] + slot * 4] * 4]`, 0 when the slot is below 0
            let seat = if slot < 0 { 0 } else { word(&c.inputs[4], 4 * word(&c.inputs[3], 4 * slot as usize) as usize) as i32 };
            let mut units = Release { seat, entrance, ids: [0, 1, 2, u32::MAX, u32::MAX], calls: Vec::new() };
            let mut s = spawner_of(block);
            s.post_released(&mut units);
            let mut after = block.clone();
            after[0x50..0x54].copy_from_slice(&s.released_unit.to_le_bytes());
            assert_eq!(after, c.outputs[0], "{name} case {}: the block", c.index);
            assert_eq!(units.calls, calls(&c.outputs[1], &[&[0, 0, 0], &[0], &[34]]), "{name} case {}: the calls", c.index);
            if word(block, 0x50) == 0 {
                no_unit += 1;
            } else if seat == 0 {
                no_seat += 1;
            } else if entrance == 0 {
                no_entrance += 1;
            } else {
                posted += 1;
            }
        }
    }
    assert!(posted > 0 && no_unit > 0 && no_seat > 0 && no_entrance > 0, "{posted} {no_unit} {no_seat} {no_entrance}");
}

/// The free list after a release of a spawner whose `+0x44` array holds `pushed` afterwards (`None`: it had none), from
/// `held` arrays: `words` are the list's words before, then the exe's count and words after. The exe stores the array's
/// address, the word at `+0x44`; the port holds its slots.
fn assert_free_list(c: &Case, arrays: &UnitArrayList, pushed: Option<[u32; 8]>, held: usize, words: (&[u8], &[u8], &[u8])) {
    let (before, count, after) = words;
    let fits = pushed.is_some() && (held as i32) < arrays.cap;
    let mut want = before.to_vec();
    if fits {
        want[4 * held..4 * held + 4].copy_from_slice(&c.inputs[0][0x44..0x48]);
        assert_eq!(arrays.free.last().copied(), pushed, "case {}: the array put back", c.index);
    }
    assert_eq!(arrays.free.len(), held + usize::from(fits), "case {}: the free list", c.index);
    assert_eq!(word(count, 0) as usize, arrays.free.len(), "case {}: the free list count", c.index);
    assert_eq!(after, want, "case {}: the free list words", c.index);
}

/// `FUN_004E0EB0` with `0x4E2C10` and `0x4E2650` run as the exe's code and their callees and `0x5087E0` stubbed:
/// `RuntimeSpawner::release_unit` on every row of `004e0eb0.vec`. The exe's null spawner is not given. The spawner's
/// identity is the address the exe queued; a row whose array is full gets an identity of 0, which is not stored.
#[test]
fn fn_004e0eb0_release_unit() {
    let v = load(include_str!("fn_vectors/004e0eb0.vec"), "0x004e0eb0");
    let (mut released, mut skipped, mut no_unit, mut queued, mut full, mut traffic, mut array) = (0, 0, 0, 0, 0, 0, 0);
    // every row's spawner is the same buffer, so the address the exe queues is one value
    let mut address = None;
    for c in rows(&v) {
        // inputs: spawner, unit slots, count, cap, items, the two table pointers, t1, t2, ...
        let (block, slots) = (&c.inputs[0], &c.inputs[1]);
        let (count, cap) = (word(&c.inputs[2], 0), word(&c.inputs[3], 0));
        let held: Vec<u32> = (0..8usize).map(|i| word(&c.inputs[4], 4 * i)).collect();
        assert!(count <= 7, "case {}: the count of the spec's eight-word array", c.index);
        let want_count = word(&c.outputs[2], 0);
        let id = if want_count > count { word(&c.outputs[3], 4 * count as usize) } else { 0 };
        if want_count > count {
            assert_eq!(*address.get_or_insert(id), id, "case {}: the queued word is the spawner's address", c.index);
            assert_ne!(id, 0, "case {}: the queued word is the spawner's address", c.index);
        }
        let mut respawn = RespawnArray { items: held[..count as usize].to_vec(), cap: cap as i32 };
        let seat = word(&c.inputs[8], 4 * word(&c.inputs[7], 8) as usize) as i32;
        let mut units = Release { seat, entrance: 0x00AB_C123, ids: [0, 1, 2, 3, 4], calls: Vec::new() };
        let mut s = spawner_of(block);
        let has_array = word(block, 0x44) != 0;
        s.unit_array = has_array.then(|| std::array::from_fn::<u32, 8, _>(|i| word(slots, 4 * i)));
        let held_arrays = word(&c.inputs[11], 0) as usize;
        assert!(held_arrays <= 5, "case {}: the free list count of the spec", c.index);
        let mut arrays = UnitArrayList { free: vec![[0; 8]; held_arrays], cap: word(&c.inputs[12], 0) as i32 };
        s.release_unit(id, &mut units, &mut respawn, &mut arrays);
        assert_eq!(s.unit_array, None, "case {}: the array left the spawner", c.index);
        let exe_slots: [u32; 8] = std::array::from_fn(|i| word(&c.outputs[4], 4 * i));
        assert_free_list(c, &arrays, has_array.then_some(exe_slots), held_arrays, (&c.inputs[13], &c.outputs[5], &c.outputs[6]));
        let mut after = block.clone();
        for (off, w) in [(0x40, s.unit), (0x44, 0), (0x50, s.released_unit)] {
            after[off..off + 4].copy_from_slice(&w.to_le_bytes());
        }
        after[0x89] = s.state;
        assert_eq!(after, c.outputs[1], "case {}: the block", c.index);
        assert_eq!(units.calls, calls(&c.outputs[0], &[&[0, 0, 0], &[0], &[34], &[0, 0], &[0]]), "case {}: the calls", c.index);
        assert_eq!(respawn.items.len() as u32, want_count, "case {}: the respawn count", c.index);
        for (i, w) in respawn.items.iter().enumerate() {
            assert_eq!(*w, word(&c.outputs[3], 4 * i), "case {}: respawn word {i}", c.index);
        }
        let had = word(block, 0x40) != 0;
        if had && s.unit == 0 && s.released_unit != word(block, 0x50) || units.calls.iter().any(|c| c.0 == 2) {
            released += 1;
        } else if had {
            skipped += 1;
        } else {
            no_unit += 1;
        }
        traffic += usize::from(had && s.flags & 8 != 0);
        array += usize::from(has_array);
        if want_count > count {
            queued += 1;
        } else {
            full += 1;
        }
    }
    assert!(
        released > 0 && skipped > 0 && no_unit > 0 && queued > 0 && full > 0 && traffic > 0 && array > 0,
        "every branch is reached: {released} {skipped} {no_unit} {queued} {full} {traffic} {array}"
    );
}

/// `FUN_004E2650` with the exhaustion container's virtual and `0x5087E0` stubbed: `RuntimeSpawner::release_full` on every
/// row, with the free list of unit arrays.
#[test]
fn fn_004e2650_release_full() {
    let with = load(include_str!("fn_vectors/004e2650.vec"), "0x004e2650");
    let without = load(include_str!("fn_vectors/004e2650_noarray.vec"), "0x004e2650");
    let (mut unit_dropped, mut window_kept, mut traffic, mut array, mut no_array) = (0, 0, 0, 0, 0);
    for c in rows(&with).iter().chain(rows(&without)) {
        let (block, slots) = (&c.inputs[0], &c.inputs[1]);
        // `erase` is stub 0 and `despawn` stub 1
        let mut units = Release { seat: 0, entrance: 0, ids: [u32::MAX, u32::MAX, u32::MAX, 0, 1], calls: Vec::new() };
        let mut s = spawner_of(block);
        let has_array = word(block, 0x44) != 0;
        s.unit_array = has_array.then(|| std::array::from_fn::<u32, 8, _>(|i| word(slots, 4 * i)));
        // only a row with an array touches the list; the other spec's count word is arbitrary and sizes nothing
        let held = if has_array { word(&c.inputs[4], 0) as usize } else { 0 };
        assert!(held <= 5, "case {}: the free list count of the spec", c.index);
        let mut arrays = UnitArrayList { free: vec![[0; 8]; held], cap: word(&c.inputs[5], 0) as i32 };
        s.release_full(&mut units, &mut arrays);
        assert_eq!(s.unit_array, None, "case {}: the array left the spawner", c.index);
        let exe_slots: [u32; 8] = std::array::from_fn(|i| word(&c.outputs[2], 4 * i));
        if has_array {
            assert_free_list(c, &arrays, Some(exe_slots), held, (&c.inputs[6], &c.outputs[3], &c.outputs[4]));
        } else {
            assert!(arrays.free.is_empty(), "case {}: nothing to put back", c.index);
            assert_eq!((&c.outputs[3], &c.outputs[4]), (&c.inputs[4], &c.inputs[6]), "case {}: the free list", c.index);
        }
        let mut after = block.clone();
        after[0x40..0x44].copy_from_slice(&s.unit.to_le_bytes());
        after[0x44..0x48].copy_from_slice(&0u32.to_le_bytes());
        after[0x89] = s.state;
        assert_eq!(after, c.outputs[1], "case {}: the block", c.index);
        assert_eq!(units.calls, calls(&c.outputs[0], &[&[0, 0], &[0]]), "case {}: the calls", c.index);
        if word(block, 0x40) != 0 && s.unit == 0 {
            unit_dropped += 1;
        } else if s.unit != 0 {
            window_kept += 1;
        }
        traffic += usize::from(s.flags & 8 != 0 && has_array);
        if has_array {
            array += 1;
        } else {
            no_array += 1;
        }
    }
    assert!(
        unit_dropped > 0 && window_kept > 0 && traffic > 0 && array > 0 && no_array > 0,
        "{unit_dropped} {window_kept} {traffic} {array} {no_array}"
    );
}
