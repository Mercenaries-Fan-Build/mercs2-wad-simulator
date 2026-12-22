//! Job mass_c060: the exe's own bytes (`tests/fn_vectors/<va>.vec`, run by `mercs2_probe fn-vectors`) against the port's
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

    pub fn f32_at(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }

    pub fn is_snan(w: u32) -> bool {
        w & 0x7F80_0000 == 0x7F80_0000 && w & 0x007F_FFFF != 0 && w & 0x0040_0000 == 0
    }

    /// The two narrow NaN allowances of BRIEF_LANE.md. The harness's emulator keeps a signalling NaN's bits through `fld
    /// m32` and a real x87 quiets it at the load (INFERRED, Intel's manual): on a row with a signalling NaN input the
    /// top fraction bit of every NaN word is set on both sides. An invalid operation gives `0xFFC00000` on any x86
    /// processor and `0x7FC00000` on the arm64 machine the tests run on: exactly that pair compares equal.
    pub fn same(exe: u32, port: u32, snan_row: bool) -> bool {
        let quiet = |w: u32| if snan_row && w & 0x7F80_0000 == 0x7F80_0000 && w & 0x007F_FFFF != 0 { w | 0x0040_0000 } else { w };
        let (exe, port) = (quiet(exe), quiet(port));
        exe == port || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }
}

use mercs2_physics::hkp::inertia::{triangle_surface, MassProperties};
use support::{all_returned, f32_at, is_snan, load, same, word};

/// The words of a 0x50-byte `hkpMassProperties` the exe writes, as the port's properties hold them: volume `+0`, mass `+4`,
/// centre `+0x10`, tensor `+0x20`; the words at `+8`, `+0xC` and `+0x50` stay as the exe's `out` buffer filled them.
fn mass_properties_words(mp: &MassProperties) -> Vec<u8> {
    let mut want = vec![0xCD; 0x50];
    want[0..4].copy_from_slice(&mp.volume.to_le_bytes());
    want[4..8].copy_from_slice(&mp.mass.to_le_bytes());
    for (k, x) in mp.com.iter().enumerate() {
        want[0x10 + 4 * k..0x14 + 4 * k].copy_from_slice(&x.to_le_bytes());
    }
    for (r, row) in mp.inertia.iter().enumerate() {
        for (k, x) in row.iter().enumerate() {
            want[0x20 + 16 * r + 4 * k..0x24 + 16 * r + 4 * k].copy_from_slice(&x.to_le_bytes());
        }
    }
    want
}

/// `0x948EB0(a, b, c, mass, radius, &out)`, cdecl: the refusal (EAX 1, `out` untouched) and the properties (EAX 0; volume,
/// mass, centre and the twelve tensor floats written) through the flat, the point and the prism arms, every word of `out`
/// on every row. The tensor's fourth lanes (`+0x2C`, `+0x3C`, `+0x4C`) in the flat and the point arms are stack words the
/// exe never writes: the harness's stack holds 0 there and so does the port's result.
#[test]
fn fn_00948eb0_triangle_surface() {
    let v = load(include_str!("fn_vectors/00948eb0.vec"), "0x00948eb0");
    assert_eq!(v.cases.len(), 418);
    let epsilon = f32::from_bits(0x3727_C5AC);
    let (mut refused, mut flat, mut point, mut prism) = (0, 0, 0, 0);
    for c in all_returned(&v) {
        let vec4 = |b: &[u8]| [0, 1, 2, 3].map(|k| f32_at(b, 4 * k));
        let (a, b, cc) = (vec4(&c.inputs[0]), vec4(&c.inputs[1]), vec4(&c.inputs[2]));
        let (mass, radius) = (f32_at(&c.inputs[3], 0), f32_at(&c.inputs[4], 0));
        let snan = a.iter().chain(b.iter()).chain(cc.iter()).chain([mass, radius].iter()).any(|x| is_snan(x.to_bits()));
        let mut want = vec![0xCD; 0x50];
        let eax = match triangle_surface(a, b, cc, mass, radius) {
            None => {
                refused += 1;
                1
            }
            Some(mp) => {
                want = mass_properties_words(&mp);
                let (e0, e1) = ([0, 1, 2].map(|k| f64::from(cc[k]) - f64::from(b[k])), [0, 1, 2].map(|k| f64::from(a[k]) - f64::from(b[k])));
                let n = [e0[1] * e1[2] - e0[2] * e1[1], e0[2] * e1[0] - e0[0] * e1[2], e0[0] * e1[1] - e0[1] * e1[0]];
                let length = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
                if radius < epsilon {
                    flat += 1;
                } else if length < f64::from(epsilon) {
                    point += 1;
                } else {
                    prism += 1;
                }
                0
            }
        };
        assert_eq!(word(&c.outputs[0], 0), eax, "case {}: EAX", c.index);
        for k in 0..0x14 {
            let (e, p) = (word(&c.outputs[1], 4 * k), word(&want, 4 * k));
            assert!(same(e, p, snan), "case {}: out word {k:#x}: exe {e:#010x}, port {p:#010x}", c.index);
        }
    }
    assert!(refused > 10 && flat > 10 && point > 10 && prism > 100, "arms reached: refused {refused}, flat {flat}, point {point}, prism {prism}");
}
