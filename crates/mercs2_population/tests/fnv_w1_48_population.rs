//! The exe's own bytes against the port's public items of `mercs2_population`, for the functions of lane
//! `w1_48_population`. Each test reads the vectors file `mercs2_probe fn-vectors` wrote for one exe function
//! (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds every row's inputs to the port's item and compares every
//! captured output bit for bit.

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

    /// Whether an f32 the exe wrote and one the port computed are the same bits, or the one pair this lane accepts: an
    /// invalid operation (infinity minus infinity, ...) gives `0xFFC00000` on any x86 processor, the exe's value, and
    /// `0x7FC00000` on the arm64 machine the tests run on, for the same Rust. Nothing else is loosened: any other NaN
    /// payload, or the pair the other way round, is a difference (main, 2026-12-22, BRIEF_LANE.md). Used only where a run
    /// with the exact compare failed: Cycle of `004e11f0` and Throttle of `004e0c00`; every other float compares exactly.
    pub fn same_f32_bits(exe: u32, port: u32) -> bool {
        exe == port || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }
}

use mercs2_core::glam::Vec3;
use mercs2_core::random::Lcg;
use mercs2_population::runtime_spawner::RuntimeSpawner;
use support::{float, load, returned, word};

/// The RuntimeSpawner block the exe's functions take (`this`, 0x94 bytes), mapped to the port's fields. Every
/// field the port holds is read from its offset; the bytes between the fields are not the port's and come out of
/// the exe's block as they went in.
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
    put(&mut b, 0x38, s.path);
    put(&mut b, 0x54, s.window_prop);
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

/// `FUN_004E2800`: `RuntimeSpawner::record_skip` on every row of `004e2800.vec`.
#[test]
fn fn_004e2800_record_skip() {
    let v = load(include_str!("fn_vectors/004e2800.vec"), "0x004e2800");
    let (rows, other) = returned(&v);
    assert_eq!(other, 0, "every row of the exe run returned");
    assert!(!rows.is_empty());
    for c in rows {
        let input = &c.inputs[0];
        let mut s = spawner_of(input);
        s.record_skip();
        assert_eq!(spawner_block(&s, input), c.outputs[0], "case {}", c.index);
    }
}

/// `FUN_004E2820`: `RuntimeSpawner::record_spawn` on every row of `004e2820.vec`.
#[test]
fn fn_004e2820_record_spawn() {
    let v = load(include_str!("fn_vectors/004e2820.vec"), "0x004e2820");
    let (rows, other) = returned(&v);
    assert_eq!(other, 0, "every row of the exe run returned");
    assert!(!rows.is_empty());
    for c in rows {
        let input = &c.inputs[0];
        let mut s = spawner_of(input);
        s.record_spawn();
        assert_eq!(spawner_block(&s, input), c.outputs[0], "case {}", c.index);
    }
}

/// The sixteen dwords of a lanes block (the 64-byte heap the lane specs give the LaneData pointer).
fn lanes_of(heap: &[u8]) -> [u32; 16] {
    std::array::from_fn(|k| word(heap, 4 * k))
}

/// `FUN_00500100`: `placer::people_lane` on every row of `00500100.vec`.
#[test]
fn fn_00500100_people_lane() {
    let v = load(include_str!("fn_vectors/00500100.vec"), "0x00500100");
    let (rows, other) = returned(&v);
    assert_eq!(other, 0, "every row of the exe run returned");
    assert!(!rows.is_empty());
    for c in rows {
        // inputs: obj (the LaneData row, 20 bytes), lanes (the 64-byte block its +0x10 points to)
        let got = mercs2_population::placer::people_lane(&lanes_of(&c.inputs[1]));
        assert_eq!(got, c.output_u32(0) as i32, "case {}: eax", c.index);
        assert_eq!(c.outputs[1], c.inputs[0], "case {}: the row is not written", c.index);
    }
}

