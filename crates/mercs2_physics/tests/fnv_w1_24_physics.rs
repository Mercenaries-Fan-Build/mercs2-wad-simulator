//! The lane's exe functions against the exe's own bytes: each test reads the vectors file that `mercs2_probe fn-vectors`
//! wrote for one function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the same inputs to the port's own item
//! that does the function's work, and compares every captured output bit for bit.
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

    /// The little-endian word at `off` of a captured buffer.
    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// Four f32 lanes read from a buffer at `off`, by bits.
    pub fn vec4(b: &[u8], off: usize) -> [f32; 4] {
        core::array::from_fn(|k| f32::from_bits(word(b, off + 4 * k)))
    }

    /// A signalling single: exponent all ones, fraction not zero, top fraction bit clear.
    pub fn is_snan(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 && bits & 0x0040_0000 == 0
    }

    /// A NaN's bits with the top fraction bit set; any other value unchanged.
    ///
    /// Signalling-NaN rule (main, 2026-12-21): the harness's emulator keeps a signalling NaN's bits through `fld m32`
    /// and `fld m64`, but a real x87 quiets it at the load (with the invalid exception masked, as the game runs), which is
    /// Intel's manual, INFERRED here (no hardware run). The port follows the processor for the x87 helpers, and the
    /// row is compared after this on both sides only when a float input of the row is a signalling NaN.
    pub fn quieted(bits: u32) -> u32 {
        if bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 {
            bits | 0x0040_0000
        } else {
            bits
        }
    }

    /// Whether a row is a signalling-NaN row: any of its float inputs (given as bits) is a signalling NaN.
    pub fn snan_row(float_inputs: impl IntoIterator<Item = u32>) -> bool {
        float_inputs.into_iter().any(is_snan)
    }

    /// The NaN an invalid operation gives, on the two machines (main, 2026-12-22). The exe's processor is an x86: an
    /// invalid operation (infinity minus infinity, zero times infinity, 0/0, the root of a negative) gives the x86 indefinite
    /// `0xFFC00000`. The port's Rust runs on arm64 here, which gives the default NaN `0x7FC00000` for the same operation. The
    /// port is not changed for it. Only that exact pair is taken as equal: any other payload, or the pair the other way round,
    /// is a difference.
    pub fn invalid_nan_pair(exe: u32, port: u32) -> bool {
        exe == 0xFFC0_0000 && port == 0x7FC0_0000
    }

    /// The four lanes at `off` of a captured buffer must equal the port's lanes bit for bit, or on a signalling-NaN
    /// row (`snan`) after [`quieted`] on both sides; the pair of [`invalid_nan_pair`] is equal too.
    pub fn check_lanes(exe: &[u8], off: usize, port: &[f32], what: &str, case: u32, snan: bool) {
        let norm = |b: u32| if snan { quieted(b) } else { b };
        for (k, lane) in port.iter().enumerate() {
            let (p, e) = (norm(lane.to_bits()), norm(word(exe, off + 4 * k)));
            assert!(p == e || invalid_nan_pair(e, p), "case {case} {what} lane {k}: exe {e:#010x} port {p:#010x}");
        }
    }
}

use mercs2_physics::hkp::motion::Motion;
use mercs2_physics::hkp::shape::{inverse, Aabb, BoxShape, CapsuleShape, Convex, ConvexShape, ConvexTransformShape, ConvexTranslateShape, SphereShape, Transform, Vec4};
use support::{check_lanes, load, returned, snan_row, vec4, word};

/// `0x8A9190`, `SphereShape::support` (`shape.rs`): the exe writes (+0, +0, +0, +0) to the out vector and reads
/// nothing of the direction; the port answers the same four zero lanes whatever the direction.
#[test]
fn fn_008a9190_sphere_support() {
    let v = load(include_str!("fn_vectors/008a9190.vec"), "0x008a9190");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (62, 0));
    let s = SphereShape { radius: 1.0 };
    for c in ok {
        let dir = vec4(&c.inputs[0], 0);
        let got = s.support(&dir);
        let snan = snan_row((0..4).map(|k| word(&c.inputs[0], 4 * k)));
        check_lanes(&c.outputs[0], 0, &got, "support", c.index, snan);
    }
}

