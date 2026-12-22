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
}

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
        wakeup_effect: word(b, 0x3C),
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
