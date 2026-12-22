//! The job render_foliage's functions in `mercs2_formats` against the exe's own bytes: each test reads the vectors file
//! that `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the
//! same inputs to the port's item, and compares what the exe captured bit for bit.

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

    /// The cases that returned, and how many did not.
    pub fn returned(v: &Vectors) -> (Vec<&Case>, usize) {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        let other = v.cases.len() - ok.len();
        (ok, other)
    }

    /// `N` f32 words of an input buffer.
    pub fn floats<const N: usize>(buf: &[u8]) -> [f32; N] {
        std::array::from_fn(|i| f32::from_le_bytes(buf[4 * i..4 * i + 4].try_into().expect("four bytes")))
    }
}

use support::{floats, load, returned};

/// `0x004A4470`, `half_to_f32_bits` (foliage.rs): an IEEE half to f32 bits. All 3884 cases returned; the cases reach the
/// zero, subnormal, infinity, NaN and normal paths. Compared: xmm0 (low 32 bits) and the word the exe stores at
/// `0x00E90AF8`, both against the port's bits.
#[test]
fn fn_004a4470_half_to_f32_bits() {
    use mercs2_formats::foliage::half_to_f32_bits;
    let v = load(include_str!("fn_vectors/004a4470.vec"), "0x004a4470");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (3884, 0));
    for c in ok {
        let h = c.input_u32(0) as u16;
        let got = half_to_f32_bits(h);
        assert_eq!(got, c.output_u32(0), "case {}: half {h:#06x}: exe xmm0 {:#010x} port {got:#010x}", c.index, c.output_u32(0));
        assert_eq!(got, c.output_u32(1), "case {}: half {h:#06x}: exe global {:#010x} port {got:#010x}", c.index, c.output_u32(1));
    }
}

/// `0x004A4530`, `f32_bits_to_half` (foliage.rs): f32 bits to an IEEE half, through the SecuROM slot `0x244FBBC` (body
/// `0x500282`, run from the memory dump). All 3029 cases returned. Compared: ax, the half the function returns; the upper
/// half of eax is the leftover mantissa on the underflow exit and is not part of the result.
#[test]
fn fn_004a4530_f32_bits_to_half() {
    use mercs2_formats::foliage::f32_bits_to_half;
    let v = load(include_str!("fn_vectors/004a4530.vec"), "0x004a4530");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (3029, 0));
    for c in ok {
        let x = c.input_u32(0);
        let got = f32_bits_to_half(x);
        let want = c.output_u32(0) as u16;
        assert_eq!(got, want, "case {}: f32 {x:#010x}: exe {want:#06x} port {got:#06x}", c.index);
    }
}

/// `0x004A2E70`, `any_point_within_radius_sq` (foliage.rs): any of n points within the squared radius of a position.
/// Every case returned; the cases reach the n <= 0 exit, the loop running out, and a hit on the first, a later and the
/// last point (the spec's header names each). Compared: al (bit 0..7 of eax) against the port's bool; the high bytes of
/// eax are the caller's leftovers and are not compared.
#[test]
fn fn_004a2e70_any_point_within_radius_sq() {
    use mercs2_formats::foliage::any_point_within_radius_sq;
    let v = load(include_str!("fn_vectors/004a2e70.vec"), "0x004a2e70");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (593, 0));
    let mut hits = 0;
    for c in ok {
        let pos: [f32; 3] = floats(&c.inputs[0][..12]);
        let n = c.input_u32(1) as i32;
        let r2 = f32::from_le_bytes(c.inputs[2][0x6d8..0x6dc].try_into().expect("four bytes"));
        let pts: [f32; 64] = floats(&c.inputs[3]);
        let points: Vec<[f32; 4]> = (0..16).map(|i| [pts[i * 4], pts[i * 4 + 1], pts[i * 4 + 2], pts[i * 4 + 3]]).collect();
        let got = any_point_within_radius_sq(pos, r2, &points, n);
        let want = c.output_u32(0) & 0xff;
        hits += want as usize;
        assert_eq!(got as u32, want, "case {}: exe {want} port {got}", c.index);
    }
    assert!(hits > 20, "the vectors reach the hit exit: {hits}");
}
