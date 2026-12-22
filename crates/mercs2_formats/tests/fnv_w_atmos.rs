//! Job `w_atmos`: the exe's own bytes (`tests/fn_vectors/<va>.vec`, run by `mercs2_probe fn-vectors` from the spec beside it)
//! against the port's items in `atmosphere_base.rs`. Every returned row is compared bit for bit.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<va>.vec`.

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
}

use mercs2_formats::atmosphere_base::{colour, unpack};

fn word(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(b[off..off + 4].try_into().expect("a word is 4 bytes"))
}

/// `0x4EAEA0`, the record reader's colour unpack ([`unpack`]): the four bytes of the word, byte 0 first, each times the f32
/// `[0xBAC8BC]` (1/255), stored as four f32 at `ecx`. Input 0 is the word (`eax`); output 0 the four floats. Every row
/// returns and every one of the four words is compared bit for bit.
#[test]
fn fn_004eaea0_colour_unpack() {
    let v = support::load(include_str!("fn_vectors/004eaea0.vec"), "0x004eaea0");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0);
    assert_eq!(ok.len(), 127);
    let mut alpha_high = 0;
    for c in ok {
        let w = c.input_u32(0);
        alpha_high += usize::from(w >> 31 == 1);
        let got = unpack(w);
        for (i, g) in got.iter().enumerate() {
            assert_eq!(g.to_bits(), word(&c.outputs[0], 4 * i), "case {} (word {w:#010x}) lane {i}", c.index);
        }
        // `colour` is the same unpack with each lane times a multiplier (`0x4ED1B0` scales the unpacked lanes in place).
        let scaled = colour(w, 1.0);
        for (i, g) in scaled.iter().enumerate() {
            assert_eq!(g.to_bits(), word(&c.outputs[0], 4 * i), "case {} colour(w, 1.0) lane {i}", c.index);
        }
    }
    assert!(alpha_high > 20, "rows with the alpha byte >= 0x80: {alpha_high}");
}