/// `FUN_00500090`: `placer::vehicle_lane` on every row of `00500090.vec`.
#[test]
fn fn_00500090_vehicle_lane() {
    let v = load(include_str!("fn_vectors/00500090.vec"), "0x00500090");
    let (rows, other) = returned(&v);
    assert_eq!(other, 0, "every row of the exe run returned");
    assert!(!rows.is_empty());
    for c in rows {
        // inputs: from (eax), obj (ecx, 20 bytes), lanes (the 64-byte block its +0x10 points to)
        let from = c.input_u32(0) as i32;
        let got = mercs2_population::placer::vehicle_lane(&lanes_of(&c.inputs[2]), from);
        assert_eq!(got, c.output_u32(0) as i32, "case {}: eax", c.index);
        assert_eq!(c.outputs[1], c.inputs[1], "case {}: the row is not written", c.index);
    }
}

/// `FUN_004E2770`: `RuntimeSpawner::skip_roll` on every row of `004e2770.vec`. The draw is the game's global state
/// (`0x00DFCBAC`): the port's `Lcg` starts from the row's value and its state after the call is the global's.
#[test]
fn fn_004e2770_skip_roll() {
    let v = load(include_str!("fn_vectors/004e2770.vec"), "0x004e2770");
    let (rows, other) = returned(&v);
    assert_eq!(other, 0, "every row of the exe run returned");
    assert!(!rows.is_empty());
    for c in rows {
        let input = &c.inputs[0];
        let s = spawner_of(input);
        let mut rng = Lcg::new(word(&c.inputs[1], 0));
        let got = s.skip_roll(&mut rng);
        // the exe sets AL only (MOV AL,1 / XOR AL,AL) and the caller tests AL
        assert_eq!(got as u32, c.output_u32(1) & 0xFF, "case {}: al", c.index);
        assert_eq!(c.outputs[0], *input, "case {}: the block is not written", c.index);
        assert_eq!(word(&c.outputs[2], 0), rng.state, "case {}: the draw state", c.index);
    }
}

/// `FUN_004E26F0`: `RuntimeSpawner::deactivates_after_spawn` on every row of `004e26f0.vec`, with the draw state as
/// for `skip_roll` (the game's global at `0x00DFCBAC`).
#[test]
fn fn_004e26f0_deactivates_after_spawn() {
    let v = load(include_str!("fn_vectors/004e26f0.vec"), "0x004e26f0");
    let (rows, other) = returned(&v);
    assert_eq!(other, 0, "every row of the exe run returned");
    assert!(!rows.is_empty());
    for c in rows {
        let input = &c.inputs[0];
        let s = spawner_of(input);
        let mut rng = Lcg::new(word(&c.inputs[1], 0));
        let got = s.deactivates_after_spawn(&mut rng);
        // the exe sets AL only (MOV AL,1 / SETZ AL) and clobbers DL; the caller tests AL
        assert_eq!(got as u32, c.output_u32(1) & 0xFF, "case {}: al", c.index);
        assert_eq!(c.outputs[0], *input, "case {}: the block is not written", c.index);
        assert_eq!(word(&c.outputs[2], 0), rng.state, "case {}: the draw state", c.index);
    }
}

/// `FUN_004E11F0`: `RuntimeSpawner::cycle_countdown` on every row of `004e11f0.vec`. The door request the exe posts
/// (`CALL 0x4E57D0`, whose body reads `fs:[2Ch]`) is not modelled by the harness: every row where the port posts a door
/// request ends `fault` at 0x004E57DD unless the spec pokes the slot to a RET, which it does: every row returns and the
/// posted struct (`[1, owner, door, 0]`) is read from the stack window and compared on every row.
#[test]
fn fn_004e11f0_cycle_countdown() {
    let v = load(include_str!("fn_vectors/004e11f0.vec"), "0x004e11f0");
    let (rows, other) = returned(&v);
    assert_eq!(other, 0, "every row of the exe run returned (the post slot is poked to a RET)");
    assert!(!rows.is_empty());
    let mut posted = 0usize;
    for c in rows {
        let input = &c.inputs[0];
        let mut s = spawner_of(input);
        let (running, door) = s.cycle_countdown(c.input_f32(1));
        posted += usize::from(door.is_some());
        let have = spawner_block(&s, input);
        let want = &c.outputs[0];
        // only the Cycle float is written; the rest of the block compares as bytes
        assert_eq!(have[..0x5C], want[..0x5C], "case {}: the block before Cycle", c.index);
        assert_eq!(have[0x60..], want[0x60..], "case {}: the block after Cycle", c.index);
        assert!(support::same_f32_bits(word(want, 0x5C), word(&have, 0x5C)), "case {}: Cycle", c.index);
        assert_eq!(c.output_u32(1), running as u32, "case {}: eax", c.index);
        // [esp+8] at entry is STACK_TOP - 0x10 = 0x0F0EFFF0 (the harness's STACK_TOP is 0x0F0F0000): the struct the exe
        // writes: the constant 1, owner, door, and the byte 0 at +0xC.
        let want_struct = match door {
            Some(d) => {
                let mut m = vec![0u8; 16];
                m[0..4].copy_from_slice(&1u32.to_le_bytes());
                m[4..8].copy_from_slice(&d.owner.to_le_bytes());
                m[8..12].copy_from_slice(&d.door.to_le_bytes());
                m
            }
            None => vec![0u8; 16],
        };
        assert_eq!(c.outputs[2], want_struct, "case {}: the door request struct", c.index);
    }
    assert!(posted > 0, "the rows must reach the door post");
}

