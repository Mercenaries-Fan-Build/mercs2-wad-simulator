//! The single-object integrator `FUN_008EC5B0(solverInfo, stepInfo, gAccPerStep, bodies, n, 0xD0)`:
//! what one step does to the bodies of an island with no constraints. `FUN_009001B0` calls it at
//! `0x900386` when the island's constraint count (`+0x0C`) is 0, which is the boat afloat.
//!
//! The box path (motion types 0–5, the jump table at `0x8EDCDC` sending them to `0x8ED138`), in the
//! exe's order: gravity, damping, the finiteness guard, the linear move with its clamp, the rotation
//! with its angle limit, the transform rebuild, the deactivation counters. Transcribed in
//! `step_and_integrate.md` §3.4 and `s2/fork_8ec5b0.md`, and read again here against the
//! disassembly of `0x8ED138`–`0x8EDCDA`. The x87 code follows [`super::x87`]; the quaternion multiply
//! and the normalize are SSE.
//!
//! The island-level stop that the inactive counts feed (`FUN_008FE2E0` → splice `0x6B2050`) runs in
//! SecuROM VM code that has not been read; this integrator only keeps the counts.
//!
//! The solver path of an island with constraints is here too: the accumulator build `FUN_008EDCF0`
//! ([`build_accumulator`]) and the solver-path integrator `FUN_008EE2D0` ([`integrate_from_solver`]),
//! transcribed in `step_and_integrate.md` §3.1 and §3.3 and read again in the asm. The two
//! integrators share their move ([`sweep`]) and their deactivation counters; they differ in what moves
//! the body, where gravity and damping act, and the post-clamps (`step_and_integrate.md` §3.4).
//!
//! Each of the three functions dispatches once on the motion type byte through a jump table
//! ([`single_object_case`], [`accumulator_case`], [`integrator_case`]). The cases of the box motion
//! (type 4), of the stabilized box motion (type 5, every body of a person's ragdoll) and of the sphere motion (type 2,
//! [`n9/sphere/sphere_inertia.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n9/sphere/sphere_inertia.md)
//! §B) are here; a body of any other type in an island is refused with its case address.

use super::motion::{quat_to_matrix, Motion, MOTION_BOX_INERTIA, MOTION_SPHERE_INERTIA, MOTION_STABILIZED_BOX_INERTIA, NEVER_DEACTIVATE};
use super::solver::{Accumulator, AccumulatorKind};
use super::ufloat8;
use super::world::{SolverInfo, Step, StepInfo};
use super::x87::{ld, st};

/// `0xCDCA20`..`0xCDCA2C`: the bound each velocity lane must stay under (1e6 in all four).
const FINITE_LIMIT: f32 = 1.0e6;
/// `0xBF65A0`: what both velocities become when a lane fails the guard, (1, 0, 0, 0).
const VELOCITY_RESET: [f32; 4] = [1.0, 0.0, 0.0, 0.0];
/// `0xBEA940` (double): the half in the half-step angle.
const HALF: f64 = 0.5;
/// `0xB59C20` (double): 4/π², so that x = (θ/π)² for the half-angle vector's squared length.
const FOUR_OVER_PI_SQUARED: f64 = 0.405_284_712_013_201_65;
/// `0xB59C18` (double): the most the angle limit may be, compared against.
const LIMIT_CAP: f64 = 0.899_999_976_158_142_1;
/// `0xB596B4` (float): what the angle limit is set to past [`LIMIT_CAP`].
const LIMIT_CAP_F32: f32 = 0.9;
/// `0xB59C10`, `0xB59C08`, `0xB59C00` (doubles): the cubic for the quaternion's w,
/// w = ((1 − C1·x) − C2·x²) − x²·(C3·x).
const C1: f64 = 0.822_947_978_973_388_7;
const C2: f64 = 0.130_529_001_355_171_2;
const C3: f64 = 0.044_408_001_005_649_57;
/// `0xB59660` (double): π as a float, widened.
const PI: f64 = 3.141_592_741_012_573_2;
/// `0xBEA968` (double): the 0.0 the translation's w is formed with.
const ZERO: f64 = 0.0;
/// `0xB59BF0` (double): one step of a packed quaternion lane, (double)(float)(1.1/128).
const UNPACK_SCALE: f64 = 0.008_593_750_186_264_515;
/// `0xB6BA70`, `0xB6BA68` (doubles): the packed quaternion's scale and bias.
const PACK_SCALE: f64 = 116.363_632_202_148_44;
const PACK_BIAS: f64 = 196_736.5;

/// Where `FUN_008EC5B0` sends a motion type (`movzx eax, [esi+8]; add eax, -6; cmp eax, 3; ja`
/// at `0x8EC5E6`–`0x8EC5F0`, jump table `0x8EDCDC`): keyframed 6, fixed 7, thin box 8 and character 9
/// have a case each; every other byte takes the default `0x8ED138`.
fn single_object_case(motion_type: u8) -> u32 {
    match motion_type {
        6 => 0x8ED256,
        7 => 0x8EDCBB,
        8 => 0x8EC5FD,
        9 => 0x8ED176,
        _ => 0x8ED138,
    }
}

/// Where the accumulator build `FUN_008EDCF0` sends a motion type (`0x8EDD22`–`0x8EDD2F`, jump table
/// `0x8EE2A0`; a byte past 9 takes type 1's skip, `ja 0x8EDF63`).
fn accumulator_case(motion_type: u8) -> u32 {
    match motion_type {
        0 | 4 | 5 | 8 => 0x8EDD36,
        2 | 3 => 0x8EDF97,
        6 => 0x8EE1EE,
        7 => 0x8EE18D,
        9 => 0x8EDF92,
        _ => 0x8EDF63,
    }
}

/// Where the solver-path integrator `FUN_008EE2D0` sends a motion type (`0x8EE305`–`0x8EE312`, jump
/// table `0x8EF414`; a byte past 9 takes type 1's no-integration path, `ja 0x8EEDA3`).
fn integrator_case(motion_type: u8) -> u32 {
    match motion_type {
        0 | 8 => 0x8EE319,
        2 | 9 => 0x8EE60B,
        3 => 0x8EE512,
        4 => 0x8EE3C2,
        5 => 0x8EE497,
        6 => 0x8EE55B,
        _ => 0x8EEDA3,
    }
}

