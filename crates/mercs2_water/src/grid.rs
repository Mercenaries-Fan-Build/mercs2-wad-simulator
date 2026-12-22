//! The water surface's projected grid: `FUN_00486390` (pc-v10), the builder of the vertex shader's
//! `SubDivParams` (`W+0x9E0`) and of the world → grid-map matrix `WakeWorldUV` (`W+0xC50`), with its
//! callees `FUN_00480570` (the frustum clipped to the height band), `FUN_00480E90` (a grid corner),
//! `FUN_00466190` (the look-at) and the band scan `FUN_00481550`.
//!
//! The builder puts a projector camera at the view's eye (raised to the top of the watermap's height band
//! plus 7 m), aims it at a point of the water plane, projects the part of the view frustum that lies in the
//! band onto the plane, and takes the bounding box of that in the projector's normalised coordinates as
//! the grid's `(u, v) ∈ [0, 1]²`. Spec and the exe-executed gate:
//! <https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/water_surface/grid/grid_spec.md>.
//!
//! Every operation is `f32` in the listing's order, the D3DX calls through [`mercs2_core::d3dx`]. The
//! `x87` steps are the cell index of the band scan (`FUN_00481000` / `FUN_00481050`, precision control 24:
//! the builder runs on the Direct3D thread) and `fsqrt`/`fabs`, which equal their `f32` forms there.

use mercs2_core::d3dx::{matrix_inverse, matrix_multiply, vec3_transform_coord_with, vec4_transform};

use crate::watermap::Watermap;

/// `FLT_MAX` (`0xBEA9AC`) and `−FLT_MAX` (`0xBEAA50`): the seeds of every extent.
const FLT_MAX: f32 = f32::MAX;
const NEG_FLT_MAX: f32 = -f32::MAX;
/// `0xB984A8`: the far corners are pulled in to this distance.
const FAR_CORNER_PULL_IN: f32 = 200.0;
/// `0xB9B980`: the aim ray's length is `far · 20`.
const AIM_RAY_FACTOR: f32 = 20.0;
/// `0xB9C174`: the look-ahead point is 10 m along the view.
const LOOK_AHEAD: f32 = 10.0;
/// `0xBB3E80`: the projector's eye is at least this far above the band's top.
const EYE_RAISE: f32 = 7.0;
/// `0xBBB99C`.
const HALF: f32 = 0.5;
/// `0xBEB554` and `0xBEB550`: `DeltaUV` = ±1/127.
const DELTA_UV: [f32; 2] = [f32::from_bits(0x3C01_0204), f32::from_bits(0xBC01_0204)];
/// `0xBEAA2C`: −0.0, the `−0 − x` of the mirrored ray.
const NEG_ZERO: f32 = -0.0;

/// The estimate of `rcpps(w)` the grid uses (see [`mercs2_core::d3dx::rcpps_estimate`]): for the LOD
/// points (w ≠ 1) it lands a few ulp from the capture CPU's, which the grid's ill-conditioning turns into
/// metres at the far lattice row (grid spec §5, form (b)).
pub use mercs2_core::d3dx::rcpps_estimate;

/// The view slot `S` and the view record `rec` as `FUN_00486390` reads them (grid spec §1).
#[derive(Clone, Debug)]
pub struct GridInputs<'a> {
    /// `S+0x2C != 0`: the view is enabled (`0x4863B5`).
    pub view_enabled: bool,
    /// The view index `root+0x2B92` is 2 (`0x4863C7`).
    pub view_index_is_2: bool,
    /// `W+0x1C != 0`: the water-globals block exists (`0x4863D3`).
    pub water_globals: bool,
    /// `rec+0x50`, `+0x54`: near and far.
    pub near: f32,
    pub far: f32,
    /// `rec+0x30`: the view's forward row; `rec+0x40`: its eye.
    pub forward: [f32; 3],
    pub eye: [f32; 3],
    /// `S+0x44..0xA3`: the four near and four far frustum corners in world space.
    pub corners: [[f32; 3]; 8],
    /// `S+0xAA0`: the view matrix; `S+0xAE0`: the camera-to-world matrix.
    pub view: [f32; 16],
    pub camera_to_world: [f32; 16],
    /// The D3D projection `FUN_00858F30` builds for the projector slot: near, far, fov, viewport and
    /// aspect terms are the view's own, so it is the view's projection (`S+0xB20`).
    pub projection: [f32; 16],
    /// `[0xD6AF84]`: the watermap, `None` for a null pointer (the band is 0..0).
    pub watermap: Option<&'a Watermap>,
    /// `[0xD6AF10]` = `G+0x190`: the sum of the wave amplitudes, the band's margin.
    pub amplitude_sum: f32,
}