/// `FUN_004E38D0`: `RuntimeSpawner::in_active_range` on every row of `004e38d0.vec`. The anchors are the one array at
/// `0x01796530` (`[0..cameras_n]` is the cameras list, `[3..3 + players_n]` the players list: the exe's players base
/// `0x01796554` is entry 3).
#[test]
fn fn_004e38d0_in_active_range() {
    let v = load(include_str!("fn_vectors/004e38d0.vec"), "0x004e38d0");
    let (rows, other) = returned(&v);
    assert_eq!(other, 0, "every row of the exe run returned");
    assert!(!rows.is_empty());
    for c in rows {
        let input = &c.inputs[1];
        let s = spawner_of(input);
        let pos = Vec3::new(float(&c.inputs[0], 0), float(&c.inputs[0], 4), float(&c.inputs[0], 8));
        let a = &c.inputs[4];
        let anchors: Vec<Vec3> = (0..8)
            .map(|k| Vec3::new(float(a, 12 * k), float(a, 12 * k + 4), float(a, 12 * k + 8)))
            .collect();
        let n_cam = word(&c.inputs[2], 0) as usize;
        let n_pl = word(&c.inputs[3], 0) as usize;
        let got = s.in_active_range(pos, &anchors[..n_cam], &anchors[3..3 + n_pl]);
        // the exe sets AL only (MOV EAX,1 / XOR EAX,EAX / the JC returns) and the caller tests AL
        assert_eq!(got as u32, c.output_u32(1) & 0xFF, "case {}: al", c.index);
        assert_eq!(c.outputs[0], *input, "case {}: the block is not written", c.index);
        assert_eq!(c.outputs[2], c.inputs[2], "case {}: the cameras count is not written", c.index);
    }
}

/// `FUN_004E0C00`: `RuntimeSpawner::throttle` on every row of `004e0c00.vec`. `dt` is the inout float (its after-value is
/// captured as `outputs[1]`), AL is `outputs[2]`, and the draw state is the game's global (`outputs[3]`, `0x00DFCBAC`).
#[test]
fn fn_004e0c00_throttle() {
    let v = load(include_str!("fn_vectors/004e0c00.vec"), "0x004e0c00");
    let (rows, other) = returned(&v);
    assert_eq!(other, 0, "every row of the exe run returned");
    assert!(!rows.is_empty());
    for c in rows {
        let input = &c.inputs[0];
        let mut s = spawner_of(input);
        let mut dt = c.input_f32(1);
        let mut rng = Lcg::new(word(&c.inputs[2], 0));
        let got = s.throttle(&mut dt, &mut rng);
        let have = spawner_block(&s, input);
        // the exe writes Throttle (0x64) and ThrottleAcc (0x68) only; the port's block is the same bytes elsewhere
        assert_eq!(have[..0x64], c.outputs[0][..0x64], "case {}: the block before Throttle", c.index);
        assert_eq!(have[0x6C..], c.outputs[0][0x6C..], "case {}: the block after ThrottleAcc", c.index);
        assert!(support::same_f32_bits(word(&c.outputs[0], 0x64), word(&have, 0x64)), "case {}: Throttle", c.index);
        assert_eq!(word(&c.outputs[0], 0x68), word(&have, 0x68), "case {}: ThrottleAcc", c.index);
        assert_eq!(word(&c.outputs[1], 0), dt.to_bits(), "case {}: dt", c.index);
        // the exe sets AL only (MOV AL,1 / XOR AL,AL); the caller tests AL
        assert_eq!(got as u32, c.output_u32(2) & 0xFF, "case {}: al", c.index);
        assert_eq!(word(&c.outputs[3], 0), rng.state, "case {}: the draw state", c.index);
    }
}

