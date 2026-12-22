//! The lane r2_search's public items against the exe's own bytes: each test reads the vectors file that `mercs2_probe
//! fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the same inputs to the
//! port's item, and compares what the exe captured bit for bit.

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

    /// The cases that returned, and how many did not.
    pub fn returned(v: &Vectors) -> (Vec<&Case>, usize) {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        let other = v.cases.len() - ok.len();
        (ok, other)
    }

    /// The little-endian word at `off` of a captured buffer.
    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// The vector at `off` of a captured buffer.
    pub fn vec3(b: &[u8], off: usize) -> mercs2_core::glam::Vec3 {
        mercs2_core::glam::Vec3::new(f32::from_bits(word(b, off)), f32::from_bits(word(b, off + 4)), f32::from_bits(word(b, off + 8)))
    }

    /// Whether the exe's float output word `exe` and the port's `port` agree. Bit for bit, with one exception: the NaN an
    /// invalid operation gives (`0·∞`, `∞−∞`, `0/0`, the root of a negative) is `0xFFC00000` on any x86 processor, which is
    /// what the exe gives, and `0x7FC00000` on the arm64 machine the tests run on, for the same Rust. So the exe's
    /// `0xFFC00000` and the port's `0x7FC00000` compare equal, and nothing else is loosened: any other NaN payload, or the
    /// pair the other way round, differs (main, 2026-12-22).
    pub fn same_f32(exe: u32, port: f32) -> bool {
        exe == port.to_bits() || (exe == 0xFFC0_0000 && port.to_bits() == 0x7FC0_0000)
    }
}

use mercs2_ai::search::{nearest_on_line, point_segment_distance_squared, record_fit, within_cone, within_facing};
use support::{load, returned, same_f32, vec3, word};

/// `0x583480`: the squared distance of a point from a segment. Every branch is reached: the dot not above 0 (case 0 and the
/// rows behind the start), between the ends, beyond the end, and the unordered rows (an infinity or a NaN in the numbers).
#[test]
fn fn_00583480_point_segment_distance_squared() {
    let v = load(include_str!("fn_vectors/00583480.vec"), "0x00583480");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (181, 0));
    let (mut behind, mut between, mut beyond) = (0, 0, 0);
    for c in ok {
        let (b, a, s) = (vec3(&c.inputs[0], 0), vec3(&c.inputs[1], 0), vec3(&c.inputs[2], 0));
        let got = point_segment_distance_squared(a, b, s);
        assert!(same_f32(c.output_u32(0), got), "case {}: exe {:#x} port {:#x}", c.index, c.output_u32(0), got.to_bits());
        let (d, e) = (b - s, a - s);
        let dot = (d.x * e.x + d.z * e.z) + d.y * e.y;
        let length = (d.x * d.x + d.z * d.z) + d.y * d.y;
        if dot <= 0.0 {
            behind += 1;
        } else if length > dot {
            between += 1;
        } else {
            beyond += 1;
        }
    }
    assert!(behind > 5 && between > 5 && beyond > 5, "branches reached: behind {behind} between {between} beyond {beyond}");
}

/// `0x583740`: the point of a line nearest to a point. The direction of length 0 (case 0) and the rest are both reached.
#[test]
fn fn_00583740_nearest_on_line() {
    let v = load(include_str!("fn_vectors/00583740.vec"), "0x00583740");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (182, 0));
    let (mut flat, mut line) = (0, 0);
    for c in ok {
        let (d, p, o) = (vec3(&c.inputs[0], 0), vec3(&c.inputs[1], 0), vec3(&c.inputs[2], 0));
        if (d.x * d.x + d.y * d.y) + d.z * d.z > 0.0 {
            line += 1;
        } else {
            flat += 1;
        }
        let got = nearest_on_line(d, p, o);
        let out = &c.outputs[0];
        for (i, g) in [got.x, got.y, got.z].into_iter().enumerate() {
            let exe = word(out, 4 * i);
            assert!(same_f32(exe, g), "case {} word {i}: exe {exe:#x} port {:#x}", c.index, g.to_bits());
        }
    }
    assert!(flat >= 1 && line > 5, "branches reached: length not above 0 {flat}, above {line}");
}

