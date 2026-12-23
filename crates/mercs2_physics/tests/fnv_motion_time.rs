//! `0x896B00` and `0x896E60` (a body's transform at a time of its sweep), and the time-of-impact
//! functions `0x918E40`, `0x919010` and `0x9191E0` above them, against the exe's own bytes.

use mercs2_physics::hkp::convex_agent::{toi_pose, toi_root, toi_search, ToiBracket, ToiHit, ToiPair, ToiTarget};
use mercs2_physics::hkp::motion::Motion;

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    pub fn vectors(text: &str, function: &str, rows: usize) -> Vec<Case> {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert_eq!(v.cases.len(), rows, "row count");
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row returned");
        v.cases
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    pub fn float(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }
}

use support::{float, vectors, word};

const ROWS_896B00: usize = 696;
const ROWS_896E60: usize = 710;

/// The motion whose sweep is the bytes at `motion + 0x40`: com0, com1, rot0, rot1, comLocal (0x4C bytes, or
/// 0x50 with comLocal's w lane).
fn motion(state: &[u8]) -> Motion {
    let lanes = |at: usize| -> [f32; 4] { core::array::from_fn(|k| float(state, at + 4 * k)) };
    let mut m = Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0, 0, 0);
    m.com0 = lanes(0x00);
    m.com1 = lanes(0x10);
    m.rot0 = lanes(0x20);
    m.rot1 = lanes(0x30);
    let w = if state.len() >= 0x50 { float(state, 0x4C) } else { 0.0 };
    m.com_local = [float(state, 0x40), float(state, 0x44), float(state, 0x48), w];
    m
}

fn differing(exe: &[u8], port: &[f32; 16]) -> Option<String> {
    (0..16)
        .find(|&k| word(exe, 4 * k) != port[k].to_bits())
        .map(|k| format!("lane {k}: exe {:#010x} port {:#010x}", word(exe, 4 * k), port[k].to_bits()))
}

#[test]
fn fn_00896b00_transform_at_a_time() {
    let cases = vectors(include_str!("fn_vectors/00896b00.vec"), "0x00896b00", ROWS_896B00);
    let bad: Vec<String> = cases
        .iter()
        .filter_map(|c| {
            let got = motion(&c.inputs[0]).transform_at(float(&c.inputs[1], 0));
            differing(&c.outputs[0], &got).map(|d| format!("case {}: {d}", c.index))
        })
        .collect();
    assert!(bad.is_empty(), "{} rows differ, first: {:?}", bad.len(), &bad[..bad.len().min(8)]);
}

#[test]
fn fn_00896e60_transform_after_a_step() {
    let cases = vectors(include_str!("fn_vectors/00896e60.vec"), "0x00896e60", ROWS_896E60);
    let bad: Vec<String> = cases
        .iter()
        .filter_map(|c| {
            let got = motion(&c.inputs[0]).transform_after(float(&c.inputs[1], 0), float(&c.inputs[2], 0));
            differing(&c.outputs[0], &got).map(|d| format!("case {}: {d}", c.index))
        })
        .collect();
    assert!(bad.is_empty(), "{} rows differ, first: {:?}", bad.len(), &bad[..bad.len().min(8)]);
}

const ROWS_918E40: usize = 305;
const ROWS_919010: usize = 266;
const ROWS_9191E0: usize = 414;
/// The vertex buffer of the specs: four vertices of 16 bytes.
const MAX_VERTICES: u32 = 4;

fn lanes(b: &[u8], at: usize) -> [f32; 4] {
    core::array::from_fn(|k| float(b, at + 4 * k))
}

/// The two motions of a record: each state's sweep is at `+0x40`.
fn sweeps(a: &[u8], b: &[u8]) -> (Motion, Motion) {
    (motion(&a[0x40..]), motion(&b[0x40..]))
}

/// The record at `record` (0x84 bytes) over the two motions and the step `{start, _, length}`.
fn pair<'a>(record: &[u8], motions: &'a (Motion, Motion), step: &[u8]) -> ToiPair<'a> {
    ToiPair {
        motion_a: &motions.0,
        motion_b: &motions.1,
        radius_sum: float(record, 0x14),
        acceleration: float(record, 0x18),
        inv_acceleration: float(record, 0x1C),
        normal_b: lanes(record, 0x20),
        point_b: lanes(record, 0x30),
        start_time: float(step, 0),
        delta_time: float(step, 8),
        max_speed: float(record, 0x44),
        linear_velocity: lanes(record, 0x50),
        angular_a: lanes(record, 0x60),
        angular_b: lanes(record, 0x70),
        start_fraction: float(record, 0x80),
    }
}

