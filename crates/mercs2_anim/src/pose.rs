//! Pose evaluation — faithful `hkQsTransform` sample/compose/blend math.
//!
//! Ported verbatim from `mercs2_engine::pose` (the proven pipeline) so this crate is self-contained
//! and never depends on `mercs2_engine`. Row-major / row-vector convention throughout
//! (`world = local · world_parent`), matching `mercs2_formats::skeleton`.
//!
//! The math is the actual Havok Animation 5.5 pipeline the retail engine runs, not a matrix
//! approximation:
//!   * `sampleAndCombine`: localPose starts as the reference (bind) pose; animated TRANSFORM tracks
//!     overwrite their bone's full `hkQsTransform`. Undriven bones keep the bind pose.
//!   * `transformLocalPoseToModelPose`: `model[b] = model[parent] * local[b]` via `hkQsTransform::setMul`.
//!   * skin: `skinMatrix[b] = InvBind[b] · model[b]`.

use crate::graph::BonePose;
use mercs2_formats::anim::QsTransform;
use mercs2_formats::skeleton::mat4_mul;

/// One bone's rig data — the decoupled analog of `mercs2_engine::mesh::BoneRig`. The engine builds
/// these from its `SkinData`; this crate only reads `parent`, `inv_bind`, `local_bind` for the
/// pose compose (plus `world_bind`/`name_hash` for IK anchoring).
#[derive(Debug, Clone)]
pub struct BoneRig {
    /// Parent bone index, or `-1` for a root.
    pub parent: i32,
    /// HIER node name hash (`m2(bone_name)`) — used to anchor IK on named leg bones.
    pub name_hash: u32,
    /// Bind-pose world-rest transform (row-major, translation in row 3).
    pub world_bind: [[f32; 4]; 4],
    /// Inverse of `world_bind` (the `InvBind` in `Skin[b] = InvBind[b] · Pose[b]`).
    pub inv_bind: [[f32; 4]; 4],
    /// Bind-pose LOCAL transform (relative to parent). Animation replaces this per driven bone.
    pub local_bind: [[f32; 4]; 4],
}

const QS_IDENTITY: QsTransform = QsTransform {
    translation: [0.0, 0.0, 0.0],
    rotation: [0.0, 0.0, 0.0, 1.0],
    scale: [1.0, 1.0, 1.0],
};

/// hkQuaternion multiply (Hamilton product), xyzw. `q = a * b`.
fn quat_mul(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    let ([ax, ay, az, aw], [bx, by, bz, bw]) = (a, b);
    [
        aw * bx + ax * bw + ay * bz - az * by,
        aw * by - ax * bz + ay * bw + az * bx,
        aw * bz + ax * by - ay * bx + az * bw,
        aw * bw - ax * bx - ay * by - az * bz,
    ]
}

/// Rotate a vector by a quaternion (xyzw): `v' = v + 2w(u×v) + 2(u×(u×v))`, u = q.xyz.
fn quat_rotate(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    let [x, y, z, w] = q;
    let u = [x, y, z];
    let t = [
        2.0 * (u[1] * v[2] - u[2] * v[1]),
        2.0 * (u[2] * v[0] - u[0] * v[2]),
        2.0 * (u[0] * v[1] - u[1] * v[0]),
    ];
    [
        v[0] + w * t[0] + (u[1] * t[2] - u[2] * t[1]),
        v[1] + w * t[1] + (u[2] * t[0] - u[0] * t[2]),
        v[2] + w * t[2] + (u[0] * t[1] - u[1] * t[0]),
    ]
}

/// The renderer's parent-child compose, `out = a * b` (a = parent, b = child/local), f32 throughout:
/// rotation = a.rot * b.rot; translation = a.t + a.rot·(a.scale ⊙ b.t), the child translation scaled by the
/// parent scale; scale = a.scale ⊙ b.scale. No exe function computing this has been found: the exe's hkaPose
/// compose (`0x8783B0`, [`HkaPose::calculate_bone_model_space`]) does not scale the child translation.
fn qs_mul(a: &QsTransform, b: &QsTransform) -> QsTransform {
    let rotation = quat_mul(a.rotation, b.rotation);
    let st = [
        a.scale[0] * b.translation[0],
        a.scale[1] * b.translation[1],
        a.scale[2] * b.translation[2],
    ];
    let r = quat_rotate(a.rotation, st);
    QsTransform {
        rotation,
        translation: [a.translation[0] + r[0], a.translation[1] + r[1], a.translation[2] + r[2]],
        scale: [a.scale[0] * b.scale[0], a.scale[1] * b.scale[1], a.scale[2] * b.scale[2]],
    }
}

/// Decompose a row-vector affine matrix (HIER local) into an `hkQsTransform`.
pub fn mat_to_qs(m: &[[f32; 4]; 4]) -> QsTransform {
    let sx = (m[0][0] * m[0][0] + m[0][1] * m[0][1] + m[0][2] * m[0][2]).sqrt();
    let sy = (m[1][0] * m[1][0] + m[1][1] * m[1][1] + m[1][2] * m[1][2]).sqrt();
    let sz = (m[2][0] * m[2][0] + m[2][1] * m[2][1] + m[2][2] * m[2][2]).sqrt();
    let (ix, iy, iz) = (1.0 / sx.max(1e-8), 1.0 / sy.max(1e-8), 1.0 / sz.max(1e-8));
    let r = [
        [m[0][0] * ix, m[0][1] * ix, m[0][2] * ix],
        [m[1][0] * iy, m[1][1] * iy, m[1][2] * iy],
        [m[2][0] * iz, m[2][1] * iz, m[2][2] * iz],
    ];
    let trace = r[0][0] + r[1][1] + r[2][2];
    let rotation = if trace > 0.0 {
        let w = (1.0 + trace).sqrt() * 0.5;
        let f = 1.0 / (4.0 * w);
        [(r[1][2] - r[2][1]) * f, (r[2][0] - r[0][2]) * f, (r[0][1] - r[1][0]) * f, w]
    } else if r[0][0] > r[1][1] && r[0][0] > r[2][2] {
        let s = (1.0 + r[0][0] - r[1][1] - r[2][2]).sqrt() * 2.0;
        [0.25 * s, (r[1][0] + r[0][1]) / s, (r[2][0] + r[0][2]) / s, (r[1][2] - r[2][1]) / s]
    } else if r[1][1] > r[2][2] {
        let s = (1.0 + r[1][1] - r[0][0] - r[2][2]).sqrt() * 2.0;
        [(r[1][0] + r[0][1]) / s, 0.25 * s, (r[2][1] + r[1][2]) / s, (r[2][0] - r[0][2]) / s]
    } else {
        let s = (1.0 + r[2][2] - r[0][0] - r[1][1]).sqrt() * 2.0;
        [(r[2][0] + r[0][2]) / s, (r[2][1] + r[1][2]) / s, 0.25 * s, (r[0][1] - r[1][0]) / s]
    };
    QsTransform { translation: [m[3][0], m[3][1], m[3][2]], rotation, scale: [sx, sy, sz] }
}

/// Compose a `QsTransform` into a row-major, row-vector LOCAL matrix (`p' = p · M`).
pub fn qs_to_local(qs: &QsTransform) -> [[f32; 4]; 4] {
    let [x, y, z, w] = qs.rotation;
    let r = [
        [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y + w * z), 2.0 * (x * z - w * y)],
        [2.0 * (x * y - w * z), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z + w * x)],
        [2.0 * (x * z + w * y), 2.0 * (y * z - w * x), 1.0 - 2.0 * (x * x + y * y)],
    ];
    let s = qs.scale;
    let t = qs.translation;
    [
        [s[0] * r[0][0], s[0] * r[0][1], s[0] * r[0][2], 0.0],
        [s[1] * r[1][0], s[1] * r[1][1], s[1] * r[1][2], 0.0],
        [s[2] * r[2][0], s[2] * r[2][1], s[2] * r[2][2], 0.0],
        [t[0], t[1], t[2], 1.0],
    ]
}

/// Bind local poses as `hkQsTransform`s (from the rig's bind-local matrices).
pub fn bind_qs(rig: &[BoneRig]) -> Vec<QsTransform> {
    rig.iter().map(|b| mat_to_qs(&b.local_bind)).collect()
}

/// `transformLocalPoseToModelPose`: `model[b] = model[parent] * local[b]`, root = local.
/// (HIER guarantees parent index < child.)
pub fn model_poses(rig: &[BoneRig], local: &[QsTransform]) -> Vec<QsTransform> {
    let mut model = vec![QS_IDENTITY; rig.len()];
    for b in 0..rig.len() {
        model[b] = if rig[b].parent < 0 {
            local[b]
        } else {
            qs_mul(&model[rig[b].parent as usize], &local[b])
        };
    }
    model
}

/// Skinning palette from model-space `hkQsTransform`s: `Skin[b] = InvBind[b] · model[b]`.
pub fn skin_palette(rig: &[BoneRig], model: &[QsTransform]) -> Vec<[[f32; 4]; 4]> {
    (0..rig.len())
        .map(|b| mat4_mul(&rig[b].inv_bind, &qs_to_local(&model[b])))
        .collect()
}

/// Full Havok pose->palette for one sampled frame (raw clip, root motion kept).
pub fn havok_palette(
    rig: &[BoneRig],
    sample: &[QsTransform],
    track_to_hier: &[Option<usize>],
    num_transform_tracks: usize,
) -> Vec<[[f32; 4]; 4]> {
    let local = havok_locals(rig, sample, track_to_hier, num_transform_tracks);
    skin_palette(rig, &model_poses(rig, &local))
}

/// `havok_palette` with baked root locomotion stripped (root keeps its BIND local translation), so a
/// striding clip animates in place and the entity `Transform` carries the ground motion.
pub fn havok_palette_in_place(
    rig: &[BoneRig],
    sample: &[QsTransform],
    track_to_hier: &[Option<usize>],
    num_transform_tracks: usize,
) -> Vec<[[f32; 4]; 4]> {
    let mut local = havok_locals(rig, sample, track_to_hier, num_transform_tracks);
    strip_root(rig, &mut local);
    skin_palette(rig, &model_poses(rig, &local))
}

/// Root bones keep their BIND local translation (foot-lock / in-place).
fn strip_root(rig: &[BoneRig], local: &mut [QsTransform]) {
    for b in 0..rig.len() {
        if rig[b].parent < 0 {
            let m = rig[b].local_bind;
            local[b].translation = [m[3][0], m[3][1], m[3][2]];
        }
    }
}

/// The horizontal distance the ROOT bone travels between two clip samples (its BAKED locomotion),
/// divided by elapsed time = the clip's authentic ground SPEED (m/s). Returns 0 for clips whose root
/// doesn't translate (idle). The locomotion system advances the entity `Transform` at this rate so
/// nothing foot-slides.
pub fn clip_root_speed(
    rig: &[BoneRig],
    start_sample: &[QsTransform],
    end_sample: &[QsTransform],
    track_to_hier: &[Option<usize>],
    num_transform_tracks: usize,
    elapsed: f32,
) -> f32 {
    let Some(root) = rig.iter().position(|b| b.parent < 0) else { return 0.0 };
    let a = havok_locals(rig, start_sample, track_to_hier, num_transform_tracks);
    let b = havok_locals(rig, end_sample, track_to_hier, num_transform_tracks);
    if root >= a.len() || root >= b.len() {
        return 0.0;
    }
    let (dx, dz) = (
        b[root].translation[0] - a[root].translation[0],
        b[root].translation[2] - a[root].translation[2],
    );
    (dx * dx + dz * dz).sqrt() / elapsed.max(1e-3)
}