/// `0x8A91B0`, `SphereShape::convert_vertex_ids` (`shape.rs`): the exe writes one (+0, +0, +0, +0) vector per id, and
/// nothing for a count of zero or below (the `js` at 0x8A91B7, which the port cannot express: its count is a slice
/// length). The 9 out vectors start at the exe's 0xCD fill, so the vectors past the count must stay 0xCD.
#[test]
fn fn_008a91b0_sphere_convert_ids() {
    let v = load(include_str!("fn_vectors/008a91b0.vec"), "0x008a91b0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (48, 0));
    let s = SphereShape { radius: 1.0 };
    for c in ok {
        let n = c.input_u32(1) as i32;
        let exe_out = &c.outputs[0];
        if n < 0 {
            // the exe's js path: nothing written; no port call has a negative count
            assert!(exe_out.iter().all(|&b| b == 0xCD), "case {} n {n}: the exe writes nothing", c.index);
            continue;
        }
        let ids = vec![0u16; n as usize];
        let mut out = [[f32::from_bits(0xCDCD_CDCD); 4]; 9];
        s.convert_vertex_ids(&ids, &mut out);
        for (k, vtx) in out.iter().enumerate() {
            check_lanes(exe_out, 16 * k, vtx, &format!("n {n} vertex {k}"), c.index, false);
        }
    }
}

/// `0x8DF4D0`, `Motion::set_linear_velocity` (`motion.rs`, virtual slot 16): the four lanes of the vector copied to
/// `+0xD0`. A row with a signalling-NaN lane compares after [`support::quieted`] on both sides (the x87 load quiets it).
#[test]
fn fn_008df4d0_set_linear_velocity() {
    let v = load(include_str!("fn_vectors/008df4d0.vec"), "0x008df4d0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (67, 0));
    for c in ok {
        let (inp, out) = (&c.inputs[0], &c.outputs[0]);
        let mut m = Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0, 0, 0);
        m.set_linear_velocity(vec4(&c.inputs[1], 0));
        let snan = snan_row((0..4).map(|k| word(&c.inputs[1], 4 * k)));
        check_lanes(out, 0xD0, &m.linear_velocity, "linear velocity", c.index, snan);
        // the exe writes nothing else of the motion
        assert_eq!(out[..0xD0], inp[..0xD0], "case {} bytes before +0xD0", c.index);
        assert_eq!(out[0xE0..], inp[0xE0..], "case {} bytes after +0xDF", c.index);
    }
}

/// `0x8DF500`, `Motion::set_angular_velocity` (`motion.rs`, virtual slot 17): the four lanes copied to `+0xE0`, as
/// [`fn_008df4d0_set_linear_velocity`].
#[test]
fn fn_008df500_set_angular_velocity() {
    let v = load(include_str!("fn_vectors/008df500.vec"), "0x008df500");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (67, 0));
    for c in ok {
        let (inp, out) = (&c.inputs[0], &c.outputs[0]);
        let mut m = Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0, 0, 0);
        m.set_angular_velocity(vec4(&c.inputs[1], 0));
        let snan = snan_row((0..4).map(|k| word(&c.inputs[1], 4 * k)));
        check_lanes(out, 0xE0, &m.angular_velocity, "angular velocity", c.index, snan);
        assert_eq!(out[..0xE0], inp[..0xE0], "case {} bytes before +0xE0", c.index);
        assert_eq!(out[0xF0..], inp[0xF0..], "case {} bytes after +0xEF", c.index);
    }
}

/// `0x8A8150`, the box's halfExtents store (`shape.rs`, the `BoxShape::new` ctor `0x8A86C0` runs this on its
/// `halfExtents`): the four lanes copied to `+0x20`, then w := min(x, y, z) by the exe's compares. The port's
/// [`BoxShape::new`] computes the same four lanes; this test reads its `half_extents`, so the radius it also sets is
/// not part of this function and is not compared.
#[test]
fn fn_008a8150_box_half_extents_min_w() {
    let v = load(include_str!("fn_vectors/008a8150.vec"), "0x008a8150");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (202, 0));
    for c in ok {
        let he = vec4(&c.inputs[1], 0);
        let got = BoxShape::new(he, 0.0);
        let snan = snan_row((0..4).map(|k| word(&c.inputs[1], 4 * k)));
        check_lanes(&c.outputs[0], 0x20, &got.half_extents, "half extents", c.index, snan);
        // the exe writes nothing else of the shape
        assert_eq!(c.outputs[0][..0x20], c.inputs[0][..0x20], "case {} bytes before +0x20", c.index);
        assert_eq!(c.outputs[0][0x30..], c.inputs[0][0x30..], "case {} bytes after +0x2F", c.index);
    }
}

/// `0x8DF530`, `Motion::apply_linear_impulse` (`motion.rs`, virtual slot 18): v_i := f32(J_i · m + v_i) on the four lanes,
/// with m the inverse mass at `+0xCC` (the port's `inertia_and_mass_inv[3]`); the x87 keeps the product and the sum at
/// 53 bits and rounds once, at the store.
#[test]
fn fn_008df530_apply_linear_impulse() {
    let v = load(include_str!("fn_vectors/008df530.vec"), "0x008df530");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (295, 0));
    for c in ok {
        let (inp, out) = (&c.inputs[0], &c.outputs[0]);
        let mut m = Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0, 0, 0);
        m.inertia_and_mass_inv[3] = f32::from_bits(word(inp, 0xCC));
        m.linear_velocity = vec4(inp, 0xD0);
        let j = vec4(&c.inputs[1], 0);
        m.apply_linear_impulse(j);
        let snan = snan_row(
            [word(inp, 0xCC), word(inp, 0xD0), word(inp, 0xD4), word(inp, 0xD8), word(inp, 0xDC)]
                .into_iter()
                .chain((0..4).map(|k| word(&c.inputs[1], 4 * k))),
        );
        check_lanes(out, 0xD0, &m.linear_velocity, "linear velocity", c.index, snan);
        // the exe writes nothing else of the motion
        assert_eq!(out[..0xD0], inp[..0xD0], "case {} bytes before +0xD0", c.index);
        assert_eq!(out[0xE0..], inp[0xE0..], "case {} bytes after +0xDF", c.index);
    }
}

/// `0x8A9220`, `SphereShape::get_aabb` (`shape.rs`): r = f32(radius + tol); min_k = f32(t_k − r), max_k = f32(t_k + r) on the
/// four translation lanes of the transform.
#[test]
fn fn_008a9220_sphere_get_aabb() {
    let v = load(include_str!("fn_vectors/008a9220.vec"), "0x008a9220");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (226, 0));
    for c in ok {
        let radius_bits = word(&c.inputs[0], 0x10);
        let s = SphereShape { radius: f32::from_bits(radius_bits) };
        let t: Transform = core::array::from_fn(|k| f32::from_bits(word(&c.inputs[1], 4 * k)));
        let tol_bits = word(&c.inputs[2], 0);
        let got: Aabb = s.get_aabb(&t, f32::from_bits(tol_bits));
        let snan = snan_row(
            [radius_bits, tol_bits].into_iter().chain((0..16).map(|k| word(&c.inputs[1], 4 * k))),
        );
        check_lanes(&c.outputs[0], 0, &got.min, "min", c.index, snan);
        check_lanes(&c.outputs[0], 0x10, &got.max, "max", c.index, snan);
    }
}

