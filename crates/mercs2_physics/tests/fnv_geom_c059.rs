//! Job geom_c059: the exe's own bytes (`tests/fn_vectors/<va>.vec`, run by `mercs2_probe fn-vectors`) against the port's
//! public items.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }
    pub fn all_returned(v: &Vectors) -> Vec<&Case> {
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
        }
        v.cases.iter().collect()
    }
    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }
    /// The signalling-NaN rule (BRIEF_LANE.md "Signalling NaNs"): on a row where a float input is a signalling NaN, the
    /// top fraction bit of every NaN float output is set on both sides before the comparison. The emulator keeps an SNaN's
    /// bits through `fld m32`; a real x87 quiets them (Intel's manual, INFERRED, not run on hardware).
    pub fn is_signalling(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 && bits & 0x0040_0000 == 0
    }
    pub fn quieted(bits: u32) -> u32 {
        if bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 {
            bits | 0x0040_0000
        } else {
            bits
        }
    }
    /// The x87 `st0` a row captures (ten bytes: the 64-bit significand, then sign and 15-bit exponent) as the
    /// single-precision bits it holds. The function stores its answer as an f32 and reloads it, so the value is exact.
    pub fn st0_f32_bits(b: &[u8]) -> u32 {
        let mant = u64::from_le_bytes(b[0..8].try_into().expect("eight mantissa bytes"));
        let se = u16::from_le_bytes([b[8], b[9]]);
        let sign = u32::from(se >> 15) << 31;
        let exp = i32::from(se & 0x7FFF);
        if exp == 0x7FFF {
            if mant << 1 == 0 {
                return sign | 0x7F80_0000;
            }
            let fraction = ((mant >> 40) as u32) & 0x7F_FFFF;
            assert!(fraction != 0, "a NaN keeps a fraction in single precision");
            return sign | 0x7F80_0000 | fraction;
        }
        if mant == 0 {
            return sign;
        }
        let e = exp - 16383;
        if (-126..=127).contains(&e) {
            assert_eq!(mant & ((1 << 40) - 1), 0, "the value is exact in single precision");
            return sign | (((e + 127) as u32) << 23) | (((mant >> 40) as u32) & 0x7F_FFFF);
        }
        let s = -(e + 86);
        assert!((1..64).contains(&s), "the value is exact in single precision");
        assert_eq!(mant & ((1 << s) - 1), 0, "the value is exact in single precision");
        sign | ((mant >> s) as u32)
    }
}

use mercs2_physics::hkp::geometry::{edge_pairs, planar_face_plane, pseudo_angle};

/// `0x938520` (`FUN_00938520`), cdecl `(out, edges, e3, e4, e5, e6, planeA, planeB)`: the byte at `out` is the answer and eax
/// returns `out` (eax is not compared). The port's item is `geometry::edge_pairs` on the edges' (vertex, twin). Four vectors files, one per choice
/// of which edges the pointers name (`00938520{,_b,_c,_d}.yaml`); the rows reach answer 1 and 0 in each.
#[test]
fn fn_00938520_edge_pairs() {
    let files = [
        ("a", include_str!("fn_vectors/00938520.vec")),
        ("b", include_str!("fn_vectors/00938520_b.vec")),
        ("c", include_str!("fn_vectors/00938520_c.vec")),
        ("d", include_str!("fn_vectors/00938520_d.vec")),
    ];
    for (name, text) in files {
        let v = load(text, "0x00938520");
        let (mut yes, mut no) = (0, 0);
        for c in all_returned(&v) {
            let base = word(&c.inputs[1], 0);
            let edges: Vec<(u16, u16)> = (0..4)
                .map(|k| {
                    let b = &c.inputs[8][8 * k..8 * k + 4];
                    (u16::from_le_bytes([b[0], b[1]]), u16::from_le_bytes([b[2], b[3]]))
                })
                .collect();
            let e: [usize; 4] = std::array::from_fn(|k| ((word(&c.inputs[2 + k], 0) - base) / 8) as usize);
            let got = edge_pairs(&edges, e).expect("the port answers");
            assert_eq!(c.outputs[0][0], u8::from(got), "variant {name} case {}: out byte", c.index);
            if got {
                yes += 1;
            } else {
                no += 1;
            }
        }
        // variant d names one edge twice in a pair: the exe's first test fails whatever the table holds
        assert!(no > 5 && (name == "d" || yes > 5), "variant {name}: true {yes}, false {no}");
    }
}
use support::{all_returned, is_signalling, load, quieted, st0_f32_bits, word};