/// `hkaSkeletonUtils::blendPoses` per-bone math: translation/scale lerp, rotation nlerp with the
/// hemisphere fix. `w` = weight of `b` (0 = pure a, 1 = pure b).
pub fn qs_blend(a: &QsTransform, b: &QsTransform, w: f32) -> QsTransform {
    let l3 = |x: [f32; 3], y: [f32; 3]| {
        [x[0] + (y[0] - x[0]) * w, x[1] + (y[1] - x[1]) * w, x[2] + (y[2] - x[2]) * w]
    };
    let (qa, mut qb) = (a.rotation, b.rotation);
    if qa[0] * qb[0] + qa[1] * qb[1] + qa[2] * qb[2] + qa[3] * qb[3] < 0.0 {
        for c in qb.iter_mut() {
            *c = -*c;
        }
    }
    let mut r = [0.0f32; 4];
    for i in 0..4 {
        r[i] = qa[i] + (qb[i] - qa[i]) * w;
    }
    let n = (r.iter().map(|c| c * c).sum::<f32>()).sqrt();
    if n > 1e-6 {
        for c in r.iter_mut() {
            *c /= n;
        }
    } else {
        r = qa;
    }
    QsTransform { translation: l3(a.translation, b.translation), rotation: r, scale: l3(a.scale, b.scale) }
}

/// `sampleAndCombine` into per-bone local `hkQsTransform`s.
fn havok_locals(
    rig: &[BoneRig],
    sample: &[QsTransform],
    track_to_hier: &[Option<usize>],
    num_transform_tracks: usize,
) -> Vec<QsTransform> {
    let mut local = bind_qs(rig);
    for (track, bone) in track_to_hier.iter().enumerate() {
        if track >= num_transform_tracks {
            break;
        }
        if let (Some(&b), Some(qs)) = (bone.as_ref(), sample.get(track)) {
            if b < local.len() {
                let mut q = *qs;
                let qn = (q.rotation.iter().map(|c| c * c).sum::<f32>()).sqrt();
                if qn > 1e-6 {
                    for c in q.rotation.iter_mut() {
                        *c /= qn;
                    }
                }
                local[b] = q;
            }
        }
    }
    local
}

/// Flatten a palette to row-major f32s for a storage buffer.
pub fn flatten(palette: &[[[f32; 4]; 4]]) -> Vec<f32> {
    let mut out = Vec::with_capacity(palette.len() * 16);
    for m in palette {
        for row in m {
            out.extend_from_slice(row);
        }
    }
    out
}

// ---- The exe's hkaPose and the quaternion / transform routines it and the IK solvers call ----
//
// Every routine below is the exe's, in its order of operations. The x87 ones run at 53-bit precision (the main
// thread's control word 0x027F): a load widens an f32 to f64, every register operation rounds to f64, and a value
// is rounded to f32 exactly where the exe stores it with `fstp dword` ([`st`]). The SSE ones (0x423F80, 0x423EB0's
// sums and products) are scalar f32. Gated by `tests/foot_ik_gates.rs` against the bytes run in the notes emulator.

/// An x87 load of an f32 (`fld dword`).
#[inline]
pub(crate) fn ld(x: f32) -> f64 {
    f64::from(x)
}

/// An x87 store to an f32 (`fstp dword`): the 53-bit register value rounded to nearest even.
#[inline]
pub(crate) fn st(x: f64) -> f32 {
    x as f32
}

/// `[0xBEA940]`: the double 0.5.
pub(crate) const HALF: f64 = 0.5;

/// `0x423F80`: the quaternion product `a * b` (x y z w), scalar SSE in the exe's order (the renderer's `quat_mul`
/// above sums the same terms in another order).
pub fn quat_set_mul(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    let cx = b[2] * a[1] - b[1] * a[2];
    let cy = b[0] * a[2] - a[0] * b[2];
    let cz = a[0] * b[1] - b[0] * a[1];
    let x = a[0] * b[3] + (b[0] * a[3] + cx);
    let y = a[1] * b[3] + (b[1] * a[3] + cy);
    let z = a[2] * b[3] + (b[2] * a[3] + cz);
    let w = b[3] * a[3] - ((a[2] * b[2] + a[1] * b[1]) + a[0] * b[0]);
    [x, y, z, w]
}

/// `0x423EB0`: the quaternion scaled to unit length. The squared length is an SSE sum; when it is exactly zero the
/// factor is 0 (`ucomiss; lahf; test ah, 0x44; jnp`), else the factor is `1 / 0x401740(n)` (`fld; fsqrt`, then
/// `fld1; fdivrp; fstp dword`).
pub fn quat_normalize(q: [f32; 4]) -> [f32; 4] {
    let n = ((q[0] * q[0] + q[1] * q[1]) + q[2] * q[2]) + q[3] * q[3];
    let f = if n == 0.0 { 0.0 } else { st(1.0 / ld(n).sqrt()) };
    [q[0] * f, q[1] * f, q[2] * f, q[3] * f]
}

/// `0x88D400`: the quaternion of `angle` about `axis`, `(axis.xyz * sin(angle/2), cos(angle/2))`. The half angle
/// (`fmul [0xBEA940]`) is stored as a float; sine and cosine are the CRT's (`_CIsin` / `_CIcos` through
/// `0x9EE83E` / `0x9EE838`), each stored as a float at once, taken as the double functions rounded to a float.
pub fn quat_axis_angle(axis: [f32; 4], angle: f32) -> [f32; 4] {
    let half = st(ld(angle) * HALF);
    let s = st(ld(half).sin());
    let c = st(ld(half).cos());
    [st(ld(axis[0]) * ld(s)), st(ld(axis[1]) * ld(s)), st(ld(axis[2]) * ld(s)), c]
}

/// `[0xB12A60]` / `[0xB12A58]`: the doubles `∓0.001f` the swing tests the rotated axis's cosine against.
const SWING_NEAR: f64 = 0.001_000_000_047_497_451_3;

/// `0x88DA90` (`this` = `p`, argument `v`): the shortest rotation taking the direction `v` to `p` applied to `v`, written
/// over `p`. The rotated vector is `2 * (v (w² - 0.5) + (v·p) p + w (p × v))`, every partial stored as a float; with `c` its
/// dot with `v`: `c - 1 > -0.001` (not below or equal, `0x88DBC6`) gives the identity; `1 + c < 0.001` gives a turn of π
/// (`[0xB11F78]`) about the axis [`quat_perpendicular`] picks, unnormalised (`0x88DBFE..0x88DC9C`); otherwise the axis
/// `v × u` scaled by `1 / sqrt(|v × u|²)` (0 when the square is 0, `0x88DD26`) turned by `acos(c)` (`0x41F110`: `acos` when
/// `|c| < 1`, else 0 for `c > 0` and π otherwise) through [`quat_axis_angle`].
pub fn quat_swing(p: [f32; 4], v: [f32; 4]) -> [f32; 4] {
    let w = ld(p[3]);
    let t = ld(st(w * w - HALF));
    let a = [st(ld(v[0]) * t), st(ld(v[1]) * t), st(t * ld(v[2]))];
    let d = ld(st((ld(v[1]) * ld(p[1]) + ld(v[0]) * ld(p[0])) + ld(v[2]) * ld(p[2])));
    let a = [st(ld(p[0]) * d + ld(a[0])), st(ld(p[1]) * d + ld(a[1])), st(d * ld(p[2]) + ld(a[2]))];
    let c = [
        st(ld(v[2]) * ld(p[1]) - ld(v[1]) * ld(p[2])),
        st(ld(p[2]) * ld(v[0]) - ld(v[2]) * ld(p[0])),
        st(ld(v[1]) * ld(p[0]) - ld(p[1]) * ld(v[0])),
    ];
    let b = [st(ld(c[0]) * w + ld(a[0])), st(ld(c[1]) * w + ld(a[1])), st(w * ld(c[2]) + ld(a[2]))];
    let u = [st(ld(b[0]) + ld(b[0])), st(ld(b[1]) + ld(b[1])), st(ld(b[2]) + ld(b[2]))];
    let cos = ld(st((ld(v[1]) * ld(u[1]) + ld(v[0]) * ld(u[0])) + ld(v[2]) * ld(u[2])));
    // `fcomp` of c - 1 against -0.001, `test ah, 0x41; jne`: on to the turn when below, equal or unordered
    if !(cos - 1.0 <= -SWING_NEAR || (cos - 1.0).is_nan()) {
        return [0.0, 0.0, 0.0, 1.0];
    }
    // `fcomp` of 1 + c against 0.001, `test ah, 5; jp`: the general turn unless strictly below (unordered included)
    if 1.0 + cos < SWING_NEAR {
        let (ax, ay, az) = (v[0].abs(), v[1].abs(), v[2].abs());
        let (min, i, j) = if ax > ay { (ay, 1usize, 0usize) } else { (ax, 0usize, 1usize) };
        let k = if min > az { i } else { 2usize };
        let mut axis = [0.0f32; 4];
        axis[j] = v[k];
        axis[k] = -v[j];
        return quat_axis_angle(axis, std::f32::consts::PI);
    }
    let theta = if cos.abs() < 1.0 {
        st(cos.acos())
    } else if cos > 0.0 {
        0.0
    } else {
        f32::from_bits(0x4049_0FDB)
    };
    let e = [
        st(ld(v[1]) * ld(u[2]) - ld(v[2]) * ld(u[1])),
        st(ld(v[2]) * ld(u[0]) - ld(v[0]) * ld(u[2])),
        st(ld(u[1]) * ld(v[0]) - ld(u[0]) * ld(v[1])),
    ];
    let (e0, e1, e2) = (ld(e[0]), ld(e[1]), ld(e[2]));
    let n = st((e1 * e1 + e0 * e0) + e2 * e2);
    let inv = if n == 0.0 { 0.0 } else { st(1.0 / ld(st(ld(n).sqrt()))) };
    let s = ld(inv);
    quat_axis_angle([st(s * e0), st(s * e1), st(s * e2), st(s * 0.0)], theta)
}

/// `0x41F160` (`FUN_0041f160`, one stack argument): `_CIacos` (`0x9EE82C`, MSVCR80's) of the float `x`, left in `st0`
/// as the double, the exe's `fld dword; call _CIacos` and nothing after it. A NaN argument comes back as itself
/// (quiet); a magnitude above 1 gives the invalid-operation NaN. The finite values are the host's double `acos`, which
/// is within one unit in the last place of MSVCR80's `__libm_sse2_acos` and not always equal to it.
pub fn acos_41f160(x: f32) -> f64 {
    let v = ld(x);
    if v.is_nan() {
        return f64::from_bits(v.to_bits() | 0x0008_0000_0000_0000);
    }
    v.acos()
}

/// `0x41F180` (`FUN_0041f180`, `ecx` = `src`, one stack argument = the output, `ret 4`): `src` copied (`fld; fstp`),
/// then every lane scaled by `s`, where `n` = `(x² + y²) + z²` (SSE, the `w` lane left out) and `s` is 0 when `n` is
/// 0 (`ucomiss; lahf; test ah, 0x44; jnp`), else `1 / 0x401740(n)` (`fld; fsqrt` at 53 bits, `fld1; fdivrp`, stored as
/// a float). When `src.w` is below 0 (`comiss 0, [src+0xC]; jbe`) each scaled lane `v` becomes `-0.0 - v` (`subss`
/// from `[0xBEAA2C]` = -0.0, [`mercs2_core::d3dx::neg_zero_minus`]).
pub fn quat_unit_axis_positive_w(src: [f32; 4]) -> [f32; 4] {
    let c = [st(ld(src[0])), st(ld(src[1])), st(ld(src[2])), st(ld(src[3]))];
    let n = (c[0] * c[0] + c[1] * c[1]) + c[2] * c[2];
    let s = if n == 0.0 { 0.0 } else { st(1.0 / ld(n).sqrt()) };
    let scaled = [c[0] * s, c[1] * s, c[2] * s, c[3] * s];
    if 0.0 > src[3] {
        scaled.map(mercs2_core::d3dx::neg_zero_minus)
    } else {
        scaled
    }
}