/// `0x8A81D0`, `BoxShape::get_aabb` (`shape.rs`): r = f32(radius + tol), then the helper `0x8A8BC0` (run as it is) gives
/// the rotated half extents and the box's aabb, read here through the port's [`BoxShape::get_aabb`].
///
/// PARTIAL, function open: a row where two NaN operands of the same significand and opposite sign meet in one x87 operation
/// makes `x87::nan` panic by design (its tie rule is unproven, `x87.rs`). Those rows are not compared; the test asserts that
/// the rows that panic are exactly `TIE_ROWS`. The rule the exe's rows show for the tie is in `REVIEW_w1_24_physics.md`.
/// Case 298 (signalling NaNs everywhere) is not a hardware tie: the emulator keeps a signalling NaN through `fld`, so it
/// meets a quiet NaN there and returns the quiet one, where the port, which quiets at `ld`, meets a tie.
#[test]
fn fn_008a81d0_box_get_aabb_all_rows_but_the_nan_ties() {
    const TIE_ROWS: [u32; 2] = [297, 298];
    let v = load(include_str!("fn_vectors/008a81d0.vec"), "0x008a81d0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (421, 0));
    let mut tie_rows = Vec::new();
    for c in ok {
        let he: Vec4 = vec4(&c.inputs[0], 0x20);
        let radius_bits = word(&c.inputs[0], 0x10);
        let b = BoxShape { radius: f32::from_bits(radius_bits), half_extents: he };
        let t: Transform = core::array::from_fn(|k| f32::from_bits(word(&c.inputs[1], 4 * k)));
        let tol_bits = word(&c.inputs[2], 0);
        let Ok(got) = std::panic::catch_unwind(|| b.get_aabb(&t, f32::from_bits(tol_bits))) else {
            tie_rows.push(c.index);
            continue;
        };
        let snan = snan_row(
            [radius_bits, tol_bits]
                .into_iter()
                .chain((0..4).map(|k| word(&c.inputs[0], 0x20 + 4 * k)))
                .chain((0..16).map(|k| word(&c.inputs[1], 4 * k))),
        );
        check_lanes(&c.outputs[0], 0, &got.min, "min", c.index, snan);
        check_lanes(&c.outputs[0], 0x10, &got.max, "max", c.index, snan);
    }
    assert_eq!(tie_rows, TIE_ROWS, "the rows the x87 model cannot decide");
}

/// `0x8CB820`, `ConvexTranslateShape::support` (`shape.rs`): the child's support along `dir` (its vtable slot +0x30, which is
/// the box's `0x8A8200` or the sphere's `0x8A9190`), then out.xyz += the translation; out.w is the child's word. The child
/// object is the heap buffer at input 3; its first dword is the vtable the exe calls through (`0xB56F44` box, `0xB56F9C`
/// sphere, read from the image). The port's child is the `Convex` variant of that table.
#[test]
fn fn_008cb820_convex_translate_support() {
    const BOX_VTABLE: u32 = 0x00B5_6F44;
    const SPHERE_VTABLE: u32 = 0x00B5_6F9C;
    let v = load(include_str!("fn_vectors/008cb820.vec"), "0x008cb820");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (209, 0));
    for c in ok {
        let (sf, dir_b, child_b) = (&c.inputs[0], &c.inputs[1], &c.inputs[3]);
        let radius = f32::from_bits(word(child_b, 0x10));
        let child = match word(child_b, 0) {
            BOX_VTABLE => Convex::Box(BoxShape { radius, half_extents: vec4(child_b, 0x20) }),
            SPHERE_VTABLE => Convex::Sphere(SphereShape { radius }),
            other => panic!("case {}: child vtable {other:#x} is neither the box nor the sphere table", c.index),
        };
        let s = ConvexTranslateShape::new(child, vec4(sf, 0x20));
        let got = s.support(&vec4(dir_b, 0));
        let snan = support::snan_row(
            (0..3).map(|k| word(sf, 0x20 + 4 * k))
                .chain((0..4).map(|k| word(dir_b, 4 * k)))
                .chain([word(child_b, 0x10), word(child_b, 0x20), word(child_b, 0x24), word(child_b, 0x28), word(child_b, 0x2C)]),
        );
        check_lanes(&c.outputs[0], 0, &got, "support", c.index, snan);
    }
}

/// `0x8CBB60`, `ConvexTranslateShape::get_aabb` (`shape.rs`): the child's get_aabb under t (the box `0x8A81D0` or the sphere
/// `0x8A9220`, run as the exe has them), then the translation turned by t (`rotate`'s grouping) added to the child's min
/// and max. All eight lanes are compared. The generated rows keep to the sphere child (the box's NaN-input rows are open
/// for `0x8A81D0`); the explicit rows carry the box and the infinite and signed-zero lanes.
#[test]
fn fn_008cbb60_convex_translate_get_aabb() {
    const BOX_VTABLE: u32 = 0x00B5_6F44;
    const SPHERE_VTABLE: u32 = 0x00B5_6F9C;
    let v = load(include_str!("fn_vectors/008cbb60.vec"), "0x008cbb60");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (206, 0));
    for c in ok {
        let (sf, t_b, child_b, out) = (&c.inputs[0], &c.inputs[1], &c.inputs[4], &c.outputs[0]);
        let tol = c.input_f32(2);
        let radius = f32::from_bits(word(child_b, 0x10));
        let child = match word(child_b, 0) {
            BOX_VTABLE => Convex::Box(BoxShape { radius, half_extents: vec4(child_b, 0x20) }),
            SPHERE_VTABLE => Convex::Sphere(SphereShape { radius }),
            other => panic!("case {}: child vtable {other:#x} is neither the box nor the sphere table", c.index),
        };
        let mut t: Transform = [0.0; 16];
        for (k, lane) in t.iter_mut().enumerate() {
            *lane = f32::from_bits(word(t_b, 4 * k));
        }
        let s = ConvexTranslateShape::new(child, vec4(sf, 0x20));
        let a = s.get_aabb(&t, tol);
        let snan = snan_row(
            (0..16)
                .map(|k| word(t_b, 4 * k))
                .chain((0..3).map(|k| word(sf, 0x20 + 4 * k)))
                .chain((0..4).map(|k| word(child_b, 0x20 + 4 * k)))
                .chain([word(child_b, 0x10), word(&c.inputs[2], 0)]),
        );
        check_lanes(out, 0, &a.min, "min", c.index, snan);
        check_lanes(out, 16, &a.max, "max", c.index, snan);
    }
}