/// `W+0x9E0..0xA27` and `W+0xC50..0xC8F`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GridWords {
    /// Corner0, DeltaU, DeltaV1, DeltaV2 (four lanes each), then DeltaUV (two).
    pub sub_div_params: [f32; 18],
    /// `WakeWorldUV`: four rows of four.
    pub wake_world_uv: [f32; 16],
}

/// What a call of `FUN_00486390` does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GridBuild {
    /// An early exit (`0x4863A0`–`0x4863D7`): nothing is written, not even the flag.
    Skipped,
    /// No part of the frustum lies in the band: `W+0xCA4` = 0 and the words keep the last frame's.
    Invisible,
    /// `W+0xCA4` = 1 and the words below are written.
    Visible(GridWords),
}

/// `!(a > b)` as the listing's `comiss` branches take it: true unless `a > b`, a NaN operand included.
fn not_above(a: f32, b: f32) -> bool {
    a.partial_cmp(&b) != Some(std::cmp::Ordering::Greater)
}

/// `comiss`-style running extents: `min` takes `v` unless `v > min`; `max` keeps itself if `max > v`.
fn widen(min: &mut f32, max: &mut f32, v: f32) {
    if not_above(v, *min) {
        *min = v;
    }
    if not_above(*max, v) {
        *max = v;
    }
}

/// The `EDX` of `FUN_00481000` / `FUN_00481050` after `fistp`: `trunc((p − origin) · (1/cell))` on the x87
/// at precision control 24 (each operation rounded to a float), truncated to an `i64` and kept as its low
/// dword. `fistp` gives `0x8000000000000000` (low dword 0) for NaN and for a value outside `i64`.
fn truncated_low_dword(p: f32, origin: f32, cell: f32) -> i32 {
    let a = p - origin;
    let b = 1.0 / cell;
    let t = f64::from((a * b).trunc());
    let q = if t.is_nan() || !(-9.223_372_036_854_776e18..9.223_372_036_854_776e18).contains(&t) {
        i64::MIN
    } else {
        t as i64
    };
    q as u32 as i32
}

/// `FUN_00481000` / `FUN_00481050`: [`truncated_low_dword`] clamped as the listing does: a negative value
/// gives 0, a value above `n − 1` (the exe's `n − 1` wraps at 32 bits) gives `n − 1`, anything else itself.
fn cell_index(p: f32, origin: f32, cell: f32, n: i32) -> i32 {
    let v = truncated_low_dword(p, origin, cell);
    let top = n.wrapping_sub(1);
    if v < 0 {
        0
    } else if v > top {
        top
    } else {
        v
    }
}

/// `FUN_00481550`: the lowest and highest of the watermap heights over the cells from `(ix0, iz0)` to
/// `(ix1, iz1)`; an empty range keeps the seeds.
fn height_band(map: &Watermap, min: [f32; 3], max: [f32; 3]) -> (f32, f32) {
    let (nx, nz) = (map.width(), map.height());
    // A parsed watermap has dimensions of at least 1 (`from_watr_bytes` refuses 0), so each index is in range.
    let index = |v: f32, origin: f32, n: usize| cell_index(v, origin, map.cell_size(), n as i32) as usize;
    let (ix0, ix1) = (index(min[0], map.origin_x, nx), index(max[0], map.origin_x, nx));
    let (iz0, iz1) = (index(min[2], map.origin_z, nz), index(max[2], map.origin_z, nz));
    let (mut lo, mut hi) = (FLT_MAX, NEG_FLT_MAX);
    if iz0 <= iz1 {
        for iz in iz0..=iz1 {
            for ix in ix0..=ix1 {
                let v = map.heights()[iz * nx + ix];
                if not_above(hi, v) {
                    hi = v;
                }
                if not_above(v, lo) {
                    lo = v;
                }
            }
        }
    }
    (lo, hi)
}