/// `0x41F280` (`FUN_0041f280`): `ESI` = a 4x4 matrix, `EDI` = the output; `0x8231D0` ([`mercs2_core::d3dx::matrix_to_quaternion`])
/// of the matrix, its four floats copied to `[edi]`, `eax` = `edi`.
pub fn matrix_to_quaternion_41f280(m: &[f32; 16]) -> [f32; 4] {
    mercs2_core::d3dx::matrix_to_quaternion(m)
}

/// `0x41F090`: the rotation angle of a quaternion, `2 acos(|w|)` with `|w|` stored as a float and the CRT's double
/// `acos` (`__libm_sse2_acos`, `cvtsd2ss`); 0 when `|w| ≥ 1` (`0x41F0C7`: the `> 0` branch keeps the zeroed `xmm0`).
pub fn quat_angle(q: [f32; 4]) -> f32 {
    let a = q[3].abs();
    // `fcomip` of |a| against 1.0, `jb`: below, or unordered
    if a < 1.0 || a.is_nan() {
        let r = f64::from(a).acos() as f32;
        r + r
    } else {
        0.0
    }
}

/// `0x88DDA0(q, axis, out quaternion, out angle)`: the signed angle of `q`'s twist about `axis`. The swing of `axis` by
/// `q` ([`quat_swing`]) is undone, `r = conj(swing) * q` (`0x423F80`), and the angle is [`quat_angle`] of `r`, negated when
/// `(axis · r.xyz) * r.w < 0` (the dot stored as a float; `fcomp` against 0.0, `test ah, 5; jp`).
pub fn quat_twist_angle(q: [f32; 4], axis: [f32; 4]) -> f32 {
    let s = quat_swing(q, axis);
    let r = quat_set_mul([-s[0], -s[1], -s[2], s[3]], q);
    let angle = quat_angle(r);
    let dot = st((ld(axis[1]) * ld(r[1]) + ld(axis[0]) * ld(r[0])) + ld(axis[2]) * ld(r[2]));
    if ld(dot) * ld(r[3]) < 0.0 {
        -angle
    } else {
        angle
    }
}

/// The rotation matrix `D3DXMatrixRotationQuaternion(D3DXQuaternionNormalize(q))` as the exe builds it before
/// `D3DXVec3TransformNormal` (the imports `0x96BC7C`, `0x96BC82`, `0x96BC76`).
fn d3dx_rotation(q: [f32; 4]) -> [f32; 16] {
    use mercs2_core::d3dx::{matrix_rotation_quaternion, quaternion_normalize};
    let m = matrix_rotation_quaternion(quaternion_normalize(q));
    [m[0][0], m[0][1], m[0][2], 0.0, m[1][0], m[1][1], m[1][2], 0.0, m[2][0], m[2][1], m[2][2], 0.0, 0.0, 0.0, 0.0, 1.0]
}

/// `FUN_00824FF0(out, a, edi = b)`: the rigid transform `a * b`: translation `a.t + R(a.q)·b.t` with `R` the D3DX
/// rotation of the normalised `a.q` (`0x825001..0x82507D`), rotation `a.q ⊗ b.q` (`0x82507E..0x82515E`, explicit
/// SSE). The record's counter word (`+0xC`) is the caller's.
pub fn rigid_mul(a_t: [f32; 3], a_q: [f32; 4], b_t: [f32; 3], b_q: [f32; 4]) -> ([f32; 3], [f32; 4]) {
    let moved = mercs2_core::d3dx::vec3_transform_normal(b_t, &d3dx_rotation(a_q));
    let (p, q, r, s) = (a_q[0], a_q[1], a_q[2], a_q[3]);
    let (a, b, c, d) = (b_q[0], b_q[1], b_q[2], b_q[3]);
    let w = s * d - p * a - q * b - r * c;
    let x = a * s + p * d - r * b + c * q;
    let y = r * a + b * s + q * d - c * p;
    let z = r * d - q * a + b * p + c * s;
    ([a_t[0] + moved[0], a_t[1] + moved[1], a_t[2] + moved[2]], [x, y, z, w])
}

/// `FUN_00824A00(esi = out, ecx = in)`: the inverse of a rigid transform. Its head is a SecuROM jump through
/// `[0x24554F4]`; in the mid-mission capture that slot holds `0x41EA0D` (`mov [esi+0xC], 1; jmp 0x824A0D`), and
/// `0x824A0D` copies `in` to `out` (`0x824A0D..0x824A46`, the counter word becoming `max(in.counter, 1) + 1`, the
/// caller's). The rotation becomes the conjugate `([0xBEAA2C] - x, [0xBEAA2C] - y, [0xBEAA2C] - z, w)` with
/// `[0xBEAA2C]` = `-0.0` (capture word `0x80000000`); the translation becomes `-0.0 - R(conjugate)·t`
/// (`0x824A49..0x824B06`).
pub fn rigid_inverse(t: [f32; 3], q: [f32; 4]) -> ([f32; 3], [f32; 4]) {
    use mercs2_core::d3dx::neg_zero_minus;
    let conj = [neg_zero_minus(q[0]), neg_zero_minus(q[1]), neg_zero_minus(q[2]), q[3]];
    let r = mercs2_core::d3dx::vec3_transform_normal(t, &d3dx_rotation(conj));
    ([neg_zero_minus(r[0]), neg_zero_minus(r[1]), neg_zero_minus(r[2])], conj)
}

/// The x87 rotation block every hkQsTransform routine of the exe inlines (`0x88EC30`, `0x8783B0`, `0x879E60`,
/// `0x886240`, `0x9EFD00`): `2 * ((w² - ½) v + (q·v) q + w (q × v))` over all four lanes (the fourth takes
/// `q.w (q·v)` and `w * 0`), with every partial sum stored as a float where the exe stores it.
pub(crate) fn rotate(q: [f32; 4], v: [f32; 4]) -> [f32; 4] {
    let w = ld(q[3]);
    let k = ld(st(w * w - HALF));
    let mut a = [st(ld(v[0]) * k), st(ld(v[1]) * k), st(ld(v[2]) * k), st(ld(v[3]) * k)];
    let d = ld(st((ld(v[1]) * ld(q[1]) + ld(v[0]) * ld(q[0])) + ld(q[2]) * ld(v[2])));
    for i in 0..4 {
        a[i] = st(ld(q[i]) * d + ld(a[i]));
    }
    let c = [
        st(ld(q[1]) * ld(v[2]) - ld(q[2]) * ld(v[1])),
        st(ld(q[2]) * ld(v[0]) - ld(q[0]) * ld(v[2])),
        st(ld(q[0]) * ld(v[1]) - ld(q[1]) * ld(v[0])),
    ];
    for i in 0..3 {
        a[i] = st(ld(c[i]) * w + ld(a[i]));
    }
    a[3] = st(w * 0.0 + ld(a[3]));
    [st(ld(a[0]) + ld(a[0])), st(ld(a[1]) + ld(a[1])), st(ld(a[2]) + ld(a[2])), st(ld(a[3]) + ld(a[3]))]
}

/// The rotation block by the conjugate as the transform inverses inline it (`0x879F59..0x87A09B`, `0x9EFD10..0x9EFE1A`):
/// [`rotate`] with the cross product reversed (`v × q`) but the dot terms on `q` itself, so the first three lanes equal
/// `rotate(conj(q), v)` while the fourth takes `+w (q·v)`.
fn rotate_inverse(q: [f32; 4], v: [f32; 4]) -> [f32; 4] {
    let w = ld(q[3]);
    let k = ld(st(w * w - HALF));
    let mut a = [st(ld(v[0]) * k), st(ld(v[1]) * k), st(ld(v[2]) * k), st(ld(v[3]) * k)];
    let d = ld(st((ld(v[1]) * ld(q[1]) + ld(v[0]) * ld(q[0])) + ld(q[2]) * ld(v[2])));
    for i in 0..4 {
        a[i] = st(ld(q[i]) * d + ld(a[i]));
    }
    let c = [
        st(ld(v[1]) * ld(q[2]) - ld(q[1]) * ld(v[2])),
        st(ld(v[2]) * ld(q[0]) - ld(v[0]) * ld(q[2])),
        st(ld(v[0]) * ld(q[1]) - ld(v[1]) * ld(q[0])),
    ];
    for i in 0..3 {
        a[i] = st(ld(c[i]) * w + ld(a[i]));
    }
    a[3] = st(w * 0.0 + ld(a[3]));
    [st(ld(a[0]) + ld(a[0])), st(ld(a[1]) + ld(a[1])), st(ld(a[2]) + ld(a[2])), st(ld(a[3]) + ld(a[3]))]
}

/// The conjugate `(-x, -y, -z, w)`.
pub(crate) fn conj(q: [f32; 4]) -> [f32; 4] {
    [-q[0], -q[1], -q[2], q[3]]
}

/// The four-lane sum `a + b`, each lane an x87 `fld; fadd; fstp dword`.
fn add4(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [st(ld(a[0]) + ld(b[0])), st(ld(a[1]) + ld(b[1])), st(ld(a[2]) + ld(b[2])), st(ld(a[3]) + ld(b[3]))]
}

/// `0x88EC30`: the transform applied to a position, `t.translation + rotate(t.rotation, t.scale * v)` (the product
/// with the scale is stored as a float first).
pub fn qs_transform_position(t: &BonePose, v: [f32; 4]) -> [f32; 4] {
    let s = [
        st(ld(v[0]) * ld(t.scale[0])),
        st(ld(t.scale[1]) * ld(v[1])),
        st(ld(t.scale[2]) * ld(v[2])),
        st(ld(t.scale[3]) * ld(v[3])),
    ];
    add4(t.translation, rotate(t.rotation, s))
}

/// The model-space compose of `0x8783B0` (`0x878466..0x878612`): `parent * local`, translation
/// `parent.t + rotate(parent.q, local.t)` (the local translation is not scaled), rotation `0x423F80(parent.q,
/// local.q)`, scale the lane products.
pub(crate) fn qs_set_mul(p: &BonePose, l: &BonePose) -> BonePose {
    BonePose {
        translation: add4(rotate(p.rotation, l.translation), p.translation),
        rotation: quat_set_mul(p.rotation, l.rotation),
        scale: [
            st(ld(p.scale[0]) * ld(l.scale[0])),
            st(ld(l.scale[1]) * ld(p.scale[1])),
            st(ld(l.scale[2]) * ld(p.scale[2])),
            st(ld(l.scale[3]) * ld(p.scale[3])),
        ],
    }
}

/// `[0xBF65E0]`, the transform `0x87ADC0` hands `0x87ABC0` as the parent of every root: no translation, the identity
/// rotation, and a scale whose fourth lane is 0.
const ROOT_PARENT: BonePose = BonePose { translation: [0.0; 4], rotation: [0.0, 0.0, 0.0, 1.0], scale: [1.0, 1.0, 1.0, 0.0] };