/// `FUN_008EC5B0` for `bodies` on the step `step`: each body's gravity, damping, move and
/// deactivation counters. Answers the smallest over the bodies of max(inactive count 0, count 1),
/// or `0x7FFFFFFF` for no bodies; the caller keeps its island awake while that is under 6.
///
/// The function's one dispatch on the motion type is [`single_object_case`]. The sphere (2), the
/// box (4) and the stabilized box (5) take its default path, which reads no inertia and makes no virtual
/// call, so all are integrated by the same code. A motion type with a case of its own (keyframed 6, fixed 7, thin box
/// 8, character 9) is refused: those cases are not ported. Types 0, 1 and 3 take the default path
/// in the exe too, and are refused all the same: the island step covers types 2, 4 and 5, the ones whose
/// solver-path cases ([`accumulator_case`], [`integrator_case`]) are ported, and no motion
/// constructor writes 0 or 1.
pub fn integrate_single_object(si: &SolverInfo, step: &Step, bodies: &mut [&mut Motion]) -> i32 {
    let mut result = i32::MAX;
    for m in bodies.iter_mut() {
        match m.motion_type {
            MOTION_SPHERE_INERTIA | MOTION_BOX_INERTIA | MOTION_STABILIZED_BOX_INERTIA => {
                apply_gravity_and_damping(step, m);
                integrate_motion(&step.info, m);
            }
            t @ 6..=9 => panic!("FUN_008EC5B0: motion type {t} takes its own case 0x{:X} (jump table 0x8EDCDC), which is not ported", single_object_case(t)),
            t => panic!(
                "FUN_008EC5B0: motion type {t} takes the default path 0x{:X} (jump table 0x8EDCDC), but the island step covers motion types 2, 4 and 5 only: its solver-path cases 0x{:X} (FUN_008EDCF0, jump table 0x8EE2A0) and 0x{:X} (FUN_008EE2D0, jump table 0x8EF414) are not ported",
                single_object_case(t),
                accumulator_case(t),
                integrator_case(t)
            ),
        }
        result = result.min(update_deactivation(si, m));
    }
    result
}

/// `0x8ED138`–`0x8ED254`: v += gAccPerStep on four lanes, then v *= max(0, f32(1 − linearDamping·dt))
/// and ω *= max(0, f32(1 − angularDamping·dt)), the w lanes included. A NaN factor is kept.
fn apply_gravity_and_damping(step: &Step, m: &mut Motion) {
    for (v, g) in m.linear_velocity.iter_mut().zip(step.global_accel_per_step) {
        *v = st(ld(g) + ld(*v));
    }
    let dt = ld(step.info.delta_time);
    let factor = |damping: f32| {
        let f = st(1.0 - ld(damping) * dt);
        if f < 0.0 {
            0.0
        } else {
            f
        }
    };
    let (lf, af) = (ld(factor(m.linear_damping)), ld(factor(m.angular_damping)));
    for v in &mut m.linear_velocity {
        *v = st(lf * ld(*v));
    }
    for w in &mut m.angular_velocity {
        *w = st(af * ld(*w));
    }
}

/// The common integrate (`0x8ED25A`–`0x8ED943`) on the body's stored velocities: the finiteness guard,
/// the linear clamp and move, the rotation with its angle limit, deltaAngle, and the transform
/// rebuilt from rot1 and com1.
pub(crate) fn integrate_motion(info: &StepInfo, m: &mut Motion) {
    let (mut v, mut w) = (m.linear_velocity, m.angular_velocity);
    sweep(info, m, &mut v, &mut w);
    (m.linear_velocity, m.angular_velocity) = (v, w);
}

/// The integrate both integrators share, on the velocities `v` and `w` that move the body: the stored
/// ones in `FUN_008EC5B0` (`0x8ED25A`–`0x8ED943`), the solver's position velocities in `FUN_008EE2D0`
/// (`0x8EE68D`–`0x8EED9E`, which the mechanical diff against `0x8ED25A` shows to be the same
/// arithmetic up to commuted operands). The guard, the linear clamp and the angle limit act on `v`
/// and `w`.
fn sweep(info: &StepInfo, m: &mut Motion, v_move: &mut [f32; 4], w_move: &mut [f32; 4]) {
    // The finiteness guard (`0x8ED25A`–`0x8ED568`): lanes x, y, z of both velocities must be under
    // 1e6 in size and equal to themselves; the w lane is not looked at.
    let ok = |x: f32| x.abs() < FINITE_LIMIT && !x.is_nan();
    if !(0..3).all(|k| ok(v_move[k]) && ok(w_move[k])) {
        *v_move = VELOCITY_RESET;
        *w_move = VELOCITY_RESET;
    }

    // The linear part (`0x8ED56B`–`0x8ED684`).
    m.com0 = m.com1;
    m.com0[3] = info.start_time;
    let v = v_move.map(ld);
    let length_sqrd = st((v[0] * v[0] + v[1] * v[1]) + v[2] * v[2]);
    let max_linear = ufloat8::value(m.max_linear_velocity);
    if ld(length_sqrd) > ld(max_linear) * ld(max_linear) {
        let s = st(ld(length_sqrd).sqrt());
        let k = ld(st(ld(st(1.0 / ld(s))) * ld(max_linear)));
        for v in v_move.iter_mut() {
            *v = st(k * ld(*v));
        }
    }
    let dt = ld(info.delta_time);
    for (c, v) in m.com1.iter_mut().zip(*v_move) {
        *c = st(ld(v) * dt + ld(*c));
    }
    m.com1[3] = info.inv_delta_time;

    // The rotation (`0x8ED687`–`0x8ED890`).
    m.rot0 = m.rot1;
    let half_dt = ld(st(dt * HALF));
    let mut a = [0, 1, 2].map(|k| st(half_dt * ld(w_move[k])));
    let (ax, ay, az) = (ld(a[0]), ld(a[1]), ld(a[2]));
    let mut x = st(ld(st((ax * ax + ay * ay) + az * az)) * FOUR_OVER_PI_SQUARED);
    let mut limit = st(ld(ufloat8::value(m.max_angular_velocity)) * dt);
    if ld(limit) > LIMIT_CAP {
        limit = LIMIT_CAP_F32;
    }
    let limit_sqrd = st(ld(limit) * ld(limit));
    // `fcomp; test ah, 1`: taken when lim² < x, and for an unordered pair.
    if limit_sqrd < x || limit_sqrd.is_nan() || x.is_nan() {
        let s = st(ld(x).sqrt());
        let k = ld(st(ld(st(1.0 / ld(s))) * ld(limit)));
        for w in w_move.iter_mut() {
            *w = st(k * ld(*w));
        }
        a = a.map(|a| st(ld(a) * k));
        x = limit_sqrd;
    }
    let x2 = ld(st(ld(x) * ld(x)));
    let xd = ld(x);
    let aw = st(((1.0 - C1 * xd) - C2 * x2) - x2 * (C3 * xd));
    let q = normalize(quat_mul([a[0], a[1], a[2], aw], m.rot1));
    m.delta_angle = [st(ld(a[0]) + ld(a[0])), st(ld(a[1]) + ld(a[1])), st(ld(a[2]) + ld(a[2])), st(ld(st(xd.sqrt())) * PI)];
    m.rot1 = q;

    // The transform (`0x8ED893`–`0x8ED943`): R from rot1, translation = com1 − R·comLocal, and
    // translation.w = f32(com1.w − 0.0).
    m.rotation = quat_to_matrix(m.rot1);
    let r = m.rotated_com_local();
    for ((t, c), r) in m.translation.iter_mut().zip(m.com1).zip(r) {
        *t = st(ld(c) - ld(r));
    }
    m.translation[3] = st(ld(m.com1[3]) - ZERO);
}