/// `0x8CB860`, `ConvexTranslateShape::convert_vertex_ids` (`shape.rs`): the child's convert (the box `0x8A8300` reads the ids,
/// the sphere `0x8A91B0` does not), then xyz = f32(t + v) on each of the n vertices. All nine vertices are compared, so the
/// fill of the vertices the exe does not write is compared too. A negative n writes nothing in the exe; the port's count is
/// a slice length, so that row asserts the exe's nothing and no port call is made.
#[test]
fn fn_008cb860_convex_translate_convert_ids() {
    const BOX_VTABLE: u32 = 0x00B5_6F44;
    const SPHERE_VTABLE: u32 = 0x00B5_6F9C;
    let v = load(include_str!("fn_vectors/008cb860.vec"), "0x008cb860");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (210, 0));
    for c in ok {
        let (sf, ids_b, child_b, exe_out) = (&c.inputs[0], &c.inputs[1], &c.inputs[4], &c.outputs[0]);
        let n = c.input_u32(2) as i32;
        if n < 0 {
            assert!(exe_out.iter().all(|&b| b == 0xCD), "case {} n {n}: the exe writes nothing", c.index);
            continue;
        }
        let radius = f32::from_bits(word(child_b, 0x10));
        let child = match word(child_b, 0) {
            BOX_VTABLE => Convex::Box(BoxShape { radius, half_extents: vec4(child_b, 0x20) }),
            SPHERE_VTABLE => Convex::Sphere(SphereShape { radius }),
            other => panic!("case {}: child vtable {other:#x} is neither the box nor the sphere table", c.index),
        };
        let s = ConvexTranslateShape::new(child, vec4(sf, 0x20));
        let ids: Vec<u16> = (0..n as usize).map(|k| u16::from_le_bytes([ids_b[2 * k], ids_b[2 * k + 1]])).collect();
        let mut out = [[f32::from_bits(0xCDCD_CDCD); 4]; 9];
        s.convert_vertex_ids(&ids, &mut out);
        let snan = snan_row((0..3).map(|k| word(sf, 0x20 + 4 * k)).chain((0..4).map(|k| word(child_b, 0x20 + 4 * k))));
        for (k, vtx) in out.iter().enumerate() {
            check_lanes(exe_out, 16 * k, vtx, &format!("n {n} vertex {k}"), c.index, snan);
        }
    }
}