/// `0x87ABC0(count, parents, world, local, out)`: the model-space records of a whole skeleton from its local records.
/// For each bone in order, `parent * local` as [`qs_set_mul`] composes it, the parent being `world` for a bone whose
/// parent index is -1 and otherwise the record `out` already holds at that index (a parent that has not been composed
/// yet gives what `out` held before the call). The count is `parents`'; an index the exe would read beside an array is
/// an error.
pub fn local_to_model(parents: &[i16], world: &BonePose, local: &[BonePose], out: &mut [BonePose]) -> Result<(), String> {
    for (b, &p) in parents.iter().enumerate() {
        let parent = if p == -1 {
            *world
        } else {
            *usize::try_from(p).ok().and_then(|p| out.get(p)).ok_or_else(|| format!("0x87ABC0: bone {b} has the parent {p}, of {} records", out.len()))?
        };
        let l = *local.get(b).ok_or_else(|| format!("0x87ABC0: local record {b} of {}", local.len()))?;
        let slot = out.get_mut(b).ok_or_else(|| format!("0x87ABC0: model record {b} of {}", parents.len()))?;
        *slot = qs_set_mul(&parent, &l);
    }
    Ok(())
}

/// `0x87ADC0(count, parents, local, out)`: [`local_to_model`] with the roots under [`ROOT_PARENT`] (`[0xBF65E0]`).
pub fn local_to_model_at_origin(parents: &[i16], local: &[BonePose], out: &mut [BonePose]) -> Result<(), String> {
    local_to_model(parents, &ROOT_PARENT, local, out)
}

/// The transform inverse both `0x879E60` (`0x879F59..0x87A11E`) and `0x9EFD00` (`0x9EFD10..0x9EFEFE`) inline:
/// translation `-rotate_inverse(q, t)`, rotation `conj(q)`, scale `1 / s` per lane (`fld1; fdivr`) with a zero fourth
/// lane.
pub(crate) fn qs_inverse(p: &BonePose) -> BonePose {
    let r = rotate_inverse(p.rotation, p.translation);
    BonePose {
        translation: [-r[0], -r[1], -r[2], -r[3]],
        rotation: conj(p.rotation),
        scale: [st(1.0 / ld(p.scale[0])), st(1.0 / ld(p.scale[1])), st(1.0 / ld(p.scale[2])), 0.0],
    }
}

/// The inverse compose of `0x879E60` (`0x879F59..0x87A2EF`): `parent⁻¹ * model` with [`qs_inverse`]: translation
/// `rotate(conj(q), model.t) + inverse.t`, rotation `0x423F80(conj(q), model.q)`, scale `model.s * inverse.s`
/// (fourth lane `model.s.w * 0`).
fn qs_set_mul_inverse_mul(p: &BonePose, m: &BonePose) -> BonePose {
    let inv = qs_inverse(p);
    BonePose {
        translation: add4(rotate(inv.rotation, m.translation), inv.translation),
        rotation: quat_set_mul(inv.rotation, m.rotation),
        scale: [
            st(ld(m.scale[0]) * ld(inv.scale[0])),
            st(ld(m.scale[1]) * ld(inv.scale[1])),
            st(ld(m.scale[2]) * ld(inv.scale[2])),
            st(ld(m.scale[3]) * 0.0),
        ],
    }
}

/// `0x440B50(parent, model)`: `parent⁻¹ * model` in scalar SSE `f32` (the read-back of `0x744560` turns each model
/// record whose local record is stale back into local space with it). The same transform as `0x879E60`'s x87 inverse
/// compose, with its own sums: the parent's inverse translation is `-(2 a)` with `a = (w² - ½) t + w (q·t) q +
/// w (t × q)` (`q·t` summed z, y, x; fourth lane `w (q·t)`), the result's translation `2 b + that` with `b` the same
/// rotation of `model.t` by `conj(q)`; rotation `0x423F80(conj(q), model.q)`; scale `model.s / parent.s` per lane
/// (`1 / s` first), fourth lane `model.s.w * 0`.
pub fn qs_set_mul_inverse_mul_sse(p: &BonePose, m: &BonePose) -> BonePose {
    let [q0, q1, q2, w] = p.rotation;
    let t = p.translation;
    let k = w * w - 0.5;
    let mut a = [t[0] * k, t[1] * k, t[2] * k, t[3] * k];
    let d = (q2 * t[2] + q1 * t[1]) + q0 * t[0];
    a[0] = q0 * d + a[0];
    a[1] = q1 * d + a[1];
    a[2] = q2 * d + a[2];
    a[3] = w * d + a[3];
    let c = [t[1] * q2 - t[2] * q1, q0 * t[2] - t[0] * q2, t[0] * q1 - q0 * t[1]];
    a[0] = c[0] * w + a[0];
    a[1] = c[1] * w + a[1];
    a[2] = c[2] * w + a[2];
    a[3] = w * 0.0 + a[3];
    let n = [-0.0 - (a[0] * 2.0), -0.0 - (a[1] * 2.0), -0.0 - (a[2] * 2.0), -0.0 - (a[3] * 2.0)];
    let inv_s = [1.0 / p.scale[0], 1.0 / p.scale[1], 1.0 / p.scale[2]];
    let qc = [-0.0 - q0, -0.0 - q1, -0.0 - q2, w];
    let v = m.translation;
    let mut b = [v[0] * k, v[1] * k, v[2] * k, v[3] * k];
    let d2 = (v[2] * qc[2] + v[1] * qc[1]) + v[0] * qc[0];
    b[0] = qc[0] * d2 + b[0];
    b[1] = qc[1] * d2 + b[1];
    b[2] = qc[2] * d2 + b[2];
    b[3] = w * d2 + b[3];
    let e = [v[2] * qc[1] - v[1] * qc[2], v[0] * qc[2] - v[2] * qc[0], v[1] * qc[0] - v[0] * qc[1]];
    b[0] = w * e[0] + b[0];
    b[1] = w * e[1] + b[1];
    b[2] = w * e[2] + b[2];
    b[3] = w * 0.0 + b[3];
    BonePose {
        translation: [b[0] * 2.0 + n[0], b[1] * 2.0 + n[1], b[2] * 2.0 + n[2], b[3] * 2.0 + n[3]],
        rotation: quat_set_mul(qc, m.rotation),
        scale: [m.scale[0] * inv_s[0], m.scale[1] * inv_s[1], m.scale[2] * inv_s[2], m.scale[3] * 0.0],
    }
}

/// `[0xB11B90]` / `[0xB11B88]` / `[0xB11B80]`: the doubles of the floats 0.99999, -0.99999 and -0.999.
const SHORTEST_SAME: f64 = 0.999_989_986_419_677_7;
const SHORTEST_OPPOSITE: f64 = -0.999_989_986_419_677_7;
const SHORTEST_NEAR_OPPOSITE: f64 = -0.999_000_012_874_603_3;
/// `[0xB12060]` / `[0xB12068]`: the doubles of the floats 0.999999 and -0.999999.
const DAMPED_SAME: f64 = 0.999_998_986_721_038_8;
const DAMPED_OPPOSITE: f64 = -0.999_998_986_721_038_8;

/// The x87 cross product `a × b` of `0x87C1C0` / `0x886040`, each lane stored as a float.
fn cross(a: [f32; 4], b: [f32; 4]) -> [f32; 3] {
    [
        st(ld(b[2]) * ld(a[1]) - ld(a[2]) * ld(b[1])),
        st(ld(a[2]) * ld(b[0]) - ld(b[2]) * ld(a[0])),
        st(ld(a[0]) * ld(b[1]) - ld(b[0]) * ld(a[1])),
    ]
}

/// The x87 dot product of the first three lanes, `(a0 b0 + a1 b1) + a2 b2`, stored as a float.
fn dot3(a: [f32; 4], b: [f32; 4]) -> f32 {
    st((ld(a[0]) * ld(b[0]) + ld(a[1]) * ld(b[1])) + ld(a[2]) * ld(b[2]))
}

/// `1 / sqrt(n)` stored as a float, 0 when `n` compares equal to 0 (`fucom; test ah, 0x44; jnp`): the
/// normalisation tail of `0x88D960`, `0x886040` and `0x886240`. The root is `_CIsqrt` (`0x9EE730`), the exact
/// square root, stored as a float before the division.
pub(crate) fn inv_length(n: f32) -> f32 {
    if n == 0.0 {
        0.0
    } else {
        st(1.0 / ld(st(ld(n).sqrt())))
    }
}

/// `0x88D4F0`: the quaternion of a rotation (`hkQuaternion::set(const hkRotation&)`), `r` its three columns
/// (`r[c][i]` = row `i` of column `c`, the 16-byte column stride the exe reads). With the trace
/// `(r00 + r11) + r22` (stored as a float) above 0 (`fcom; test ah, 0x41; jne`, so 0 and NaN take the other branch):
/// `s` = sqrt(trace + 1) (`[0xBEA990]` = 1.0; the sum and the root `_CIsqrt` `0x9EE730` each stored as a float),
/// `t` = 0.5 / s, `(x, y, z)` = `((r21 - r12) t, (r02 - r20) t, (r10 - r01) t)`, `w` = 0.5 s (`0x88D518`..`0x88D57B`).
/// Else `i` = the largest diagonal (1 when `r00 < r11`, then 2 when `r(i,i) < r22`; NaN compares keep `i`), `j`, `k`
/// the next two of `(1, 2, 0)`: `s` = sqrt((r_ii - (r_kk + r_jj)) + 1), `q[i]` = 0.5 s, `w` = (r_kj - r_jk) t,
/// `q[j]` = (r_ij + r_ji) t, `q[k]` = (r_ik + r_ki) t (`0x88D584`..`0x88D65B`).
pub fn quat_from_rotation(r: &[[f32; 4]; 3]) -> [f32; 4] {
    let at = |row: usize, col: usize| ld(r[col][row]);
    let trace = st((at(0, 0) + at(1, 1)) + at(2, 2));
    let root = |a: f64| {
        let s = st(ld(st(a + 1.0)).sqrt());
        (s, st(HALF / ld(s)))
    };
    if trace > 0.0 {
        let (s, t) = root(ld(trace));
        let t = ld(t);
        return [
            st((at(2, 1) - at(1, 2)) * t),
            st((at(0, 2) - at(2, 0)) * t),
            st((at(1, 0) - at(0, 1)) * t),
            st(ld(s) * HALF),
        ];
    }
    let next = [1usize, 2, 0];
    let mut i = 0usize;
    if r[0][0] < r[1][1] {
        i = 1;
    }
    if r[i][i] < r[2][2] {
        i = 2;
    }
    let j = next[i];
    let k = next[j];
    let (s, t) = root(at(i, i) - (at(k, k) + at(j, j)));
    let t = ld(t);
    let mut q = [0.0f32; 4];
    q[i] = st(ld(s) * HALF);
    q[3] = st((at(k, j) - at(j, k)) * t);
    q[j] = st((at(i, j) + at(j, i)) * t);
    q[k] = st((at(i, k) + at(k, i)) * t);
    q
}

