//! The lane w1_56_core's exe functions against the exe's own bytes: each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for one function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`: the exe's
//! machine code run in the emulator on the spec's cases), feeds the same inputs to the port's own item that does the
//! function's work, and compares every captured output bit for bit.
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

    /// The little-endian word at byte `off` of a captured block.
    pub fn word_at(block: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(block[off..off + 4].try_into().expect("a word is 4 bytes"))
    }
}

use mercs2_core::{LayerStack, LAYER_COUNT};

/// `0x004C1170` (`FUN_004c1170`, 271 bytes), the master layer stack init. The exe writes about twenty globals; the port's
/// item, [`LayerStack::booting`], holds the two that are the stack's own state: the layer the stack is in (`DAT_017bbcf8`,
/// set to 0) and the layer it climbs toward (`DAT_017bbcfc`, set to 4), with the layer count (`DAT_017bbcf4`, 5) as
/// `LAYER_COUNT`. This test covers those three words of the 64-byte block the spec captures at `0x017BBCCC`
/// (offsets `0x28`, `0x2C`, `0x30`). Open: the flags word at `0x017BBD08` (offset `0x3C`, read-modify-write with
/// `0xFFFFFFE4`), the timestep and clock words, `_PTR_PTR_017bbccc` and the captures at `0x017BBCC8` and `0x017BBD18`
/// (no port item holds them).
#[test]
fn fn_004c1170_layer_words() {
    let text = include_str!("fn_vectors/004c1170.vec");
    let v = support::load(text, "0x004c1170");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    assert!(!ok.is_empty(), "the vectors file has cases");
    let boot = LayerStack::booting();
    for c in ok {
        let block = &c.outputs[1];
        assert_eq!(support::word_at(block, 0x28), LAYER_COUNT as u32, "DAT_017bbcf4 is the layer count, case {}", c.index);
        assert_eq!(support::word_at(block, 0x2C), boot.active() as u32, "DAT_017bbcf8 boots at layer 0, case {}", c.index);
        assert_eq!(support::word_at(block, 0x30), boot.target() as u32, "DAT_017bbcfc is the target, case {}", c.index);
    }
}
