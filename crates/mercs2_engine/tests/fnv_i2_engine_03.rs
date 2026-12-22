//! The exe's own bytes for the public items of `camera.rs` and `human_camera.rs` that job `i2_engine_03` ported
//! (`tests/fn_vectors/<va>.vec`, from `mercs2_probe fn-vectors`). The private items are tested in `fn_vectors_i2_engine_03`
//! at the end of their files.

mod support {
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row returned");
        v
    }

    /// A signalling NaN: exponent all ones, mantissa not zero, top mantissa bit clear.
    pub fn is_snan(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 && bits & 0x0040_0000 == 0
    }

    fn quiet(bits: u32) -> u32 {
        if bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 {
            bits | 0x0040_0000
        } else {
            bits
        }
    }

    /// Whether the exe's float `exe` and the port's `port` are the same under the two narrow NaN allowances of
    /// `handoff/parity/lanes/BRIEF_LANE.md`: on a row with a signalling-NaN float input only, the top mantissa bit of a NaN is set on
    /// both sides (the harness keeps a signalling NaN's bits through `fld`, a real x87 quiets it at the load, and the port
    /// follows the processor); and an invalid operation's default NaN is `0xFFC00000` on an x86 processor and `0x7FC00000` on the
    /// arm64 machine the tests run on, so that exact pair compares equal. Every other float compares bit for bit.
    pub fn same_float(exe: u32, port: u32, snan_row: bool) -> bool {
        let (exe, port) = if snan_row { (quiet(exe), quiet(port)) } else { (exe, port) };
        exe == port || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }
}

use mercs2_engine::camera::window_flags;
use mercs2_engine::human_camera::pull_toward;
use support::{is_snan, load, same_float};

/// `0x723690`: `*esi` and `*edi` of every row against [`window_flags`], with the runtime's 1/(2π) `[0x17D40B8]` the spec poked
/// (`0x3E22F983`, `camera::INV_TAU_CAPTURED`). The rows run `floor` (`0x407840`) as the game's MSVCR80 and, for a NaN or
/// infinite argument, its error path.
#[test]
fn fn_00723690_window_flags() {
    let v = load(include_str!("fn_vectors/00723690.vec"), "0x00723690");
    assert_eq!(v.cases.len(), 149);
    let mut set = [0usize; 4];
    for c in &v.cases {
        let (a, lo, hi, center) = (c.input_f32(2), c.input_f32(3), c.input_f32(4), c.input_f32(5));
        let (first, second) = window_flags(a, lo, hi, center, f32::from_bits(0x3E22_F983));
        assert_eq!(c.outputs[0].len(), 16);
        assert_eq!(c.outputs[1].len(), 16);
        // The harness fills an `out` buffer with 0xCD; the function writes the first byte only.
        let mut want_esi = vec![0xCDu8; 16];
        let mut want_edi = vec![0xCDu8; 16];
        want_esi[0] = u8::from(first);
        want_edi[0] = u8::from(second);
        assert_eq!(c.outputs[0], want_esi, "case {} *esi, a {a:e} lo {lo:e} hi {hi:e} center {center:e}", c.index);
        assert_eq!(c.outputs[1], want_edi, "case {} *edi, a {a:e} lo {lo:e} hi {hi:e} center {center:e}", c.index);
        set[usize::from(first) * 2 + usize::from(second)] += 1;
    }
    assert!(set.iter().all(|&n| n > 0), "the rows reach every pair of flags: {set:?}");
}

/// `0x71BAF0`: the value in `xmm0` of every row against [`pull_toward`].
#[test]
fn fn_0071baf0_pull_toward() {
    let v = load(include_str!("fn_vectors/0071baf0.vec"), "0x0071baf0");
    assert_eq!(v.cases.len(), 124);
    let mut bad = Vec::new();
    for c in &v.cases {
        let (x, from, to, k) = (c.input_f32(0), c.input_f32(1), c.input_f32(2), c.input_f32(3));
        let got = pull_toward(x, from, to, k);
        let snan_row = (0..4).any(|i| is_snan(c.input_u32(i)));
        if !same_float(c.output_u32(0), got.to_bits(), snan_row) {
            bad.push(format!("case {} x {x:e} from {from:e} to {to:e} k {k:e}: exe {:08x} port {:08x}", c.index, c.output_u32(0), got.to_bits()));
        }
    }
    assert!(bad.is_empty(), "{} rows differ: {}", bad.len(), bad.join("; "));
}