/// The accumulator build `FUN_008EDCF0(stepInfo, bodies, n, 0xD0, acc)` for one body, by its motion
/// type's case ([`accumulator_case`]).
///
/// A box-inertia body (type 4, and the stabilized 5, → `0x8EDD36`; types 0 and 8 share the case but take
/// another in the integrator and are refused here):
///
/// - lf = f32(1 − linearDamping·dt), 0 when negative (a NaN is kept), v = f32(lf·v) on four lanes,
///   stored back into the motion; ω the same with angularDamping (`0x8EDD3B`–`0x8EDE1B`);
/// - `+0x50`/`+0x60`/`+0x70` = Rᵀ (`FUN_00893AD0`, w lanes 0); type 0, not identity, `+0x04` the
///   deactivation class; `+0x30` inertiaAndMassInv; `+0x10` the damped v;
/// - frac = f32((start − com0.w)·com1.w), omf = f32(1 − frac), `+0x40` = f32(com0·omf + com1·frac) on
///   four lanes, the centre of mass at the step's start;
/// - `+0x20` lane j = f32((c60_j·ω.y + c50_j·ω.x) + c70_j·ω.z) = (Rᵀω)_j, `+0x2C` = 0.
///
/// A sphere-inertia body (type 2 → `0x8EDF97`, the case through `0x8EE18C`; type 3 shares it and
/// type 9 enters it at `0x8EDF92` with accumulator type 2, both refused here): the same damping
/// (`0x8EDF9A`–`0x8EE07E`), `+0x30` and `+0x40` (`0x8EE084`–`0x8EE0FF`), then
///
/// - `+0x20` = the damped ω as stored, four lanes: the world frame, the w lane copied
///   (`0x8EE102`–`0x8EE123`);
/// - `+0x50`..`+0x7C` = 0 with 1.0 at `+0x50`, `+0x64` and `+0x78`: the identity rows
///   (`0x8EE14A`–`0x8EE175`);
/// - type 0 (`0x8EDF97`), identity 1 (`0x8EE178`), `+0x04` the deactivation class (`0x8EE17C`).
///
/// Every other motion type is refused with its case.
pub fn build_accumulator(step: &StepInfo, m: &mut Motion) -> Accumulator {
    let sphere = match m.motion_type {
        MOTION_BOX_INERTIA | MOTION_STABILIZED_BOX_INERTIA => false,
        MOTION_SPHERE_INERTIA => true,
        t => panic!("FUN_008EDCF0: motion type {t} takes the case 0x{:X} (jump table 0x8EE2A0), which the island step does not cover: it builds the accumulators of motion types 2, 4 and 5", accumulator_case(t)),
    };
    let dt = ld(step.delta_time);
    let factor = |damping: f32| {
        let f = st(1.0 - ld(damping) * dt);
        if f < 0.0 {
            0.0
        } else {
            f
        }
    };
    let (lf, af) = (ld(factor(m.linear_damping)), ld(factor(m.angular_damping)));
    m.linear_velocity = m.linear_velocity.map(|v| st(lf * ld(v)));
    m.angular_velocity = m.angular_velocity.map(|w| st(af * ld(w)));
    let frac = st((ld(step.start_time) - ld(m.com0[3])) * ld(m.com1[3]));
    let omf = st(1.0 - ld(frac));
    let com = [0, 1, 2, 3].map(|k| st(ld(m.com0[k]) * ld(omf) + ld(m.com1[k]) * ld(frac)));
    if sphere {
        return Accumulator {
            kind: AccumulatorKind::Dynamic { deactivation_class: m.deactivation_class },
            matrix_is_identity: true,
            linear_velocity: m.linear_velocity,
            angular_velocity: m.angular_velocity,
            inv_inertia_and_mass: m.inertia_and_mass_inv,
            sum_linear_velocity: com,
            rotation: [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]],
        };
    }
    let r = m.rotation;
    let rotation = [0, 1, 2].map(|j| [r[0][j], r[1][j], r[2][j], 0.0]);
    let w = m.angular_velocity.map(ld);
    let ang = [0, 1, 2].map(|j| st((ld(rotation[1][j]) * w[1] + ld(rotation[0][j]) * w[0]) + ld(rotation[2][j]) * w[2]));
    Accumulator {
        kind: AccumulatorKind::Dynamic { deactivation_class: m.deactivation_class },
        matrix_is_identity: false,
        linear_velocity: m.linear_velocity,
        angular_velocity: [ang[0], ang[1], ang[2], 0.0],
        inv_inertia_and_mass: m.inertia_and_mass_inv,
        sum_linear_velocity: com,
        rotation,
    }
}