fn target(b: &[u8]) -> ToiTarget {
    ToiTarget { separation: float(b, 0x00), floor: float(b, 0x04), min_step: float(b, 0x08), tolerance: float(b, 0x10) }
}

/// The 0x20-byte output with the port's fraction and point over the preset bytes.
fn hit_bytes(preset: &[u8], hit: ToiHit) -> Vec<u8> {
    let mut out = preset.to_vec();
    out[0..4].copy_from_slice(&hit.fraction.to_le_bytes());
    for k in 0..4 {
        out[0x10 + 4 * k..0x14 + 4 * k].copy_from_slice(&hit.point[k].to_le_bytes());
    }
    out
}

fn preset_hit(b: &[u8]) -> ToiHit {
    ToiHit { fraction: float(b, 0), point: lanes(b, 0x10) }
}

/// The float an 80-bit `st0` holds, which `fld dword` put there: its sign, exponent and top 23 fraction bits.
fn single_of_extended(b: &[u8]) -> u32 {
    let mantissa = u64::from_le_bytes(core::array::from_fn(|k| b[k]));
    let top = u16::from_le_bytes([b[8], b[9]]);
    let sign = u32::from(top >> 15) << 31;
    let exponent = i32::from(top & 0x7FFF);
    let fraction = ((mantissa << 1) >> 41) as u32;
    match exponent {
        0 => sign,
        0x7FFF => sign | 0x7F80_0000 | fraction,
        e if e - 16383 >= -126 => sign | (((e - 16383 + 127) as u32) << 23) | fraction,
        e => sign | (mantissa >> (63 - 23 + (-126 - (e - 16383)))) as u32,
    }
}

fn words_differ(exe: &[u8], port: &[u8]) -> Option<String> {
    assert_eq!(exe.len(), port.len(), "output size");
    (0..exe.len() / 4).find(|&k| word(exe, 4 * k) != word(port, 4 * k)).map(|k| format!("+{:#x}: exe {:#010x} port {:#010x}", 4 * k, word(exe, 4 * k), word(port, 4 * k)))
}

/// Whether any float of the given inputs (index, bytes) is a signalling NaN: exponent all ones, fraction not
/// zero, its top bit clear. The record's pointer and count words are not NaN patterns.
fn signalling_row(c: &mercs2_formats::fn_vectors::Case, inputs: &[(usize, usize)]) -> bool {
    inputs.iter().any(|&(i, len)| (0..len / 4).any(|k| {
        let b = word(&c.inputs[i], 4 * k);
        b & 0x7FC0_0000 == 0x7F80_0000 && b & 0x003F_FFFF != 0
    }))
}

/// The exe's words with the top fraction bit set in every NaN. The harness's emulator keeps a signalling NaN
/// through `fld dword`; a processor quiets it at the load, and the port follows the processor. For rows of
/// [`signalling_row`] only.
fn quieted_words(b: &[u8]) -> Vec<u8> {
    b.as_chunks::<4>()
        .0
        .iter()
        .flat_map(|w| {
            let v = u32::from_le_bytes(*w);
            let nan = v & 0x7F80_0000 == 0x7F80_0000 && v & 0x007F_FFFF != 0;
            (if nan { v | 0x0040_0000 } else { v }).to_le_bytes()
        })
        .collect()
}

fn assert_no_rows(bad: Vec<String>) {
    assert!(bad.is_empty(), "{} rows differ, first: {:?}", bad.len(), &bad[..bad.len().min(8)]);
}

#[test]
fn fn_00918e40_pose_at_a_fraction() {
    let cases = vectors(include_str!("fn_vectors/00918e40.vec"), "0x00918e40", ROWS_918E40);
    let bad = cases.iter().filter_map(|c| {
        // record, fraction, out, state a, state b, step
        let motions = sweeps(&c.inputs[3], &c.inputs[4]);
        let pose = toi_pose(&pair(&c.inputs[0], &motions, &c.inputs[5]), float(&c.inputs[1], 0));
        let lanes4 = [pose.plane, pose.point, pose.linear_velocity, pose.angular_a, pose.angular_b, pose.center_a, pose.center_b];
        let got: Vec<u8> = [pose.world_from_a, pose.world_from_b, pose.a_t_b].iter().flatten().chain(lanes4.iter().flatten()).flat_map(|x| x.to_le_bytes()).collect();
        let exe = if signalling_row(c, &[(0, 0x84), (1, 4)]) { quieted_words(&c.outputs[0]) } else { c.outputs[0].clone() };
        words_differ(&exe, &got).map(|d| format!("case {}: {d}", c.index))
    });
    assert_no_rows(bad.collect());
}