/// The bytes the harness fills an out argument with before the call (`cdcdcdcd` in the vectors): an out the exe does not write
/// keeps them.
const OUT_FILL: [u8; 4] = [0xCD; 4];

/// `FUN_00502650`: `placer::lane_select` on every row of `00502650.vec`. Inputs: side (arg0), along (arg1), lo (arg2, 4 f32),
/// the three out arguments (lane, direction, outside: no input), hi (eax, 4 f32), the lanes block (edi, 64 bytes), x (xmm0).
/// Outputs: the block (unchanged), AL, then the three outs. An out the port does not write (a miss leaves lane and direction,
/// a hit leaves outside) must still hold the fill.
#[test]
fn fn_00502650_lane_select() {
    let v = load(include_str!("fn_vectors/00502650.vec"), "0x00502650");
    let (rows, other) = returned(&v);
    assert_eq!(other, 0, "every row of the exe run returned");
    assert!(!rows.is_empty());
    for c in rows {
        let lanes = lanes_of(&c.inputs[7]);
        let lo: [f32; 4] = std::array::from_fn(|k| float(&c.inputs[2], 4 * k));
        let hi: [f32; 4] = std::array::from_fn(|k| float(&c.inputs[6], 4 * k));
        // the exe tests the side argument as a byte (`CMP byte ptr [esp+0x10],0`)
        let negative = (c.input_u32(0) as u8) != 0;
        let got = mercs2_population::placer::lane_select(&lanes, &lo, &hi, c.input_f32(8), negative, c.input_f32(1));
        assert_eq!(c.outputs[0], c.inputs[7], "case {}: the lanes block is not written", c.index);
        // AL: the hit answer
        assert_eq!(got.hit.is_some() as u32, c.output_u32(1) & 0xFF, "case {}: al", c.index);
        match got.hit {
            Some((lane, direction)) => {
                assert_eq!(word(&c.outputs[2], 0), lane as u32, "case {}: lane", c.index);
                assert_eq!(word(&c.outputs[3], 0), direction as u32, "case {}: direction", c.index);
            }
            None => {
                assert_eq!(c.outputs[2], OUT_FILL, "case {}: lane is not written", c.index);
                assert_eq!(c.outputs[3], OUT_FILL, "case {}: direction is not written", c.index);
            }
        }
        match got.outside {
            Some(o) => assert_eq!(word(&c.outputs[4], 0), o.to_bits(), "case {}: outside", c.index),
            None => assert_eq!(c.outputs[4], OUT_FILL, "case {}: outside is not written", c.index),
        }
    }
}

/// `FUN_004DF3B0`: `placer::lane_bounds` on every row of `004df3b0.vec`. Inputs: mask, lo (outs, no input), the lanes block
/// (ecx, 64 bytes), hi (edi, out). Outputs: the block (unchanged), AL (1), the mask bytes, lo (4 f32), hi (4 f32). The exe
/// writes all four lanes' mask, lo and hi on every path, so no out keeps the harness fill.
#[test]
fn fn_004df3b0_lane_bounds() {
    let v = load(include_str!("fn_vectors/004df3b0.vec"), "0x004df3b0");
    let (rows, other) = returned(&v);
    assert_eq!(other, 0, "every row of the exe run returned");
    assert!(!rows.is_empty());
    for c in rows {
        let (mask, lo, hi) = mercs2_population::placer::lane_bounds(&lanes_of(&c.inputs[2]));
        assert_eq!(c.outputs[0], c.inputs[2], "case {}: the lanes block is not written", c.index);
        // AL: the function returns 1 with every pointer non-null
        assert_eq!(c.output_u32(1) & 0xFF, 1, "case {}: al", c.index);
        let want_mask: Vec<u8> = mask.to_vec();
        assert_eq!(c.outputs[2], want_mask, "case {}: the mask bytes", c.index);
        for k in 0..4 {
            assert_eq!(word(&c.outputs[3], 4 * k), lo[k].to_bits(), "case {}: lo[{k}]", c.index);
            assert_eq!(word(&c.outputs[4], 4 * k), hi[k].to_bits(), "case {}: hi[{k}]", c.index);
        }
    }
}