/// The solver-path integrator `FUN_008EE2D0(si, stepInfo, acc1, bodies, n, 0xD0)` (a SecuROM split:
/// the stolen `sub esp, 0x124` through the gadget `0x513BF1`, body `0x8EE2DC`–`0x8EF410`) for
/// `bodies` and their accumulators in order. Its type block ([`integrator_case`]) stores the body's
/// velocities and picks what moves it; the code after is one for every type.
///
/// Type 4 (`0x8EE3C2`):
///
/// - the stored v = acc `+0x10`; the stored ω_k = f32((R0_k·a.x + R1_k·a.y) + R2_k·a.z) with a = acc
///   `+0x20` and R the rotation at the step's start; ω.w = 0;
/// - the body moves with pl = acc `+0x40` and pa = R·acc `+0x50` (`FUN_0088EB30`, the same grouping).
///
/// Type 2 (`0x8EE60B`–`0x8EE68C`), copies only, with no rotation and no read of R:
///
/// - the stored v = acc `+0x10` and the stored ω = acc `+0x20`, four lanes each, so ω keeps the w lane
///   the solver left;
/// - the body moves with pl = acc `+0x40` and pa = acc `+0x50`, four lanes each.
///
/// Type 5, the stabilized box (`0x8EE497`–`0x8EE50D`): the stored velocities are the solver's sums, the mean of its
/// iterations, where type 4 stores its last:
///
/// - the stored v = acc `+0x40` and the stored ω = acc `+0x50`, four lanes each. That ω is in the body's frame and is
///   not turned into the world's, though the next step's build reads it as the world's (`0x8EDE20`): the exe's own,
///   kept as it is;
/// - the body moves as type 4's does.
///
/// Then for all (`0x8EE68D` on):
///
/// - [`sweep`], whose guard, linear clamp and angle limit act on the locals pl and pa;
/// - the post-clamps on the stored velocities (`0x8EEE51`–`0x8EF06B`): past UF8[max]² the velocity is
///   scaled by f32(f32(1/f32(√|v|²))·UF8[max]) on four lanes; a NaN length takes the clamp and then
///   the (1, 0, 0, 0) reset;
/// - the deactivation counters, the same code as `FUN_008EC5B0`'s.
///
/// Answers the smallest max(inactive count 0, count 1), as [`integrate_single_object`]. Every other
/// motion type is refused with its block's address.
pub fn integrate_from_solver(si: &SolverInfo, step: &StepInfo, acc: &[Accumulator], bodies: &mut [&mut Motion]) -> i32 {
    assert_eq!(acc.len(), bodies.len(), "FUN_008EE2D0: one accumulator a body");
    let mut result = i32::MAX;
    for (m, a) in bodies.iter_mut().zip(acc) {
        let (mut pl, mut pa) = match m.motion_type {
            t @ (MOTION_BOX_INERTIA | MOTION_STABILIZED_BOX_INERTIA) => {
                let r = m.rotation;
                let rotate = |v: [f32; 4]| {
                    let v = v.map(ld);
                    let out = [0, 1, 2].map(|k| st((ld(r[0][k]) * v[0] + ld(r[1][k]) * v[1]) + ld(r[2][k]) * v[2]));
                    [out[0], out[1], out[2], 0.0]
                };
                (m.linear_velocity, m.angular_velocity) = if t == MOTION_BOX_INERTIA {
                    (a.linear_velocity, rotate(a.angular_velocity))
                } else {
                    (a.sum_linear_velocity, a.sum_angular_velocity())
                };
                (a.sum_linear_velocity, rotate(a.sum_angular_velocity()))
            }
            MOTION_SPHERE_INERTIA => {
                m.linear_velocity = a.linear_velocity;
                m.angular_velocity = a.angular_velocity;
                (a.sum_linear_velocity, a.sum_angular_velocity())
            }
            t => panic!("FUN_008EE2D0: motion type {t} takes the block 0x{:X} (jump table 0x8EF414), which the island step does not cover: it integrates motion types 2, 4 and 5", integrator_case(t)),
        };
        sweep(step, m, &mut pl, &mut pa);
        let (max_linear, max_angular) = (ufloat8::value(m.max_linear_velocity), ufloat8::value(m.max_angular_velocity));
        post_clamp(&mut m.linear_velocity, max_linear);
        post_clamp(&mut m.angular_velocity, max_angular);
        result = result.min(update_deactivation(si, m));
    }
    result
}

/// One post-clamp of `FUN_008EE2D0` (`0x8EEE51`–`0x8EEF9B` for v, `0x8EEF9D`–`0x8EF06B` for ω):
/// L = f32((x² + y²) + z²); `fld max²; fcomp L; test ah, 5; jnp clamp` clamps when f32(max²) < L, and an
/// unordered pair falls to a NaN self-test of L that also clamps; after the clamp a NaN L resets the
/// velocity to (1, 0, 0, 0) (`0x8EEF69`, `0x8EF039`, the branches Ghidra drops).
fn post_clamp(v: &mut [f32; 4], max: f32) {
    let d = v.map(ld);
    let length_sqrd = st((d[0] * d[0] + d[1] * d[1]) + d[2] * d[2]);
    let max_sqrd = st(ld(max) * ld(max));
    if max_sqrd < length_sqrd || length_sqrd.is_nan() {
        let k = ld(st(ld(st(1.0 / ld(st(ld(length_sqrd).sqrt())))) * ld(max)));
        *v = v.map(|x| st(ld(x) * k));
        if length_sqrd.is_nan() {
            *v = VELOCITY_RESET;
        }
    }
}

/// The deactivation counters (`0x8ED94C`–`0x8EDCB9`). Every 4th step samples set 0 and every 16th
/// set 1 (the counter `+0x09` runs 0..16); [`NEVER_DEACTIVATE`] never samples. A sample keeps the
/// highest energy f32(min(r, 1)²·|ω|² + |v|²) seen since its reset, and the body counts as inactive
/// while com1 stays within maxDistSqrd of the sample's reference position and rot1 within
/// maxRotSqrd of its reference orientation. Inactive, the count rises to at most 64; otherwise it
/// starts again and the references move to the body. Answers max(count 0, count 1).
fn update_deactivation(si: &SolverInfo, m: &mut Motion) -> i32 {
    let c = u32::from(m.deactivation_integrate_counter) + 1;
    m.deactivation_integrate_counter = c as u8;
    if c & 3 == 0 {
        let idx = if c & 0xF != 0 {
            Some(0)
        } else if c == 0x100 {
            m.deactivation_integrate_counter = NEVER_DEACTIVATE;
            None
        } else {
            m.deactivation_integrate_counter = 0;
            Some(1)
        };
        if let Some(idx) = idx {
            sample_deactivation(si, m, idx);
        }
    }
    let count = |i: usize| i32::from(m.deactivation_num_inactive_frames[i] as u8 & 0x7F);
    count(1).max(count(0))
}