/// The three `normalize` steps of `FUN_00466190`: `sum = (z² + y²) + x²`, `sqrt` in `f32`, then `x · (1/len)`
/// per lane in the listing's operand orders; a zero length gives the zero vector.
fn normalize_466190(v: [f32; 3]) -> [f32; 3] {
    let len = (((v[2] * v[2]) + (v[1] * v[1])) + (v[0] * v[0])).sqrt();
    if len == 0.0 {
        return [0.0; 3];
    }
    let i = 1.0 / len;
    [i * v[0], v[1] * i, v[2] * i]
}

/// `FUN_00466190(target in EAX, eye in EDI)`: the camera-to-world matrix whose forward row is
/// `normalize(target − eye)`, right row `normalize(cross((0,1,0), f))` formed literally, up row
/// `normalize(cross(f, r))`, and whose translation row is the eye.
fn look_at(eye: [f32; 3], target: [f32; 3]) -> [f32; 16] {
    let d = [target[0] - eye[0], target[1] - eye[1], target[2] - eye[2]];
    let len = (((d[2] * d[2]) + (d[1] * d[1])) + (d[0] * d[0])).sqrt();
    let f = if len == 0.0 {
        [0.0; 3]
    } else {
        let i = 1.0 / len;
        [i * d[0], d[1] * i, d[2] * i]
    };
    let zero = 0.0f32;
    let r = normalize_466190([f[2] - f[1] * zero, f[0] * zero - f[2] * zero, f[1] * zero - f[0]]);
    let u = normalize_466190([r[2] * f[1] - r[1] * f[2], f[2] * r[0] - r[2] * f[0], r[1] * f[0] - f[1] * r[0]]);
    [r[0], r[1], r[2], 0.0, u[0], u[1], u[2], 0.0, f[0], f[1], f[2], 0.0, eye[0], eye[1], eye[2], 1.0]
}

/// The twelve edges of the frustum box (`0x48074F..0x4807F2`).
const EDGES: [(usize, usize); 12] = [(0, 1), (1, 2), (2, 3), (3, 0), (4, 5), (5, 6), (6, 7), (7, 4), (0, 4), (1, 5), (2, 6), (3, 7)];

/// `FUN_00480570`: the frustum's eight corners clipped to the slab `lo ≤ y ≤ hi` (the corners inside it,
/// and each edge's crossings of `y = lo` and `y = hi`), each point dropped onto `y = h` and projected
/// through `view_projection`. Returns the matrix mapping grid `(u, v)` to the projector's normalised
/// coordinates over the extents of those points, or `None` when no point is left.
fn lod_range(corners: &[[f32; 3]; 8], view_projection: &[f32; 16], h: f32, lo: f32, hi: f32, rcpps: &impl Fn(f32) -> f32) -> Result<Option<[f32; 16]>, String> {
    let mut points: Vec<[f32; 3]> = Vec::new();
    for c in corners {
        let y = c[1];
        if y < lo || y.is_nan() || hi < y {
            continue;
        }
        points.push(*c);
    }
    for (ia, ib) in EDGES {
        let (a, b) = (corners[ia], corners[ib]);
        for level in [lo, hi] {
            if a[1] > level {
                if b[1] > level {
                    continue;
                }
            } else if level > a[1] && level > b[1] {
                continue;
            }
            let t = (level - a[1]) / (b[1] - a[1]);
            points.push([(b[0] - a[0]) * t + a[0], (b[1] - a[1]) * t + a[1], (b[2] - a[2]) * t + a[2]]);
        }
    }
    if points.is_empty() {
        return Ok(None);
    }
    let (mut x0, mut x1, mut y0, mut y1) = (FLT_MAX, NEG_FLT_MAX, FLT_MAX, NEG_FLT_MAX);
    for p in &points {
        let q = vec3_transform_coord_with([p[0], h, p[2]], view_projection, rcpps)?;
        widen(&mut y0, &mut y1, q[1]);
        widen(&mut x0, &mut x1, q[0]);
    }
    let mut r = [0.0f32; 16];
    r[0] = x1 - x0;
    r[5] = y1 - y0;
    r[10] = 1.0;
    r[12] = x0;
    r[13] = y0;
    r[15] = 1.0;
    Ok(Some(r))
}