/// `0x583920`: how well one record fits another. Every branch of the weights and of the picker is reached (the cases are
/// named in the spec's comments).
#[test]
fn fn_00583920_record_fit() {
    let v = load(include_str!("fn_vectors/00583920.vec"), "0x00583920");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (160, 0));
    // [first weight: unset, equal, unequal], [second weight: unset, equal, unequal], [picker: out of range, pair 0, pair > 0]
    let (mut first, mut second, mut pick) = ([0; 3], [0; 3], [0; 3]);
    for c in ok {
        let words = |b: &[u8]| [word(b, 0), word(b, 4), word(b, 8)];
        let (a, b) = (words(&c.inputs[0]), words(&c.inputs[1]));
        let got = record_fit(a, b);
        assert_eq!(c.output_u32(0), got.to_bits(), "case {}", c.index);
        let class = |x: u32, y: u32| if (x as i32) <= 1 || (y as i32) <= 1 { 0 } else if x == y { 1 } else { 2 };
        first[class(a[0], b[0])] += 1;
        second[class(a[1], b[1])] += 1;
        let k = b[2].wrapping_sub(1);
        pick[if k > 3 { 0 } else if (a[2] >> (2 * k)) & 3 == 0 { 1 } else { 2 }] += 1;
    }
    for (name, counts) in [("first", first), ("second", second), ("pick", pick)] {
        assert!(counts.iter().all(|&n| n > 0), "{name} weight branches reached: {counts:?}");
    }
}

/// The low byte of the exe's `eax`: a bool is in `al`, and the rest of the register is what the function left there.
fn al(c: &mercs2_formats::fn_vectors::Case) -> bool {
    c.output_u32(0) & 0xFF != 0
}

/// `0x583E90`: whether a point lies within a cone, over the whole float range (zeros, infinities, NaNs, huge angles) and over
/// a range where the answer is both (`_b`).
#[test]
fn fn_00583e90_within_cone() {
    for (file, text, rows) in [("0x00583e90", include_str!("fn_vectors/00583e90.vec"), 223), ("0x00583e90", include_str!("fn_vectors/00583e90_b.vec"), 301)] {
        let v = load(text, file);
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (rows, 0));
        let (mut yes, mut no) = (0, 0);
        for c in ok {
            let (b, a, cone) = (vec3(&c.inputs[0], 0), vec3(&c.inputs[1], 0), vec3(&c.inputs[2], 0));
            let got = within_cone(a, b, cone, c.input_f32(3));
            assert_eq!(al(c), got, "case {}", c.index);
            if got {
                yes += 1;
            } else {
                no += 1;
            }
        }
        assert!(yes > 5 && no > 5, "{file}: true {yes} false {no}");
    }
}

/// `0x583F90`: whether a point lies within an angle of the way an object faces; the same two vectors files as above.
#[test]
fn fn_00583f90_within_facing() {
    for (text, rows) in [(include_str!("fn_vectors/00583f90.vec"), 246), (include_str!("fn_vectors/00583f90_b.vec"), 301)] {
        let v = load(text, "0x00583f90");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (rows, 0));
        let (mut yes, mut no) = (0, 0);
        for c in ok {
            let obj = &c.inputs[0];
            let f = |o: usize| f32::from_bits(word(obj, o));
            let got = within_facing(vec3(obj, 0), [f(0x10), f(0x14), f(0x18), f(0x1C)], vec3(&c.inputs[1], 0), c.input_f32(2));
            assert_eq!(al(c), got, "case {}", c.index);
            if got {
                yes += 1;
            } else {
                no += 1;
            }
        }
        assert!(yes > 5 && no > 5, "true {yes} false {no}");
    }
}