/// One deactivation sample of set `idx` (`0x8ED97F`–`0x8EDC90`).
fn sample_deactivation(si: &SolverInfo, m: &mut Motion, idx: usize) {
    let mut radius = m.object_radius;
    if radius > 1.0 {
        radius = 1.0;
    }
    let (v, w) = (m.linear_velocity.map(ld), m.angular_velocity.map(ld));
    let w_sqrd = st((w[1] * w[1] + w[0] * w[0]) + w[2] * w[2]);
    let v_sqrd = st((v[1] * v[1] + v[0] * v[0]) + v[2] * v[2]);
    let energy = st(ld(radius) * ld(radius) * ld(w_sqrd) + ld(v_sqrd));
    let reference = &mut m.deactivation_ref_position[idx];
    // `fcom; test ah, 5; jp`: the energy replaces the kept one unless it is smaller.
    if energy >= reference[3] || energy.is_nan() || reference[3].is_nan() {
        reference[3] = energy;
    }
    let d = [0, 1, 2].map(|k| ld(st(ld(reference[k]) - ld(m.com1[k]))));
    let distance_sqrd = st((d[0] * d[0] + d[1] * d[1]) + d[2] * d[2]);
    let class = si.deactivation_classes.get(usize::from(m.deactivation_class)).unwrap_or_else(|| {
        panic!("FUN_008EC5B0: deactivation class {} is past the world's {} records", m.deactivation_class, si.deactivation_classes.len())
    });
    let select = u16::from(si.deactivation_select_flags[idx]);
    let low = m.deactivation_num_inactive_frames[idx] & 0x7F;
    // `fcompp; test ah, 5; jnp reset`: past the distance resets; an unordered pair goes on to the
    // rotation test.
    let moved = class.max_distance_sqrd[idx] < distance_sqrd || {
        let packed = m.deactivation_ref_orientation[idx];
        let unpacked = [0, 8, 16, 24].map(|shift| st(f64::from(((packed >> shift) & 0xFF) as i32 - 128) * UNPACK_SCALE));
        let dq = [0, 1, 2, 3].map(|k| ld(st(ld(unpacked[k]) - ld(m.rot1[k]))));
        let rotation_sqrd = st(((dq[0] * dq[0] + dq[1] * dq[1]) + dq[2] * dq[2]) + dq[3] * dq[3]);
        let max_rotation = f32::from_bits(u32::from(class.max_rotation_sqrd[idx]) << 16);
        max_rotation < rotation_sqrd
    };
    if moved {
        m.deactivation_num_inactive_frames[idx] = ((select << 7) | low) << 7;
        m.deactivation_ref_position[idx] = [m.com1[0], m.com1[1], m.com1[2], 0.0];
        m.deactivation_ref_orientation[idx] = pack_quaternion(m.rot1);
    } else {
        let count = (low - (low >> 6)) + 1;
        m.deactivation_num_inactive_frames[idx] = count | (((select << 7) | low) << 7);
    }
}

/// `0xA06EA0`: a unit quaternion in 32 bits, a byte a lane: lane i = f32(f32(q_i·PACK_SCALE) +
/// PACK_BIAS), whose bits 6–13 are the byte.
fn pack_quaternion(q: [f32; 4]) -> u32 {
    q.iter().enumerate().fold(0, |packed, (i, &qi)| {
        let lane = st(ld(st(ld(qi) * PACK_SCALE)) + PACK_BIAS);
        packed | (((lane.to_bits() >> 6) & 0xFF) << (8 * i))
    })
}

/// `0x423F80` (SSE): p ⊗ q, the Hamilton product, in the exe's order of operations.
fn quat_mul(p: [f32; 4], q: [f32; 4]) -> [f32; 4] {
    [
        p[0] * q[3] + (q[0] * p[3] + (q[2] * p[1] - q[1] * p[2])),
        p[1] * q[3] + (q[1] * p[3] + (q[0] * p[2] - p[0] * q[2])),
        p[2] * q[3] + (q[2] * p[3] + (p[0] * q[1] - q[0] * p[1])),
        q[3] * p[3] - ((p[2] * q[2] + p[1] * q[1]) + p[0] * q[0]),
    ]
}