/// `FUN_00480E90(u, v, h, M)`: the homogeneous point of the plane `y = h·w` that `(u, v)` of grid space
/// maps to under `M` (grid space → world): the near-to-far line of `(u, v, ∓1, 1)` cut by the plane.
fn grid_corner(u: f32, v: f32, h: f32, m: &[f32; 16]) -> [f32; 4] {
    let p0 = vec4_transform([u, v, -1.0, 1.0], m);
    let p1 = vec4_transform([u, v, 1.0, 1.0], m);
    let t = (p0[3] * h - p0[1]) / ((p1[1] - p0[1]) - (p1[3] - p0[3]) * h);
    [0, 1, 2, 3].map(|c| (p1[c] - p0[c]) * t + p0[c])
}

/// `FUN_00486390(W)`. `rcpps` is the CPU's reciprocal estimate for the D3DX divides ([`rcpps_estimate`]).
/// An error is a `TransformCoord` whose w has no reciprocal.
pub fn build_grid(i: &GridInputs<'_>, rcpps: impl Fn(f32) -> f32) -> Result<GridBuild, String> {
    if !i.view_enabled || i.view_index_is_2 || !i.water_globals {
        return Ok(GridBuild::Skipped);
    }
    // The AABB of the near-plane corners and of the far corners pulled in to 200 m (0x486470..0x48661A).
    let (mut min, mut max) = ([FLT_MAX; 3], [NEG_FLT_MAX; 3]);
    let mut widen_all = |p: [f32; 3]| {
        for k in (0..3).rev() {
            widen(&mut min[k], &mut max[k], p[k]);
        }
    };
    for c in &i.corners[..4] {
        widen_all(*c);
    }
    let pull_in = FAR_CORNER_PULL_IN / i.far;
    for c in &i.corners[4..] {
        let t = vec3_transform_coord_with(*c, &i.view, &rcpps)?;
        let t = [pull_in * t[0], t[1] * pull_in, t[2] * pull_in];
        widen_all(vec3_transform_coord_with(t, &i.camera_to_world, &rcpps)?);
    }
    // The height band (0x486620..0x486695).
    let (lo, hi) = match i.watermap {
        None => (0.0, 0.0),
        Some(map) => {
            let (mn, mx) = height_band(map, min, max);
            (mn - i.amplitude_sum, i.amplitude_sum + mx)
        }
    };
    let h = (lo + hi) * HALF;
    // The aim point: the view ray's crossing of y = h (0x48669B..0x486832).
    let (d, e) = (i.forward, i.eye);
    let f = [(d[0] * i.far) * AIM_RAY_FACTOR, (d[1] * i.far) * AIM_RAY_FACTOR, (d[2] * i.far) * AIM_RAY_FACTOR];
    let end = [f[0] + e[0], f[1] + e[1], f[2] + e[2]];
    let crosses = |a: f32, b: f32| !(a > h && b > h) && !(h > a && h > b);
    let mut p = max;
    if crosses(e[1], end[1]) {
        let t = (h - e[1]) / (end[1] - e[1]);
        p = [0, 1, 2].map(|k| (end[k] - e[k]) * t + e[k]);
    } else {
        let mirrored = [f[0] + e[0], (NEG_ZERO - f[1]) + e[1], f[2] + e[2]];
        if crosses(e[1], mirrored[1]) {
            let t = (h - e[1]) / (mirrored[1] - e[1]);
            p = [0, 1, 2].map(|k| (mirrored[k] - e[k]) * t + e[k]);
        }
    }
    let q = [d[0] * LOOK_AHEAD + e[0], 0.0, d[2] * LOOK_AHEAD + e[2]];
    let len = (((d[0] * d[0]) + (d[1] * d[1])) + (d[2] * d[2])).sqrt();
    let ny = if len == 0.0 { 0.0 } else { d[1] * (1.0 / len) };
    let s = ny.abs();
    let one_minus_s = 1.0 - s;
    let target = [p[0] * s + one_minus_s * q[0], p[1] * s + one_minus_s * h, p[2] * s + q[2] * one_minus_s];
    let raised = hi + EYE_RAISE;
    let eye = [e[0], if raised > e[1] { raised } else { e[1] }, e[2]];
    // The projector camera, and the frustum clipped to the band as seen by it (0x4869AE..0x486AB3).
    let projector = look_at(eye, target);
    let view_projection = matrix_multiply(&matrix_inverse(&projector), &i.projection);
    let Some(r) = lod_range(&i.corners, &view_projection, h, lo, hi, &rcpps)? else {
        return Ok(GridBuild::Invisible);
    };
    // The grid matrices (0x486AC5..0x486B34) and the corners (0x486B80).
    let m1 = matrix_multiply(&view_projection, &matrix_inverse(&r));
    let m_inv = matrix_inverse(&m1);
    let c = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)].map(|(u, v)| grid_corner(u, v, h, &m_inv));
    let mut sub = [0.0f32; 18];
    for k in 0..4 {
        sub[k] = c[0][k];
        sub[4 + k] = c[1][k] - c[0][k];
        sub[8 + k] = c[3][k] - c[0][k];
        sub[12 + k] = c[2][k] - c[1][k];
    }
    sub[16] = DELTA_UV[0];
    sub[17] = DELTA_UV[1];
    // uv → map NDC (2u − 1, 1 − 2v), applied after M1 (0x486BCC..0x486F8E).
    let to_map = [2.0, 0.0, 0.0, 0.0, 0.0, -2.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, -1.0, 1.0, 0.0, 1.0];
    let ww = matrix_multiply(&m1, &to_map);
    let r1 = vec4_transform([0.0, h, 0.0, 0.0], &ww);
    let mut wake = [0.0f32; 16];
    wake[..4].copy_from_slice(&ww[..4]);
    wake[8..12].copy_from_slice(&ww[8..12]);
    for k in 0..4 {
        wake[12 + k] = ww[12 + k] + r1[k];
    }
    Ok(GridBuild::Visible(GridWords { sub_div_params: sub, wake_world_uv: wake }))
}