/// `0x8DF590`, the motion base constructor (`motion.rs`), the part the port has: the zero-flag path (byte +9 = 0xFF, the
/// `push 0` of `0x8F6035`) with the state initialiser `0xA071D0`. Compared: the deactivation counter, the deactivation
/// counts, the rotation (`0x88D070` in the exe), translation, com0, com1, rot0, rot1, comLocal, deltaAngle, objectRadius,
/// the damping, the velocities, the deactivation references. Not compared, and so the function is "open": the vtable word
/// and the word at +6 (no port field), the type byte at +8 (the derived constructor's, the port's Motion::new is the
/// box one), inertiaAndMassInv at +0xC0 (the box's); the caller's max velocities at +0xBC..+0xBE are the exe's fill.
/// The non-zero flag path (byte +9 = low nibble of (int)position.x) has no port item; its rows are counted, not compared.
#[test]
fn fn_008df590_motion_base_ctor_zero_flag() {
    let v = load(include_str!("fn_vectors/008df590.vec"), "0x008df590");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (332, 0));
    let mut zero_flag_rows = 0;
    let mut nonzero_flag_rows = 0;
    for c in ok {
        let (out, pos_b, rot_b, flag_b) = (&c.outputs[0], &c.inputs[1], &c.inputs[2], &c.inputs[3]);
        // The header bytes the port has no field for: the base vtable `mov [esi], 0xB58B94` (0x8DF59D), the word at +6 set to 1,
        // the type byte at +8 set to 0, and +4, +5 untouched.
        assert_eq!(word(out, 0), 0x00B5_8B94, "case {} vtable word", c.index);
        assert_eq!(out[4..6], [0xCD; 2], "case {} bytes +4, +5 are not written (the fill)", c.index);
        assert_eq!(u16::from_le_bytes([out[6], out[7]]), 1, "case {} word at +6", c.index);
        assert_eq!(out[8], 0, "case {} type byte", c.index);
        if word(flag_b, 0) & 0xFF != 0 {
            nonzero_flag_rows += 1;
            continue;
        }
        zero_flag_rows += 1;
        let m = Motion::new(vec4(pos_b, 0), vec4(rot_b, 0), 0, 0, 0);
        let snan = snan_row((0..4).map(|k| word(pos_b, 4 * k)).chain((0..4).map(|k| word(rot_b, 4 * k))));
        assert_eq!(out[9], m.deactivation_integrate_counter, "case {} deactivation integrate counter", c.index);
        assert_eq!(u16::from_le_bytes([out[0x0A], out[0x0B]]), m.deactivation_num_inactive_frames[0], "case {} deactivation frames 0", c.index);
        assert_eq!(u16::from_le_bytes([out[0x0C], out[0x0D]]), m.deactivation_num_inactive_frames[1], "case {} deactivation frames 1", c.index);
        for k in 0..3 {
            check_lanes(out, 0x10 + 0x10 * k, &m.rotation[k], "rotation", c.index, snan);
        }
        check_lanes(out, 0x40, &m.translation, "translation", c.index, snan);
        check_lanes(out, 0x50, &m.com0, "com0", c.index, snan);
        check_lanes(out, 0x60, &m.com1, "com1", c.index, snan);
        check_lanes(out, 0x70, &m.rot0, "rot0", c.index, snan);
        check_lanes(out, 0x80, &m.rot1, "rot1", c.index, snan);
        check_lanes(out, 0x90, &m.com_local, "comLocal", c.index, snan);
        check_lanes(out, 0xA0, &m.delta_angle, "deltaAngle", c.index, snan);
        assert_eq!(word(out, 0xB0), m.object_radius.to_bits(), "case {} objectRadius", c.index);
        assert_eq!(word(out, 0xB4), m.linear_damping.to_bits(), "case {} linear damping", c.index);
        assert_eq!(word(out, 0xB8), m.angular_damping.to_bits(), "case {} angular damping", c.index);
        assert_eq!(out[0xBC..0xD0], [0xCD; 20], "case {} bytes the base constructor does not write", c.index);
        check_lanes(out, 0xD0, &m.linear_velocity, "linear velocity", c.index, snan);
        check_lanes(out, 0xE0, &m.angular_velocity, "angular velocity", c.index, snan);
        check_lanes(out, 0xF0, &m.deactivation_ref_position[0], "deactivation ref position 0", c.index, snan);
        check_lanes(out, 0x100, &m.deactivation_ref_position[1], "deactivation ref position 1", c.index, snan);
        assert_eq!(word(out, 0x110), m.deactivation_ref_orientation[0], "case {} deactivation ref orientation 0", c.index);
        assert_eq!(word(out, 0x114), m.deactivation_ref_orientation[1], "case {} deactivation ref orientation 1", c.index);
    }
    assert!(zero_flag_rows > 0, "no zero-flag rows: the compared path was not reached");
    assert!(nonzero_flag_rows > 0, "no non-zero-flag rows: the open path was not reached");
}

/// `0x8A8200`, `BoxShape::support` (`shape.rs`): the half extents take the sign bit of the direction lane by lane, the
/// id is 8, 4, 2 for a resulting x, y, z strictly below zero (−0 and NaN give no bit), and out.w is bits(id | 0x3F000000).
#[test]
fn fn_008a8200_box_support() {
    let v = load(include_str!("fn_vectors/008a8200.vec"), "0x008a8200");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (346, 0));
    for c in ok {
        let (sf, dir_b) = (&c.inputs[0], &c.inputs[1]);
        let b = BoxShape { radius: f32::from_bits(word(sf, 0x10)), half_extents: vec4(sf, 0x20) };
        let got = b.support(&vec4(dir_b, 0));
        let snan = snan_row((0..4).map(|k| word(sf, 0x20 + 4 * k)).chain((0..4).map(|k| word(dir_b, 4 * k))));
        check_lanes(&c.outputs[0], 0, &got, "support", c.index, snan);
    }
}

/// `0x8A9680`, `CapsuleShape::support` (`shape.rs`): the dot of the direction with B − A, below zero gives A (id 0),
/// every other answer (zero, -0, NaN) gives B (id `0x10`). The out's w is the id's word, and a signalling-NaN row
/// quiets the NaN outputs (`quieted`).
#[test]
fn fn_008a9680_capsule_support() {
    let v = load(include_str!("fn_vectors/008a9680.vec"), "0x008a9680");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (406, 0));
    for c in ok {
        let (sf, dir_b) = (&c.inputs[0], &c.inputs[1]);
        let s = CapsuleShape { radius: f32::from_bits(word(sf, 0x10)), vertex_a: vec4(sf, 0x20), vertex_b: vec4(sf, 0x30) };
        let got = s.support(&vec4(dir_b, 0));
        let snan = snan_row(
            (0..4).map(|k| word(sf, 0x20 + 4 * k))
                .chain((0..4).map(|k| word(sf, 0x30 + 4 * k)))
                .chain((0..4).map(|k| word(dir_b, 4 * k))),
        );
        check_lanes(&c.outputs[0], 0, &got, "support", c.index, snan);
    }
}