/// The reference-pose record (local, `hkQsTransform`, 0x30 bytes, the skeleton's `+0x14`) the model's HIER chunk
/// handler `0x470F90` (the chunk dispatcher `[0x245EAD4]` = `0x2462170`, case `HIER` at `0x2462300`) writes for one
/// skeleton bone (`0x4716DF..0x47187A`), from the bone's HIER node local matrix `m` (row-major, row vectors):
/// `0x825B90` (`eax` = `m`) gives the translation and the rotation; scale `(1, 1, 1, 0)` (`[0xB9B664]`, `0x471844`),
/// translation `w` = 0 (`0x47183F`).
///
/// `0x825B90`: each of rows 0–2 has its length `0x401740` (`fld; fsqrt`, stored as a float) of an SSE sum of
/// squares, `(x² + y²) + z²` for rows 0 and 1 and `(z² + y²) + x²` for row 2 (`0x825C11..0x825C39`); a copy of the
/// matrix (`0x835E80`) has each of those rows times `1.0 / length` (`divss`, then `mulss`); the rotation is
/// `0x8231D0` of that copy ([`mercs2_core::d3dx::matrix_to_quaternion`]) and the translation its row 3.
pub fn skeleton_reference_local(m: &[f32; 16]) -> BonePose {
    let root = |s: f32| (f64::from(s).sqrt()) as f32;
    let sq = |i: usize| m[i] * m[i];
    let lengths = [root((sq(0) + sq(1)) + sq(2)), root((sq(4) + sq(5)) + sq(6)), root((sq(10) + sq(9)) + sq(8))];
    let mut n = *m;
    for (r, len) in lengths.into_iter().enumerate() {
        let inv = 1.0 / len;
        for c in 0..3 {
            n[4 * r + c] *= inv;
        }
    }
    BonePose {
        translation: [n[12], n[13], n[14], 0.0],
        rotation: mercs2_core::d3dx::matrix_to_quaternion(&n),
        scale: [1.0, 1.0, 1.0, 0.0],
    }
}

/// `0x88D960`: a unit quaternion rotating by π about an axis perpendicular to `v` (`w` = 0). The axis puts `v`'s
/// component `k` into lane `j` and `-v[j]` into lane `k`, where `j` and `k` are picked from the magnitudes
/// (`fabs`, each stored as a float).
pub fn quat_perpendicular(v: [f32; 4]) -> [f32; 4] {
    let ax = v[0].abs();
    let ay = v[1].abs();
    let az = v[2].abs();
    // 0x88D9AB: `ax > ay` (`fcomp; test ah, 0x41; jne` not taken) keeps ay as the minimum with i = 1, j = 0.
    let (min, i, j) = if ax > ay { (ay, 1usize, 0usize) } else { (ax, 0usize, 1usize) };
    // 0x88D9C9: `min > az` makes k the minimum's index, else k = 2.
    let k = if min > az { i } else { 2usize };
    let mut c = [0.0f32; 3];
    c[j] = v[k];
    c[k] = -v[j];
    let n = st((ld(c[0]) * ld(c[0]) + ld(c[1]) * ld(c[1])) + ld(c[2]) * ld(c[2]));
    let f = inv_length(n);
    [st(ld(f) * ld(c[0])), st(ld(f) * ld(c[1])), st(ld(f) * ld(c[2])), 0.0]
}

/// `0x87C1C0`: the shortest rotation taking direction `from` to direction `to` (unit vectors). Identity when their
/// dot is above 0.99999, [`quat_perpendicular`] of `from` when it is below -0.99999; between -0.99999 and -0.999 the
/// axis length is corrected (`0x87C2B1..0x87C32D`).
pub fn quat_shortest_rotation(from: [f32; 4], to: [f32; 4]) -> [f32; 4] {
    let d = dot3(from, to);
    let dd = ld(d);
    if dd > SHORTEST_SAME {
        return [0.0, 0.0, 0.0, 1.0];
    }
    if dd < SHORTEST_OPPOSITE {
        return quat_perpendicular(from);
    }
    let r = st(ld(st((dd + 1.0) * HALF)).sqrt());
    let c = cross(from, to);
    let mut s = st(HALF / ld(r));
    if dd < SHORTEST_NEAR_OPPOSITE {
        let u = st(ld(st(ld(r) * ld(r) - dd)).sqrt());
        let v = st((ld(u) + ld(u)) * ld(r));
        let cd = [ld(c[0]), ld(c[1]), ld(c[2])];
        let m = st(ld(st((cd[1] * cd[1] + cd[0] * cd[0]) + cd[2] * cd[2])).sqrt());
        s = st(ld(v) / ld(m) * ld(s));
    }
    [st(ld(c[0]) * ld(s)), st(ld(c[1]) * ld(s)), st(ld(c[2]) * ld(s)), r]
}

/// `0x886040`: the shortest rotation from `from` to `to` damped by `gain`: the half-angle cosine is taken from
/// `gain * dot + (1 - gain)`; [`quat_perpendicular`] of `from` when that leaves no rotation axis (the cosine term
/// `≤ 0`, or the dot below -0.999999), identity when the dot is above 0.999999; the result is normalised.
pub fn quat_shortest_rotation_damped(gain: f32, from: [f32; 4], to: [f32; 4]) -> [f32; 4] {
    let d = dot3(from, to);
    let dd = ld(d);
    let t = ld(gain);
    let g = st(t * dd + (1.0 - t));
    let h = st((1.0 + ld(g)) * HALF);
    // 0x88609B: `fcom` of h against 0; `test ah, 0x41; jnp` is taken for h < 0 and h == 0.
    if ld(h) <= 0.0 {
        return quat_perpendicular(from);
    }
    if dd < DAMPED_OPPOSITE {
        return quat_perpendicular(from);
    }
    if dd > DAMPED_SAME {
        return [0.0, 0.0, 0.0, 1.0];
    }
    let r = st(ld(h).sqrt());
    let c = cross(from, to);
    let s = ld(st(t * HALF / ld(r)));
    let c = [st(ld(c[0]) * s), st(ld(c[1]) * s), st(ld(c[2]) * s)];
    let (c0, c1, c2, rr) = (ld(c[0]), ld(c[1]), ld(c[2]), ld(r));
    let n = st(((c0 * c0 + c1 * c1) + c2 * c2) + rr * rr);
    let f = ld(inv_length(n));
    [st(f * c0), st(f * c1), st(f * c2), st(f * rr)]
}

/// The exe's `hkaPose` (`0x8793F0`): the skeleton's parent indices (skeleton `+4`), the local-space records
/// (`+4`), the model-space records (`+0x10`), one flags word per bone (`+0x1C`) and the two sync bytes (`+0x28`,
/// `+0x29`).
#[derive(Clone, Debug, PartialEq)]
pub struct HkaPose {
    pub parents: Vec<i16>,
    pub local: Vec<BonePose>,
    pub model: Vec<BonePose>,
    pub flags: Vec<u32>,
    /// `+0x28`: every model-space record is current.
    pub model_in_sync: bool,
    /// `+0x29`: every local-space record is current.
    pub local_in_sync: bool,
}

impl HkaPose {
    /// Flag bit 0: the bone's local record is stale (its model record is the truth).
    pub const LOCAL_DIRTY: u32 = 1;
    /// Flag bit 1: the bone's model record is stale (its local record is the truth).
    pub const MODEL_DIRTY: u32 = 2;
    /// Flag bit 2: `0x879E60`'s mark for the bones whose local record follows a changed ancestor.
    const PROPAGATE: u32 = 4;
    /// Flag bit 3: `0x8783B0`'s mark for the chain of bones it composes.
    const CHAIN: u32 = 8;

    /// `0x8793F0` with space 1 (local), which calls `0x8781C0`: the local records copied, every flags word
    /// [`HkaPose::MODEL_DIRTY`], `+0x29` = 1 and `+0x28` = 0. The model array is allocated but not written by the exe;
    /// it holds zero records here, and no routine reads a model record before composing it.
    pub fn from_local(parents: Vec<i16>, local: &[BonePose]) -> Result<HkaPose, String> {
        if parents.len() != local.len() {
            return Err(format!("hkaPose: {} parent indices for {} local records", parents.len(), local.len()));
        }
        for (b, &p) in parents.iter().enumerate() {
            if p != -1 && (p < 0 || p as usize >= b) {
                return Err(format!("hkaPose: bone {b} has parent {p}; the exe's walks need -1 or a lower index"));
            }
        }
        let n = local.len();
        Ok(HkaPose {
            parents,
            local: local.to_vec(),
            model: vec![BonePose::ZERO; n],
            flags: vec![Self::MODEL_DIRTY; n],
            model_in_sync: false,
            local_in_sync: true,
        })
    }

    fn check(&self, bone: usize) -> Result<(), String> {
        if bone >= self.flags.len() {
            return Err(format!("hkaPose: bone {bone} of a {}-bone pose", self.flags.len()));
        }
        Ok(())
    }

    /// The model record as the exe's callers read it inline: `0x8783B0` when the bone's [`HkaPose::MODEL_DIRTY`]
    /// bit is set, else the stored record (`0x9F0068`, `0x8862BB`).
    pub fn bone_model(&mut self, bone: usize) -> Result<BonePose, String> {
        self.check(bone)?;
        if self.flags[bone] & Self::MODEL_DIRTY != 0 {
            self.calculate_bone_model_space(bone)?;
        }
        Ok(self.model[bone])
    }

    /// `0x8783B0`: brings the bone's model record up to date. It walks up the parents while their model record is
    /// stale, marking each with flag bit 3; a root reached that way takes its local record (`0x41F2C0`) and loses
    /// [`HkaPose::MODEL_DIRTY`]. Then every marked bone from there down to `bone` is composed from its parent's model
    /// record and its own local record, and loses bits 1 and 3.
    pub fn calculate_bone_model_space(&mut self, bone: usize) -> Result<&BonePose, String> {
        self.check(bone)?;
        let mut x = bone;
        if self.flags[x] & Self::MODEL_DIRTY != 0 {
            loop {
                let p = self.parents[x];
                if p == -1 {
                    self.model[x] = self.local[x];
                    self.flags[x] &= !Self::MODEL_DIRTY;
                    break;
                }
                self.flags[x] |= Self::CHAIN;
                x = p as usize;
                if self.flags[x] & Self::MODEL_DIRTY == 0 {
                    break;
                }
            }
        }
        for i in x + 1..=bone {
            if self.flags[i] & Self::CHAIN != 0 {
                let p = self.parents[i] as usize;
                self.model[i] = qs_set_mul(&self.model[p], &self.local[i]);
                self.flags[i] &= !(Self::MODEL_DIRTY | Self::CHAIN);
            }
        }
        Ok(&self.model[bone])
    }

    /// `0x878AE0` (returned through `0x879550` as the model array `+0x10`): every model record brought up to date.
    /// With `+0x28` set it returns at once; else each bone in order whose flags have [`HkaPose::MODEL_DIRTY`] takes
    /// its local record when it is a root (`0x878CEE`), else the parent's stored model record times its local record
    /// (`0x878B45`..`0x878CE5`, the same compose as `0x8783B0`'s: the two listings differ only in operand order of
    /// commutative products and sums, registers and stack slots), and loses that bit only (`0x878D3D`); then `+0x28`
    /// = 1.
    pub fn sync_model_space(&mut self) -> &[BonePose] {
        if !self.model_in_sync {
            for b in 0..self.flags.len() {
                if self.flags[b] & Self::MODEL_DIRTY == 0 {
                    continue;
                }
                self.model[b] = match self.parents[b] {
                    -1 => self.local[b],
                    p => qs_set_mul(&self.model[p as usize], &self.local[b]),
                };
                self.flags[b] &= !Self::MODEL_DIRTY;
            }
            self.model_in_sync = true;
        }
        &self.model
    }