#[cfg(test)]
mod fn_vectors {
    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// The image the vectors were run on: the `image_sha256` header of every file below.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file and check that its header names this function and this image.
    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("the vectors file parses");
        assert_eq!(v.header("function"), Some(function));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        v
    }

    /// `FUN_00481000` (X axis). Inputs: `this` (0x40 bytes: W at +0x1C, cell at +0x28, origin_x at +0x30),
    /// then the point `in` (p at +0). Outputs: eax (the index), edx (the truncated low dword).
    #[test]
    fn fn_00481000_cell_index_x() {
        let v = load(include_str!("../tests/fn_vectors/00481000.vec"), "0x00481000");
        assert!(!v.cases.is_empty());
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let this = &c.inputs[0];
            let w = i32::from_le_bytes(this[0x1C..0x20].try_into().expect("four bytes"));
            let cell = f32::from_le_bytes(this[0x28..0x2C].try_into().expect("four bytes"));
            let origin = f32::from_le_bytes(this[0x30..0x34].try_into().expect("four bytes"));
            let p = c.input_f32(1);
            assert_eq!(cell_index(p, origin, cell, w) as u32, c.output_u32(0), "eax, case {}", c.index);
            assert_eq!(truncated_low_dword(p, origin, cell) as u32, c.output_u32(1), "edx, case {}", c.index);
        }
    }

    /// `FUN_00481050` (Z axis). Inputs: `this` (H at +0x18, cell at +0x28, origin_z at +0x38), then the
    /// point `in` (z at +8). Outputs: eax (the index), edx (the truncated low dword).
    #[test]
    fn fn_00481050_cell_index_z() {
        let v = load(include_str!("../tests/fn_vectors/00481050.vec"), "0x00481050");
        assert!(!v.cases.is_empty());
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let this = &c.inputs[0];
            let h = i32::from_le_bytes(this[0x18..0x1C].try_into().expect("four bytes"));
            let cell = f32::from_le_bytes(this[0x28..0x2C].try_into().expect("four bytes"));
            let origin = f32::from_le_bytes(this[0x38..0x3C].try_into().expect("four bytes"));
            let z = f32::from_le_bytes(c.inputs[1][8..12].try_into().expect("four bytes"));
            assert_eq!(cell_index(z, origin, cell, h) as u32, c.output_u32(0), "eax, case {}", c.index);
            assert_eq!(truncated_low_dword(z, origin, cell) as u32, c.output_u32(1), "edx, case {}", c.index);
        }
    }

    /// A signalling NaN: exponent all ones, mantissa not zero, top mantissa bit clear.
    fn is_signalling(bits: u32) -> bool {
        (bits & 0x7F80_0000) == 0x7F80_0000 && (bits & 0x007F_FFFF) != 0 && (bits & 0x0040_0000) == 0
    }

    /// Brief, signalling-NaN rule: the harness keeps a signalling NaN's bits through `fld`, and a real x87 quiets it at
    /// the load, so on a row with a signalling-NaN input both sides get the top mantissa bit set on their NaN outputs.
    fn quieten(bits: u32) -> u32 {
        if f32::from_bits(bits).is_nan() { bits | 0x0040_0000 } else { bits }
    }

    /// Brief, invalid-operation rule: the exe's `0xFFC00000` (x86) and the port's `0x7FC00000` (arm64) for the same
    /// invalid operation compare equal; nothing else is loosened.
    fn same_f32(snan_row: bool, exe: u32, port: u32) -> bool {
        let (e, p) = if snan_row { (quieten(exe), quieten(port)) } else { (exe, port) };
        e == p || (e == 0xFFC0_0000 && p == 0x7FC0_0000)
    }

    /// `FUN_00480E90` (grid corner). Inputs: u (XMM1), v (XMM2), h (the stack argument), M (64 bytes, EDI), then the
    /// out block (not read). Outputs: eax (the out pointer, not compared), out (four floats).
    #[test]
    fn fn_00480e90_grid_corner() {
        let v = load(include_str!("../tests/fn_vectors/00480e90.vec"), "0x00480e90");
        assert_eq!(v.cases.len(), 202, "rows");
        let mut compared = 0usize;
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let (u, vv, h) = (c.input_f32(0), c.input_f32(1), c.input_f32(2));
            let mut m = [0.0f32; 16];
            for (k, slot) in m.iter_mut().enumerate() {
                *slot = f32::from_le_bytes(c.inputs[3][4 * k..4 * k + 4].try_into().expect("four bytes"));
            }
            let snan_row = [u.to_bits(), vv.to_bits(), h.to_bits()].iter().any(|&b| is_signalling(b))
                || m.iter().any(|x| is_signalling(x.to_bits()));
            let got = grid_corner(u, vv, h, &m);
            for (k, &g) in got.iter().enumerate() {
                let exe = u32::from_le_bytes(c.outputs[1][4 * k..4 * k + 4].try_into().expect("four bytes"));
                assert!(same_f32(snan_row, exe, g.to_bits()), "case {}: out[{k}] exe {exe:#010x} port {:#010x}", c.index, g.to_bits());
            }
            compared += 1;
        }
        assert_eq!(compared, 202, "rows compared");
    }
}