/// `0x423EB0` (SSE, the square root x87 through `0x401740`): q·f32(1/√|q|²), or 0 for |q|² = 0. A
/// NaN length takes the square root.
fn normalize(q: [f32; 4]) -> [f32; 4] {
    let n = ((q[0] * q[0] + q[1] * q[1]) + q[2] * q[2]) + q[3] * q[3];
    let s = if n == 0.0 { 0.0 } else { st(1.0 / ld(n).sqrt()) };
    q.map(|x| x * s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hkp::World;

    /// The opening boat's motion in the capture `20261103_new-game-first-mission-start` (body
    /// `0x1EBB8000`, motion `0x1EBB80D0`), as bit patterns: the fields at motion `+0x10`..`+0x114`
    /// after the step `FUN_008EC5B0` ran (its island `0x1EE39500` has no constraints), and the step
    /// info at world `0x20007800` `+0x190`.
    mod capture {
        pub const STEP_INFO: [u32; 4] = [0x4263_B9B8, 0x4263_CABB, 0x3C88_1800, 0x4270_C674];
        /// `+0x10`, `+0x20`, `+0x30`: the rotation's columns.
        pub const ROTATION: [[u32; 4]; 3] = [
            [0x3F46_5968, 0x3C2B_775D, 0xBF21_D276, 0],
            [0xBC19_BDF5, 0x3F7F_FC47, 0x3BA5_97A8, 0],
            [0x3F21_D392, 0x3B04_212C, 0x3F46_5CF6, 0],
        ];
        pub const TRANSLATION: [u32; 4] = [0xC4D7_DEED, 0xC211_6D8A, 0x4501_4CA7, 0x4270_C674];
        pub const COM0: [u32; 4] = [0xC4D7_DFB6, 0xC20E_21D0, 0x4501_4C64, 0x4263_B9B8];
        pub const COM1: [u32; 4] = [0xC4D7_DFB6, 0xC20E_1F23, 0x4501_4C64, 0x4270_C674];
        pub const ROT0: [u32; 4] = [0x3A64_48EF, 0x3EAB_CA60, 0x3B89_ED06, 0x3F71_283E];
        pub const ROT1: [u32; 4] = [0x3A53_4E96, 0x3EAB_C8D4, 0x3BAC_9CC2, 0x3F71_282C];
        pub const COM_LOCAL: [u32; 4] = [0, 0x3F53_A036, 0xBCD9_2000, 0];
        pub const DELTA_ANGLE: [u32; 4] = [0x3A1A_4088, 0xB7C8_AF92, 0x3B05_8C85, 0x3B0B_0391];
        /// `+0xB0` objectRadius, `+0xB4` linearDamping, `+0xB8` angularDamping.
        pub const RADIUS_DAMPING: [u32; 3] = [0x40CF_EB04, 0, 0x3F4C_CCCD];
        pub const INERTIA_AND_MASS_INV: [u32; 4] = [0x376F_39A3, 0x376C_107F, 0x394A_F837, 0x3903_126F];
        pub const LINEAR_VELOCITY: [u32; 4] = [0x3AEA_C7B1, 0x3E21_26AC, 0x3B0F_430C, 0];
        pub const ANGULAR_VELOCITY: [u32; 4] = [0x3D11_1413, 0xBABC_C02B, 0x3DFB_3688, 0];
        pub const REF_POSITION: [[u32; 4]; 2] = [[0xC4D7_DFB6, 0xC20E_303F, 0x4501_4C64, 0x3D1C_CF7A], [0xC4D7_DFB6, 0xC20E_3284, 0x4501_4C64, 0]];
        pub const REF_ORIENTATION: [u32; 2] = [0xEE7E_A780, 0xEE7F_A780];
        /// `+0x09` deactivationIntegrateCounter and `+0x0A`, `+0x0C` the inactive counts.
        pub const COUNTER: u8 = 0x0D;
        pub const INACTIVE: [u16; 2] = [0x0205, 0x4080];
    }

    fn bits4(b: [u32; 4]) -> [f32; 4] {
        b.map(f32::from_bits)
    }

    fn step_info(b: [u32; 4]) -> StepInfo {
        let [start_time, end_time, delta_time, inv_delta_time] = bits4(b);
        StepInfo { start_time, end_time, delta_time, inv_delta_time }
    }

    /// A NaN no step computes, for the fields the step must write.
    const UNWRITTEN: f32 = f32::from_bits(0x7FC0_DEAD);

    /// The captured motion as it was before the step: com1 and rot1 were what the step copied to com0
    /// and rot0 (com0.w is the step's start, which overwrote com1's w), the velocities the ones it
    /// integrated, and everything the step does not write as captured. The fields the step writes
    /// (the rotation, translation, deltaAngle, rot0, com0 and com1's w) start as [`UNWRITTEN`], so a
    /// field the integrator failed to write fails the gate.
    fn before_the_step() -> Motion {
        let mut m = Motion::new(bits4(capture::COM0), bits4(capture::ROT0), 0x79, 0x51, 2);
        m.rotation = [[UNWRITTEN; 4]; 3];
        m.translation = [UNWRITTEN; 4];
        m.com0 = [UNWRITTEN; 4];
        m.com1 = [f32::from_bits(capture::COM0[0]), f32::from_bits(capture::COM0[1]), f32::from_bits(capture::COM0[2]), UNWRITTEN];
        m.rot0 = [UNWRITTEN; 4];
        m.rot1 = bits4(capture::ROT0);
        m.com_local = bits4(capture::COM_LOCAL);
        m.delta_angle = [UNWRITTEN; 4];
        [m.object_radius, m.linear_damping, m.angular_damping] = capture::RADIUS_DAMPING.map(f32::from_bits);
        m.inertia_and_mass_inv = bits4(capture::INERTIA_AND_MASS_INV);
        m.linear_velocity = bits4(capture::LINEAR_VELOCITY);
        m.angular_velocity = bits4(capture::ANGULAR_VELOCITY);
        m.deactivation_ref_position = capture::REF_POSITION.map(bits4);
        m.deactivation_ref_orientation = capture::REF_ORIENTATION;
        m.deactivation_integrate_counter = capture::COUNTER - 1;
        m.deactivation_num_inactive_frames = capture::INACTIVE;
        m
    }

    /// The 26 values `replay_8ec5b0.py` checks, as bit patterns, each beside what the capture holds.
    fn the_26(m: &Motion) -> Vec<(String, u32, u32)> {
        let lane = ["x", "y", "z", "w"];
        let mut out = vec![
            ("com0.w".to_string(), m.com0[3].to_bits(), capture::COM0[3]),
            ("com1.w".to_string(), m.com1[3].to_bits(), capture::COM1[3]),
            ("translation.w".to_string(), m.translation[3].to_bits(), capture::TRANSLATION[3]),
        ];
        let mut push = |name: String, got: &[f32], want: &[u32]| {
            for ((l, g), w) in lane.iter().zip(got).zip(want) {
                out.push((format!("{name}.{l}"), g.to_bits(), *w));
            }
        };
        push("com1".into(), &m.com1[..3], &capture::COM1[..3]);
        push("rot1".into(), &m.rot1, &capture::ROT1);
        push("deltaAngle".into(), &m.delta_angle, &capture::DELTA_ANGLE);
        for (col, (got, want)) in m.rotation.iter().zip(capture::ROTATION).enumerate() {
            push(format!("R col{col}"), &got[..3], &want[..3]);
        }
        push("translation".into(), &m.translation[..3], &capture::TRANSLATION[..3]);
        out
    }

    fn assert_bit_exact(m: &Motion) {
        let values = the_26(m);
        assert_eq!(values.len(), 26);
        let wrong: Vec<String> = values
            .iter()
            .filter(|(_, got, want)| got != want)
            .map(|(name, got, want)| format!("{name}: 0x{got:08X} ({}) against 0x{want:08X} ({}), {} ulp", f32::from_bits(*got), f32::from_bits(*want), *got as i64 - *want as i64))
            .collect();
        assert!(wrong.is_empty(), "not bit-exact:\n{}", wrong.join("\n"));
    }

    /// The gate: the common integrate on the captured boat's state before its step reproduces the 26
    /// values the capture holds after it, bit for bit, and leaves the velocities as they were (no
    /// clamp, no angle limit and no guard fired on this step).
    #[test]
    fn the_integrate_reproduces_the_captured_boat_bit_exactly() {
        let mut m = before_the_step();
        integrate_motion(&step_info(capture::STEP_INFO), &mut m);
        assert_bit_exact(&m);
        assert_eq!(m.rot0.map(f32::to_bits), capture::ROT0);
        assert_eq!(m.com0.map(f32::to_bits), capture::COM0);
        assert_eq!(m.linear_velocity.map(f32::to_bits), capture::LINEAR_VELOCITY);
        assert_eq!(m.angular_velocity.map(f32::to_bits), capture::ANGULAR_VELOCITY);
    }

    /// The nearest float at or after `from` for which `step(x)` is `target`, within 64 floats either
    /// way.
    fn solve(target: f32, from: f32, step: impl Fn(f32) -> f32) -> f32 {
        (0..=128i32)
            .map(|i| f32::from_bits((from.to_bits() as i32 + i - 64) as u32))
            .find(|x| step(*x).to_bits() == target.to_bits())
            .unwrap_or_else(|| panic!("no float near {from} steps to {target}"))
    }

    /// The whole of `FUN_008EC5B0` on the captured boat. The capture holds the velocities after
    /// gravity and damping, not before, so the velocities before are the floats that gravity
    /// (gAccPerStep, which `World::step_begin` reproduces from the capture) and damping take to the
    /// captured ones. From there the integrator lands on the same 26 values; the counter goes from
    /// 0x0C to 0x0D, a step that takes no sample, so the counts and references stay as captured, and
    /// it answers 5, the larger count.
    #[test]
    fn the_whole_integrator_lands_on_the_captured_boat() {
        let mut world = World { current_psi_time: f32::from_bits(capture::STEP_INFO[0]), ..World::default() };
        let step = world.step_begin(f32::from_bits(0x3C88_164F), &mut []);
        assert_eq!(step.info, step_info(capture::STEP_INFO));
        let mut m = before_the_step();
        let dt = ld(step.info.delta_time);
        let lf = ld(st(1.0 - ld(m.linear_damping) * dt));
        let af = ld(st(1.0 - ld(m.angular_damping) * dt));
        for k in 0..4 {
            let (g, v) = (ld(step.global_accel_per_step[k]), m.linear_velocity[k]);
            m.linear_velocity[k] = solve(v, st(ld(v) - g), |x| st(lf * ld(st(g + ld(x)))));
            let w = m.angular_velocity[k];
            m.angular_velocity[k] = solve(w, st(ld(w) / af), |x| st(af * ld(x)));
        }
        let mut bodies = [&mut m];
        let result = integrate_single_object(&world.solver_info, &step, &mut bodies);
        assert_bit_exact(&m);
        assert_eq!(m.linear_velocity.map(f32::to_bits), capture::LINEAR_VELOCITY);
        assert_eq!(m.angular_velocity.map(f32::to_bits), capture::ANGULAR_VELOCITY);
        assert_eq!((m.deactivation_integrate_counter, m.deactivation_num_inactive_frames), (capture::COUNTER, capture::INACTIVE));
        assert_eq!(m.deactivation_ref_position.map(|p| p.map(f32::to_bits)), capture::REF_POSITION);
        assert_eq!(m.deactivation_ref_orientation, capture::REF_ORIENTATION);
        assert_eq!(result, 5);
    }

    /// A lane past 1e6, or NaN, sends both velocities to (1, 0, 0, 0) before the move.
    #[test]
    fn a_runaway_velocity_resets_to_the_constant() {
        for bad in [2.0e6, f32::NAN] {
            let mut m = before_the_step();
            m.angular_velocity[1] = bad;
            integrate_motion(&step_info(capture::STEP_INFO), &mut m);
            assert_eq!(m.linear_velocity, VELOCITY_RESET, "{bad}");
            assert_eq!(m.angular_velocity, VELOCITY_RESET, "{bad}");
        }
    }

    /// Past the hkUFloat8 limit the stored linear velocity is cut to it, and a turn past π·lim per
    /// step is cut to that angle.
    #[test]
    fn the_limits_cut_the_stored_velocities() {
        let info = step_info(capture::STEP_INFO);
        let mut m = before_the_step();
        m.linear_velocity = [0.0, 0.0, 500.0, 0.0];
        m.angular_velocity = [0.0, 100.0, 0.0, 0.0];
        integrate_motion(&info, &mut m);
        assert!((m.linear_velocity[2] - 136.2).abs() < 1e-3, "{:?}", m.linear_velocity);
        let most = std::f32::consts::PI * 9.551;
        assert!((m.angular_velocity[1] - most).abs() < 0.01 * most, "{:?}", m.angular_velocity);
    }

    /// The accumulator build on the captured boat: damping written back into the motion, Rᵀ in the
    /// three columns, the start-of-step centre of mass from com0/com1, the body-frame ω.
    #[test]
    fn the_accumulator_holds_the_damped_body_frame_state() {
        let info = step_info(capture::STEP_INFO);
        let mut m = before_the_step();
        m.com1 = bits4(capture::COM1);
        m.com0 = bits4(capture::COM0);
        m.rotation = capture::ROTATION.map(bits4);
        let w0 = m.angular_velocity;
        let acc = build_accumulator(&info, &mut m);
        let af = ld(st(1.0 - ld(m.angular_damping) * ld(info.delta_time)));
        assert_eq!(m.angular_velocity, w0.map(|w| st(af * ld(w))));
        assert_eq!(acc.linear_velocity, m.linear_velocity);
        for j in 0..3 {
            for i in 0..3 {
                assert_eq!(acc.rotation[j][i], m.rotation[i][j]);
            }
        }
        assert_eq!(acc.inv_inertia_and_mass, m.inertia_and_mass_inv);
        let back: Vec<f32> = (0..3).map(|k| (0..3).map(|j| m.rotation[j][k] * acc.angular_velocity[j]).sum()).collect();
        for k in 0..3 {
            assert!((back[k] - m.angular_velocity[k]).abs() < 1e-6, "{back:?} {:?}", m.angular_velocity);
        }
        assert_eq!(acc.kind, AccumulatorKind::Dynamic { deactivation_class: 2 });
    }

    /// The solver-path integrator with the accumulator's sums equal to its velocities moves the body
    /// as the single-object integrate does with those velocities (the move is shared), and stores the
    /// accumulator's velocity, ω mapped back to the world.
    #[test]
    fn the_solver_path_moves_with_the_sums() {
        let info = step_info(capture::STEP_INFO);
        let si = World::default().solver_info;
        let mut m = before_the_step();
        m.rotation = capture::ROTATION.map(bits4);
        let mut acc = build_accumulator(&info, &mut m);
        acc.sum_linear_velocity = acc.linear_velocity;
        acc.rotation[0] = acc.angular_velocity;
        let mut single = m.clone();
        let mut solver = m.clone();
        integrate_from_solver(&si, &info, &[acc.clone()], &mut [&mut solver]);
        single.linear_velocity = acc.linear_velocity;
        single.angular_velocity = solver.angular_velocity;
        integrate_motion(&info, &mut single);
        assert_eq!(solver.com1, single.com1);
        assert_eq!(solver.linear_velocity, acc.linear_velocity);
        assert_eq!((solver.rot1, solver.delta_angle, solver.translation), (single.rot1, single.delta_angle, single.translation));
    }

    /// The post-clamps cut a stored velocity past its hkUFloat8 limit to the limit and send a NaN
    /// length to (1, 0, 0, 0).
    #[test]
    fn the_post_clamps_cut_the_stored_velocities() {
        let mut v = [0.0, 0.0, 500.0, 0.0];
        post_clamp(&mut v, ufloat8::value(0x79));
        assert!((v[2] - 136.2).abs() < 1e-3, "{v:?}");
        let mut w = [3.0, 0.0, 0.0, 0.0];
        post_clamp(&mut w, ufloat8::value(0x51));
        assert_eq!(w, [3.0, 0.0, 0.0, 0.0]);
        let mut n = [f32::NAN, 0.0, 0.0, 0.0];
        post_clamp(&mut n, ufloat8::value(0x51));
        assert_eq!(n, VELOCITY_RESET);
    }

    /// The packed orientation round trip: (0, 0, 0, 1) packs to 0xF4808080 (`s2/fork_8ec5b0.md` §6.4).
    #[test]
    fn the_identity_packs_to_the_documented_word() {
        assert_eq!(pack_quaternion([0.0, 0.0, 0.0, 1.0]), 0xF480_8080);
    }

    /// Sixteen steps of a body at rest at its references: set 0 samples at counts 4, 8 and 12, set 1 at
    /// 16, when the counter starts again, and each sample of a body that does not move counts up; a
    /// body that moves starts again.
    #[test]
    fn a_still_body_counts_inactive_steps() {
        let mut world = World::default();
        let mut m = Motion::new([0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2);
        m.deactivation_integrate_counter = 0;
        m.deactivation_ref_position = [[0.0, 1.0, 0.0, 0.0]; 2];
        m.deactivation_ref_orientation = [pack_quaternion(m.rot1); 2];
        world.gravity = [0.0; 4];
        for _ in 0..16 {
            let step = world.step_begin(1.0 / 60.0, &mut [&mut m]);
            integrate_single_object(&world.solver_info, &step, &mut [&mut m]);
            world.step_end();
        }
        assert_eq!(m.deactivation_integrate_counter, 0);
        assert_eq!([m.deactivation_num_inactive_frames[0] & 0x7F, m.deactivation_num_inactive_frames[1] & 0x7F], [3, 1]);
        m.linear_velocity = [0.0, 0.0, 10.0, 0.0];
        for _ in 0..4 {
            let step = world.step_begin(1.0 / 60.0, &mut [&mut m]);
            integrate_single_object(&world.solver_info, &step, &mut [&mut m]);
            world.step_end();
        }
        assert_eq!(m.deactivation_num_inactive_frames[0] & 0x7F, 0);
    }

    /// `FUN_008EC5B0` sends the sphere (2) and the box (4) to the one default path `0x8ED138`: the
    /// captured boat's step with the type byte 2 gives the words it gives with 4.
    #[test]
    fn the_single_object_integrator_runs_one_code_for_sphere_and_box() {
        let mut world = World { current_psi_time: f32::from_bits(capture::STEP_INFO[0]), ..World::default() };
        let step = world.step_begin(f32::from_bits(0x3C88_164F), &mut []);
        let mut boxed = before_the_step();
        let mut sphere = Motion { motion_type: MOTION_SPHERE_INERTIA, ..before_the_step() };
        let a = integrate_single_object(&world.solver_info, &step, &mut [&mut boxed]);
        let b = integrate_single_object(&world.solver_info, &step, &mut [&mut sphere]);
        assert_eq!(a, b);
        sphere.motion_type = MOTION_BOX_INERTIA;
        assert_eq!(sphere, boxed);
    }

    /// The message of the panic `f` ends in.
    fn refusal(f: impl FnOnce() + std::panic::UnwindSafe) -> String {
        let payload = std::panic::catch_unwind(f).expect_err("the motion type was not refused");
        payload.downcast_ref::<String>().expect("a formatted panic message").clone()
    }

    /// A body of a motion type other than 2, 4 and 5 is refused by each of the three functions, with the
    /// case its type byte has in that function's jump table (`0x8EDCDC`, `0x8EE2A0`, `0x8EF414`, each
    /// read from the image).
    #[test]
    fn other_motion_types_are_refused_with_their_case() {
        let info = step_info(capture::STEP_INFO);
        // (type, FUN_008EC5B0's case, FUN_008EDCF0's, FUN_008EE2D0's)
        let cases: [(u8, &str, &str, &str); 8] = [
            (0, "default path 0x8ED138", "case 0x8EDD36", "block 0x8EE319"),
            (1, "default path 0x8ED138", "case 0x8EDF63", "block 0x8EEDA3"),
            (3, "default path 0x8ED138", "case 0x8EDF97", "block 0x8EE512"),
            (6, "its own case 0x8ED256", "case 0x8EE1EE", "block 0x8EE55B"),
            (7, "its own case 0x8EDCBB", "case 0x8EE18D", "block 0x8EEDA3"),
            (8, "its own case 0x8EC5FD", "case 0x8EDD36", "block 0x8EE319"),
            (9, "its own case 0x8ED176", "case 0x8EDF92", "block 0x8EE60B"),
            (10, "default path 0x8ED138", "case 0x8EDF63", "block 0x8EEDA3"),
        ];
        for (t, single, build, integrate) in cases {
            let body = move || Motion { motion_type: t, rotation: capture::ROTATION.map(bits4), ..before_the_step() };
            let message = refusal(move || {
                let mut world = World::default();
                let step = world.step_begin(1.0 / 60.0, &mut []);
                integrate_single_object(&world.solver_info, &step, &mut [&mut body()]);
            });
            assert!(message.starts_with(&format!("FUN_008EC5B0: motion type {t} takes ")) && message.contains(single), "{message}");
            let message = refusal(move || {
                build_accumulator(&info, &mut body());
            });
            assert!(message.starts_with(&format!("FUN_008EDCF0: motion type {t} takes the {build} ")), "{message}");
            let message = refusal(move || {
                let acc = build_accumulator(&info, &mut Motion { motion_type: MOTION_BOX_INERTIA, ..body() });
                integrate_from_solver(&World::default().solver_info, &info, &[acc], &mut [&mut body()]);
            });
            assert!(message.starts_with(&format!("FUN_008EE2D0: motion type {t} takes the {integrate} ")), "{message}");
        }
    }
}

/// The exe's own bytes for private items of this file (`tests/fn_vectors/*.vec`, run by `mercs2_probe fn-vectors`).
#[cfg(test)]
mod fn_vectors {
    use super::pack_quaternion;
    use mercs2_formats::fn_vectors::{End, Vectors};

    fn word(b: &[u8]) -> u32 {
        u32::from_le_bytes(b[..4].try_into().expect("a word is four bytes"))
    }

    /// `0xA06EA0` (`FUN_00a06ea0`, cdecl, x87): the packed word of the quaternion at the argument's four floats, against
    /// [`pack_quaternion`]. The exe's edx is its own scratch and is not compared (see the spec).
    #[test]
    fn fn_00a06ea0_pack_quaternion() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/00a06ea0.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x00a06ea0"), "vectors file is for another function");
        assert_eq!(
            v.header("image_sha256"),
            Some("8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba"),
            "vectors file was made on another image"
        );
        assert_eq!(v.cases.len(), 121);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let q: [f32; 4] = std::array::from_fn(|k| f32::from_bits(word(&c.inputs[0][4 * k..])));
            assert_eq!(word(&c.outputs[0]), pack_quaternion(q), "case {} the packed word (eax)", c.index);
        }
    }
}