/// `0x8DF3E0`, `Motion::set_position` (`motion.rs`, virtual slot 12): the body `0x897F30` (run as it is) zeroes deltaAngle,
/// sets the translation to p, com0.xyz = f32(p + R·comLocal) (com0.w kept), com1 = (com0.xyz, 0) and rot0 = rot1. The
/// fields are compared against the exe's bytes; the bytes the exe does not write (the rotation, comLocal, rot1 and the
/// rest of the motion) are compared unchanged. The signalling-NaN rule (`quieted`) applies to a row with a signalling
/// NaN among the inputs the body copies or reads.
#[test]
fn fn_008df3e0_set_position() {
    let v = load(include_str!("fn_vectors/008df3e0.vec"), "0x008df3e0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (424, 0));
    for c in ok {
        let (inp, out) = (&c.inputs[0], &c.outputs[0]);
        let mut m = Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0, 0, 0);
        m.rotation = [vec4(inp, 0x10), vec4(inp, 0x20), vec4(inp, 0x30)];
        m.translation = vec4(inp, 0x40);
        m.com0 = vec4(inp, 0x50);
        m.com1 = vec4(inp, 0x60);
        m.rot0 = vec4(inp, 0x70);
        m.rot1 = vec4(inp, 0x80);
        m.com_local = vec4(inp, 0x90);
        m.delta_angle = vec4(inp, 0xA0);
        let p = vec4(&c.inputs[1], 0);
        m.set_position(p);
        let read_words = [0x10, 0x14, 0x18, 0x20, 0x24, 0x28, 0x30, 0x34, 0x38, 0x5C, 0x80, 0x84, 0x88, 0x8C, 0x90, 0x94, 0x98]
            .map(|off| word(inp, off));
        let snan = snan_row(read_words.into_iter().chain((0..4).map(|k| word(&c.inputs[1], 4 * k))));
        check_lanes(out, 0x40, &m.translation, "translation", c.index, snan);
        check_lanes(out, 0x50, &m.com0, "com0", c.index, snan);
        check_lanes(out, 0x60, &m.com1, "com1", c.index, snan);
        check_lanes(out, 0x70, &m.rot0, "rot0", c.index, snan);
        check_lanes(out, 0xA0, &m.delta_angle, "delta angle", c.index, snan);
        assert_eq!(out[..0x40], inp[..0x40], "case {} bytes before the translation", c.index);
        assert_eq!(out[0x80..0xA0], inp[0x80..0xA0], "case {} rot1 and comLocal", c.index);
        assert_eq!(out[0xB0..], inp[0xB0..], "case {} bytes after deltaAngle", c.index);
    }
}

/// `0x8DF420`, `Motion::set_position_and_rotation` (`motion.rs`, virtual slot 14): the body `0x897CA0` (run as it is, with the
/// quaternion helper `0x88D070`) sets deltaAngle to zero, rot0 = rot1 = q, the rotation matrix from q, translation = p,
/// com0.xyz = f32(p + R·comLocal) (com0.w kept) and com1 = (com0.xyz, 0). The fields are compared against the exe's bytes; the
/// bytes the exe does not write (the header, comLocal and the rest) are compared unchanged.
#[test]
fn fn_008df420_set_position_and_rotation() {
    let v = load(include_str!("fn_vectors/008df420.vec"), "0x008df420");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (362, 0));
    for c in ok {
        let (inp, out) = (&c.inputs[0], &c.outputs[0]);
        let mut m = Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0, 0, 0);
        m.com_local = vec4(inp, 0x90);
        m.com0 = vec4(inp, 0x50);
        let p = vec4(&c.inputs[1], 0);
        let q = vec4(&c.inputs[2], 0);
        m.set_position_and_rotation(p, q);
        let read_words = [0x5C, 0x90, 0x94, 0x98].map(|off| word(inp, off));
        let snan = snan_row(
            read_words
                .into_iter()
                .chain((0..4).map(|k| word(&c.inputs[1], 4 * k)))
                .chain((0..4).map(|k| word(&c.inputs[2], 4 * k))),
        );
        check_lanes(out, 0x10, &m.rotation[0], "rotation column 0", c.index, snan);
        check_lanes(out, 0x20, &m.rotation[1], "rotation column 1", c.index, snan);
        check_lanes(out, 0x30, &m.rotation[2], "rotation column 2", c.index, snan);
        check_lanes(out, 0x40, &m.translation, "translation", c.index, snan);
        check_lanes(out, 0x50, &m.com0, "com0", c.index, snan);
        check_lanes(out, 0x60, &m.com1, "com1", c.index, snan);
        check_lanes(out, 0x70, &m.rot0, "rot0", c.index, snan);
        check_lanes(out, 0x80, &m.rot1, "rot1", c.index, snan);
        check_lanes(out, 0xA0, &m.delta_angle, "delta angle", c.index, snan);
        assert_eq!(out[..0x10], inp[..0x10], "case {} bytes before the rotation", c.index);
        assert_eq!(out[0x90..0xA0], inp[0x90..0xA0], "case {} comLocal", c.index);
        assert_eq!(out[0xB0..], inp[0xB0..], "case {} bytes after deltaAngle", c.index);
    }
}

/// `0xA06F60`, the motion-state block of `Motion::new` (`motion.rs`): with ECX at the motion's com0 (`+0x50`), the exe writes
/// com0 = (p, 0), com1 = (p, 0), rot0 = rot1 = q and comLocal = 0 (`+0x40` of the block). The port's [`Motion::new`] sets
/// these fields in the same way. The translation, the rotation matrix and deltaAngle are other functions' work in the exe
/// and are not compared here. A row with a signalling-NaN input compares after `quieted` on both sides.
#[test]
fn fn_00a06f60_motion_state_block() {
    let v = load(include_str!("fn_vectors/00a06f60.vec"), "0x00a06f60");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (321, 0));
    for c in ok {
        let out = &c.outputs[0];
        let p = vec4(&c.inputs[1], 0);
        let q = vec4(&c.inputs[2], 0);
        let m = Motion::new(p, q, 0, 0, 0);
        let snan = snan_row((0..4).map(|k| word(&c.inputs[1], 4 * k)).chain((0..4).map(|k| word(&c.inputs[2], 4 * k))));
        check_lanes(out, 0x00, &m.com0, "com0", c.index, snan);
        check_lanes(out, 0x10, &m.com1, "com1", c.index, snan);
        check_lanes(out, 0x20, &m.rot0, "rot0", c.index, snan);
        check_lanes(out, 0x30, &m.rot1, "rot1", c.index, snan);
        check_lanes(out, 0x40, &m.com_local, "comLocal", c.index, snan);
    }
}

