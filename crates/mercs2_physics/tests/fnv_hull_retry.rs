//! `0x894500`, the matrix product under `0x8946F0`, against the exe's bytes: the port does its work in
//! [`multiply_in_place`], whose product is `0x894500`'s with `this` as a and the matrix as b.

use mercs2_formats::fn_vectors::{End, Vectors};
use mercs2_physics::hkp::inertia::multiply_in_place;

const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

fn word(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn matrix(b: &[u8]) -> [[f32; 4]; 3] {
    core::array::from_fn(|r| core::array::from_fn(|k| f32::from_bits(word(b, 16 * r + 4 * k))))
}

/// Bit for bit, but for the two NaN cases. A signalling NaN: the harness keeps it through `fld`, a processor quiets
/// it, so on a row with one among its inputs the NaN outputs are compared with their quiet bit set on both sides.
/// An invalid operation gives `0xFFC00000` on the exe's processor and `0x7FC00000` on the arm64 machine the tests
/// run on: exactly that pair compares equal.
fn same(exe: u32, port: u32, snan_row: bool) -> bool {
    let quiet = |w: u32| if snan_row && f32::from_bits(w).is_nan() { w | 0x0040_0000 } else { w };
    let (exe, port) = (quiet(exe), quiet(port));
    exe == port || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
}

/// `0x894500(result, a, b)`: each row of b times a, on every row, all twelve words the product forms and the three
/// w lanes.
#[test]
fn fn_00894500_product() {
    let v = Vectors::parse(include_str!("fn_vectors/00894500.vec")).expect("vectors file parses");
    assert_eq!(v.header("function"), Some("0x00894500"), "vectors file is for another function");
    assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
    for c in &v.cases {
        assert_eq!(c.end, End::Returned, "case {}", c.index);
        let snan = c.inputs[1..].iter().any(|b| {
            (0..b.len() / 4).any(|k| {
                let w = word(b, 4 * k);
                f32::from_bits(w).is_nan() && w & 0x0040_0000 == 0
            })
        });
        let mut product = matrix(&c.inputs[1]);
        multiply_in_place(&mut product, &matrix(&c.inputs[2]));
        for (r, row) in product.iter().enumerate() {
            for (k, p) in row.iter().enumerate() {
                let e = word(&c.outputs[0], 16 * r + 4 * k);
                assert!(same(e, p.to_bits(), snan), "case {}: row {r} lane {k}: exe {e:#010x}, port {:#010x}", c.index, p.to_bits());
            }
        }
    }
}
