//! The lane `w1_57_vehicle` functions of the helicopter, the winch and the boat, against the exe's own bytes: each test reads
//! the vectors file `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`: the
//! exe's machine code run in the emulator on the spec's cases), feeds the same inputs to the port's own item that does the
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

    /// The x86 indefinite NaN `0xFFC00000` is what the exe's SSE makes for an invalid operation (its `0 * inf`, `inf - inf`
    /// rows); arm64, this host, makes the default NaN `0x7FC00000`. IEEE 754 leaves that sign to the host, so that pair may
    /// differ and nothing else: every other value, and every other NaN payload, is compared exactly.
    pub fn same_f32(rust: f32, exe_bits: u32) -> bool {
        rust.to_bits() == exe_bits || (exe_bits == 0xFFC0_0000 && rust.to_bits() == 0x7FC0_0000)
    }
}

use support::{load, returned, same_f32};

/// `0x453B30`, `heli::decay(current, factor, dt)`: the exe's arguments are `current` on the stack, `factor` in xmm0 and `dt` in
/// xmm2, its result in xmm0. Every returned row (266) is compared, and the cases reach every branch of the exe function
/// (see the spec's comments for the case of each).
#[test]
fn fn_00453b30_decay() {
    use mercs2_vehicle::heli::decay;
    let v = load(include_str!("fn_vectors/00453b30.vec"), "0x00453b30");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (266, 0));
    for c in ok {
        let (current, factor, dt) = (c.input_f32(0), c.input_f32(1), c.input_f32(2));
        let got = decay(current, factor, dt);
        assert!(same_f32(got, c.output_u32(0)), "case {} decay({current:?}, {factor:?}, {dt:?}) = {got:?}", c.index);
    }
}