/// `0x88EB30`, `rotate` (`shape.rs`): the vector turned by the transform's rotation part, out = (x, y, z, +0). The port's
/// [`rotate`] is the same three sums in the asm's operand order; the w lane is the exe's +0.
#[test]
fn fn_0088eb30_rotate() {
    use mercs2_physics::hkp::shape::rotate;
    let v = load(include_str!("fn_vectors/0088eb30.vec"), "0x0088eb30");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (502, 0));
    for c in ok {
        let out = &c.outputs[0];
        let t: Transform = core::array::from_fn(|k| f32::from_bits(word(&c.inputs[1], 4 * k)));
        let vec3: [f32; 3] = core::array::from_fn(|k| f32::from_bits(word(&c.inputs[2], 4 * k)));
        let got = rotate(&t, &vec3);
        let snan = snan_row((0..16).map(|k| word(&c.inputs[1], 4 * k)).chain((0..3).map(|k| word(&c.inputs[2], 4 * k))));
        check_lanes(out, 0, &got, "rotated vector", c.index, snan);
        check_lanes(out, 12, &[0.0], "w", c.index, snan);
    }
}

/// `0x88EA10`, `transformPosition(T, v)` (`shape.rs`, `transform_position`): the point turned by the rotation part and moved by
/// the translation, out = (x, y, z, +0). The port's sums are the asm's grouping; the rows compare all four lanes.
#[test]
fn fn_0088ea10_transform_position() {
    use mercs2_physics::hkp::shape::transform_position;
    let v = load(include_str!("fn_vectors/0088ea10.vec"), "0x0088ea10");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (503, 0));
    for c in ok {
        let out = &c.outputs[0];
        let t: Transform = core::array::from_fn(|k| f32::from_bits(word(&c.inputs[1], 4 * k)));
        let p = vec4(&c.inputs[2], 0);
        let got = transform_position(&t, &p);
        let snan = snan_row((0..16).map(|k| word(&c.inputs[1], 4 * k)).chain((0..3).map(|k| word(&c.inputs[2], 4 * k))));
        check_lanes(out, 0, &got, "transformed point", c.index, snan);
    }
}

/// `0x893280`, `set_mul` (`shape.rs`, run as it is): out = A·B. The exe's loop computes column j of out from column j of B
/// turned by A, for j = 3, 2, 1, 0 (the translation column first), then adds A's translation to out's translation column
/// (`0x89336D`..`0x89338F`). All sixteen lanes of `out` are written by the exe, so the input bytes of `out` are not compared
/// against. A row with a signalling-NaN input compares after `quieted` on both sides.
///
/// PARTIAL, function open: case 2 (an infinity times minus infinity with a NaN in B's translation) makes the x87 model
/// meet a positive input NaN and its indefinite NaN in one addition, which the model panics on by design (the tie rule is
/// unproven, `x87.rs`). That case is not compared here; the test asserts it is the only such row, so nothing else is skipped.
#[test]
fn fn_00893280_set_mul_all_rows_but_the_nan_tie() {
    use mercs2_physics::hkp::shape::set_mul;
    let v = load(include_str!("fn_vectors/00893280.vec"), "0x00893280");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (670, 0));
    let mut tie_rows = Vec::new();
    for c in ok {
        let out = &c.outputs[0];
        let a: Transform = core::array::from_fn(|k| f32::from_bits(word(&c.inputs[1], 4 * k)));
        let b: Transform = core::array::from_fn(|k| f32::from_bits(word(&c.inputs[2], 4 * k)));
        match std::panic::catch_unwind(|| set_mul(&a, &b)) {
            Ok(got) => {
                let snan = snan_row((0..16).map(|k| word(&c.inputs[1], 4 * k)).chain((0..16).map(|k| word(&c.inputs[2], 4 * k))));
                check_lanes(out, 0, &got, "product", c.index, snan);
            }
            Err(_) => tie_rows.push(c.index),
        }
    }
    assert_eq!(tie_rows, vec![2], "the only row the x87 model cannot decide must be case 2");
}