    /// `0x879E60(bone, propagate)`: the bone's model record for writing.
    ///
    /// Without `propagate` (`0x879E7E`), every direct child's model record is brought up to date and the child is
    /// flagged [`HkaPose::LOCAL_DIRTY`] only (it keeps its model-space place when the bone moves). With it
    /// (`0x879ED1`), every bone after `bone` whose parent is marked gets, when its local record is stale, the local
    /// record `parent⁻¹ * model` (`0x879F59`), loses [`HkaPose::LOCAL_DIRTY`] and is marked; then every marked bone
    /// becomes [`HkaPose::MODEL_DIRTY`] (it follows the bone in model space). Either way the bone's own model record
    /// is brought up to date, its flags word becomes exactly [`HkaPose::LOCAL_DIRTY`] and `+0x29` = 0; the
    /// propagating walk also clears `+0x28` for each bone it marks.
    pub fn access_bone_model_space(&mut self, bone: usize, propagate: bool) -> Result<&mut BonePose, String> {
        self.check(bone)?;
        let n = self.flags.len();
        if !propagate {
            for i in bone + 1..n {
                if self.parents[i] as isize == bone as isize {
                    if self.flags[i] & Self::MODEL_DIRTY != 0 {
                        self.calculate_bone_model_space(i)?;
                    }
                    self.flags[i] = Self::LOCAL_DIRTY;
                    self.local_in_sync = false;
                }
            }
        } else {
            self.flags[bone] |= Self::PROPAGATE;
            for c in bone + 1..n {
                let p = self.parents[c];
                if p == -1 {
                    // 0x879F12 tests the flags word at index -1 (the word before the array): not a pose value.
                    return Err(format!("hkaPose 0x879E60: root bone {c} after bone {bone} in a propagating access"));
                }
                let p = p as usize;
                if self.flags[p] & Self::PROPAGATE == 0 {
                    continue;
                }
                if self.flags[c] & Self::LOCAL_DIRTY != 0 {
                    if self.flags[p] & Self::MODEL_DIRTY != 0 {
                        self.calculate_bone_model_space(p)?;
                    }
                    self.local[c] = qs_set_mul_inverse_mul(&self.model[p], &self.model[c]);
                    self.flags[c] &= !Self::LOCAL_DIRTY;
                }
                self.flags[c] |= Self::PROPAGATE;
                self.model_in_sync = false;
            }
            for c in bone + 1..n {
                if self.flags[c] & Self::PROPAGATE != 0 {
                    self.flags[c] = (self.flags[c] & !Self::PROPAGATE) | Self::MODEL_DIRTY;
                }
            }
        }
        if self.flags[bone] & Self::MODEL_DIRTY != 0 {
            self.calculate_bone_model_space(bone)?;
        }
        self.flags[bone] = Self::LOCAL_DIRTY;
        self.local_in_sync = false;
        Ok(&mut self.model[bone])
    }

    /// The bone's local record brought up to date as the Hand Fixup epilogue and `0x747CFC`'s first step do it: a stale
    /// local record (LOCAL_DIRTY) takes the model record for a root (`0x41F2C0`), else `parent⁻¹ * model` (`0x440B50`, the
    /// SSE compose) after the parent's model record is brought up to date (`0x8783B0`, when its MODEL_DIRTY bit is set);
    /// then the bone loses LOCAL_DIRTY. A bone whose bit is clear is left as it is.
    pub fn bring_local_up_to_date(&mut self, bone: usize) -> Result<(), String> {
        self.check(bone)?;
        if self.flags[bone] & Self::LOCAL_DIRTY == 0 {
            return Ok(());
        }
        match self.parents[bone] {
            -1 => self.local[bone] = self.model[bone],
            p => {
                let p = p as usize;
                if self.flags[p] & Self::MODEL_DIRTY != 0 {
                    self.calculate_bone_model_space(p)?;
                }
                self.local[bone] = qs_set_mul_inverse_mul_sse(&self.model[p], &self.model[bone]);
            }
        }
        self.flags[bone] &= !Self::LOCAL_DIRTY;
        Ok(())
    }

    /// `0x879560(this, bone)`: the bone's local record for writing (`access_bone_local_space`), its change propagated to the
    /// bones after it. The walk marks the bone PROPAGATE (`0x879580`); every later bone whose parent is marked is
    /// recomposed when stale (its local record is `parent⁻¹ * model`, the exe's inline x87 compose, [`inverse_parent_times_model`])
    /// and marked, and every marked later bone then becomes MODEL_DIRTY (`0x879A27..0x879A47`). The bone itself, when
    /// LOCAL_DIRTY, is recomposed the same way (a root takes its model record), and its flags word becomes exactly
    /// MODEL_DIRTY with `+0x28` = 0 (`0x879E37..0x879E49`); its local record is then the exe's return value.
    ///
    /// Error, not a stand-in: a later bone with no parent (`-1`) makes the exe read the flags word at index -1 (`0x8795B6`),
    /// which is not a pose value, so the walk stops there.
    pub fn access_bone_local_space(&mut self, bone: usize) -> Result<(), String> {
        self.check(bone)?;
        let n = self.flags.len();
        self.flags[bone] |= Self::PROPAGATE;
        for c in bone + 1..n {
            let p = self.parents[c];
            if p == -1 {
                return Err(format!(
                    "hkaPose 0x879560: root bone {c} after bone {bone}; the exe reads the flags word at index -1 (0x8795B6)"
                ));
            }
            let p = p as usize;
            if self.flags[p] & Self::PROPAGATE == 0 {
                continue;
            }
            if self.flags[c] & Self::LOCAL_DIRTY == 0 {
                self.flags[c] |= Self::PROPAGATE;
                continue;
            }
            if self.flags[p] & Self::MODEL_DIRTY != 0 {
                self.calculate_bone_model_space(p)?;
            }
            self.local[c] = inverse_parent_times_model(&self.model[p], &self.model[c]);
            self.flags[c] &= !Self::LOCAL_DIRTY;
            self.flags[c] |= Self::PROPAGATE;
        }
        for c in bone + 1..n {
            if self.flags[c] & Self::PROPAGATE != 0 {
                self.flags[c] = (self.flags[c] & !Self::PROPAGATE) | Self::MODEL_DIRTY;
            }
        }
        if self.flags[bone] & Self::LOCAL_DIRTY != 0 {
            match self.parents[bone] {
                -1 => {
                    self.local[bone] = self.model[bone];
                }
                p => {
                    let p = p as usize;
                    if self.flags[p] & Self::MODEL_DIRTY != 0 {
                        self.calculate_bone_model_space(p)?;
                    }
                    self.local[bone] = inverse_parent_times_model(&self.model[p], &self.model[bone]);
                }
            }
            self.flags[bone] &= !Self::LOCAL_DIRTY;
        }
        self.flags[bone] = Self::MODEL_DIRTY;
        self.model_in_sync = false;
        Ok(())
    }

    /// `0x878640` (`0x879540` returns the local array after it): when `+0x29` is clear, every bone whose flags word has
    /// [`HkaPose::LOCAL_DIRTY`] takes its local record from the model records as they stand, without bringing any model
    /// record up to date first: a root copies its model record, any other bone takes `parent⁻¹ * model`
    /// ([`qs_set_mul_inverse_mul`], the x87 compose of `0x879E60`); the bit is cleared. Then `+0x29` = 1. With `+0x29`
    /// set it does nothing.
    pub fn bring_all_local_up_to_date(&mut self) -> Result<(), String> {
        if self.local_in_sync {
            return Ok(());
        }
        for bone in 0..self.flags.len() {
            if self.flags[bone] & Self::LOCAL_DIRTY == 0 {
                continue;
            }
            self.check(bone)?;
            self.local[bone] = match usize::try_from(self.parents[bone]) {
                Ok(p) => {
                    self.check(p)?;
                    qs_set_mul_inverse_mul(&self.model[p], &self.model[bone])
                }
                Err(_) => self.model[bone],
            };
            self.flags[bone] &= !Self::LOCAL_DIRTY;
        }
        self.local_in_sync = true;
        Ok(())
    }

    /// `0x878290` (the tail of `0x878D80`, which runs `0x878AE0` first): every flags word becomes [`HkaPose::LOCAL_DIRTY`]
    /// (the model records are the truth), `+0x29` = 0 and `+0x28` = 1; the model array is returned for writing.
    pub fn access_all_model_space(&mut self) -> &mut [BonePose] {
        self.flags.iter_mut().for_each(|f| *f = Self::LOCAL_DIRTY);
        self.local_in_sync = false;
        self.model_in_sync = true;
        &mut self.model
    }
}

/// A word of a bone record by byte offset (`0x00..0x0C` translation, `0x10..0x1C` rotation, `0x20..0x2C` scale).
fn word_at(record: &BonePose, off: usize) -> f32 {
    let i = off / 4;
    if i < 4 {
        record.translation[i]
    } else if i < 8 {
        record.rotation[i - 4]
    } else {
        record.scale[i - 8]
    }
}

/// The x87 register stack and the frame words of `0x879560`'s inline compose, at FCW 0x027F (53-bit): `st` holds ST0 last,
/// `fr` the frame words by byte offset / 4 (`[esp+off]` of the listing). Every `fstp dword` rounds to f32 ([`X87Stack::store`]).
struct X87Stack {
    st: Vec<f64>,
    fr: [f32; 48],
}

impl X87Stack {
    fn s(&self, i: usize) -> f64 {
        self.st[self.st.len() - 1 - i]
    }
    fn put(&mut self, i: usize, v: f64) {
        let n = self.st.len();
        self.st[n - 1 - i] = v;
    }
    fn push(&mut self, v: f64) {
        self.st.push(v);
    }
    fn pop(&mut self) -> f64 {
        self.st.pop().expect("0x879560: x87 stack underflow")
    }
    fn xch(&mut self, i: usize) {
        let n = self.st.len();
        self.st.swap(n - 1, n - 1 - i);
    }
    fn dup(&mut self) {
        let v = self.s(0);
        self.push(v);
    }
    /// `fld dword [esp+off]`.
    fn load(&mut self, off: usize) {
        let v = f64::from(self.fr[off / 4]);
        self.push(v);
    }
    /// `fstp dword [esp+off]`.
    fn store(&mut self, off: usize) {
        let v = self.pop();
        self.fr[off / 4] = v as f32;
    }
    /// `fstp dword [esp+off]` read back as a double: the value a later `fld` or `fadd [esp+off]` sees.
    fn frame(&self, off: usize) -> f64 {
        f64::from(self.fr[off / 4])
    }
    /// `st0 *= v` (`fmul` with a memory operand).
    fn mul0(&mut self, v: f64) {
        let r = self.s(0) * v;
        self.put(0, r);
    }
    /// `st0 += v` (`fadd` with a memory operand).
    fn add0(&mut self, v: f64) {
        let r = self.s(0) + v;
        self.put(0, r);
    }
    /// `fmul st, st(i)`: `st0 *= st(i)`.
    fn mul_st(&mut self, i: usize) {
        let r = self.s(0) * self.s(i);
        self.put(0, r);
    }
    /// `fmul st(0), st`: `st0 *= st0`.
    fn square(&mut self) {
        let r = self.s(0) * self.s(0);
        self.put(0, r);
    }
    /// `fadd st(0), st`: `st0 *= 2`.
    fn double(&mut self) {
        let r = self.s(0) + self.s(0);
        self.put(0, r);
    }
    /// `fchs`.
    fn negate(&mut self) {
        let r = -self.s(0);
        self.put(0, r);
    }
    /// `fsub st(i), st`: `st(i) -= st0`.
    fn sub_into(&mut self, i: usize) {
        let r = self.s(i) - self.s(0);
        self.put(i, r);
    }
    /// `fmulp st(i), st`: `st(i) *= st0`, then pop.
    fn mulp(&mut self, i: usize) {
        let r = self.s(i) * self.s(0);
        self.put(i, r);
        self.pop();
    }
    /// `faddp st(i), st`: `st(i) += st0`, then pop.
    fn addp(&mut self, i: usize) {
        let r = self.s(i) + self.s(0);
        self.put(i, r);
        self.pop();
    }
    /// `fsubp st(i), st`: `st(i) -= st0`, then pop.
    fn subp(&mut self, i: usize) {
        let r = self.s(i) - self.s(0);
        self.put(i, r);
        self.pop();
    }
    /// `fsubrp st(i), st`: `st(i) = st0 - st(i)`, then pop.
    fn subrp(&mut self, i: usize) {
        let r = self.s(0) - self.s(i);
        self.put(i, r);
        self.pop();
    }
    /// `fdivp st(i), st`: `st(i) /= st0`, then pop.
    fn divp(&mut self, i: usize) {
        let r = self.s(i) / self.s(0);
        self.put(i, r);
        self.pop();
    }
    /// `fdivr st, st(i)`: `st0 = st(i) / st0`.
    fn divr0(&mut self, i: usize) {
        let r = self.s(i) / self.s(0);
        self.put(0, r);
    }
}

