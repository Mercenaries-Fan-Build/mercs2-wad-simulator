//! Pass 2 of lane p2_combat: the exe functions of the list that are public items, against the exe's own bytes. Each test
//! reads the vectors file `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` ->
//! `<va>.vec`), feeds the same inputs to the port's own item, and compares the captured outputs bit for bit.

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

    /// A single-precision NaN: exponent all ones, mantissa not zero.
    pub fn is_nan32(bits: u32) -> bool {
        (bits & 0x7F80_0000) == 0x7F80_0000 && (bits & 0x007F_FFFF) != 0
    }

    /// A signalling-NaN row: any float input is a signalling NaN (a NaN with the top mantissa bit clear). The harness's
    /// emulator keeps such a NaN's bits through `fld m32` / `fld m64`; the processor quiets it at the load, with the
    /// invalid exception masked, as the game runs (Intel's manual; INFERRED here, nobody has run it on hardware). The
    /// port follows the processor, so on these rows only the NaN outputs are compared with the top mantissa bit set on
    /// both sides (main, 2026-12-21). Every other row compares bit for bit.
    pub fn is_signalling_nan_row(float_input_bits: &[u32]) -> bool {
        float_input_bits.iter().any(|&b| is_nan32(b) && (b & 0x0040_0000) == 0)
    }

    /// The NaN an invalid operation gives: `0xFFC00000` on any x86 processor (x87 and SSE alike). The machine these tests
    /// run on is arm64 and gives `0x7FC00000` for the same Rust (main, 2026-12-22). Only that exact pair compares equal;
    /// a NaN with any other payload, or the pair the other way round, is a difference.
    pub fn is_invalid_operation_nan_pair(exe: u32, port: u32) -> bool {
        exe == 0xFFC0_0000 && port == 0x7FC0_0000
    }

    /// Compare one single-precision output of the exe with the port's, under the two NaN rules above.
    pub fn same_f32(exe: u32, port: f32, signalling_row: bool) -> bool {
        let port = port.to_bits();
        if exe == port || is_invalid_operation_nan_pair(exe, port) {
            return true;
        }
        signalling_row && is_nan32(exe) && is_nan32(port) && (exe | 0x0040_0000) == (port | 0x0040_0000)
    }
}

use support::{load, returned, is_signalling_nan_row, same_f32};

/// `CRT double pow wrapper 0x00466010` (cdecl, `xmm0` = x, `xmm1` = y, the rounded result in `xmm0`). The spec is
/// `tests/fn_vectors/00466010.yaml`: the C runtime's `pow` runs from the memory dump (`msvcr80.dll`). The port's item
/// is `firing::crt_pow`, cut out of `shot_cone` without a change of behaviour (`firing.rs`).
#[test]
fn fn_00466010_crt_pow_matches_the_exe_bit_for_bit() {
    let v = load(include_str!("fn_vectors/00466010.vec"), "0x00466010");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (109, 0));
    for c in ok {
        let x = c.input_f32(0);
        let y = c.input_f32(1);
        let snan = is_signalling_nan_row(&[x.to_bits(), y.to_bits()]);
        let port = mercs2_combat::firing::crt_pow(x, y);
        let exe = c.output_u32(0);
        assert!(same_f32(exe, port, snan), "case {}: x {:?} y {:?}: exe {:08x} port {:08x}", c.index, x, y, exe, port.to_bits());
    }
}
