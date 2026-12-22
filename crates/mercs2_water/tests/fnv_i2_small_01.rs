//! Lane i2_small_01: the exe's own machine code for `FUN_004819C0`, run by `mercs2_probe fn-vectors`
//! (`tests/fn_vectors/004819c0.vec`), against the port's `waterline::coarse_height_sample`.

use mercs2_formats::fn_vectors::End;
use mercs2_water::waterline::coarse_height_sample;
use mercs2_water::Watermap;

mod support {
    use mercs2_formats::fn_vectors::Vectors;

    /// The exe image the vectors were run on: the `image_sha256` header of the vectors file.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file and check that its header names this function and this image.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("the vectors file parses");
        assert_eq!(v.header("function"), Some(function));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        v
    }

    /// A signalling single: exponent all ones, mantissa not zero, top mantissa bit clear.
    pub fn is_signalling_nan_bits(bits: u32) -> bool {
        (bits >> 23) & 0xFF == 0xFF && bits & 0x007F_FFFF != 0 && bits & 0x0040_0000 == 0
    }

    /// The signalling-NaN rule (main, 2026-12-21): the harness keeps a signalling NaN's bits through `fld`,
    /// whereas the processor quiets it at the load (the invalid exception is masked in the game), so the
    /// port's result for such a row carries the top mantissa bit. A test applies this to the NaN outputs
    /// of a row only when one of that row's float inputs is a signalling NaN, on both sides.
    pub fn quiet_if_signalling_row(row_has_signalling_input: bool, bits: u32) -> u32 {
        if row_has_signalling_input && (bits >> 23) & 0xFF == 0xFF && bits & 0x007F_FFFF != 0 {
            bits | 0x0040_0000
        } else {
            bits
        }
    }

    /// The invalid-operation NaN (main, 2026-12-22): an x86 processor gives `0xFFC00000` for an invalid
    /// operation (infinity minus infinity, zero times infinity), this arm64 machine gives `0x7FC00000` for
    /// the same Rust. The two compare equal only as that pair; any other NaN, or the pair the other way
    /// round, is a difference.
    pub fn same_invalid_op_nan(exe: u32, port: u32) -> bool {
        exe == 0xFFC0_0000 && port == 0x7FC0_0000
    }
}

fn f32_at(b: &[u8], o: usize) -> f32 {
    f32::from_le_bytes(b[o..o + 4].try_into().expect("four bytes"))
}

fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().expect("four bytes"))
}

/// A `watr` chunk whose coarse grid is the row's: the header words the exe object reads at `+0x20` (header
/// `+28`), `+0x24` (`+32`), `+0x2C` (`+24`), `+0x50` (`+36`) and `+0x54` (`+40`), a 1 x 1 fine grid, and the
/// row's u16 grid.
fn watermap_of_row(ecx: &[u8], data: &[u8]) -> Watermap {
    let (nz, nx) = (u32_at(ecx, 0x20), u32_at(ecx, 0x24));
    let mut buf = Vec::new();
    for w in [5u32, 1, 1] {
        buf.extend_from_slice(&w.to_le_bytes());
    }
    buf.extend_from_slice(&1.0f32.to_le_bytes()); // +12 fine cell
    buf.extend_from_slice(&0.0f32.to_le_bytes()); // +16 lowest
    buf.extend_from_slice(&0.0f32.to_le_bytes()); // +20 highest
    buf.extend_from_slice(&f32_at(ecx, 0x2C).to_le_bytes()); // +24 coarse cell
    buf.extend_from_slice(&nz.to_le_bytes()); // +28
    buf.extend_from_slice(&nx.to_le_bytes()); // +32
    buf.extend_from_slice(&f32_at(ecx, 0x50).to_le_bytes()); // +36 bias
    buf.extend_from_slice(&f32_at(ecx, 0x54).to_le_bytes()); // +40 scale
    buf.extend_from_slice(&0.0f32.to_le_bytes()); // layer 0
    buf.extend_from_slice(&[0, 0, 0]); // layers 1..3
    buf.extend_from_slice(&data[..(nx * nz * 2) as usize]);
    let mut map = Watermap::from_watr_bytes(&buf).expect("the chunk parses");
    map.origin_x = f32_at(ecx, 0x30);
    map.origin_z = f32_at(ecx, 0x38);
    map
}

/// `FUN_004819C0`: the coarse height grid's bilinear. Inputs: the watermap object (ecx), the point (eax: x at
/// +0, z at +8), the u16 grid behind `[ecx+0x4C]`. Output: xmm0. Control word 0x027F in the spec; 0x007F gives
/// identical rows (the arithmetic is SSE).
#[test]
fn fn_004819c0_coarse_height_bilinear() {
    let v = support::load(include_str!("fn_vectors/004819c0.vec"), "0x004819c0");
    assert!(!v.cases.is_empty());
    for c in &v.cases {
        assert_eq!(c.end, End::Returned, "case {}", c.index);
        let (ecx, p, data) = (&c.inputs[0], &c.inputs[1], &c.inputs[2]);
        let (x, z) = (f32_at(p, 0), f32_at(p, 8));
        let floats = [x, z, f32_at(ecx, 0x2C), f32_at(ecx, 0x30), f32_at(ecx, 0x38), f32_at(ecx, 0x50), f32_at(ecx, 0x54)];
        let row_snan = floats.iter().any(|f| support::is_signalling_nan_bits(f.to_bits()));
        let map = watermap_of_row(ecx, data);
        let port = coarse_height_sample(&map, x, z).unwrap_or_else(|| panic!("case {}: no value", c.index)).to_bits();
        let exe = c.output_u32(0);
        if support::same_invalid_op_nan(exe, port) {
            continue;
        }
        assert_eq!(support::quiet_if_signalling_row(row_snan, port), support::quiet_if_signalling_row(row_snan, exe), "case {}", c.index);
    }
}