/// `FUN_004DFF10`: `placer::route_candidates` on every row of `004dff10.vec` and of `004dff10_cap.vec` (the 0x80 cap). Inputs: the route list (0, 2096 bytes: count at
/// +0, start at +4, length at +8, forward at +0xC, entries of 16 bytes at +0x10, order dwords at +0x810), the four out arrays
/// (1..4, no input), the key (5, f32). Outputs: road, t, heading and side, each 128 bytes (32 dwords) in capture order. The
/// exe's arrays hold the candidates the port returns, and every slot past them keeps the harness fill.
#[test]
fn fn_004dff10_route_candidates() {
    use mercs2_population::placer::{RouteEntry, RouteList, ROUTE_CAP};
    // `004dff10.vec`: lists of 8 entries, out arrays of 32 dwords. `004dff10_cap.vec`: lists of up to 128 entries and out
    // arrays of 128 dwords, so the exe's two tests of the count against 0x80 (0x4DFF54, 0x4E002B) are reached.
    let mut with_candidates = 0usize;
    let mut most = 0usize;
    for (text, slots) in [
        (include_str!("fn_vectors/004dff10.vec"), 32usize),
        (include_str!("fn_vectors/004dff10_cap.vec"), ROUTE_CAP),
    ] {
    let v = load(text, "0x004dff10");
    let (rows, other) = returned(&v);
    assert_eq!(other, 0, "every row of the exe run returned");
    assert!(!rows.is_empty());
    for c in rows {
        let b = &c.inputs[0];
        let count = word(b, 0) as usize;
        let list = RouteList {
            start: float(b, 4),
            length: float(b, 8),
            forward: word(b, 0xC),
            entries: (0..count)
                .map(|i| {
                    let base = 0x10 + 16 * i;
                    RouteEntry {
                        from: float(b, base),
                        to: float(b, base + 4),
                        road: word(b, base + 8),
                        b12: b[base + 12],
                        dir: b[base + 13],
                        heading: u16::from_le_bytes([b[base + 14], b[base + 15]]) as i16,
                    }
                })
                .collect(),
            order: (0..count).map(|k| word(b, 0x810 + 4 * k)).collect(),
        };
        let got = mercs2_population::placer::route_candidates(&list, c.input_f32(5)).expect("route list is well formed");
        with_candidates += usize::from(!got.is_empty());
        most = most.max(got.len());
        for j in 0..4 {
            assert_eq!(c.outputs[j].len(), 4 * slots, "case {}: out array {j} is {slots} dwords", c.index);
        }
        assert!(got.len() <= slots, "case {}: {} candidates do not fit the exe's arrays", c.index, got.len());
        for (k, cand) in got.iter().enumerate() {
            assert_eq!(word(&c.outputs[0], 4 * k), cand.road, "case {}: road {k}", c.index);
            assert_eq!(word(&c.outputs[1], 4 * k), cand.t.to_bits(), "case {}: t {k}", c.index);
            assert_eq!(word(&c.outputs[2], 4 * k), cand.heading as u32, "case {}: heading {k}", c.index);
            assert_eq!(word(&c.outputs[3], 4 * k), cand.side as u32, "case {}: side {k}", c.index);
        }
        for k in got.len()..slots {
            for j in 0..4 {
                assert_eq!(c.outputs[j][4 * k..4 * k + 4], OUT_FILL, "case {}: out {j} slot {k} is not written", c.index);
            }
        }
    }
    }
    assert!(with_candidates > 0, "the rows must reach the candidate path (none of them gave a candidate)");
    assert_eq!(most, ROUTE_CAP, "the cap rows must reach the cap of {ROUTE_CAP} candidates");
}