/// `0x939750` (`FUN_00939750`, with the SecuROM hop `0x4DD6FB` and the second half `0x93976D`), cdecl `(v, p, q, r, planes)`:
/// appends the side plane of the planar hull to the plane array, or leaves the array's size as it was. The port's item is
/// `geometry::planar_face_plane`, the array its Vec. Compared: the array's size word, its data and capacity words (unchanged),
/// the 16 bytes of the new plane when it is kept, and the calls of the array's grow `0x88CEA0` (stubbed): the first call is
/// `(planes, max(2 cap, size + 1), 0x10)` when the capacity is below size + 1, and a dropped plane with a capacity below the old
/// size calls again (the stub does not raise the capacity word, so the second test of `0x939941` sees the old one).
/// The dead plane the exe writes past the array's size when it drops one is not compared (the Vec has no such slot).
#[test]
fn fn_00939750_planar_face_plane() {
    let v = load(include_str!("fn_vectors/00939750.vec"), "0x00939750");
    let (mut kept, mut dropped, mut grown, mut flipped) = (0, 0, 0, 0);
    for c in all_returned(&v) {
        let f3 = |b: &[u8]| [f32::from_bits(word(b, 0)), f32::from_bits(word(b, 4)), f32::from_bits(word(b, 8))];
        let pt = |b: &[u8]| {
            let a = f3(b);
            [a[0], a[1], a[2], 0.0]
        };
        let (vv, p, q, r) = (f3(&c.inputs[0]), pt(&c.inputs[1]), pt(&c.inputs[2]), pt(&c.inputs[3]));
        let (old_size, cap_word) = (word(&c.inputs[4], 4) as usize, word(&c.inputs[4], 8));
        let cap = (cap_word & 0x3FFF_FFFF) as usize;
        let mut planes: Vec<[f32; 4]> =
            (0..old_size).map(|k| std::array::from_fn(|l| f32::from_bits(word(&c.inputs[5], 16 * k + 4 * l)))).collect();
        planar_face_plane(&vv, &p, &q, &r, &mut planes).expect("the port answers");
        let new_size = word(&c.outputs[0], 4) as usize;
        assert_eq!(planes.len(), new_size, "case {}: the array's size", c.index);
        assert_eq!(word(&c.outputs[0], 0), word(&c.inputs[4], 0), "case {}: the data pointer", c.index);
        assert_eq!(word(&c.outputs[0], 8), cap_word, "case {}: the capacity word", c.index);
        let signalling = [vv.as_slice(), &p[..3], &q[..3], &r[..3]].iter().any(|s| s.iter().any(|x| is_signalling(x.to_bits())));
        for (k, plane) in planes.iter().enumerate() {
            for (l, x) in plane.iter().enumerate() {
                let exe = word(&c.outputs[1], 16 * k + 4 * l);
                let got = x.to_bits();
                let (got, exe) = if signalling { (quieted(got), quieted(exe)) } else { (got, exe) };
                assert_eq!(got, exe, "case {}: plane {k} lane {l}", c.index);
            }
        }
        let kept_row = new_size == old_size + 1;
        if kept_row {
            kept += 1;
            let (d, n) = ([p[0] - q[0], p[1] - q[1], p[2] - q[2]], &planes[old_size]);
            let cross = [d[2] * vv[1] - d[1] * vv[2], vv[2] * d[0] - vv[0] * d[2], vv[0] * d[1] - vv[1] * d[0]];
            if n[0] * cross[0] + n[1] * cross[1] + n[2] * cross[2] < 0.0 {
                flipped += 1;
            }
        } else {
            dropped += 1;
        }
        // the grow calls: count, then per call (stub index, return address, array, capacity, item size)
        let calls = &c.outputs[2];
        let n = word(calls, 0) as usize;
        let mut want: Vec<(u32, u32)> = Vec::new();
        if cap < old_size + 1 {
            want.push(((2 * cap).max(old_size + 1) as u32, 0x10));
        }
        if !kept_row && cap < old_size {
            want.push(((2 * cap).max(old_size) as u32, 0x10));
        }
        assert_eq!(n, want.len(), "case {}: the number of grow calls", c.index);
        assert_eq!(calls.len(), 4 + 20 * n, "case {}: the calls blob", c.index);
        for (k, (cap_arg, item)) in want.iter().enumerate() {
            let at = 4 + 20 * k;
            assert_eq!(word(calls, at), 0, "case {}: call {k} is the grow stub", c.index);
            assert_eq!(word(calls, at + 12), *cap_arg, "case {}: call {k} capacity", c.index);
            assert_eq!(word(calls, at + 16), *item, "case {}: call {k} item size", c.index);
        }
        if n > 0 {
            grown += 1;
        }
    }
    assert!(kept > 100 && dropped > 20 && grown > 20 && flipped > 20 && kept - flipped > 20, "kept {kept} dropped {dropped} grown {grown} flipped {flipped}");
}

/// `0x937E10` (`FUN_00937e10`), cdecl `(x, y)`, answer in st0: the planar hull builder's pseudo-angle. The port's item is
/// `geometry::pseudo_angle`; the rows reach x < 0, x >= 0 with y > 0, y <= 0 and NaN operands.
#[test]
fn fn_00937e10_pseudo_angle() {
    let v = load(include_str!("fn_vectors/00937e10.vec"), "0x00937e10");
    let (mut neg, mut pos, mut tail) = (0, 0, 0);
    for c in all_returned(&v) {
        let (x, y) = (c.input_f32(0), c.input_f32(1));
        let mut got = pseudo_angle(x, y).to_bits();
        let mut exe = st0_f32_bits(&c.outputs[0]);
        if is_signalling(x.to_bits()) || is_signalling(y.to_bits()) {
            got = quieted(got);
            exe = quieted(exe);
        }
        assert_eq!(got, exe, "case {}: x {:#x} y {:#x}", c.index, x.to_bits(), y.to_bits());
        if x < 0.0 {
            neg += 1;
        } else if y > 0.0 {
            pos += 1;
        } else {
            tail += 1;
        }
    }
    assert!(neg > 20 && pos > 20 && tail > 20, "x<0 {neg}, y>0 {pos}, y<=0 {tail}");
}
