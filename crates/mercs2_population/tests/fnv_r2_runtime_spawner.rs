//! The exe's own bytes against the port's public items of `mercs2_population`, for the functions of job
//! `r2_runtime_spawner`. Each test reads the vectors file `mercs2_probe fn-vectors` wrote for one exe function
//! (`tests/fn_vectors/<va>*.yaml` -> `*.vec`), feeds every row's inputs to the port's item and compares every
//! captured output bit for bit. A callee the exe's spec stubs is a method of the port's trait; the test checks the
//! port makes the same calls, in the same order, with the same words.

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

    /// The cases that returned, and how many did not: the exe's `fault`, `limit`, `left` and `badstack` rows.
    pub fn returned(v: &Vectors) -> (Vec<&Case>, usize) {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        let other = v.cases.len() - ok.len();
        (ok, other)
    }

    /// The little-endian word at `off` of a captured buffer.
    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// The little-endian f32 at `off` of a captured buffer.
    pub fn float(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }

    /// One call a recording stub saw: the stub's index and its argument words (the return address is dropped).
    pub type Call = (u32, Vec<u32>);

    /// The calls one case's `calls` capture holds: `u32 count`, then per call `u32 stub`, `u32 return address` and
    /// `words[stub]` argument words.
    pub fn calls(bytes: &[u8], words: &[usize]) -> Vec<Call> {
        let n = word(bytes, 0) as usize;
        let mut at = 4;
        let mut out = Vec::new();
        for _ in 0..n {
            let stub = word(bytes, at);
            let args = (0..words[stub as usize]).map(|i| word(bytes, at + 8 + 4 * i)).collect();
            at += 8 + 4 * words[stub as usize];
            out.push((stub, args));
        }
        assert_eq!(at, bytes.len(), "the calls capture is read to its end");
        out
    }
}

use mercs2_population::runtime_spawner::{RespawnArray, RuntimeSpawner, SpawnerUnits};
use support::{calls, float, load, returned, word, Call};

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
        wakeup_effect: word(b, 0x3C),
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

/// The block the port's spawner is, written over `base` (the bytes that are not the port's stay as they were).
fn spawner_block(s: &RuntimeSpawner, base: &[u8]) -> Vec<u8> {
    let mut b = base.to_vec();
    let put = |b: &mut Vec<u8>, off: usize, v: u32| b[off..off + 4].copy_from_slice(&v.to_le_bytes());
    for (i, x) in s.position.iter().enumerate() {
        put(&mut b, 4 * i, x.to_bits());
    }
    for (i, x) in s.rotation.iter().enumerate() {
        put(&mut b, 0x10 + 4 * i, x.to_bits());
    }
    put(&mut b, 0x20, s.spawner_name);
    put(&mut b, 0x24, s.owner);
    put(&mut b, 0x28, s.hard_point);
    put(&mut b, 0x2C, s.unit_list);
    put(&mut b, 0x30, s.door);
    put(&mut b, 0x34, s.squad_name);
    put(&mut b, 0x3C, s.wakeup_effect);
    put(&mut b, 0x40, s.unit);
    put(&mut b, 0x50, s.released_unit);
    put(&mut b, 0x58, s.unit_timer.to_bits());
    put(&mut b, 0x48, s.node_key as u32);
    put(&mut b, 0x4C, s.seat as u32);
    put(&mut b, 0x5C, s.cycle.to_bits());
    put(&mut b, 0x60, s.wakeup.to_bits());
    put(&mut b, 0x64, s.throttle.to_bits());
    put(&mut b, 0x68, s.throttle_acc.to_bits());
    put(&mut b, 0x6C, s.seconds_per_cycle.to_bits());
    put(&mut b, 0x70, s.escape_radius.to_bits());
    put(&mut b, 0x74, s.active_radius.to_bits());
    put(&mut b, 0x78, s.skip_chance.to_bits());
    put(&mut b, 0x7C, s.not_active_chance.to_bits());
    put(&mut b, 0x80, s.deactivate_chance.to_bits());
    put(&mut b, 0x84, s.ramp.to_bits());
    b[0x88] = s.radius_type;
    b[0x89] = s.state;
    b[0x8A] = s.spawner_type;
    b[0x8B] = s.group;
    b[0x8D] = s.path_count;
    b[0x8E] = s.weighting;
    b[0x8F] = s.max_skips as u8;
    b[0x90] = s.max_no_skips as u8;
    b[0x91] = s.skip_run as u8;
    b[0x92] = s.no_skip_run as u8;
    b[0x93] = s.flags;
    b
}

