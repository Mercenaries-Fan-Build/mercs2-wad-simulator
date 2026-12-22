//! Lane p2_physics_7: the exe's own bytes (`tests/fn_vectors/<va>.vec`, run by `mercs2_probe fn-vectors`) against the
//! port's items, one `#[test]` per exe function.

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
    // The signalling-NaN rule (BRIEF_LANE.md "Signalling NaNs"): on a row where a float input is a signalling NaN, the top
    // fraction bit of every NaN float output is set on both sides before the comparison. The emulator keeps an SNaN's bits
    // through `fld m32`; a real x87 quiets them (Intel's manual, INFERRED, not run on hardware).
    pub fn is_signalling(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 && bits & 0x0040_0000 == 0
    }
    pub fn quieted(buf: &[u8], offsets: &[usize]) -> Vec<u8> {
        let mut out = buf.to_vec();
        for &o in offsets {
            let b = word(buf, o);
            if b & 0x7F80_0000 == 0x7F80_0000 && b & 0x007F_FFFF != 0 {
                out[o..o + 4].copy_from_slice(&(b | 0x0040_0000).to_le_bytes());
            }
        }
        out
    }
}

use mercs2_physics::hkp::activation::set_time_words;
use mercs2_physics::hkp::motion::Motion;
use support::{all_returned, load};

/// `0x896A20` (`FUN_00896a20`, 19 bytes, cdecl): `[obj+0x4C] = s0`, `[obj+0x5C] = s1`, `eax = obj`. The object is the
/// motion's state base (`motion + 0x10`), so `+0x4C` is `com0.w` and `+0x5C` is `com1.w` (the same offsets the
/// `n9_islands` listing gate uses). The port's item is [`set_time_words`] (`activation.rs:30`). The out block is filled
/// with `0xCD` by the harness (the spec's default fill); the exe writes nothing else into it.
#[test]
fn fn_00896a20_set_time_words() {
    let v = load(include_str!("fn_vectors/00896a20.vec"), "0x00896a20");
    let rows = all_returned(&v);
    assert_eq!(rows.len(), 97);
    // outputs: [0] = eax (the object pointer the harness gave; the same in every row), [1] = the out block (96 bytes)
    let eax = rows[0].outputs[0].clone();
    let mut snan_rows = 0;
    for c in rows {
        assert_eq!(c.outputs[0], eax, "case {} eax is the object pointer, the same in every row", c.index);
        let (a, b) = (c.input_f32(0), c.input_f32(1));
        let mut m = Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2);
        set_time_words(&mut m, a, b);
        let mut want = vec![0xCDu8; 0x60];
        want[0x4C..0x50].copy_from_slice(&m.com0[3].to_bits().to_le_bytes());
        want[0x5C..0x60].copy_from_slice(&m.com1[3].to_bits().to_le_bytes());
        let signalling = support::is_signalling(c.input_u32(0)) || support::is_signalling(c.input_u32(1));
        let (got, expect) = if signalling {
            snan_rows += 1;
            (support::quieted(&c.outputs[1], &[0x4C, 0x5C]), support::quieted(&want, &[0x4C, 0x5C]))
        } else {
            (c.outputs[1].clone(), want)
        };
        assert_eq!(got, expect, "case {} the out block (com0.w at +0x4C, com1.w at +0x5C)", c.index);
    }
    assert!(snan_rows > 0, "the signalling-NaN rule is exercised by some rows");
}