#[test]
fn fn_00919010_root_between_two_fractions() {
    let cases = vectors(include_str!("fn_vectors/00919010.vec"), "0x00919010", ROWS_919010);
    let bad = cases.iter().filter_map(|c| {
        // record, target, vertex, t0, t1, f0, f1, unused, out, state a, state b, step
        let motions = sweeps(&c.inputs[9], &c.inputs[10]);
        let p = pair(&c.inputs[0], &motions, &c.inputs[11]);
        let f = |i: usize| float(&c.inputs[i], 0);
        let mut hit = preset_hit(&c.inputs[8]);
        let got = toi_root(&p, &target(&c.inputs[1]), &lanes(&c.inputs[2], 0), ToiBracket { t0: f(3), t1: f(4), f0: f(5), f1: f(6) }, &mut hit);
        let answer = (single_of_extended(&c.outputs[0]) != got.to_bits()).then(|| format!("st0: exe {:#010x} port {:#010x}", single_of_extended(&c.outputs[0]), got.to_bits()));
        answer.or_else(|| words_differ(&c.outputs[1], &hit_bytes(&c.inputs[8], hit))).map(|d| format!("case {}: {d}", c.index))
    });
    assert_no_rows(bad.collect());
}

#[test]
fn fn_009191e0_search_over_the_vertices() {
    let cases = vectors(include_str!("fn_vectors/009191e0.vec"), "0x009191e0", ROWS_9191E0);
    let bad = cases.iter().filter_map(|c| {
        // record, target, out, vertices, state a, state b, step
        let motions = sweeps(&c.inputs[4], &c.inputs[5]);
        let count = word(&c.inputs[0], 0x0C);
        assert!(count <= MAX_VERTICES, "case {}: {count} vertices", c.index);
        let mut vertices: Vec<[f32; 4]> = (0..MAX_VERTICES as usize).map(|i| lanes(&c.inputs[3], 16 * i)).collect();
        let mut hit = preset_hit(&c.inputs[2]);
        toi_search(&pair(&c.inputs[0], &motions, &c.inputs[6]), &target(&c.inputs[1]), &mut vertices[..count as usize], &mut hit);
        // Vertices past the count are not loaded by the function: they keep the row's bytes.
        let mut list: Vec<u8> = vertices[..count as usize].iter().flatten().flat_map(|x| x.to_le_bytes()).collect();
        list.extend_from_slice(&c.inputs[3][list.len()..]);
        let list = words_differ(&c.outputs[0], &list).map(|d| format!("vertices {d}"));
        list.or_else(|| words_differ(&c.outputs[1], &hit_bytes(&c.inputs[2], hit))).map(|d| format!("case {}: {d}", c.index))
    });
    assert_no_rows(bad.collect());
}

/// The exe's two functions on one state and time with dt = 0: they give different transforms where
/// `0x896E60`'s store of `time − com0.w` rounds, and each port entry follows its own.
#[test]
fn fn_00896b00_and_00896e60_round_the_fraction_differently() {
    let at = vectors(include_str!("fn_vectors/00896b00.vec"), "0x00896b00", ROWS_896B00);
    let after = vectors(include_str!("fn_vectors/00896e60.vec"), "0x00896e60", ROWS_896E60);
    let mut same_input = 0;
    let mut apart = 0;
    for a in &at {
        let step = after.iter().find(|b| b.inputs[0] == a.inputs[0] && b.inputs[1] == a.inputs[1] && word(&b.inputs[2], 0) == 0);
        let Some(b) = step else { continue };
        same_input += 1;
        if a.outputs[0] != b.outputs[0] {
            apart += 1;
            let m = motion(&a.inputs[0]);
            let time = float(&a.inputs[1], 0);
            assert_eq!(differing(&a.outputs[0], &m.transform_at(time)), None, "case {}", a.index);
            assert_eq!(differing(&b.outputs[0], &m.transform_after(time, 0.0)), None, "case {}", b.index);
        }
    }
    assert!(same_input >= 5 && apart > 0, "{same_input} shared inputs, {apart} with different answers");
    eprintln!("{same_input} shared inputs, {apart} with different answers");
}