/// What `RuntimeHealth` (`0x17BEF78`) and the rider table (`0xDF8458`) answer for `0x4E0F50`, as the exe's spec stubs
/// them, and the calls the port made.
struct Units {
    /// `0x5857E0`'s row: the stub's answer (`None` = 0) with its `cur` word.
    row: Option<f32>,
    /// `0x648D80`'s answer: the slot, or -1; the two table reads then give `tables[t1[slot]]`.
    slot: i32,
    /// `[[0xDF846C] + slot * 4]` and the table `[0xDF844C]`, from the case's buffers.
    t1_at_slot: u32,
    t2: Vec<u32>,
    calls: Vec<Call>,
    unported: Vec<(u32, Vec<u32>)>,
}

impl SpawnerUnits for Units {
    fn health_cur(&mut self, handle: u32) -> Option<f32> {
        self.calls.push((0, vec![handle]));
        self.row
    }
    fn rider_seat(&mut self, handle: u32) -> i32 {
        self.calls.push((1, vec![handle]));
        if self.slot < 0 {
            0
        } else {
            self.t2[self.t1_at_slot as usize] as i32
        }
    }
    fn unported(&mut self, va: u32, args: &[u32]) {
        self.unported.push((va, args.to_vec()));
    }
}

/// `FUN_004E0F50` with `0x5857E0` and `0x648D80` stubbed, in the four specs (a health row or none, a rider slot 2 or -1):
/// `RuntimeSpawner::unit_gone` on every row. The spec's stubs answer with fixed values (the row at `0x017C0000`, the slot);
/// the case's buffers hold the row's `cur` word, `[0xDF846C]`'s table (`t1`, whose word 2 is the slot's entry) and
/// `[0xDF844C]`'s (`t2`).
#[test]
fn fn_004e0f50_unit_gone() {
    let specs: [(&str, &str, bool, i32); 4] = [
        ("row_seat", include_str!("fn_vectors/004e0f50_row_seat.vec"), true, 2),
        ("norow_seat", include_str!("fn_vectors/004e0f50_norow_seat.vec"), false, 2),
        ("row_noseat", include_str!("fn_vectors/004e0f50_row_noseat.vec"), true, -1),
        ("norow_noseat", include_str!("fn_vectors/004e0f50_norow_noseat.vec"), false, -1),
    ];
    let (mut gone_at_start, mut dead, mut seat_kept, mut seat_dropped, mut nan_row) = (0, 0, 0, 0, 0);
    let mut compared = 0;
    for (name, text, has_row, slot) in specs {
        let v = load(text, "0x004e0f50");
        let (rows, other) = returned(&v);
        assert_eq!(other, 0, "{name}: every row of the exe run returned");
        assert!(!rows.is_empty());
        for c in rows {
            // inputs: edi block, health row (8 bytes), t1p, t2p, t1 (16), t2 (16)
            let block = &c.inputs[0];
            let t2: Vec<u32> = (0..4).map(|i| word(&c.inputs[5], 4 * i)).collect();
            let mut units = Units {
                row: has_row.then(|| float(&c.inputs[1], 4)),
                slot,
                t1_at_slot: word(&c.inputs[4], 8),
                t2,
                calls: Vec::new(),
                unported: Vec::new(),
            };
            let mut s = spawner_of(block);
            let got = s.unit_gone(&mut units);
            // the exe leaves AL = (+0x40 == 0); the block changes only at +0x40
            assert_eq!(got as u32, c.output_u32(0) & 0xFF, "{name} case {}: al", c.index);
            assert_eq!(spawner_block(&s, block), c.outputs[1], "{name} case {}: the block", c.index);
            // the calls: stub 0 (5857E0: handle, pool) then stub 1 (648D80: handle, base, start)
            let exe = calls(&c.outputs[2], &[2, 3]);
            assert_eq!(exe.len(), units.calls.len(), "{name} case {}: the number of calls", c.index);
            for ((stub, args), (kind, port_args)) in exe.iter().zip(&units.calls) {
                assert_eq!(stub, kind, "{name} case {}: the call order", c.index);
                assert_eq!(args[0], port_args[0], "{name} case {}: the handle", c.index);
                if *stub == 0 {
                    assert_eq!(args[1], 0x017B_EF78, "{name} case {}: the pool", c.index);
                } else {
                    assert_eq!((args[1], args[2]), (0x00DF_8458, 0xFFFF_FFFF), "{name} case {}: the table and start", c.index);
                }
            }
            assert!(units.unported.is_empty());
            compared += 1;
            if word(block, 0x40) == 0 {
                gone_at_start += 1;
            } else if has_row && float(&c.inputs[1], 4).is_nan() {
                nan_row += 1;
            } else if has_row && 0.0 >= float(&c.inputs[1], 4) {
                dead += 1;
            } else if word(&c.outputs[1], 0x40) != 0 {
                seat_kept += 1;
            } else {
                seat_dropped += 1;
            }
        }
    }
    assert!(compared > 800, "rows compared: {compared}");
    assert!(
        gone_at_start > 0 && dead > 0 && seat_kept > 0 && seat_dropped > 0 && nan_row > 0,
        "every branch is reached: {gone_at_start} {dead} {seat_kept} {seat_dropped} {nan_row}"
    );
}