/// `0x879560`'s inline `parent⁻¹ * model` (the non-root branch of both its bone loops, `0x879600..0x879989` and
/// `0x879A9F..0x879E0D`): the translation, the rotation and the scale of the local record, in the exe's operand order and
/// grouping (from the listing; every sum and product is in 53 bits and every stored word rounds to f32). The rotation is
/// `0x423F80(conj(parent rotation), model rotation)` ([`quat_set_mul`]). The scale is `model scale * (1 / parent scale)`
/// and its w is `model w * 0.0` (`0x879980..0x879989`).
fn inverse_parent_times_model(parent: &BonePose, model: &BonePose) -> BonePose {
    let p = |off: usize| f64::from(word_at(parent, off));
    let m = |off: usize| f64::from(word_at(model, off));
    let mut f = X87Stack { st: vec![0.0, 1.0], fr: [0.0; 48] };

    // 0x879600..0x87961E: W = parent w; A = W*W - 0.5 (stored at [esp+0x2C]).
    f.push(p(0x1C));
    f.store(0x2C);
    f.load(0x2C);
    f.dup();
    f.square();
    f.push(0.5);
    f.sub_into(1);
    f.xch(1);
    f.store(0x2C);

    // 0x879622..0x879647: parent translation times A (`[esp+0x30..0x3C]`).
    f.push(p(0x00));
    f.load(0x2C);
    f.dup();
    f.mulp(2);
    f.xch(1);
    f.store(0x30);
    f.dup();
    f.mul0(p(0x04));
    f.store(0x34);
    f.push(p(0x08));
    f.mul_st(1);
    f.store(0x38);
    f.mul0(p(0x0C));
    f.store(0x3C);

    // 0x87964B..0x87969E: the dot D = (Ry*Ty + Tx*Rx) + Rz*Tz of the parent (stored at [esp+0x2C]).
    f.push(p(0x14));
    f.mul0(p(0x04));
    f.push(p(0x00));
    f.mul0(p(0x10));
    f.addp(1);
    f.push(p(0x18));
    f.mul0(p(0x08));
    f.addp(1);
    f.store(0x2C);

    // 0x879658..0x879696: lanes [esp+0x30..0x3C] += D * R (the dot's rotation partner, one product per lane).
    f.load(0x2C);
    f.dup();
    f.mul0(p(0x10));
    f.add0(f.frame(0x30));
    f.store(0x30);
    f.push(p(0x14));
    f.mul_st(1);
    f.add0(f.frame(0x34));
    f.store(0x34);
    f.push(p(0x18));
    f.mul_st(1);
    f.add0(f.frame(0x38));
    f.store(0x38);
    f.mul0(p(0x1C));
    f.add0(f.frame(0x3C));
    f.store(0x3C);

    // 0x87969A..0x8796C7: the three cross terms C0 = Rz*Ty - Ry*Tz, C1 = Tz*Rx - Tx*Rz, C2 = Tx*Ry - Rx*Ty.
    f.push(p(0x18));
    f.mul0(p(0x04));
    f.push(p(0x14));
    f.mul0(p(0x08));
    f.subp(1);
    f.store(0xB0);
    f.push(p(0x08));
    f.mul0(p(0x10));
    f.push(p(0x00));
    f.mul0(p(0x18));
    f.subp(1);
    f.store(0xB4);
    f.push(p(0x00));
    f.mul0(p(0x14));
    f.push(p(0x10));
    f.mul0(p(0x04));
    f.subp(1);
    f.store(0xB8);

    // 0x8796D7..0x879706: lanes += C * W; 0x87970A..0x879716: the fourth lane += W * 0.0.
    f.load(0xB0);
    f.mul_st(2);
    f.add0(f.frame(0x30));
    f.store(0x30);
    f.load(0xB4);
    f.mul_st(2);
    f.add0(f.frame(0x34));
    f.store(0x34);
    f.load(0xB8);
    f.mul_st(2);
    f.add0(f.frame(0x38));
    f.store(0x38);
    f.xch(1);
    f.mul_st(3);
    f.add0(f.frame(0x3C));
    f.store(0x3C);

    // 0x879716..0x879766: twice the lanes, then negated (`[esp+0x40..0x4C]`); the conjugate of the parent rotation (`[esp+0x50..0x5C]`).
    for (src, dst) in [(0x30, 0x40), (0x34, 0x44), (0x38, 0x48), (0x3C, 0x4C)] {
        f.load(src);
        f.double();
        f.store(dst);
    }
    for off in [0x40, 0x44, 0x48, 0x4C] {
        f.load(off);
        f.negate();
        f.store(off);
    }
    for (src, dst) in [(0x10, 0x50), (0x14, 0x54), (0x18, 0x58)] {
        f.push(p(src));
        f.negate();
        f.store(dst);
    }
    f.push(p(0x1C));
    f.store(0x5C);

    // 0x879788..0x8797A1: reciprocal scale of the parent, `[esp+0x70..0x78]`; then `[esp+0x60..0x6C]`.
    f.push(p(0x20));
    f.divr0(2);
    f.store(0x70);
    f.push(p(0x24));
    f.divr0(2);
    f.store(0x74);
    f.push(p(0x28));
    f.divp(2);
    f.xch(1);
    f.store(0x78);
    f.load(0x70);
    f.store(0x60);
    f.load(0x74);
    f.store(0x64);
    f.load(0x78);
    f.store(0x68);
    f.push(0.0);
    f.store(0x6C);

    // 0x8797C3..0x8797CF: A' = W'*W' - 0.5 with W' = [esp+0x5C] (stored at [esp+0x2C]).
    f.load(0x5C);
    f.dup();
    f.square();
    f.subrp(2);
    f.xch(1);
    f.store(0x2C);

    // 0x8797D3..0x8797FC: the model translation times A' (`[esp+0x10..0x1C]`).
    f.push(m(0x00));
    f.load(0x2C);
    f.dup();
    f.mulp(2);
    f.xch(1);
    f.store(0x10);
    f.push(m(0x04));
    f.mul_st(1);
    f.store(0x14);
    f.dup();
    f.mul0(m(0x08));
    f.store(0x18);
    f.mul0(m(0x0C));
    f.store(0x1C);

    // 0x800..0x815: the dot of the conjugate rotation with the model translation, S = (-Ry*My + -Rx*Mx) + -Rz*Mz.
    f.load(0x54);
    f.dup();
    f.mul0(m(0x04));
    f.load(0x50);
    f.dup();
    f.mul0(m(0x00));
    f.addp(2);
    f.load(0x58);
    f.dup();
    f.mul0(m(0x08));
    f.addp(3);
    f.xch(2);
    f.store(0x2C);

    // 0x823..0x85B: the lanes [esp+0x10..0x1C] become DOT-weighted: T_i = (-R_i * DOT) + lane_i, with the w lane DOT*W + lane.
    f.dup();
    f.load(0x2C);
    f.dup();
    f.mulp(2);
    f.load(0x10);
    f.addp(2);
    f.xch(1);
    f.store(0x10);
    let v = f.s(3);
    f.push(v);
    f.mul_st(1);
    f.add0(f.frame(0x14));
    f.store(0x14);
    let v = f.s(2);
    f.push(v);
    f.mul_st(1);
    f.add0(f.frame(0x18));
    f.store(0x18);
    f.mul_st(4);
    f.add0(f.frame(0x1C));
    f.store(0x1C);

    // 0x85F..0x895: the cross terms of the conjugate with the model translation, Cx, Cy, Cz at [esp+0x80], [esp+0x84], [esp+0x88].
    let v = f.s(2);
    f.push(v);
    f.mul0(m(0x08));
    let v = f.s(2);
    f.push(v);
    f.mul0(m(0x04));
    f.subp(1);
    f.store(0x80);
    f.push(m(0x00));
    f.mulp(2);
    f.dup();
    f.mul0(m(0x08));
    f.subp(2);
    f.xch(1);
    f.store(0x84);
    f.mul0(m(0x04));
    f.push(m(0x00));
    f.mulp(2);
    f.subrp(1);
    f.store(0x88);

    // 0x89C..0x8D5: lanes [esp+0x10..0x1C] += W * C_i (the w lane += 0.0 * W).
    f.dup();
    f.mul0(f.frame(0x80));
    f.add0(f.frame(0x10));
    f.store(0x10);
    f.dup();
    f.mul0(f.frame(0x84));
    f.add0(f.frame(0x14));
    f.store(0x14);
    f.dup();
    f.mul0(f.frame(0x88));
    f.add0(f.frame(0x18));
    f.store(0x18);
    f.mulp(1);
    f.add0(f.frame(0x1C));
    f.store(0x1C);

    // 0x8D9..0x900: twice the lanes at [esp+0x90..0x9C].
    for (src, dst) in [(0x10, 0x90), (0x14, 0x94), (0x18, 0x98), (0x1C, 0x9C)] {
        f.load(src);
        f.double();
        f.store(dst);
    }

    // 0x90D..0x93D: the translation is [esp+0x90..0x9C] + [esp+0x40..0x4C], each stored as f32.
    let t = [0usize, 1, 2, 3].map(|i| (f.frame(0x90 + 4 * i) + f.frame(0x40 + 4 * i)) as f32);

    // 0x423F80(conj, model rotation) into the local record's rotation.
    let rotation = quat_set_mul([f.fr[0x50 / 4], f.fr[0x54 / 4], f.fr[0x58 / 4], f.fr[0x5C / 4]], model.rotation);

    // 0x879956..0x879989: scale = model scale * reciprocal parent scale; the w lane is the model's w * 0.0.
    let scale = [
        (m(0x20) * f.frame(0x70)) as f32,
        (m(0x24) * f.frame(0x74)) as f32,
        (m(0x28) * f.frame(0x78)) as f32,
        (m(0x2C) * 0.0) as f32,
    ];
    BonePose { translation: t, rotation, scale }
}

/// `0x68FC30`'s per-record update, one instance record per bone (`ws-anim13`, `d_68fc30_tail2.asm`): the record's position
/// `+0..+8` takes the model record's translation, its quaternion `+0x10..+0x1C` the model record's rotation, and its counter
/// `+0xC` gains 2, the two `+1` adds at `0x68FCB7` and `0x68FCDB` with `ebx = 1` (`0x68FC48`). The counter wraps as the
/// exe's `add` does. The four-bone group body is read; the single-bone tail loop (`0x68FE4B..`) is taken as the same
/// per-record body (INFERRED). Errors when the record and model counts differ.
pub fn pose_record_update(records: &mut [mercs2_core::PoseRecord], model: &[BonePose]) -> Result<(), String> {
    if records.len() != model.len() {
        return Err(format!("0x68FC30: {} instance records for {} model records", records.len(), model.len()));
    }
    for (r, m) in records.iter_mut().zip(model) {
        r.pos = [m.translation[0], m.translation[1], m.translation[2]];
        r.quat = m.rotation;
        r.counter = r.counter.wrapping_add(2);
    }
    Ok(())
}

