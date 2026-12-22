//! The pass-2 `p2_small` functions of `mercs2_vehicle`, against the exe's own bytes: each test reads the vectors file
//! `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`: the exe's machine
//! code run in the emulator on the spec's cases), feeds the same inputs to the port's own item, and compares every
//! captured output bit for bit.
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

    /// The little-endian word at byte `at` of a buffer input.
    pub fn word_at(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(b[at..at + 4].try_into().expect("a word is 4 bytes"))
    }
}

use support::{load, returned, word_at};

/// `0x4B85E0`, `InputRecord::pressed(i)`: pad byte `i` newly held. The spec's inputs are `i` (ECX), the record `this`
/// (EAX: block pointer at +8, the 64-bit mask at +0x10/+0x14) and the block (+0x20/+0x24, the 64-bit pressed bits).
///
/// Compared here: every returned row whose block pointer is non-null and whose `i` is below 32. Two kinds of row are
/// not compared, and say why. A null block (the exe's `JZ 0x4B861B` at `0x4B85E9`, answer 0): the port's record is a
/// value, so there is no state for a missing block. An `i` of 32 or more: the port keeps the pressed bits in a `u32`
/// (`InputRecord::pressed`), so bits 32 to 63 of the exe's block have no port state. Below 32 the exe's high words are
/// ANDed with zero (`EDX` is 0 for those `i`), so the port's state is complete there.
#[test]
fn fn_004b85e0_pressed() {
    use mercs2_vehicle::controls::InputRecord;
    let v = load(include_str!("fn_vectors/004b85e0.vec"), "0x004b85e0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (233, 0));
    let (mut compared, mut null_block, mut high_bit) = (0usize, 0usize, 0usize);
    for c in ok {
        if word_at(&c.inputs[1], 8) == 0 {
            null_block += 1;
            continue;
        }
        let i = c.input_u32(0);
        if i >= 32 {
            high_bit += 1;
            continue;
        }
        let mask = u64::from(word_at(&c.inputs[1], 0x14)) << 32 | u64::from(word_at(&c.inputs[1], 0x10));
        let rec = InputRecord { mask, pressed: word_at(&c.inputs[2], 0x20), ..Default::default() };
        let got = u32::from(rec.pressed(i as u8));
        assert_eq!(got, c.output_u32(0), "case {} pressed({i}) with mask {mask:#x}", c.index);
        compared += 1;
    }
    assert_eq!((compared, null_block, high_bit), (125, 1, 107), "row split");
}
