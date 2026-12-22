// OPEN 0x008BB7C0: the port's ConvexVerticesShape::get_aabb (shape.rs:189-195) differs from the exe on 28 of 599 rows (fn-vectors
// `tests/fn_vectors/008bb7c0.vec`, every row returned). One failing case: case 78. The exe's out min x, y, z and max x, y, z are
// 0xFFC00000 (the x87 indefinite, sign set) and min w, max w are 0; the port gives 0x7FC00000 in the same six lanes. Cause: the
// port's arithmetic is host `+`, `-` and `*` where the exe takes x87 `fadd`, `fsub` and `fmul`: `ld(c[k]) + ld(-e[k])` and
// `ld(c[k]) + ld(e[k])` (shape.rs:192-193, with `rotated_half_extents` at shape.rs:204-207 for `e`). The host's invalid operation
// (inf - inf, 0 * inf) gives arm64's default NaN (positive); x87 gives the indefinite (negative). Nothing else differs: the 28
// rows differ only in that sign. shape.rs belongs to lane w1_24, which has the fix. Switch this on once it is in.
//
// mod support {
//     use mercs2_formats::fn_vectors::{Case, End, Vectors};
//     pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";
//     pub fn load(text: &str, function: &str) -> Vectors {
//         let v = Vectors::parse(text).expect("vectors file parses");
//         assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
//         assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
//         v
//     }
//     pub fn all_returned(v: &Vectors) -> Vec<&Case> {
//         for c in &v.cases {
//             assert_eq!(c.end, End::Returned, "case {} returned", c.index);
//         }
//         v.cases.iter().collect()
//     }
//     pub fn word(b: &[u8], off: usize) -> u32 {
//         u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
//     }
//     // The signalling-NaN rule (BRIEF_LANE.md "Signalling NaNs"): on a row where a float input is a signalling NaN, the top
//     // fraction bit of every NaN float output is set on both sides before the comparison. The emulator keeps an SNaN's bits
//     // through `fld m32`; a real x87 quiets them (Intel's manual, INFERRED, not run on hardware).
//     pub fn is_signalling(bits: u32) -> bool {
//         bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 && bits & 0x0040_0000 == 0
//     }
//     pub fn quieted(buf: &[u8], offsets: &[usize]) -> Vec<u8> {
//         let mut out = buf.to_vec();
//         for &o in offsets {
//             let b = word(buf, o);
//             if b & 0x7F80_0000 == 0x7F80_0000 && b & 0x007F_FFFF != 0 {
//                 out[o..o + 4].copy_from_slice(&(b | 0x0040_0000).to_le_bytes());
//             }
//         }
//         out
//     }
// }
//
// use mercs2_physics::hkp::shape::{Aabb, ConvexVerticesShape, Transform};
// use support::{all_returned, is_signalling, load, quieted, word};
//
// /// `0x8BB7C0` (`FUN_008bb7c0`), the hull's getAabb wrapper: pad = f32(radius + tol), then `0x8BBE50` with `this+0x20`,
// /// `this+0x30`, the transform and the out. The port's item is `ConvexVerticesShape::get_aabb` (`shape.rs`).
// #[test]
// fn fn_008bb7c0_hull_get_aabb() {
//     let v = load(include_str!("fn_vectors/008bb7c0.vec"), "0x008bb7c0");
//     let rows = all_returned(&v);
//     assert_eq!(rows.len(), 599);
//     // outputs: [0] = out (32 bytes: min, max), [1] = self (96 bytes, which the exe does not write)
//     const FLOAT_IN_SELF: [usize; 13] = [0x10, 0x20, 0x24, 0x28, 0x2C, 0x30, 0x34, 0x38, 0x3C, 0x40, 0x44, 0x48, 0x4C];
//     const OUT_FLOATS: [usize; 8] = [0, 4, 8, 12, 16, 20, 24, 28];
//     let mut snan_rows = 0;
//     for c in rows {
//         let obj = &c.inputs[0];
//         let f = |o: usize| f32::from_bits(word(obj, o));
//         let shape = ConvexVerticesShape {
//             radius: f(0x10),
//             aabb_half_extents: [f(0x20), f(0x24), f(0x28), f(0x2C)],
//             aabb_center: [f(0x30), f(0x34), f(0x38), f(0x3C)],
//             rotated_vertices: Vec::new(),
//             num_vertices: 0,
//             plane_equations: Vec::new(),
//         };
//         let t: Transform = std::array::from_fn(|k| f32::from_bits(word(&c.inputs[1], 4 * k)));
//         let tol = c.input_f32(2);
//         let a: Aabb = shape.get_aabb(&t, tol);
//         let mut want = [0u8; 32];
//         for k in 0..4 {
//             want[4 * k..4 * k + 4].copy_from_slice(&a.min[k].to_bits().to_le_bytes());
//             want[16 + 4 * k..20 + 4 * k].copy_from_slice(&a.max[k].to_bits().to_le_bytes());
//         }
//         assert_eq!(c.outputs[1], *obj, "case {} the exe leaves the object as it was", c.index);
//         let signalling = FLOAT_IN_SELF.iter().any(|&o| is_signalling(word(obj, o)))
//             || c.inputs[1].chunks(4).any(|w| is_signalling(u32::from_le_bytes([w[0], w[1], w[2], w[3]])))
//             || is_signalling(word(&c.inputs[2], 0));
//         let (got, expect) = if signalling {
//             snan_rows += 1;
//             (quieted(&c.outputs[0], &OUT_FLOATS), quieted(&want, &OUT_FLOATS))
//         } else {
//             (c.outputs[0].clone(), want.to_vec())
//         };
//         assert_eq!(got, expect, "case {} the out (min, max)", c.index);
//     }
//     assert!(snan_rows > 0, "the signalling-NaN rule is exercised by some rows");
// }
