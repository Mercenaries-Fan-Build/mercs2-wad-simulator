//! The pass-2 `p2_small` functions of `mercs2_decal`, against the exe's own bytes: the test reads the vectors file
//! `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`: the exe's machine
//! code run in the emulator on the spec's cases), feeds the same inputs to the port's own item, and compares every
//! captured output bit for bit. The private items (`same_side`, `inside`) are tested in their own source file's
//! `mod fn_vectors`.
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
}

use support::{load, returned};

/// `0x8242B0`, `table::hash_probe(keys, size, key)`: the exe's key array is the `keys` input (sixteen words, values 0..3
/// so that the empty slot 0 and the key both occur), `size` its stack argument (1..16), `key` in ECX (0..3). Every
/// returned row (440) is compared: the answer is the slot, or `-1` (`0xFFFF_FFFF`) for the exe's -1.
#[test]
fn fn_008242b0_hash_probe() {
    use mercs2_decal::table::hash_probe;
    let v = load(include_str!("fn_vectors/008242b0.vec"), "0x008242b0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (440, 0));
    for c in ok {
        let key = c.input_u32(0);
        let keys: Vec<u32> = c.inputs[1].as_chunks::<4>().0.iter().map(|w| u32::from_le_bytes(*w)).collect();
        let size = c.input_u32(2);
        let got = hash_probe(&keys, size, key).map_or(u32::MAX, |slot| slot as u32);
        assert_eq!(got, c.output_u32(0), "case {} hash_probe(key {key}, size {size})", c.index);
    }
}
