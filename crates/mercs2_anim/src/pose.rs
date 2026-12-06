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
    const NEG_ZERO: f32 = -0.0;
    let conj = [NEG_ZERO - q[0], NEG_ZERO - q[1], NEG_ZERO - q[2], q[3]];
    let r = mercs2_core::d3dx::vec3_transform_normal(t, &d3dx_rotation(conj));
    ([NEG_ZERO - r[0], NEG_ZERO - r[1], NEG_ZERO - r[2]], conj)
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
fn qs_set_mul(p: &BonePose, l: &BonePose) -> BonePose {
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