/// What the exe's spec stubs answer for `0x4DF5D0` and the case's buffers (`P`, `q`, `r`, `E`, `M`, `K`, `nodes`), as the
/// port's trait: one method per stub, and the calls it saw in the exe's stub numbering (0 `0x649F00`, 1 `0x423DC0`,
/// 2 `0x4352B0`, 3 `0x470520`, 4 `0x6657D0`, 5 `0x435140`).
struct Hardpoint<'a> {
    case: &'a [Vec<u8>],
    scene: bool,
    model: bool,
    find: i32,
    health: bool,
    /// The `0x435140` answers in order: true = the global `K`.
    keys: &'static [bool],
    asked: usize,
    calls: Vec<Call>,
}

impl Hardpoint<'_> {
    fn nodes(&self) -> &[u8] {
        &self.case[8]
    }
}

impl mercs2_population::runtime_spawner::HardpointNodes for Hardpoint<'_> {
    fn scene_head(&mut self, owner: u32) -> Option<u32> {
        self.calls.push((0, vec![owner]));
        let p0 = word(&self.case[2], 0);
        (self.scene && p0 != 0).then_some(p0)
    }
    fn posed_nodes(&mut self, _head: u32) -> i32 {
        word(&self.case[4], 0x10) as i32
    }
    fn model_kind(&mut self, owner: u32) -> Option<u16> {
        self.calls.push((1, vec![owner, 0x00DF_6C08]));
        let mh = word(&self.case[5], 0);
        self.calls.push((2, vec![mh]));
        self.model.then(|| u16::from_le_bytes([self.case[6][0x14], self.case[6][0x15]]))
    }
    fn find_node(&mut self, _owner: u32, hash: u32) -> i32 {
        self.calls.push((3, vec![0x017C_1200, hash]));
        self.find
    }
    fn node_parent(&mut self, _owner: u32, idx: i32) -> i16 {
        let at = idx as usize * 0xB0 + 4;
        i16::from_le_bytes([self.nodes()[at], self.nodes()[at + 1]])
    }
    fn node_hash(&mut self, _owner: u32, idx: i32) -> u32 {
        word(self.nodes(), idx as usize * 0xB0)
    }
    fn node_health(&mut self, owner: u32) -> Option<u32> {
        self.calls.push((4, vec![owner]));
        self.health.then_some(0x1234)
    }
    fn node_key(&mut self, row: u32, hash: u32) -> Option<u32> {
        self.calls.push((5, vec![hash, row]));
        let hit = self.keys[self.asked];
        self.asked += 1;
        hit.then(|| word(&self.case[7], 0))
    }
}

