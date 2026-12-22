//! Job `ap_anim_pose`: the exe functions of this job checked against their own bytes. Each `fn_vectors/<va>.yaml` is run by
//! `mercs2_probe fn-vectors` on `mercs2_unpacked.exe`; the `.vec` file it wrote is read here and fed to the port's own
//! items, and every captured output is compared bit for bit.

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

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    pub fn f32_at(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }

    /// Every row must have returned: a `fault`, `left`, `limit` or `badstack` row would mean the spec is wrong.
    pub fn all_returned(cases: &[Case]) {
        for c in cases {
            assert_eq!(c.end, End::Returned, "case {} ended {:?}", c.index, c.end);
        }
    }

    /// A signalling NaN: exponent all ones, mantissa not zero, top mantissa bit clear.
    fn is_snan(bits: u32) -> bool {
        (bits & 0x7F80_0000) == 0x7F80_0000 && (bits & 0x007F_FFFF) != 0 && (bits & 0x0040_0000) == 0
    }

    /// Signalling-NaN rows (main, 2026-12-21): the harness's emulator keeps a signalling NaN's bits through `fld`, and a
    /// real x87 quiets it at the load (Intel's manual, INFERRED: nobody has run it on hardware). The port follows the
    /// processor, so the port is never changed to match such a row. A row is one where a float input is a signalling NaN.
    pub fn snan_row(float_inputs: &[u32]) -> bool {
        float_inputs.iter().any(|&b| is_snan(b))
    }

    fn quieted(bits: u32) -> u32 {
        if f32::from_bits(bits).is_nan() {
            bits | 0x0040_0000
        } else {
            bits
        }
    }

    /// The NaN an invalid operation gives (infinity minus infinity, zero times infinity): `0xFFC00000` on any x86
    /// processor, x87 and SSE alike, and `0x7FC00000` on the arm64 machine the tests run on, for the same Rust (main,
    /// 2026-12-22). The port is not changed for it. The pair is exact: the exe's `0xFFC00000` against the port's
    /// `0x7FC00000`, in that order, and nothing else.
    pub fn invalid_operation_pair(exe: u32, rust: u32) -> bool {
        exe == 0xFFC0_0000 && rust == 0x7FC0_0000
    }

    /// The same pair for a double: `0xFFF8000000000000` against `0x7FF8000000000000`.
    pub fn invalid_operation_pair_f64(exe: u64, rust: u64) -> bool {
        exe == 0xFFF8_0000_0000_0000 && rust == 0x7FF8_0000_0000_0000
    }

    /// Compare one float output bit for bit. On a signalling-NaN row (see [`snan_row`]) both NaN sides are quieted
    /// first. Every other value compares exactly, except the one exe/port pair of [`invalid_operation_pair`].
    pub fn same_f32(what: &str, exe: u32, rust: u32, snan: bool) {
        if snan {
            assert_eq!(quieted(exe), quieted(rust), "{what} (a signalling-NaN row: both NaN sides quieted)");
        } else if !invalid_operation_pair(exe, rust) {
            assert_eq!(exe, rust, "{what}");
        }
    }

    /// Compare a double the same way (a signalling-NaN row quiets a NaN on both sides: top fraction bit set).
    pub fn same_f64(what: &str, exe: u64, rust: u64, snan: bool) {
        let quiet = |b: u64| if f64::from_bits(b).is_nan() { b | 0x0008_0000_0000_0000 } else { b };
        if snan {
            assert_eq!(quiet(exe), quiet(rust), "{what} (a signalling-NaN row: both NaN sides quieted)");
        } else if !invalid_operation_pair_f64(exe, rust) {
            assert_eq!(exe, rust, "{what}");
        }
    }

    /// The double an x87 10-byte extended value holds, as its bits. The values here come from `fld qword` or a store
    /// the exe rounded to 53 bits, so each is exactly a double; anything else is a spec error and fails.
    pub fn extended_to_f64_bits(b: &[u8]) -> u64 {
        assert_eq!(b.len(), 10, "an x87 register capture is 10 bytes");
        let mant = u64::from_le_bytes(b[..8].try_into().expect("8 bytes"));
        let se = u16::from_le_bytes([b[8], b[9]]);
        let (sign, exp) = (u64::from(se >> 15), i32::from(se & 0x7FFF));
        let frac = (mant & 0x7FFF_FFFF_FFFF_FFFF) >> 11;
        assert_eq!(mant & 0x7FF, 0, "the extended value is not a double: {b:02x?}");
        if exp == 0x7FFF {
            return (sign << 63) | (0x7FF << 52) | frac;
        }
        if exp == 0 {
            assert_eq!(mant, 0, "an extended denormal: {b:02x?}");
            return sign << 63;
        }
        let e = exp - 16383 + 1023;
        assert!((1..2047).contains(&e), "the exponent leaves the double range: {b:02x?}");
        (sign << 63) | ((e as u64) << 52) | frac
    }
}

use mercs2_anim::ik::FootIkSetup;
use mercs2_anim::pose::{acos_41f160, matrix_to_quaternion_41f280, quat_unit_axis_positive_w};
use support::{all_returned, extended_to_f64_bits, f32_at, load, same_f32, same_f64, snan_row, word};

const FN_41F160: &str = include_str!("fn_vectors/0041f160.vec");
const FN_41F180: &str = include_str!("fn_vectors/0041f180.vec");
const FN_41F280: &str = include_str!("fn_vectors/0041f280.vec");
const FN_9EF750: &str = include_str!("fn_vectors/009ef750.vec");

