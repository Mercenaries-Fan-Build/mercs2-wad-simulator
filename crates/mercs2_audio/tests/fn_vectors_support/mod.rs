//! The reader the `fn_vectors` tests share: each test loads the vectors file `mercs2_probe fn-vectors` wrote for one
//! exe function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`) and checks the file is for that function and for
//! the image those vectors were run on.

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

/// The little-endian word at `off` of a captured buffer.
pub fn word(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

/// Whether `bits` (an f32) is a signalling NaN: exponent all ones, mantissa nonzero, top mantissa bit clear.
pub fn is_snan(bits: u32) -> bool {
    (bits & 0x7F80_0000) == 0x7F80_0000 && (bits & 0x007F_FFFF) != 0 && (bits & 0x0040_0000) == 0
}

/// Whether a row is a signalling-NaN row: any of its float inputs (given as f32 bits) is a signalling NaN.
pub fn snan_row(float_inputs: &[u32]) -> bool {
    float_inputs.iter().any(|&b| is_snan(b))
}

/// The signalling-NaN rule (main, 2026-12-21): the emulator keeps a signalling NaN's bits through a load, while a real
/// x87 or SSE load with the invalid exception masked quiets it (Intel SDM; INFERRED, not run on hardware), and the port
/// follows the processor. So on a signalling-NaN row, the top mantissa bit of every NaN float output is set on both sides
/// before the bits are compared. Every other row is compared bit for bit. `quiet_if` applies the rule to one word.
pub fn quiet_if(snan: bool, bits: u32) -> u32 {
    if snan && (bits & 0x7F80_0000) == 0x7F80_0000 && (bits & 0x007F_FFFF) != 0 {
        bits | 0x0040_0000
    } else {
        bits
    }
}

/// The host's default NaN, against the exe's (main, 2026-12-21). An invalid operation with no NaN operand (`inf - inf`,
/// `0 * inf`, `0 / 0`) gives `0xFFC00000` on x86 (SSE and x87 alike), which the exe runs on; this arm64 host gives
/// `0x7FC00000` for the same Rust operation. The port's arithmetic is IEEE and is not changed for it. So a port word of
/// `0x7FC00000` is taken as the exe's `0xFFC00000` when the exe's word is that, and only that pair: any other NaN payload,
/// or the pair the other way round, is still a difference. Returns the port's word with that one pair mapped.
pub fn host_default_nan(exe: u32, port: u32) -> u32 {
    if exe == 0xFFC0_0000 && port == 0x7FC0_0000 {
        exe
    } else {
        port
    }
}