/// `FUN_004DF5D0` with `0x649F00`, `0x423DC0`, `0x4352B0`, `0x470520`, `0x6657D0` and `0x435140` stubbed, in the seven
/// specs: `runtime_spawner::hardpoint_node_key` on every row. Each spec fixes what the stubs answer (see its comments); the case's
/// buffers hold the scene pointer, the posed-node count, the model's kind word and the model's nodes.
#[test]
fn fn_004df5d0_hardpoint_node_key() {
    struct Spec {
        name: &'static str,
        text: &'static str,
        scene: bool,
        model: bool,
        find: i32,
        health: bool,
        keys: &'static [bool],
    }
    let specs = [
        Spec { name: "none", text: include_str!("fn_vectors/004df5d0_none.vec"), scene: false, model: true, find: 4, health: true, keys: &[true] },
        Spec { name: "nomodel", text: include_str!("fn_vectors/004df5d0_nomodel.vec"), scene: true, model: false, find: 4, health: true, keys: &[true] },
        Spec { name: "noidx", text: include_str!("fn_vectors/004df5d0_noidx.vec"), scene: true, model: true, find: -1, health: true, keys: &[true] },
        Spec { name: "nohealth", text: include_str!("fn_vectors/004df5d0_nohealth.vec"), scene: true, model: true, find: 4, health: false, keys: &[true] },
        Spec { name: "first", text: include_str!("fn_vectors/004df5d0_first.vec"), scene: true, model: true, find: 4, health: true, keys: &[true] },
        Spec { name: "third", text: include_str!("fn_vectors/004df5d0_third.vec"), scene: true, model: true, find: 6, health: true, keys: &[false, false, true] },
        Spec { name: "never", text: include_str!("fn_vectors/004df5d0_never.vec"), scene: true, model: true, find: 6, health: true, keys: &[false; 8] },
    ];
    // zero, minus one, the key, per branch: no scene row, null head, no model, bad kind, no node, no health, root, key found
    let mut seen = std::collections::BTreeMap::<&str, usize>::new();
    let mut compared = 0;
    for s in specs {
        let v = load(s.text, "0x004df5d0");
        let (rows, other) = returned(&v);
        assert_eq!(other, 0, "{}: every row of the exe run returned", s.name);
        assert!(!rows.is_empty());
        for c in rows {
            let mut world = Hardpoint { case: &c.inputs, scene: s.scene, model: s.model, find: s.find, health: s.health, keys: s.keys, asked: 0, calls: Vec::new() };
            let got = mercs2_population::runtime_spawner::hardpoint_node_key(&mut world, c.input_u32(0), c.input_u32(1)).expect("a result");
            assert_eq!(got, c.output_u32(0), "{} case {}: eax", s.name, c.index);
            let exe = calls(&c.outputs[1], &[1, 2, 1, 2, 1, 2]);
            assert_eq!(world.calls, exe, "{} case {}: the calls", s.name, c.index);
            compared += 1;
            let branch = if got == 0 {
                if !s.scene || word(&c.inputs[2], 0) == 0 {
                    "no scene row or null head"
                } else if !s.model {
                    "no model"
                } else {
                    "kind not 2 or 4"
                }
            } else if got != u32::MAX {
                "key"
            } else if s.find < 0 {
                "no node"
            } else if !s.health {
                "no health row"
            } else {
                "no key on the chain"
            };
            *seen.entry(branch).or_default() += 1;
        }
    }
    assert!(compared > 800, "rows compared: {compared}");
    for b in ["no scene row or null head", "no model", "kind not 2 or 4", "no node", "no health row", "no key on the chain", "key"] {
        assert!(seen.get(b).copied().unwrap_or(0) > 0, "branch {b:?} is not reached: {seen:?}");
    }
}