/// `hkaDefaultAnimatedReferenceFrame` (vtable `0xB6AC2C`): the root motion of a clip as samples spread evenly over the
/// clip's duration. The object holds the rotation axis at `+0x10` (the up vector), the duration float at `+0x30` and the
/// `hkArray<hkVector4>` of samples at `+0x34` (data) and `+0x38` (count); every sample is `(x, y, z, angle)`.
#[derive(Clone, Debug, PartialEq)]
pub struct ReferenceFrame {
    /// `+0x10`: the axis the sample angle turns about (four lanes; the fourth is not used).
    pub up: [f32; 4],
    /// `+0x30`.
    pub duration: f32,
    /// `+0x34` / `+0x38`: sixteen bytes each.
    pub samples: Vec<[f32; 4]>,
}

impl ReferenceFrame {
    /// Vtable slot 5, `0x9F35A0`: `fld [this+0x30]`, the duration.
    pub fn duration(&self) -> f32 {
        self.duration
    }

    fn sample(&self, index: usize) -> Result<[f32; 4], String> {
        self.samples.get(index).copied().ok_or_else(|| format!("reference frame: sample {index} of {}; the exe reads memory beside the array", self.samples.len()))
    }

    /// Vtable slot 3, `0x9F3600(time, out)`: the frame at `time` as a transform. A time at or past the duration takes
    /// the last sample, a time below zero the first, any other (NaN too) blends two neighbours: with
    /// `step = (duration / (count - 1)) as f32` (`fidiv`, stored as a float), `q = time / step`, `index =
    /// 0x9EE780(q)` (`cvttsd2si`), `frac = (q - index) as f32` and `1 - frac` as a float, each lane is `a * (1 - frac) +
    /// b * frac` of sample `index` and the next, stored as a float. The result's translation is the four lanes
    /// (the fourth the angle), its rotation `0x88D400(up, angle)`, its scale `1`. The exe reads sample addresses
    /// `index << 4` bytes from the array start with the 32-bit wrap; a sample outside the array is an error here.
    pub fn at(&self, time: f32) -> Result<BonePose, String> {
        let count = self.samples.len();
        if count == 0 {
            return Err("reference frame: no samples; the exe reads the 16 bytes before the array".to_string());
        }
        let lanes = if time >= self.duration {
            self.sample(count - 1)?
        } else if time < 0.0 {
            self.sample(0)?
        } else {
            let divisor = i32::try_from(count).map_err(|_| "reference frame: sample count past 2^31".to_string())? - 1;
            let step = st(ld(self.duration) / f64::from(divisor));
            let q = ld(time) / ld(step);
            let index = mercs2_core::x86::cvttsd2si(q);
            let frac = st(q - f64::from(index));
            let one_minus = st(1.0 - ld(frac));
            let at = (index as u32 & 0x0FFF_FFFF) as usize;
            let (a, b) = (self.sample(at)?, self.sample(at + 1)?);
            [0, 1, 2, 3].map(|l| st(ld(a[l]) * ld(one_minus) + ld(b[l]) * ld(frac)))
        };
        Ok(BonePose { translation: lanes, rotation: quat_axis_angle(self.up, lanes[3]), scale: [1.0; 4] })
    }

    /// Vtable slot 4, `0x9F3EA0(from, to, n, out)`: the motion between the frames at `from` and `to`, with `|n|` whole
    /// clip lengths added. With `a = at(from)`, `b = at(to)`: when `n != 0`, `l = at(duration)` and `b` becomes
    /// `l * b` `n` times (`qs_set_mul`, the compose of `0x8783B0`) for `n > 0`, `l⁻¹ * b` `-n` times
    /// (`qs_set_mul_inverse_mul`, the compose of `0x879E60`) for `n < 0`; the result is `a⁻¹ * b`. `n = i32::MIN` is an error
    /// (the exe's loop counts down through 2^32 values).
    pub fn motion(&self, from: f32, to: f32, n: i32) -> Result<BonePose, String> {
        let a = self.at(from)?;
        let mut b = self.at(to)?;
        if n != 0 {
            if n == i32::MIN {
                return Err("reference frame 0x9F3EA0: n = i32::MIN".to_string());
            }
            let l = self.at(self.duration)?;
            for _ in 0..n.unsigned_abs() {
                b = if n < 0 { qs_set_mul_inverse_mul(&l, &b) } else { qs_set_mul(&l, &b) };
            }
        }
        Ok(qs_set_mul_inverse_mul(&a, &b))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A single-root, single-child rig with identity bind (root) + a translated child.
    fn two_bone_rig() -> Vec<BoneRig> {
        let id = |t: [f32; 3]| {
            [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [t[0], t[1], t[2], 1.0]]
        };
        vec![
            BoneRig { parent: -1, name_hash: 1, world_bind: id([0.0; 3]), inv_bind: id([0.0; 3]), local_bind: id([0.0; 3]) },
            BoneRig { parent: 0, name_hash: 2, world_bind: id([0.0, 1.0, 0.0]), inv_bind: id([0.0, -1.0, 0.0]), local_bind: id([0.0, 1.0, 0.0]) },
        ]
    }

    #[test]
    fn bind_pose_palette_is_identity() {
        let rig = two_bone_rig();
        let local = bind_qs(&rig);
        let pal = skin_palette(&rig, &model_poses(&rig, &local));
        // At bind pose Skin = InvBind · WorldBind = identity for every bone.
        for m in &pal {
            for r in 0..4 {
                for c in 0..4 {
                    let want = if r == c { 1.0 } else { 0.0 };
                    assert!((m[r][c] - want).abs() < 1e-4, "bind palette must be identity");
                }
            }
        }
    }

    #[test]
    fn crossfade_endpoints_and_midpoint() {
        // A: child rotated +90° about X; B: identity. Blend must land on A at w=0, B at w=1.
        let a = QsTransform { translation: [0.0, 1.0, 0.0], rotation: [0.70710677, 0.0, 0.0, 0.70710677], scale: [1.0; 3] };
        let b = QsTransform { translation: [0.0, 1.0, 0.0], rotation: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 3] };
        let at_0 = qs_blend(&a, &b, 0.0);
        let at_1 = qs_blend(&a, &b, 1.0);
        for i in 0..4 {
            assert!((at_0.rotation[i] - a.rotation[i]).abs() < 1e-5, "w=0 == A");
            assert!((at_1.rotation[i] - b.rotation[i]).abs() < 1e-5, "w=1 == B");
        }
        // Midpoint quaternion is normalized and strictly between (w component grows from .707 to 1).
        let mid = qs_blend(&a, &b, 0.5);
        let n = (mid.rotation.iter().map(|c| c * c).sum::<f32>()).sqrt();
        assert!((n - 1.0).abs() < 1e-5, "blended quat stays unit");
        assert!(mid.rotation[3] > a.rotation[3] && mid.rotation[3] < b.rotation[3], "w between endpoints");
    }

    /// Three bones with distinct translations and rotations, and the instance records they update, whose counters start at
    /// 0, 5 and `u32::MAX - 1` (the last wraps).
    fn record_fixture() -> (Vec<mercs2_core::PoseRecord>, Vec<BonePose>) {
        let bone = |t: [f32; 3], q: [f32; 4]| BonePose { translation: [t[0], t[1], t[2], 9.0], rotation: q, scale: [1.0; 4] };
        let model = vec![
            bone([1.0, 2.0, 3.0], [0.1, 0.2, 0.3, 0.9]),
            bone([4.0, 5.0, 6.0], [0.4, 0.5, 0.6, 0.8]),
            bone([7.0, 8.0, 9.0], [0.7, 0.6, 0.5, 0.4]),
        ];
        let rec = |counter: u32| mercs2_core::PoseRecord { pos: [0.0; 3], counter, quat: [0.0; 4] };
        (vec![rec(0), rec(5), rec(u32::MAX - 1)], model)
    }

    /// The records after one `0x68FC30` run, written out by hand from the asm reading: record i takes model i's translation
    /// and rotation; counters 0 + 2, 5 + 2 and `u32::MAX - 1` + 2 (wraps to 0).
    fn expected_after_one_run() -> Vec<mercs2_core::PoseRecord> {
        vec![
            mercs2_core::PoseRecord { pos: [1.0, 2.0, 3.0], counter: 2, quat: [0.1, 0.2, 0.3, 0.9] },
            mercs2_core::PoseRecord { pos: [4.0, 5.0, 6.0], counter: 7, quat: [0.4, 0.5, 0.6, 0.8] },
            mercs2_core::PoseRecord { pos: [7.0, 8.0, 9.0], counter: 0, quat: [0.7, 0.6, 0.5, 0.4] },
        ]
    }

    type RecordUpdate = fn(&mut [mercs2_core::PoseRecord], &[BonePose]) -> Result<(), String>;

    /// Runs `update` on the fixture and compares the records with [`expected_after_one_run`]; an error names the first
    /// record that differs.
    fn check_one_run(update: RecordUpdate) -> Result<(), String> {
        let (mut records, model) = record_fixture();
        update(&mut records, &model)?;
        for (i, (got, want)) in records.iter().zip(expected_after_one_run()).enumerate() {
            if *got != want {
                return Err(format!("record {i}: got {got:?}, want {want:?}"));
            }
        }
        Ok(())
    }

    /// Negative control: the counter gains 1 (one of the two adds only).
    fn control_counter_plus_one(records: &mut [mercs2_core::PoseRecord], model: &[BonePose]) -> Result<(), String> {
        for (r, m) in records.iter_mut().zip(model) {
            r.pos = [m.translation[0], m.translation[1], m.translation[2]];
            r.quat = m.rotation;
            r.counter = r.counter.wrapping_add(1);
        }
        Ok(())
    }

    /// Negative control: record i takes the model record of bone i + 1 (the copy shifted by one bone).
    fn control_shifted_copy(records: &mut [mercs2_core::PoseRecord], model: &[BonePose]) -> Result<(), String> {
        for i in 0..records.len() {
            let m = &model[(i + 1) % model.len()];
            records[i].pos = [m.translation[0], m.translation[1], m.translation[2]];
            records[i].quat = m.rotation;
            records[i].counter = records[i].counter.wrapping_add(2);
        }
        Ok(())
    }

    #[test]
    fn pose_record_update_is_the_0x68fc30_contract() {
        check_one_run(pose_record_update).unwrap_or_else(|e| panic!("0x68FC30 per-record update: {e}"));
    }

    #[test]
    fn counter_plus_one_once_is_rejected() {
        assert!(check_one_run(control_counter_plus_one).is_err(), "control: counter +1 must not pass the 0x68FC30 contract");
    }

    #[test]
    fn shifted_copy_by_one_bone_is_rejected() {
        assert!(check_one_run(control_shifted_copy).is_err(), "control: a copy shifted by one bone must not pass the 0x68FC30 contract");
    }

    #[test]
    fn counter_advances_two_per_run() {
        let (mut records, model) = record_fixture();
        for _ in 0..3 {
            pose_record_update(&mut records, &model).unwrap();
        }
        let counters: Vec<u32> = records.iter().map(|r| r.counter).collect();
        assert_eq!(counters, vec![6, 11, 4], "three runs add 2 each: 0 + 6, 5 + 6, (u32::MAX - 1) + 6 wrapping to 4");
    }

    #[test]
    fn record_and_model_counts_must_match() {
        let (mut records, model) = record_fixture();
        assert!(pose_record_update(&mut records[..2], &model).is_err(), "two records for three bones must be an error");
    }
}
