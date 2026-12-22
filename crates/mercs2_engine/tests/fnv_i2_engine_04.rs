//! The engine crate's infill job i2_engine_04 functions against the exe's own bytes: each test reads the vectors file
//! that `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the
//! same inputs to the port's own item, and compares every captured output bit for bit.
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

    /// The cases that returned, and how many did not: the exe's `fault`, `limit`, `left` and `badstack` rows.
    pub fn returned(v: &Vectors) -> (Vec<&Case>, usize) {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        let other = v.cases.len() - ok.len();
        (ok, other)
    }

    pub fn words(b: &[u8]) -> [i32; 4] {
        let w = |i: usize| i32::from_le_bytes(b[4 * i..4 * i + 4].try_into().expect("a rect is four words"));
        [w(0), w(1), w(2), w(3)]
    }
}

use mercs2_engine::movie::{rescale_movie_rects, RectSlot};
use support::{load, returned, words};

/// `0x709800`: the four movie slots' rects scaled by `xmm0` / `xmm1`. Inputs: xmm0, xmm1, then per slot its rect
/// (16 bytes) and its in-use word; outputs: the four rects. Every case returns.
#[test]
fn fn_00709800_rescale_movie_rects() {
    let v = load(include_str!("fn_vectors/00709800.vec"), "0x00709800");
    let (ok, other) = returned(&v);
    assert_eq!(other, 0, "every case returns");
    assert_eq!(ok.len(), 347);
    for c in ok {
        let mut slots: Vec<RectSlot> =
            (0..4).map(|k| RectSlot { rect: words(&c.inputs[2 + 2 * k]), active: c.inputs[3 + 2 * k][..4] != [0; 4] }).collect();
        rescale_movie_rects(&mut slots, c.input_f32(0), c.input_f32(1));
        for (k, slot) in slots.iter().enumerate() {
            assert_eq!(slot.rect, words(&c.outputs[k]), "case {} slot {k}", c.index);
        }
    }
}