/// Whether an f32 the exe wrote and one the port computed are the same bits, or the one pair this lane accepts: an invalid
/// operation (zero times infinity, 0/0, ...) gives `0xFFC00000` on any x86 processor, the exe's value, and `0x7FC00000` on
/// the arm64 machine the tests run on, for the same Rust. Nothing else is loosened (main, 2026-12-22, BRIEF_LANE.md).
fn same_f32_bits(exe: u32, port: u32) -> bool {
    exe == port || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
}

/// One call of `0x4E0CA0`'s callees, in the port's terms.
#[derive(Debug, PartialEq)]
enum Effect {
    Marker(u32),
    Hit { position: [u32; 3], normal: [u32; 3], owner: u32 },
    Spawn { effect: u32, at: [u32; 7] },
}

/// The port's side of `0x4E0CA0`: the marker row answers as the spec's stub does, and every call is kept. `owner` holds
/// the owner transform and hardpoint matrix buffers of `004e0ca0_noxform`, which `0x4E3CD0` asks for when no transform is
/// given, and `log` the words the spec's two routines record.
struct Wakeup<'a> {
    marker: bool,
    calls: Vec<Effect>,
    owner: Option<(&'a [u8], &'a [u8])>,
    log: [u32; 3],
}

impl mercs2_population::runtime_spawner::SpawnOwner for Wakeup<'_> {
    fn owner_frame(&mut self, owner: u32) -> Option<mercs2_population::runtime_spawner::StampedTransform> {
        use mercs2_population::runtime_spawner::{EffectTransform, StampedTransform};
        self.log[0] = owner;
        let (base, _) = self.owner.expect("only a case with no transform asks for the owner's");
        (base[0] != 0).then(|| {
            let f = |off| float(base, off);
            StampedTransform {
                at: EffectTransform { position: [f(0x04), f(0x08), f(0x0C)], rotation: [f(0x14), f(0x18), f(0x1C), f(0x20)] },
                serial: word(base, 0x10),
            }
        })
    }
    fn hardpoint_matrix(&mut self, owner: u32, hash: u32) -> Option<[f32; 16]> {
        let (_, hp) = self.owner.expect("only a case with no transform asks for the hardpoint");
        self.log[1] = owner;
        self.log[2] = hash;
        (word(hp, 0) != 0).then(|| std::array::from_fn(|i| float(hp, 4 + 4 * i)))
    }
}

impl mercs2_population::runtime_spawner::WakeupEffects for Wakeup<'_> {
    fn window_marker(&mut self, owner: u32) -> bool {
        self.calls.push(Effect::Marker(owner));
        self.marker
    }
    fn hit_effect(&mut self, position: [f32; 3], normal: [f32; 3], owner: u32) {
        self.calls.push(Effect::Hit { position: position.map(f32::to_bits), normal: normal.map(f32::to_bits), owner });
    }
    fn spawn_effect(&mut self, effect: u32, at: &mercs2_population::runtime_spawner::EffectTransform) {
        let mut w = [0u32; 7];
        for (i, p) in at.position.iter().chain(at.rotation.iter()).enumerate() {
            w[i] = p.to_bits();
        }
        self.calls.push(Effect::Spawn { effect, at: w });
    }
}