/// `0x41F160`: `_CIacos` of the float, `st0` the double; every row returned through MSVCR80's own code. PART of the
/// function only: the port's `acos` is the host's double `acos`, which is NOT MSVCR80's `__libm_sse2_acos`: they agree
/// on every NaN, infinity, domain-error and exact row, and on the rest differ by at most one unit in the last place
/// of the double on some rows. This test checks that bound and counts the exact rows; the function stays `ported-part`.
#[test]
fn fn_0041f160_acos_within_one_ulp_of_the_crt() {
    let v = load(FN_41F160, "0x0041f160");
    all_returned(&v.cases);
    let (mut exact, mut off_by_one, mut special) = (0usize, 0usize, 0usize);
    for case in &v.cases {
        let x = case.input_f32(0);
        let exe = extended_to_f64_bits(&case.outputs[0]);
        let rust = acos_41f160(x).to_bits();
        let what = format!("case {} x={:#010x}", case.index, x.to_bits());
        if f64::from_bits(exe).is_nan() || f64::from_bits(rust).is_nan() || f64::from_bits(exe).is_infinite() {
            special += 1;
            same_f64(&what, exe, rust, snan_row(&[x.to_bits()]));
        } else if exe == rust {
            exact += 1;
        } else {
            assert_eq!(exe.abs_diff(rust), 1, "{what}: more than one ulp apart: exe {exe:#018x} port {rust:#018x}");
            off_by_one += 1;
        }
    }
    eprintln!("fn_0041f160: {} rows, {exact} exact, {off_by_one} one ulp apart, {special} NaN rows", v.cases.len());
    assert!(exact > 20 && special > 5, "the rows reach finite values ({exact}) and NaN/domain rows ({special})");
}

/// `0x41F180`: the copy scaled by the reciprocal root of `x² + y² + z²`, negated when `w` is below 0.
#[test]
fn fn_0041f180_scaled_copy() {
    let v = load(FN_41F180, "0x0041f180");
    all_returned(&v.cases);
    let (mut zero_len, mut scaled, mut negated, mut kept) = (0usize, 0usize, 0usize, 0usize);
    for case in &v.cases {
        let src = &case.inputs[0];
        let q = [f32_at(src, 0), f32_at(src, 4), f32_at(src, 8), f32_at(src, 12)];
        let snan = snan_row(&q.map(f32::to_bits));
        let n = (q[0] * q[0] + q[1] * q[1]) + q[2] * q[2];
        if n == 0.0 {
            zero_len += 1;
        } else {
            scaled += 1;
        }
        if 0.0 > q[3] {
            negated += 1;
        } else {
            kept += 1;
        }
        let rust = quat_unit_axis_positive_w(q);
        let out = &case.outputs[0];
        for (lane, r) in rust.iter().enumerate() {
            same_f32(&format!("case {} lane {lane} src {:08x?}", case.index, q.map(f32::to_bits)), word(out, 4 * lane), r.to_bits(), snan);
        }
    }
    assert!(zero_len >= 2 && scaled >= 50 && negated >= 20 && kept >= 20, "branches: {zero_len} {scaled} {negated} {kept}");
}

/// `0x41F280`: `0x8231D0` of the matrix at `esi`, written to `[edi]`.
#[test]
fn fn_0041f280_matrix_to_quaternion_at_edi() {
    let v = load(FN_41F280, "0x0041f280");
    all_returned(&v.cases);
    for case in &v.cases {
        let src = &case.inputs[0];
        let mut m = [0.0f32; 16];
        for off in [0usize, 4, 8, 16, 20, 24, 32, 36, 40] {
            m[off / 4] = f32_at(src, off);
        }
        let snan = snan_row(&m.map(f32::to_bits));
        let rust = matrix_to_quaternion_41f280(&m);
        let out = &case.outputs[0];
        for (lane, r) in rust.iter().enumerate() {
            same_f32(&format!("case {} lane {lane}", case.index), word(out, 4 * lane), r.to_bits(), snan);
        }
    }
}

/// `0x9EF750`: the default record's written words, against `FootIkSetup::exe_default`.
#[test]
fn fn_009ef750_default_setup() {
    let v = load(FN_9EF750, "0x009ef750");
    all_returned(&v.cases);
    let s = FootIkSetup::exe_default();
    for case in &v.cases {
        let o = &case.outputs[0];
        let w16 = |off: usize| u16::from_le_bytes([o[off], o[off + 1]]);
        assert_eq!(word(o, 0), 0, "+0");
        assert_eq!([w16(4), w16(6), w16(8)], [s.hip as u16, s.knee as u16, s.ankle as u16], "bones");
        for (base, vec) in [(0x10, s.knee_axis), (0x20, s.foot_end), (0x30, s.world_up), (0x40, s.model_up)] {
            for (lane, f) in vec.iter().enumerate() {
                assert_eq!(word(o, base + 4 * lane), f.to_bits(), "vector +{base:#x} lane {lane}");
            }
        }
        let floats = [
            (0x50, s.ground_height),
            (0x54, s.planted_height),
            (0x58, s.raised_height),
            (0x5C, s.max_height),
            (0x60, s.min_height),
            (0x64, s.knee_cos_lower),
            (0x68, s.knee_cos_upper),
            (0x6C, s.ray_up),
            (0x70, s.ray_down),
        ];
        for (off, f) in floats {
            assert_eq!(word(o, off), f.to_bits(), "+{off:#x}");
        }
        assert_eq!(o[0x74] != 0, s.foot_locking, "+0x74");
        assert_eq!(o[0x74], 0, "+0x74 is the byte 0");
    }
}