/// `0x893AD0`, the transpose copy of a transform's 3x3 rotation (`shape.rs`, the rotation part of `FUN_008931E0`'s rigid inverse,
/// run as [`inverse`]): out[4c+r] = t[4r+c] for c, r in 0..3, the w lanes +0 (`+0xC`, `+0x1C`, `+0x2C`). The translation (`+0x30`)
/// is not written by this function: the exe leaves those bytes as they were, and that is checked; the port's [`inverse`] computes
/// the translation in its own function and is not compared here. A row with a signalling-NaN lane compares after `quieted` on
/// both sides (the x87 `fld` quiets it).
#[test]
fn fn_00893ad0_rotation_transpose() {
    let v = load(include_str!("fn_vectors/00893ad0.vec"), "0x00893ad0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (441, 0));
    for c in ok {
        let (inp, out) = (&c.inputs[0], &c.outputs[0]);
        let t: Transform = core::array::from_fn(|k| f32::from_bits(word(&c.inputs[1], 4 * k)));
        let got = inverse(&t);
        let snan = snan_row((0..16).map(|k| word(&c.inputs[1], 4 * k)));
        for q in 0..3 {
            check_lanes(out, 16 * q, &got[4 * q..4 * q + 4], "rotation row", c.index, snan);
        }
        assert_eq!(out[48..], inp[48..], "case {} bytes of the translation", c.index);
    }
}

/// `0x8CCA20`, `ConvexTransformShape::support` (`shape.rs`, run as it is): the direction turned by Lᵀ (x, y, z; its w is not
/// read), the child's support on it, then the child's result turned by L with the translation last, and w = the child's w.
/// The child is a box (`0x8A8200`) or a sphere (`0x8A9190`), both run as they are. A row with a signalling-NaN input
/// compares after `quieted` on both sides.
#[test]
fn fn_008cca20_convex_transform_support() {
    const BOX_VTABLE: u32 = 0x00B5_6F44;
    const SPHERE_VTABLE: u32 = 0x00B5_6F9C;
    let v = load(include_str!("fn_vectors/008cca20.vec"), "0x008cca20");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (206, 0));
    for c in ok {
        let (self_b, dir_b, child_b) = (&c.inputs[0], &c.inputs[1], &c.inputs[3]);
        let radius = f32::from_bits(word(child_b, 0x10));
        let child = match word(child_b, 0) {
            BOX_VTABLE => Convex::Box(BoxShape { radius, half_extents: vec4(child_b, 0x20) }),
            SPHERE_VTABLE => Convex::Sphere(SphereShape { radius }),
            other => panic!("case {}: child vtable {other:#x} is neither the box nor the sphere table", c.index),
        };
        let l: Transform = core::array::from_fn(|k| f32::from_bits(word(self_b, 0x20 + 4 * k)));
        let s = ConvexTransformShape::new(child, l);
        let dir: Vec4 = vec4(dir_b, 0);
        let got = s.support(&dir);
        let snan = snan_row(
            (0..16)
                .map(|k| word(self_b, 0x20 + 4 * k))
                .chain((0..3).map(|k| word(dir_b, 4 * k)))
                .chain([word(child_b, 0x10), word(child_b, 0x20), word(child_b, 0x24), word(child_b, 0x28), word(child_b, 0x2C)]),
        );
        check_lanes(&c.outputs[0], 0, &got, "support", c.index, snan);
    }
}

/// `0x8930B0`, `transform_approximately_equal` (`motion.rs`, run as it is): the byte at `out` is 1 when the rotation columns
/// (`0x893C20`, which the port runs inline as its rule for the three columns) and the translation have x, y, z within
/// `epsilon` (`|a − b| ≤ epsilon`, a NaN fails), w not compared; it is 0 otherwise. The exe writes only that byte; the other
/// bytes of `out` keep their fill. The port's bool must equal the byte bit for bit.
#[test]
fn fn_008930b0_transform_approximately_equal() {
    use mercs2_physics::hkp::motion::transform_approximately_equal;
    let v = load(include_str!("fn_vectors/008930b0.vec"), "0x008930b0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (686, 0));
    for c in ok {
        let a: Transform = core::array::from_fn(|k| f32::from_bits(word(&c.inputs[0], 4 * k)));
        let b: Transform = core::array::from_fn(|k| f32::from_bits(word(&c.inputs[2], 4 * k)));
        let eps = f32::from_bits(word(&c.inputs[3], 0));
        let got = transform_approximately_equal(&a, &b, eps);
        let out = &c.outputs[0];
        assert_eq!(out[1..], [0xCD; 3], "case {} bytes after the bool", c.index);
        assert_eq!(out[0], u8::from(got), "case {}: exe byte {} port {got}", c.index, out[0]);
    }
}

/// `0x8CC4E0`, `ConvexTransformShape::get_aabb` (`shape.rs`): the transform set_mul(t, L) (`0x893280`, run as it is) into a
/// temporary, then the child's getAabb (its vtable slot +0x1C: the box's `0x8A81D0` or the sphere's `0x8A9220`) on that
/// temporary, with the tolerance and the out pointer. L is this object's transform at +0x20; the child is the heap object at
/// +0x18. The child is the heap buffer at input 4 (self, t, tol, out, child); its first dword is the vtable the exe calls
/// through (`0xB56F44` box, `0xB56F9C` sphere, read from the image).
#[test]
fn fn_008cc4e0_convex_transform_get_aabb() {
    const BOX_VTABLE: u32 = 0x00B5_6F44;
    const SPHERE_VTABLE: u32 = 0x00B5_6F9C;
    let v = load(include_str!("fn_vectors/008cc4e0.vec"), "0x008cc4e0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (208, 0));
    for c in ok {
        let (self_b, t_b, tol_b, child_b) = (&c.inputs[0], &c.inputs[1], &c.inputs[2], &c.inputs[4]);
        let radius = f32::from_bits(word(child_b, 0x10));
        let child = match word(child_b, 0) {
            BOX_VTABLE => Convex::Box(BoxShape { radius, half_extents: vec4(child_b, 0x20) }),
            SPHERE_VTABLE => Convex::Sphere(SphereShape { radius }),
            other => panic!("case {}: child vtable {other:#x} is neither the box nor the sphere table", c.index),
        };
        let l: Transform = core::array::from_fn(|k| f32::from_bits(word(self_b, 0x20 + 4 * k)));
        let s = ConvexTransformShape::new(child, l);
        let t: Transform = core::array::from_fn(|k| f32::from_bits(word(t_b, 4 * k)));
        let tol = f32::from_bits(word(tol_b, 0));
        let got: Aabb = s.get_aabb(&t, tol);
        let snan = snan_row(
            (0..16)
                .map(|k| word(self_b, 0x20 + 4 * k))
                .chain((0..16).map(|k| word(t_b, 4 * k)))
                .chain([word(tol_b, 0), word(child_b, 0x10), word(child_b, 0x20), word(child_b, 0x24), word(child_b, 0x28), word(child_b, 0x2C)]),
        );
        check_lanes(&c.outputs[0], 0, &got.min, "min", c.index, snan);
        check_lanes(&c.outputs[0], 0x10, &got.max, "max", c.index, snan);
    }
}