/// The exe stubs' calls of `0x4E0CA0` as [`Effect`]s: the capture holds, per call, the stub (0 `0x649440`, 1 `0x497180`,
/// 2 `0x6746D0`), its return address and per argument its word (and for a pointer the bytes behind it:
/// 4, 12, 12 for the hit effect, 32 for the transform of the spawn). Returns the calls, the spawn manager words and the
/// words of the hit's constant arguments.
fn wakeup_calls(bytes: &[u8]) -> (Vec<Effect>, Vec<u32>, Vec<[u32; 4]>) {
    let n = word(bytes, 0) as usize;
    let mut at = 4;
    let (mut out, mut managers, mut constants) = (Vec::new(), Vec::new(), Vec::new());
    let w = |at: usize| word(bytes, at);
    for _ in 0..n {
        let stub = w(at);
        at += 8;
        match stub {
            0 => {
                out.push(Effect::Marker(w(at)));
                at += 12;
            }
            1 => {
                // zero (word + 4 bytes), position (word + 12 bytes), normal (word + 12 bytes), key, owner, a, b
                let zero = w(at + 4);
                let position = [w(at + 12), w(at + 16), w(at + 20)];
                let normal = [w(at + 28), w(at + 32), w(at + 36)];
                let (key, owner, a, b) = (w(at + 40), w(at + 44), w(at + 48), w(at + 52));
                assert_eq!(zero, 0, "the zero word the hit effect is handed");
                constants.push([key, a, b, 0]);
                out.push(Effect::Hit { position, normal, owner });
                at += 56;
            }
            2 => {
                // manager, effect, at (word + 32 bytes), a, b, c
                let (manager, effect) = (w(at), w(at + 4));
                let block = at + 12;
                let at_words = [w(block), w(block + 4), w(block + 8), w(block + 16), w(block + 20), w(block + 24), w(block + 28)];
                managers.push(manager);
                constants.push([w(at + 12 + 32), w(at + 16 + 32), w(at + 20 + 32), 1]);
                out.push(Effect::Spawn { effect, at: at_words });
                at += 12 + 32 + 12;
            }
            other => panic!("stub {other}"),
        }
    }
    assert_eq!(at, bytes.len(), "the calls capture is read to its end");
    (out, managers, constants)
}

