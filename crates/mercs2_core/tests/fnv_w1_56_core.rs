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

    /// Whether `bits` is a single-precision NaN.
    pub fn is_nan(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0
    }

    /// Whether `bits` is a signalling NaN: a NaN whose top mantissa bit is clear.
    pub fn is_snan(bits: u32) -> bool {
        is_nan(bits) && bits & 0x0040_0000 == 0
    }

    /// The signalling-NaN rule (BRIEF_LANE.md, "Signalling NaNs"). The harness's emulator keeps a signalling NaN's bits
    /// through `fld m32` / `fld m64`, where a real x87 (the processor the port follows, with the invalid exception masked)
    /// quiets them at the load. So on a row whose float input is a signalling NaN, every NaN float output is given its top
    /// mantissa bit on both sides before the comparison. Every other row is compared bit for bit, and the rows are kept.
    pub fn quiet_snan_row(inputs: &[u32], outputs: &mut [u32], port: &mut [u32]) -> bool {
        if !inputs.iter().any(|&b| is_snan(b)) {
            return false;
        }
        for w in outputs.iter_mut().chain(port.iter_mut()) {
            if is_nan(*w) {
                *w |= 0x0040_0000;
            }
        }
        true
    }

    /// The NaN an invalid operation gives (BRIEF_LANE.md, "The NaN an invalid operation gives"). An invalid operation (zero
    /// times infinity, infinity minus infinity, 0/0) gives the indefinite NaN `0xFFC00000` on any x86 processor, x87 and SSE
    /// alike. The arm64 machine these tests run on gives `0x7FC00000` for the same Rust, so the port's NaN has the other
    /// sign bit there. Where the exe's word is exactly `0xFFC00000` and the port's exactly `0x7FC00000`, the port's word is
    /// taken as the exe's, so the two compare equal. Nothing else is loosened: any other NaN payload, and the pair the other
    /// way round, stays a difference. The port code is not changed for it.
    pub fn accept_invalid_nan(want: &[u32], got: &mut [u32]) {
        for (w, g) in want.iter().zip(got.iter_mut()) {
            if *w == 0xFFC0_0000 && *g == 0x7FC0_0000 {
                *g = *w;
            }
        }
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

/// `0x008231D0` (`FUN_008231d0`, 405 bytes), the matrix to quaternion. The spec's input is the matrix's nine rotation
/// floats (offsets `0x00, 0x04, 0x08, 0x10, 0x14, 0x18, 0x20, 0x24, 0x28`; the translation row is never read) and the
/// output is the quaternion `(x, y, z, w)` the exe stores at the out pointer. The port's item is
/// [`mercs2_core::d3dx::matrix_to_quaternion`], which reads the same nine entries of the row-major 4x4.
#[test]
fn fn_008231d0_matrix_to_quaternion() {
    let text = include_str!("fn_vectors/008231d0.vec");
    let v = support::load(text, "0x008231d0");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    assert!(!ok.is_empty(), "the vectors file has cases");
    const READ_AT: [usize; 9] = [0x00, 0x04, 0x08, 0x10, 0x14, 0x18, 0x20, 0x24, 0x28];
    for c in ok {
        let mut m = [0.0f32; 16];
        let mut inputs = Vec::with_capacity(READ_AT.len());
        for &off in READ_AT.iter() {
            let bits = support::word_at(&c.inputs[0], off);
            inputs.push(bits);
            m[off / 4] = f32::from_bits(bits);
        }
        let port = mercs2_core::d3dx::matrix_to_quaternion(&m);
        let mut port_bits: Vec<u32> = port.iter().map(|f| f.to_bits()).collect();
        let mut exe_bits: Vec<u32> = (0..4).map(|i| support::word_at(&c.outputs[0], 4 * i)).collect();
        support::quiet_snan_row(&inputs, &mut exe_bits, &mut port_bits);
        support::accept_invalid_nan(&exe_bits, &mut port_bits);
        assert_eq!(port_bits, exe_bits, "x, y, z, w bit for bit, case {}", c.index);
    }
}

/// `0x005211A0` (`FUN_005211a0`, 424 bytes), the look-at frame: the 4x4 block at `out` for the direction `d` (the spec's
/// `eax`), the `up` vector and the `position`. The spec's inputs are the three vectors (three floats each, offsets 0, 4, 8);
/// the output is the sixteen words of the block. The port's item is [`mercs2_core::d3dx::look_at`].
#[test]
fn fn_005211a0_look_at() {
    let text = include_str!("fn_vectors/005211a0.vec");
    let v = support::load(text, "0x005211a0");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    assert!(!ok.is_empty(), "the vectors file has cases");
    for c in ok {
        // The vectors file's inputs follow the spec's arguments in order: eax, s0 (the out block, empty), s1, s2.
        let (eax, s1, s2) = (&c.inputs[0], &c.inputs[2], &c.inputs[3]);
        let mut inputs: Vec<u32> = Vec::with_capacity(9);
        for b in [eax, s1, s2] {
            for i in 0..3 {
                inputs.push(support::word_at(b, 4 * i));
            }
        }
        let vec3 = |b: &[u8]| -> [f32; 3] { std::array::from_fn(|i| f32::from_bits(support::word_at(b, 4 * i))) };
        let d = vec3(eax);
        let up = vec3(s1);
        let position = vec3(s2);
        let port = mercs2_core::d3dx::look_at(d, up, position);
        let mut port_bits: Vec<u32> = port.iter().map(|f| f.to_bits()).collect();
        let mut exe_bits: Vec<u32> = (0..16).map(|i| support::word_at(&c.outputs[0], 4 * i)).collect();
        support::quiet_snan_row(&inputs, &mut exe_bits, &mut port_bits);
        support::accept_invalid_nan(&exe_bits, &mut port_bits);
        assert_eq!(port_bits, exe_bits, "the sixteen words of the block, case {}", c.index);
    }
}