/// `FUN_004E0CA0` with `0x649440`, `0x497180` and `0x6746D0` stubbed and the D3DX library code from the dump:
/// `RuntimeSpawner::play_wakeup_effect` on every row of the three specs (the owner has no marker row, has one, no transform is
/// given, so `0x4E3CD0` runs as the exe's code). The count word of the transform (`+0x0C`) follows from stack junk and is not
/// compared. With no owner transform the exe goes on with unwritten stack: only which callee was asked is compared. Floats
/// compare with [`same_f32_bits`].
#[test]
fn fn_004e0ca0_play_wakeup_effect() {
    use mercs2_population::runtime_spawner::EffectTransform;
    let specs = [
        ("miss", include_str!("fn_vectors/004e0ca0_miss.vec"), false, true),
        ("hit", include_str!("fn_vectors/004e0ca0_hit.vec"), true, true),
        ("noxform", include_str!("fn_vectors/004e0ca0_noxform.vec"), false, false),
    ];
    let (mut hits, mut spawns, mut skipped_marker, mut idle, mut owners, mut nan_rows) = (0, 0, 0, 0, 0, 0);
    let mut missing = 0;
    let mut compared = 0;
    for (name, text, marker, given) in specs {
        let v = load(text, "0x004e0ca0");
        let (rows, other) = returned(&v);
        assert_eq!(other, 0, "{name}: every row of the exe run returned");
        assert!(!rows.is_empty());
        for c in rows {
            // inputs: spawner block, source transform (empty when null), the manager word; with no transform then the owner's
            // transform, the hardpoint matrix and the recorded words
            let block = &c.inputs[0];
            let s = spawner_of(block);
            let at = given.then(|| {
                let f = |i: usize| float(&c.inputs[1], 4 * i);
                EffectTransform { position: [f(0), f(1), f(2)], rotation: [f(4), f(5), f(6), f(7)] }
            });
            let (exe, managers, constants) = wakeup_calls(&c.outputs[0]);
            let owner = (!given).then(|| (c.inputs[3].as_slice(), c.inputs[4].as_slice()));
            let mut world = Wakeup { marker, calls: Vec::new(), owner, log: [0; 3] };
            s.play_wakeup_effect(at.as_ref(), &mut world);
            if !given {
                for (i, w) in world.log.iter().enumerate() {
                    assert_eq!(word(&c.outputs[2], 4 * i), *w, "{name} case {}: callee word {i}", c.index);
                }
                owners += usize::from(world.log[0] != 0);
                if world.log[0] != 0 && c.inputs[3][0] == 0 {
                    assert!(world.calls.is_empty(), "{name} case {}: nothing plays with no owner transform", c.index);
                    compared += 1;
                    continue;
                }
                missing += usize::from(world.log[1] != 0 && word(&c.inputs[4], 0) == 0);
            }
            assert_eq!(c.outputs[1], *block, "{name} case {}: the spawner is not written", c.index);
            for m in &managers {
                assert_eq!(*m, word(&c.inputs[2], 0), "{name} case {}: the manager word", c.index);
            }
            for k in &constants {
                match k[3] {
                    0 => assert_eq!(k[..3], [0x9620_FEB7, 0, 0], "{name} case {}: the hit's constants", c.index),
                    _ => assert_eq!(k[..3], [0, 0, 0], "{name} case {}: the spawn's constants", c.index),
                }
            }
            assert_eq!(world.calls.len(), exe.len(), "{name} case {}: the number of calls {:?} vs {:?}", c.index, world.calls, exe);
            let mut nan = false;
            for (p, e) in world.calls.iter().zip(&exe) {
                match (p, e) {
                    (Effect::Hit { position: pp, normal: pn, owner: po }, Effect::Hit { position: ep, normal: en, owner: eo }) => {
                        assert_eq!(po, eo, "{name} case {}: hit owner", c.index);
                        for (a, b) in pp.iter().chain(pn).zip(ep.iter().chain(en)) {
                            assert!(same_f32_bits(*b, *a), "{name} case {}: hit float exe {b:#x} port {a:#x}", c.index);
                            nan |= f32::from_bits(*b).is_nan();
                        }
                        hits += 1;
                    }
                    (Effect::Spawn { effect: pe, at: pa }, Effect::Spawn { effect: ee, at: ea }) => {
                        assert_eq!(pe, ee, "{name} case {}: spawned effect", c.index);
                        for (i, (a, b)) in pa.iter().zip(ea).enumerate() {
                            // Not compared bit for bit: a signalling NaN in the local position through `0x4E3CD0` (see
                            // `fnv_r3_spawner.rs`): `mercs2_core::d3dx::vec3_transform_normal` keeps the other NaN.
                            let local_snan = (0..3).any(|k| {
                                let w = word(block, 4 * k);
                                f32::from_bits(w).is_nan() && w & 0x0040_0000 == 0
                            });
                            if !given && local_snan && i < 3 && f32::from_bits(*b).is_nan() {
                                assert!(f32::from_bits(*a).is_nan(), "{name} case {}: spawn float exe {b:#x} port {a:#x}", c.index);
                                continue;
                            }
                            assert!(same_f32_bits(*b, *a), "{name} case {}: spawn float exe {b:#x} port {a:#x}", c.index);
                        }
                        spawns += 1;
                    }
                    (p, e) => assert_eq!(p, e, "{name} case {}: call", c.index),
                }
            }
            nan_rows += usize::from(nan);
            compared += 1;
            if world.calls.is_empty() {
                idle += 1;
            } else if marker && s.flags & 2 != 0 {
                skipped_marker += 1;
            }
        }
    }
    assert!(compared > 150, "rows compared: {compared}");
    assert!(
        hits > 0 && spawns > 0 && skipped_marker > 0 && idle > 0 && owners > 0 && missing > 0,
        "every branch is reached: {hits} {spawns} {skipped_marker} {idle} {owners} {missing}"
    );
    assert!(nan_rows > 0, "the zero quaternion's NaN row is reached");
}

/// Records what the port reports as unported.
#[derive(Default)]
struct Release {
    unported: Vec<(u32, Vec<u32>)>,
}

impl SpawnerUnits for Release {
    fn health_cur(&mut self, _handle: u32) -> Option<f32> {
        None
    }
    fn rider_seat(&mut self, _handle: u32) -> i32 {
        0
    }
    fn unported(&mut self, va: u32, args: &[u32]) {
        self.unported.push((va, args.to_vec()));
    }
}

/// `FUN_004E0EB0` with `0x4E2C10`, `0x5087E0` and `0x4E2650` stubbed: `RuntimeSpawner::release_unit` on every row of
/// `004e0eb0.vec`. The exe's null spawner is not given. The spawner's identity is the address the stub of `0x4E2650`
/// saw in `esi`; the respawn array's word the exe wrote must be that address.
#[test]
fn fn_004e0eb0_release_unit() {
    let v = load(include_str!("fn_vectors/004e0eb0.vec"), "0x004e0eb0");
    let (rows, other) = returned(&v);
    assert_eq!(other, 0, "every row of the exe run returned");
    assert!(!rows.is_empty());
    let (mut released, mut skipped_seat, mut kept_no_unit, mut queued, mut full, mut traffic) = (0, 0, 0, 0, 0, 0);
    for c in rows {
        // inputs: spawner block, count, cap, items (8 words); outputs: calls, spawner, count, items
        let (block, count, cap) = (&c.inputs[0], word(&c.inputs[1], 0), word(&c.inputs[2], 0));
        let exe = calls(&c.outputs[0], &[1, 1, 1]);
        let id = exe.last().map(|(stub, a)| (*stub, a[0])).expect("the 0x4E2650 stub is always called");
        assert_eq!(id.0, 2, "case {}: the last call is 0x4E2650", c.index);
        let id = id.1;
        let held: Vec<u32> = (0..count as usize).map(|i| word(&c.inputs[3], 4 * i)).collect();
        let mut respawn = RespawnArray { items: held, cap: cap as i32 };
        let mut units = Release::default();
        let mut s = spawner_of(block);
        s.release_unit(id, &mut units, &mut respawn);
        assert_eq!(spawner_block(&s, block), c.outputs[1], "case {}: the block", c.index);
        // the stubs' calls (stub 0 = 0x4E2C10, 1 = 0x5087E0, 2 = 0x4E2650), in order
        let port: Vec<(u32, Vec<u32>)> = units.unported.iter().map(|(va, a)| (*va, a.clone())).collect();
        assert_eq!(port.len(), exe.len(), "case {}: the number of calls", c.index);
        for ((stub, args), (va, port_args)) in exe.iter().zip(&port) {
            let want_va = [0x4E2C10, 0x5087E0, 0x4E2650][*stub as usize];
            assert_eq!(*va, want_va, "case {}: the call order", c.index);
            if *stub == 1 {
                assert_eq!(args, port_args, "case {}: 0x5087E0's unit", c.index);
            } else {
                assert_eq!(args[0], port_args[0], "case {}: the spawner", c.index);
            }
        }
        // the respawn array: the count and the words
        let want_count = word(&c.outputs[2], 0);
        assert_eq!(respawn.items.len() as u32, want_count, "case {}: the respawn count", c.index);
        for (i, w) in respawn.items.iter().enumerate() {
            assert_eq!(*w, word(&c.outputs[3], 4 * i), "case {}: respawn word {i}", c.index);
        }
        let had = word(block, 0x40) != 0;
        if exe.iter().any(|(stub, _)| *stub == 0) {
            released += 1;
            if exe.iter().all(|(stub, _)| *stub != 1) {
                traffic += 1;
            }
        } else if had {
            skipped_seat += 1;
        } else {
            kept_no_unit += 1;
        }
        if want_count > count {
            queued += 1;
        } else {
            full += 1;
        }
    }
    assert!(
        released > 0 && skipped_seat > 0 && kept_no_unit > 0 && queued > 0 && full > 0 && traffic > 0,
        "every branch is reached: {released} {skipped_seat} {kept_no_unit} {queued} {full} {traffic}"
    );
}
