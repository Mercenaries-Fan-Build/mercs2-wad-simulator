//! Joints: `hkpConstraintInstance` (vtable `0xB5971C`) over the two data classes a person's ragdoll uses,
//! `hkpLimitedHingeConstraintData` (vtable `0xB59554`, 0xE0 bytes) and `hkpRagdollConstraintData` (vtable
//! `0xB59674`, 0x140 bytes), with their atom streams, their runtime, `hkpPositionConstraintMotor` (vtable
//! `0xB59530`, 0x24 bytes), and the atom walk `FUN_00A1C940` that turns a stream into solver rows.
//!
//! Every function here was read in the asm at the addresses its doc names, with the rounding points (`fstp dword`)
//! and the operand order of the x87 code, and is gated against the exe's own bytes ([`super::joint_gate`]).
//!
//! A data object's stream starts at its `+0x10` with the SET_LOCAL_TRANSFORMS atom (type 2, 0x90 bytes: the two
//! frames at the object's `+0x20` and `+0x60`); getConstraintInfo (`0x8DFB70`, `0x8E1F50`) hands the walk
//! (`+0x10`, 0xC6) for a hinge and (`+0x10`, 0x12A) for a ragdoll. The field docs give the object's offsets.

use super::motion::Motion;
use super::shape::{inverse, rotate as turn, transform_position, Transform};
use super::slab::Slab;
use super::solver::{effective_mass_sum, not_greater, tag, Accumulator, QueryIn, SchemaRecord, EPS};
use super::x87::{fadd, fdiv, fmul, fsqrt, fsub, ld, st};

/// `qword 0xB59660`: f32(π) widened.
const PI: f64 = f64::from_bits(0x4009_21FB_6000_0000);
/// `qword 0xBEAF88`: f32(2π) widened.
const TWO_PI: f64 = f64::from_bits(0x4019_21FB_6000_0000);
/// `qword 0xB6BA78`: f32(π/2) widened.
const HALF_PI: f64 = f64::from_bits(0x3FF9_21FB_6000_0000);
/// `qword 0xB6BA88`, `0xB6BA80`: the arc tangent's two coefficients, f32(0.121079) and f32(0.09352282) widened.
const ATAN_QUADRATIC: f64 = f64::from_bits(0x3FBE_FF08_8000_0000);
const ATAN_CUBIC: f64 = f64::from_bits(0x3FB7_F11C_8000_0000);
/// `qword 0xB6D640`: f32(1e-16) widened, the length a sum of two axes must pass to be normalized.
const MIN_LENGTH: f64 = 1.000_000_016_862_383_5e-16;
/// `dword 0xBEAAC0`: FLT_EPSILON.
const EPS_F32: f32 = f32::EPSILON;
/// `qword 0xBEA940`.
const HALF: f64 = 0.5;
/// `qword 0xB57FB8`: f32(0.05) widened, the share of a cone's angle offset taken back a step.
const CONE_OFFSET_RECOVERY: f64 = 0.050_000_000_745_058_06;
/// `0xB6D648`, `0xB6D650` and `0xB6D654 − 4·mode`: a cone atom's angle is f·angle + g, and its axis the cross
/// product times s, by its measurement mode (0 the angle from the axis, 1 the angle from the plane).
const CONE_ANGLE_OFFSET: [f32; 2] = [0.0, std::f32::consts::FRAC_PI_2];
const CONE_ANGLE_FACTOR: [f32; 2] = [1.0, -1.0];
const CONE_AXIS_SIGN: [f32; 2] = [-1.0, 1.0];

/// A joint's runtime (the internal record's `+0x1C`), as dwords: [`Joint::runtime`]'s size is getRuntimeInfo's.
const RUNTIME_WORDS: usize = 0x20;

type V3 = [f32; 3];
/// A frame's three axes (`hkRotation`'s columns).
pub type Axes = [V3; 3];

/// f32(((x·x') + (y·y')) + (z·z')), the one order every dot product of the walk has.
fn dot(a: V3, b: V3) -> f32 {
    st((ld(a[0]) * ld(b[0]) + ld(a[1]) * ld(b[1])) + ld(a[2]) * ld(b[2]))
}

/// a × b, each lane the stored difference of two unrounded products.
pub(crate) fn cross(a: V3, b: V3) -> V3 {
    let (a, b) = (a.map(ld), b.map(ld));
    let lane = |i: usize, j: usize| st(fsub(fmul(a[i], b[j]), fmul(a[j], b[i])));
    [lane(1, 2), lane(2, 0), lane(0, 1)]
}

fn scale(s: f32, v: V3) -> V3 {
    v.map(|x| st(ld(s) * ld(x)))
}

fn neg(v: V3) -> V3 {
    v.map(|x| -x)
}

fn xyz(v: [f32; 4]) -> V3 {
    [v[0], v[1], v[2]]
}

/// M·v with M's columns `m` (`0xA1CE00`–`0xA1CE63`, `0x894487`–`0x8944D7`, `0x894584`–`0x8945D4`).
pub(crate) fn rotate(m: &Axes, v: V3) -> V3 {
    [0, 1, 2].map(|k| st((ld(v[0]) * ld(m[0][k]) + ld(v[1]) * ld(m[1][k])) + ld(v[2]) * ld(m[2][k])))
}

/// Mᵀ·v on the x87 (`0x8E2589`–`0x8E25E5`, `0x88EAC5`–`0x88EB17`): each lane a column's dot product.
pub(crate) fn rotate_inverse(m: &Axes, v: V3) -> V3 {
    m.map(|c| dot(c, v))
}

/// `0x41BC80(out; m, v)`, Mᵀ·v in SSE scalars: f32(f32(f32(m.z·v.z) + f32(m.y·v.y)) + f32(m.x·v.x)) a column.
fn rotate_inverse_sse(m: &Axes, v: V3) -> V3 {
    m.map(|c| (c[2] * v[2] + c[1] * v[1]) + c[0] * v[0])
}

/// v normalized as the data setters do it (`0x8E239C`–`0x8E2419`): the factor is 0 when the squared length is
/// (an unordered length is not 0).
pub(crate) fn normalize(v: V3) -> V3 {
    let n = dot(v, v);
    let f = if n == 0.0 { 0.0 } else { st(1.0 / ld(st(ld(n).sqrt()))) };
    scale(f, v)
}

/// `FUN_00A07480(y, x)`, the walk's atan2: t = f32(small / f32(large + ε)) of |y| and |x|, r = f32(f32(t −
/// (c1·t)·t) − ((c2·t)·t)·t), π/2 − r when |x| < |y| (or unordered), π − r when x < 0, then −r when y < 0.
pub(crate) fn angle(y: f32, x: f32) -> f32 {
    let (ay, ax) = (y.abs(), x.abs());
    let swapped = !(ax >= ay);
    let (small, large) = if swapped { (ax, ay) } else { (ay, ax) };
    // Every arithmetic step is an x87 one (`FADD` `0xA074B8`, `FDIV` `0xA074C2`, `FMUL`/`FSUBP` `0xA074D2`..`0xA074DA`,
    // `FMUL`/`FMULP`/`FSUBR` `0xA074E2`..`0xA074EC`, `FSUBR` `0xA07534`, `0xA0754F`): the quotient of two infinities is the x87's
    // real indefinite (`0xFFC00000` stored), not the host's NaN, and `FCHS` (`0xA07566`) then flips its sign to `0x7FC00000`.
    let t = ld(st(fdiv(ld(small), ld(st(fadd(ld(large), EPS))))));
    let q = ld(st(fsub(t, fmul(fmul(t, ATAN_QUADRATIC), t))));
    let mut r = st(fsub(q, fmul(fmul(fmul(t, ATAN_CUBIC), t), t)));
    if swapped {
        r = st(fsub(HALF_PI, ld(r)));
    }
    if 0.0 > x {
        r = st(fsub(PI, ld(r)));
    }
    if 0.0 > y {
        r = -r;
    }
    r
}

/// An angle moved by whole turns to within π of the last step's (`0xA1DEC1`–`0xA1DF50`, `0xA1E9C1`–`0xA1EA18`):
/// `memory` is the limit's stored result, whose sign is the angle's negated.
fn unwrap(mut a: f32, memory: f32) -> f32 {
    let last = ld(st(ld(memory) * -1.0));
    while PI < last - ld(a) {
        a = st(ld(a) + TWO_PI);
    }
    while ld(a) - last > PI {
        a = st(ld(a) - TWO_PI);
    }
    a
}

/// `hkpPositionConstraintMotor` (type 1). One object serves as many slots as name it, so it is a store's object
/// ([`super::Entities::motors`]) with the exe's reference count.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PositionMotor {
    /// `+0x0C` minForce. Nothing the solver reads takes it: the lower bound is −maxForce (`0xA244F9`).
    pub min_force: f32,
    /// `+0x10` maxForce.
    pub max_force: f32,
    /// `+0x14` tau, `+0x18` damping.
    pub tau: f32,
    pub damping: f32,
    /// `+0x1C` proportionalRecoveryVelocity, `+0x20` constantRecoveryVelocity.
    pub proportional_recovery_velocity: f32,
    pub constant_recovery_velocity: f32,
    /// `+0x06`.
    pub references: u16,
}

/// What `FUN_00A243E0` answers for a motor.
struct MotorOutput {
    /// out `+0x00`, `+0x04`, `+0x08`, `+0x0C`.
    position_memory: f32,
    target_velocity: f32,
    max_force: f32,
    min_force: f32,
    /// out `+0x10`, `+0x14`.
    tau: f32,
    damping: f32,
}

impl PositionMotor {
    /// A motor with its maker's one reference. The values are the caller's: no default is known (the live ones of
    /// the captures are in `HANDOVER_READS_6R` §1.4).
    pub fn new(min_force: f32, max_force: f32, tau: f32, damping: f32, proportional_recovery_velocity: f32, constant_recovery_velocity: f32) -> PositionMotor {
        PositionMotor { min_force, max_force, tau, damping, proportional_recovery_velocity, constant_recovery_velocity, references: 1 }
    }

    /// `FUN_00A243E0`, case 1 (`0xA243FE`–`0xA2450D`): `delta_target` = target − last target, `error` = last target
    /// − angle, `memory` the row's stored result. The recovery is (prop·error)·dt pushed on by constant·dt, no
    /// further than the error; then the part of the error the last solve left (`memory`) bounds it on both sides;
    /// the target velocity is f32(f32(recovery + delta)·1/dt), dt the frame's.
    fn run(&self, delta_target: f32, error: f32, memory: f32, q: &QueryIn) -> MotorOutput {
        let frame = ld(q.frame_delta_time);
        let mut recovery = st((ld(self.proportional_recovery_velocity) * ld(error)) * frame);
        let rest = st(ld(error) - ld(recovery));
        let constant = st(ld(self.constant_recovery_velocity) * frame);
        if constant < rest.abs() {
            let push = if 0.0 < rest { constant } else { -constant };
            recovery = st(ld(recovery) + ld(push));
        } else {
            recovery = error;
        }
        let size = ld(error.abs());
        let low = st(-size - ld(memory));
        let high = st(size - ld(memory));
        if low > recovery {
            recovery = low;
        } else if high < recovery {
            recovery = high;
        }
        MotorOutput {
            position_memory: memory,
            target_velocity: st((ld(recovery) + ld(delta_target)) * ld(q.frame_inv_delta_time)),
            max_force: self.max_force,
            min_force: -self.max_force,
            tau: self.tau,
            damping: self.damping,
        }
    }
}

/// The SET_LOCAL_TRANSFORMS atom (type 2): a joint's frame in each body.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LocalFrames {
    /// `+0x20`, `+0x30`, `+0x40`: the frame's axes in body A; `+0x50` its pivot.
    pub axes_a: Axes,
    pub pivot_a: V3,
    /// `+0x60`, `+0x70`, `+0x80`; `+0x90`.
    pub axes_b: Axes,
    pub pivot_b: V3,
}

pub(crate) const IDENTITY: Axes = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

impl LocalFrames {
    /// The constructors' frames: the identity at each body's origin.
    const ORIGIN: LocalFrames = LocalFrames { axes_a: IDENTITY, pivot_a: [0.0; 3], axes_b: IDENTITY, pivot_b: [0.0; 3] };
}

/// An ANG_FRICTION atom (type 0x11).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AngularFriction {
    /// `+2` isEnabled.
    pub enabled: bool,
    /// `+3` the first axis of frame A the friction is about, `+4` how many from there.
    pub first_axis: u8,
    pub num_axes: u8,
    /// `+8` maxFrictionTorque.
    pub max_torque: f32,
}

/// A TWIST_LIMIT atom (type 0xF).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TwistLimit {
    /// `+2` isEnabled; the walk's case does not read it (`0xA1E292`).
    pub enabled: bool,
    /// `+3` the twist axis, `+4` the reference axis (the same of both frames).
    pub twist_axis: u8,
    pub reference_axis: u8,
    /// `+8`, `+0xC`, `+0x10`.
    pub min_angle: f32,
    pub max_angle: f32,
    pub tau: f32,
}

/// A CONE_LIMIT atom (type 0x10): the angle between an axis of frame A and one of frame B.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ConeLimit {
    /// `+2` isEnabled; the walk's case does not read it (`0xA1DF9C`).
    pub enabled: bool,
    /// `+3` the axis of A, `+4` the axis of B, `+5` the measurement mode.
    pub axis_a: u8,
    pub axis_b: u8,
    pub mode: u8,
    /// `+6`: the runtime's angle-offset float, from the atom's own result; 0 or 1 for none (`0xA1E178`).
    pub offset_memory: u8,
    /// `+8`, `+0xC`, `+0x10`.
    pub min_angle: f32,
    pub max_angle: f32,
    pub tau: f32,
}

/// An ANG_LIMIT atom (type 0xE).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AngularLimit {
    /// `+2` isEnabled, `+3` the axis.
    pub enabled: bool,
    pub axis: u8,
    /// `+4`, `+8`, `+0xC`.
    pub min_angle: f32,
    pub max_angle: f32,
    pub tau: f32,
}

/// The limited hinge's data: turns about one axis between two angles.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LimitedHinge {
    pub frames: LocalFrames,
    /// `+0xA0` ANG_MOTOR (type 0x12): `+0xA2` isEnabled, `+0xA3` the axis, `+0xAC` the target angle, `+0xB0` the
    /// motor (a handle of [`super::Entities::motors`]). Its runtime offsets are the constructor's
    /// (`0x8E003F`–`0x8E0051`): [`HINGE_INITIALIZED`], [`HINGE_LAST_TARGET`], [`HINGE_LIMIT_RESULT`].
    pub motor_enabled: bool,
    pub motor_axis: u8,
    pub target_angle: f32,
    pub motor: Option<usize>,
    /// `+0xB4`.
    pub friction: AngularFriction,
    /// `+0xC0`.
    pub limit: AngularLimit,
    /// `+0xD0` 2D_ANG (type 0xC): `+0xD2` the free axis. `+0xD4` BALL_SOCKET (type 5) follows.
    pub free_axis: u8,
}

/// The ragdoll's data: a twist limit, a cone and a plane limit on one pivot.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ragdoll {
    pub frames: LocalFrames,
    /// `+0xA0` RAGDOLL_MOTOR (type 0x13): `+0xA2` isEnabled, `+0xB0` the target frame in body B (its axes), `+0xE0`,
    /// `+0xE4`, `+0xE8` the motors of the three axes. Its runtime offsets are the constructor's
    /// (`0x8E2ACD`, `0x8E2AD6`): [`RAGDOLL_INITIALIZED`], [`RAGDOLL_LAST_TARGETS`].
    pub motors_enabled: bool,
    pub target_axes: Axes,
    pub motors: [Option<usize>; 3],
    /// `+0xF0`.
    pub friction: AngularFriction,
    /// `+0xFC`.
    pub twist: TwistLimit,
    /// `+0x110` the cone, `+0x124` the plane. `+0x138` BALL_SOCKET follows.
    pub cone: ConeLimit,
    pub plane: ConeLimit,
}

/// `hkpHingeConstraintData` (vtable `0xB59764`, 0xB0 bytes): a hinge without limits, motor or friction. Its stream
/// (`+0x10`) is SET_LOCAL_TRANSFORMS (frames at `+0x20`..`+0x9F`), 2D_ANG (`+0xA0`, `+0xA2` the free axis) and
/// BALL_SOCKET (`+0xA4`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hinge {
    pub frames: LocalFrames,
    pub free_axis: u8,
}

impl Hinge {
    /// The constructor `0x8E5D80`: identity frames at each body's origin, the free axis 0.
    pub fn new() -> Hinge {
        Hinge { frames: LocalFrames::ORIGIN, free_axis: 0 }
    }

    /// setInBodySpace `0x8E5960(pivotA, pivotB, axisA, axisB)` (`ret 0x10`): the pivots as given, and in each body the
    /// frame [axis normalized, a perpendicular of it normalized, their cross product] ([`axis_frame`]).
    pub fn set_in_body_space(&mut self, pivot_a: V3, pivot_b: V3, axis_a: V3, axis_b: V3) {
        self.frames = LocalFrames { pivot_a, pivot_b, axes_a: axis_frame(axis_a), axes_b: axis_frame(axis_b) };
    }
}

impl Default for Hinge {
    fn default() -> Hinge {
        Hinge::new()
    }
}

/// One body's frame of `0x8E5960` (A `0x8E59C0`–`0x8E5B89`, B `0x8E5BA3`–`0x8E5D6F`): the axis normalized
/// ([`normalize_body_axis`]: the same operations in the same order); the perpendicular takes i, the larger of |x| and
/// |y| (y on a tie or unordered), and j, z unless |z| is under both, then the other of x and y: p[i] = a[j],
/// p[j] = −a[i], normalized; the third is a × p.
fn axis_frame(axis: V3) -> Axes {
    let a = normalize_body_axis(axis);
    let abs = a.map(f32::abs);
    // `fcomp; test ah, 0x41; jnz` (`0x8E5A7B`): |x| is the larger only when ordered and greater.
    let (i, other) = if abs[0] > abs[1] { (0, 1) } else { (1, 0) };
    // `fcompp; test ah, 0x41; jnz` (`0x8E5A99`): z stays unless the smaller of x and y is above it, ordered.
    let j = if abs[other] > abs[2] { other } else { 2 };
    let mut p = [0.0f32; 3];
    p[i] = a[j];
    p[j] = -a[i];
    let p = normalize_body_axis(p);
    [a, p, cross(a, p)]
}

/// `hkpRagdollLimitsData` (vtable `0xB599F4`, getType 0x13 `0x8E9930`): the ragdoll's three limits with no pivot, the
/// one that keeps the winch's cargo turned with its hook (`0x444AC0`; the copter capture's `0x1EE045C0` between the
/// cargo and the hook). Its stream (`+0x10`, 0xAC bytes, getConstraintInfo `0x8E9730`) is SET_LOCAL_ROTATIONS (type 4:
/// `+0x20` the frame's axes in A, `+0x50` in B), the twist `+0x80`, the cone `+0x94` and the plane `+0xA8`; its
/// buildJacobian slot (`0x9AB820`) is empty, so the walk builds it. getRuntimeInfo `0x8E9750`: 3 results, 0x1C bytes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RagdollLimits {
    /// The frames' axes; the pivots stay 0 (the atom has none, and no row of the stream reads them).
    pub frames: LocalFrames,
    pub twist: TwistLimit,
    pub cone: ConeLimit,
    pub plane: ConeLimit,
}

impl RagdollLimits {
    /// The constructor `0x8E9940`: identity frames; twist axes 0 / 1, ±`[0xB596A8]`, tau `[0xB57FD8]`; the cone of axes
    /// 0 / 0 from `[0xBEAAE8]` to 1, its offset memory 0x10 (`0x8E9870(1)`); the plane of axes 0 / 1, mode 1,
    /// ±`[0xB58FCC]`; their taus that of the twist.
    pub fn new() -> RagdollLimits {
        let tau = f32::from_bits(0x3F4C_CCCD);
        let twist_max = f32::from_bits(0x3F06_0AA6);
        let mut limits = RagdollLimits {
            frames: LocalFrames::ORIGIN,
            twist: TwistLimit { enabled: true, twist_axis: 0, reference_axis: 1, min_angle: -twist_max, max_angle: twist_max, tau },
            cone: ConeLimit { enabled: true, axis_a: 0, axis_b: 0, mode: 0, offset_memory: 0, min_angle: -100.0, max_angle: 1.0, tau },
            plane: ConeLimit { enabled: true, axis_a: 0, axis_b: 1, mode: 1, offset_memory: 0, min_angle: f32::from_bits(0xBCCC_CCCD), max_angle: f32::from_bits(0x3CCC_CCCD), tau },
        };
        limits.set_cone_offset_memory(true);
        limits
    }

    /// `0x8E9870(flag)` (`ret 4`, called with 1 by the constructor `0x8E9940`): the cone atom's runtime offset byte
    /// (`this + 0x9A`) := 0x10 for a nonzero flag (`cmp byte [esp+4], 0; setnz al; shl al, 4`), else 0.
    pub fn set_cone_offset_memory(&mut self, flag: bool) {
        self.cone.offset_memory = if flag { 0x10 } else { 0 };
    }

    /// isValid (data vtable `+0xC`, `0x8E9770(out)`, `ret 4`, writes the result byte at `out`): both frames' axes
    /// (`+0x20`, `+0x50`) orthonormal to the tolerance `[0xB126E0]` ([`is_orthonormal`]); the cone's min angle
    /// (`+0x9C`) equal to the double `[0xB59668]` (-100; `fcomp; test ah, 0x44; jp`, so unordered and unequal fail);
    /// its max angle (`+0xA0`) at or above 0 (`fldz; fcomp; test ah, 0x41; jp`) and strictly under the double
    /// `[0xB59660]` (`test ah, 5; jp`); the plane's max (`+0xB4`) not under its min (`+0xB0`) and the twist's max
    /// (`+0x8C`) not under its min (`+0x88`) (`fcompp; test ah, 1; jnz`, so unordered fails).
    pub fn is_valid(&self) -> bool {
        let cone_max = ld(self.cone.max_angle);
        is_orthonormal(&self.frames.axes_a, ORTHONORMAL_TOLERANCE)
            && is_orthonormal(&self.frames.axes_b, ORTHONORMAL_TOLERANCE)
            && ld(self.cone.min_angle) == f64::from_bits(0xC059_0000_0000_0000)
            && 0.0 <= cone_max
            && cone_max < f64::from_bits(0x4009_21FB_6000_0000)
            && self.plane.max_angle >= self.plane.min_angle
            && self.twist.max_angle >= self.twist.min_angle
    }

    /// setInBodySpace `0x8E9450(planeA, planeB, twistA, twistB)`: each frame is the twist axis, the plane axis (both
    /// normalized as [`normalize`] does, `0x8E946E`–`0x8E94E6`) and their cross product.
    pub fn set_in_body_space(&mut self, plane_a: V3, plane_b: V3, twist_a: V3, twist_b: V3) {
        let frame = |twist: V3, plane: V3| {
            let (t, p) = (normalize(twist), normalize(plane));
            [t, p, cross(t, p)]
        };
        self.frames.axes_a = frame(twist_a, plane_a);
        self.frames.axes_b = frame(twist_b, plane_b);
    }
}

impl Default for RagdollLimits {
    fn default() -> RagdollLimits {
        RagdollLimits::new()
    }
}

/// A limited hinge's runtime: the byte set once the motor has run, the target it last ran for, and the limit's
/// result (motor `+4`, `+6`, `+8` = 0x40, 0x44, 0x10).
const HINGE_INITIALIZED: usize = 0x40;
const HINGE_LAST_TARGET: usize = 0x44;
const HINGE_LIMIT_RESULT: usize = 0x10;
/// A ragdoll's runtime: a byte an axis, and a target an axis (motor `+4`, `+6` = 0x60, 0x64).
const RAGDOLL_INITIALIZED: usize = 0x60;
const RAGDOLL_LAST_TARGETS: usize = 0x64;
/// The cone's offset memory as the constructor sets it (`0x8E1FA0` with 1).
const CONE_OFFSET_MEMORY: u8 = 0x38;
/// A slider's runtime: the byte set once the motor has run, and the target it last ran for (`0x8E06BC`, `0x8E06C5`).
const PRISMATIC_INITIALIZED: usize = 0x40;
const PRISMATIC_LAST_TARGET: usize = 0x44;

impl LimitedHinge {
    /// The constructor `0x8DFF50`: identity frames, no motor, the motor off and the friction on (no torque),
    /// limits ±π with tau 1.
    pub fn new() -> LimitedHinge {
        LimitedHinge {
            frames: LocalFrames::ORIGIN,
            motor_enabled: false,
            motor_axis: 0,
            target_angle: 0.0,
            motor: None,
            friction: AngularFriction { enabled: true, first_axis: 0, num_axes: 1, max_torque: 0.0 },
            limit: AngularLimit { enabled: true, axis: 0, min_angle: -std::f32::consts::PI, max_angle: std::f32::consts::PI, tau: 1.0 },
            free_axis: 0,
        }
    }

    /// setInWorldSpace `0x8DFC70(TA, TB, pivot, axis)`: the frame's first axis is `axis` normalized, the second the
    /// perpendicular made of its two larger components (the smaller of |x|, |y| against |z|, `0x8DFD5E`–
    /// `0x8DFDAF`), the third their cross product; each taken into both bodies by `0x41BC80`, the pivot by
    /// `0x88EAA0`. A body's transform is its rotation's columns and its translation.
    pub fn set_in_world_space(&mut self, a: (&Axes, V3), b: (&Axes, V3), pivot: V3, axis: V3) {
        let x = normalize(axis);
        let size = x.map(f32::abs);
        let (smaller, other) = if size[0] > size[1] { (1, 0) } else { (0, 1) };
        let last = if size[smaller] > size[2] { smaller } else { 2 };
        let mut y = [0.0; 3];
        y[other] = x[last];
        y[last] = -x[other];
        let y = normalize(y);
        let axes = [x, y, cross(x, y)];
        self.frames = LocalFrames {
            axes_a: axes.map(|v| rotate_inverse_sse(a.0, v)),
            pivot_a: to_local(a, pivot),
            axes_b: axes.map(|v| rotate_inverse_sse(b.0, v)),
            pivot_b: to_local(b, pivot),
        };
    }

    /// isValid (data vtable `+0xC`, `0x8DFBB0(out)`, `ret 4`, writes the result byte at `out`): both frames' axes
    /// (`+0x20`, `+0x60`) orthonormal to the tolerance `[0xB126E0]` ([`is_orthonormal`]), and the motor (`+0xA2`
    /// isEnabled) off or the limit (`+0xC2` isEnabled) on.
    pub fn is_valid(&self) -> bool {
        is_orthonormal(&self.frames.axes_a, ORTHONORMAL_TOLERANCE)
            && is_orthonormal(&self.frames.axes_b, ORTHONORMAL_TOLERANCE)
            && (!self.motor_enabled || self.limit.enabled)
    }
}

/// `dword 0xB126E0`: 0.001, the tolerance the data's isValid hands [`is_orthonormal`].
const ORTHONORMAL_TOLERANCE: f32 = f32::from_bits(0x3A83_126F);

/// `0x88D1D0(axes, out, eps)` (`ret 8`; ECX the three rows, 16 bytes each, the fourth word of the last row not part of
/// the answer: `and eax, 0xE`): each row's squared length f32(((y·y + x·x) + z·z)) has |f32(len² − 1)| not above `eps`
/// (a NaN passes: `fcom`/`fcomp` then `test ah, 5` / `test ah, 0x41`), and each lane of f32(row0 × row1) minus row 2
/// (the products unrounded, the first row's `z·y` and `y·z` ordered as the exe does) is at most `eps` in absolute value
/// (a NaN fails).
fn is_orthonormal(axes: &Axes, eps: f32) -> bool {
    let [r0, r1, r2] = *axes;
    let deviation = |r: V3| st(fsub(ld(st(fadd(fadd(fmul(ld(r[1]), ld(r[1])), fmul(ld(r[0]), ld(r[0]))), fmul(ld(r[2]), ld(r[2]))))), 1.0)).abs();
    if deviation(r0) > eps || deviation(r1) > eps || deviation(r2) > eps {
        return false;
    }
    let product = [
        st(fsub(fmul(ld(r1[2]), ld(r0[1])), fmul(ld(r1[1]), ld(r0[2])))),
        st(fsub(fmul(ld(r1[0]), ld(r0[2])), fmul(ld(r0[0]), ld(r1[2])))),
        st(fsub(fmul(ld(r0[0]), ld(r1[1])), fmul(ld(r1[0]), ld(r0[1])))),
    ];
    (0..3).all(|k| st(fsub(ld(product[k]), ld(r2[k]))).abs() <= eps)
}

impl Default for LimitedHinge {
    fn default() -> LimitedHinge {
        LimitedHinge::new()
    }
}

impl Ragdoll {
    /// The constructor `0x8E2A00`: identity frames and target, no motors, the motors off and the friction on (no
    /// torque), twist ±0.5236, cone 1.0 from the axis (−100 for no lower bound), plane ±0.025, tau 0.8.
    pub fn new() -> Ragdoll {
        let tau = f32::from_bits(0x3F4C_CCCD);
        Ragdoll {
            frames: LocalFrames::ORIGIN,
            motors_enabled: false,
            target_axes: IDENTITY,
            motors: [None; 3],
            friction: AngularFriction { enabled: true, first_axis: 0, num_axes: 3, max_torque: 0.0 },
            twist: TwistLimit { enabled: true, twist_axis: 0, reference_axis: 1, min_angle: f32::from_bits(0xBF06_0AA6), max_angle: f32::from_bits(0x3F06_0AA6), tau },
            cone: ConeLimit { enabled: true, axis_a: 0, axis_b: 0, mode: 0, offset_memory: CONE_OFFSET_MEMORY, min_angle: -100.0, max_angle: 1.0, tau },
            plane: ConeLimit { enabled: true, axis_a: 0, axis_b: 1, mode: 1, offset_memory: 0, min_angle: f32::from_bits(0xBCCC_CCCD), max_angle: f32::from_bits(0x3CCC_CCCD), tau },
        }
    }

    /// setInWorldSpace `0x8E2370(TA, TB, pivot, twistAxis, planeAxis)`: the frame is the two axes normalized and
    /// their cross product, taken into both bodies; the motors' target becomes the frame of B (`0x8E26F5`–
    /// `0x8E2768`).
    pub fn set_in_world_space(&mut self, a: (&Axes, V3), b: (&Axes, V3), pivot: V3, twist_axis: V3, plane_axis: V3) {
        let (x, y) = (normalize(twist_axis), normalize(plane_axis));
        let axes = [x, y, cross(x, y)];
        self.frames = LocalFrames {
            axes_a: axes.map(|v| rotate_inverse(a.0, v)),
            pivot_a: to_local(a, pivot),
            axes_b: axes.map(|v| rotate_inverse(b.0, v)),
            pivot_b: to_local(b, pivot),
        };
        self.target_axes = self.frames.axes_b;
    }

    /// setTargetRelativeOrientationOfBodies `0x8E21F0(R)` → `0x894500`: the target frame in B is R (its columns)
    /// times the frame of A.
    pub fn set_target_orientation(&mut self, r: &Axes) {
        self.target_axes = self.frames.axes_a.map(|v| rotate(r, v));
    }
}

impl Default for Ragdoll {
    fn default() -> Ragdoll {
        Ragdoll::new()
    }
}

/// `0x88EAA0(out; T, p)`: p in T's space.
///
/// All x87 (`0x88EAA9`..`0x88EB17`): the differences `FSUB [EAX+0x30..0x38]` stored as floats (`0x88EAAB`, `0x88EAB5`,
/// `0x88EABF`), then each lane a column's dot product with `FMULP`/`FADDP`/`FMUL`: lane k = ((a0·x + a1·y) + a2·z) over
/// the axis k's three floats (`0x88EAC5`..`0x88EAEC`, `0x88EAEE`..`0x88EB01`, `0x88EB04`..`0x88EB17`), so two NaNs
/// meeting keep the larger significand ([`fsub`], [`fmul`], [`fadd`]), as the exe does. The w lane `FLDZ` (`0x88EB1A`) is 0.
fn to_local((axes, translation): (&Axes, V3), p: V3) -> V3 {
    let d = [0, 1, 2].map(|k| ld(st(fsub(ld(p[k]), ld(translation[k])))));
    axes.map(|a| st(fadd(fadd(fmul(ld(a[0]), d[0]), fmul(ld(a[1]), d[1])), fmul(ld(a[2]), d[2]))))
}

/// A LIN_FRICTION atom (type 0xA).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LinearFriction {
    /// `+2` isEnabled, `+3` the axis of frame B.
    pub enabled: bool,
    pub axis: u8,
    /// `+4` maxFrictionForce.
    pub max_force: f32,
}

/// A LIN_LIMIT atom (type 9): the gap along an axis of frame B held between two distances. It has no enable byte.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LinearLimit {
    /// `+2` the axis of frame B.
    pub axis: u8,
    /// `+4`, `+8`.
    pub min: f32,
    pub max: f32,
}

/// `hkpPrismaticConstraintData` (vtable `0xB595A4`, 0xD0 bytes): body B slides along one axis of its frame. Its stream
/// (`+0x10`, 0xC0 bytes, getConstraintInfo `0x8E0480`; getRuntimeInfo `0x8E04A0`: 8 results, 0x48 bytes) is
/// SET_LOCAL_TRANSFORMS, LIN_MOTOR, LIN_FRICTION, ANG (the three angular axes locked), two LIN (the other two linear
/// axes locked) and LIN_LIMIT.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Prismatic {
    pub frames: LocalFrames,
    /// `+0xA0` LIN_MOTOR: `+0xA2` isEnabled, `+0xA3` the axis, `+0xA8` the target position. Its runtime offsets
    /// (`+0xA4`, `+0xA6`) are the constructor's: [`PRISMATIC_INITIALIZED`], [`PRISMATIC_LAST_TARGET`].
    pub motor_atom: LinearMotorAtom,
    /// `+0xAC`, a handle of [`super::Entities::motors`].
    pub motor: Option<usize>,
    /// `+0xB0`.
    pub friction: LinearFriction,
    /// `+0xBA`, `+0xBB`: the ANG atom's first locked axis of frame A and how many from there.
    pub first_angular_axis: u8,
    pub num_angular_axes: u8,
    /// `+0xBE`, `+0xC2`: the axis of frame B each LIN atom locks.
    pub locked_axes: [u8; 2],
    /// `+0xC4`.
    pub limit: LinearLimit,
}

/// The words of a `PHY2` joint record (kind 7) that `0x419DA0` reads.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PrismaticRecord {
    /// `+0x0C` the pivot, in body A.
    pub pivot: V3,
    /// `+0x98`, `+0x9C`: the travel, negated into the limit's max and min.
    pub travel: [f32; 2],
    /// `+0xA0` the slide axis, in body A.
    pub axis: V3,
    /// `+0xB8` the perpendicular axis in body A, `+0xC4` the one in body B, each in its own body.
    pub perpendicular_a: V3,
    pub perpendicular_b: V3,
}

/// `dword 0xB11AD8`, `0xBEAB40`: the constructor's limits.
const PRISMATIC_MIN: f32 = f32::from_bits(0xFF7F_FFEE);
const PRISMATIC_MAX: f32 = f32::from_bits(0x7F7F_FFEE);

/// `-0.0 - x` as `SUBSS` does it (`0x41A19D`, `0x41A1AD`): a NaN `x` comes back quietened, its sign kept, where the
/// host may compile the subtraction into a negation.
fn neg_zero_minus(x: f32) -> f32 {
    if x.is_nan() {
        f32::from_bits(x.to_bits() | 0x0040_0000)
    } else {
        -0.0 - x
    }
}

/// An axis normalized as `0x8E0110` does each of its four (`0x8E0170`–`0x8E01E4`): the squared length
/// f32((y² + x²) + z²), the factor 0 when that is 0 (an unordered one is not), else f32(1 / f32(√)).
fn normalize_body_axis([x, y, z]: V3) -> V3 {
    let squared = st(fadd(fadd(fmul(ld(y), ld(y)), fmul(ld(x), ld(x))), fmul(ld(z), ld(z))));
    let factor = if squared == 0.0 { 0.0 } else { st(fdiv(1.0, ld(st(fsqrt(squared))))) };
    [x, y, z].map(|c| st(fmul(ld(factor), ld(c))))
}

impl Prismatic {
    /// The constructor `0x8E05C0` with the atoms' `0x8E0AF0`: identity frames at the bodies' origins, the motor off and
    /// empty, the friction on with no force, the three angular axes and the linear axes 1 and 2 locked, and axis 0 free
    /// between -FLT_MAX-like bounds.
    pub fn new() -> Prismatic {
        Prismatic {
            frames: LocalFrames::ORIGIN,
            motor_atom: LinearMotorAtom { enabled: false, axis: 0, target: 0.0 },
            motor: None,
            friction: LinearFriction { enabled: true, axis: 0, max_force: 0.0 },
            first_angular_axis: 0,
            num_angular_axes: 3,
            locked_axes: [1, 2],
            limit: LinearLimit { axis: 0, min: PRISMATIC_MIN, max: PRISMATIC_MAX },
        }
    }

    /// setInBodySpace `0x8E0110(pivotA, pivotB, axisA, axisB, perpA, perpB)` (`ret 0x18`): each body's frame is its
    /// slide axis, its perpendicular (both normalized, the second not squared to the first) and their cross product.
    /// Each vector is loaded and stored as a float on the x87.
    pub fn set_in_body_space(&mut self, pivot_a: V3, pivot_b: V3, axis_a: V3, axis_b: V3, perp_a: V3, perp_b: V3) {
        let frame = |axis: V3, perp: V3| {
            let (t, p) = (normalize_body_axis(axis.map(|c| st(ld(c)))), normalize_body_axis(perp.map(|c| st(ld(c)))));
            [t, p, cross(t, p)]
        };
        self.frames = LocalFrames {
            axes_a: frame(axis_a, perp_a),
            pivot_a: pivot_a.map(|c| st(ld(c))),
            axes_b: frame(axis_b, perp_b),
            pivot_b: pivot_b.map(|c| st(ld(c))),
        };
    }

    /// `0x419DA0` (the record in `esi`, body A in `ecx`, body B in `eax`; called by `0x41A1D0` for kind 7): the data of
    /// `record` between two bodies at their transforms. The record's pivot and axis are taken through A into the world
    /// (`0x88EA10`, `0x88EB30`) and through B's inverse (`0x8931E0`) into B; the two perpendiculars go in as they are.
    /// The limit is [-0.0 - travel[1], -0.0 - travel[0]].
    pub fn from_record(record: &PrismaticRecord, a: &Transform, b: &Transform) -> Prismatic {
        let inverse_b = inverse(b);
        let widen = |[x, y, z]: V3| [x, y, z, 0.0];
        let world_pivot = transform_position(a, &widen(record.pivot));
        let world_axis = turn(a, &record.axis);
        let pivot_b = transform_position(&inverse_b, &world_pivot);
        let axis_b = turn(&inverse_b, &world_axis);
        let mut data = Prismatic::new();
        data.set_in_body_space(record.pivot, xyz(pivot_b), record.axis, axis_b, record.perpendicular_a, record.perpendicular_b);
        data.limit.max = neg_zero_minus(record.travel[0]);
        data.limit.min = neg_zero_minus(record.travel[1]);
        data
    }
}

impl Default for Prismatic {
    fn default() -> Prismatic {
        Prismatic::new()
    }
}

/// A joint's data object, by its class (getType, data vtable `+0x10`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum JointData {
    /// 6 (`0x8E0530`).
    Prismatic(Prismatic),
    /// 2 (`0x8DFC20`).
    LimitedHinge(LimitedHinge),
    /// 7 (`0x8E2360`).
    Ragdoll(Ragdoll),
    /// 0x13 (`0x8E9930`).
    RagdollLimits(RagdollLimits),
}

/// getConstraintInfo's counts (`FUN_008F5310` over the stream), which size the exe's solver buffers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ConstraintInfo {
    /// `+4` sizeOfSchemas in bytes, the 16-byte header included.
    pub schema_bytes: usize,
    /// `+8` numSolverResults, `+0xC` numSolverElemTemps.
    pub solver_results: usize,
    pub elem_temps: usize,
}

impl JointData {
    /// getConstraintInfo (`0x8E9730` for the ragdoll limits: `0x8F5310` over the stream at `+0x10`, 0xAC bytes) is
    /// `FUN_008F5310(atoms, size, info)` (`0x8F5310`–`0x8F54F7`, table `0x8F54F8`): 0x10 bytes for the header
    /// (a store SecuROM moved to `0x41D461`), then by atom (bytes, results, temps): ANG_MOTOR (0x40, 1, 3), RAGDOLL_MOTOR (0xC0, 3, 9), ANG_FRICTION
    /// (0x30·n, n, 2·n), ANG_LIMIT / TWIST_LIMIT / CONE_LIMIT (0x30, 1, 1), 2D_ANG (0x60, 2, 2), BALL_SOCKET
    /// (0x90, 3, 3), LIN (0x30, 1, 1), LIN_LIMIT (0x40, 1, 1), LIN_FRICTION (0x40, 1, 2), LIN_MOTOR (0x50, 1, 3), ANG
    /// (0x30·n, n, n). It counts an atom whether or not it is enabled.
    pub fn info(&self) -> ConstraintInfo {
        let friction = |f: &AngularFriction| {
            let n = usize::from(f.num_axes);
            (0x30 * n, n, 2 * n)
        };
        let limit = (0x30, 1, 1);
        let ball = (0x90, 3, 3);
        let atoms: &[(usize, usize, usize)] = match self {
            JointData::Prismatic(p) => {
                let n = usize::from(p.num_angular_axes);
                &[(0x50, 1, 3), (0x40, 1, 2), (0x30 * n, n, n), (0x30, 1, 1), (0x30, 1, 1), (0x40, 1, 1)]
            }
            JointData::LimitedHinge(h) =>&[(0x40, 1, 3), friction(&h.friction), limit, (0x60, 2, 2), ball],
            JointData::Ragdoll(r) => &[(0xC0, 3, 9), friction(&r.friction), limit, limit, limit, ball],
            // SET_LOCAL_ROTATIONS takes nothing.
            JointData::RagdollLimits(_) => &[limit, limit, limit],
        };
        atoms.iter().fold(ConstraintInfo { schema_bytes: 0x10, ..ConstraintInfo::default() }, |i, &(b, r, t)| ConstraintInfo { schema_bytes: i.schema_bytes + b, solver_results: i.solver_results + r, elem_temps: i.elem_temps + t })
    }

    /// getRuntimeInfo (`0x8DFB90`, `0x8E1F70`, `0x8E9750`, `0x8E04A0`): the runtime's size in bytes.
    pub fn runtime_bytes(&self) -> usize {
        match self {
            JointData::Prismatic(_) => 0x48,
            JointData::LimitedHinge(_) => 0x50,
            JointData::Ragdoll(_) => 0x80,
            JointData::RagdollLimits(_) => 0x1C,
        }
    }

    pub fn frames(&self) -> &LocalFrames {
        match self {
            JointData::Prismatic(p) => &p.frames,
            JointData::LimitedHinge(h) => &h.frames,
            JointData::Ragdoll(r) => &r.frames,
            JointData::RagdollLimits(r) => &r.frames,
        }
    }

    pub(crate) fn frames_mut(&mut self) -> &mut LocalFrames {
        match self {
            JointData::Prismatic(p) => &mut p.frames,
            JointData::LimitedHinge(h) => &mut h.frames,
            JointData::Ragdoll(r) => &mut r.frames,
            JointData::RagdollLimits(r) => &mut r.frames,
        }
    }

    /// The motors the data names, a handle for every slot that holds one.
    pub(crate) fn motors(&self) -> impl Iterator<Item = usize> {
        let slots = match self {
            JointData::Prismatic(p) => [p.motor, None, None],
            JointData::LimitedHinge(h) => [h.motor, None, None],
            JointData::Ragdoll(r) => r.motors,
            JointData::RagdollLimits(_) => [None; 3],
        };
        slots.into_iter().flatten()
    }
}

/// A joint's runtime memory: a (impulse, position memory) pair a solver result, then the motors' and the cone's
/// own floats, at the byte offsets the atoms name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Runtime(pub [u32; RUNTIME_WORDS]);

impl Runtime {
    /// What the data's initRuntime (vtable `+0x1C`, `0x8F52E0`) leaves: zeros.
    pub const ZERO: Runtime = Runtime([0; RUNTIME_WORDS]);

    pub fn float(&self, offset: usize) -> f32 {
        f32::from_bits(self.0[offset / 4])
    }

    pub(crate) fn set_float(&mut self, offset: usize, x: f32) {
        self.0[offset / 4] = x.to_bits();
    }

    /// A row's result at `at`, which moves on to the next.
    pub(crate) fn set_result(&mut self, at: &mut usize, impulse: f32, memory: f32) {
        self.set_float(*at, impulse);
        self.set_float(*at + 4, memory);
        *at += 8;
    }

    fn byte(&self, offset: usize) -> u8 {
        self.0[offset / 4].to_le_bytes()[offset % 4]
    }

    fn set_byte(&mut self, offset: usize, b: u8) {
        let mut w = self.0[offset / 4].to_le_bytes();
        w[offset % 4] = b;
        self.0[offset / 4] = u32::from_le_bytes(w);
    }
}

/// A constraint instance (0x2C bytes, constructor `0x8E4910`) with its data and, while it is in a world, its
/// internal record. In the exe instances may share a data object; here each holds its own.
#[derive(Clone, Debug, PartialEq)]
pub struct Joint {
    /// `+0x14`, `+0x18` the bodies A and B (handles of [`super::Entities::bodies`]).
    pub body_a: usize,
    pub body_b: usize,
    /// `+0x0C`.
    pub data: JointData,
    /// `+0x1C` the priority: 1 in every ragdoll of the captures. Below 3 the island step builds the joint in its
    /// walk, otherwise after it.
    pub priority: u8,
    /// `+0x08` the owner: the island of its master.
    pub(crate) island: Option<usize>,
    /// The record's `+0x1A` and `+0x22` (as [`super::ContactManager`]'s).
    pub(crate) master_is_b: bool,
    pub(crate) slave_index: u16,
    /// The record's `+0x1C`, zeroed by every add to the world (`0x8E1381`).
    pub runtime: Runtime,
    /// `+0x06` the reference count: the maker's, the world's while the joint is in it (`0x8E1047`, `0x8E0D22`) and
    /// one per queued operation that names it.
    pub(crate) references: u16,
}

impl Joint {
    pub(crate) fn new(body_a: usize, body_b: usize, data: JointData, priority: u8) -> Joint {
        Joint { body_a, body_b, data, priority, island: None, master_is_b: false, slave_index: 0, runtime: Runtime::ZERO, references: 1 }
    }

    /// The handle of the island the joint is in: its master body's.
    pub fn island(&self) -> Option<usize> {
        self.island
    }

    /// setMotorsActive `0x8DFF10(instance, on)` (hinge) / `0x8E29A0` (ragdoll): the motors on and the friction off,
    /// or the motors off and the friction on; an instance in a world loses the results of its motor and friction
    /// rows (`0x8DFF3B`–`0x8DFF45`: 0x10 bytes; `0x8E29CB`–`0x8E29ED`: 0x30).
    /// The motor byte's store, which SecuROM moved off `0x8DFF16` / `0x8E29A6`, is at `0x4ADFD6` / `0x406ECF`.
    /// The slider's is `0x8E0580(instance, on)` (`ret 8`), whose two rows are the first 0x10 bytes too.
    pub fn set_motors_active(&mut self, on: bool) {
        let results = match &mut self.data {
            JointData::Prismatic(p) => {
                p.motor_atom.enabled = on;
                p.friction.enabled = !on;
                0x10
            }
            JointData::LimitedHinge(h) => {
                h.motor_enabled = on;
                h.friction.enabled = !on;
                0x10
            }
            JointData::Ragdoll(r) => {
                r.motors_enabled = on;
                r.friction.enabled = !on;
                0x30
            }
            // The limits data has neither motor nor friction; nothing calls this on it.
            JointData::RagdollLimits(_) => 0,
        };
        if self.island.is_some() {
            for o in (0..results).step_by(4) {
                self.runtime.set_float(o, 0.0);
            }
        }
    }
}

/// A body as the atom walk reads it: its accumulator (`q + 0x30` / `+0x34`) and its transform (`q + 0x38` / `+0x3C`:
/// the rotation's columns and the translation).
#[derive(Clone, Copy)]
pub struct JointBody<'a> {
    pub accumulator: &'a Accumulator,
    pub axes: Axes,
    pub translation: V3,
}

impl<'a> JointBody<'a> {
    /// A body by its accumulator and its motion state's transform (entity `+0xE0`).
    pub(crate) fn new(accumulator: &'a Accumulator, motion: &Motion) -> JointBody<'a> {
        JointBody { accumulator, axes: motion.rotation.map(xyz), translation: xyz(motion.translation) }
    }
}

/// The walk of one joint's stream: the query, the two bodies, and the frames SET_LOCAL_TRANSFORMS put in the world.
struct Walk<'a, 'q> {
    q: &'q QueryIn,
    a: JointBody<'a>,
    b: JointBody<'a>,
    /// The frames' axes (`[S+0x170]`, `[S+0x1C0]`) and pivots.
    fa: Axes,
    fb: Axes,
    pa: V3,
    pb: V3,
    /// The byte offset of the next atom's results in the runtime.
    result: usize,
}

/// `FUN_00A1C940(atoms, size, q, &w)` over `data`'s stream, whose atoms come in the order of its constructor: the
/// opcode-1 header (byte 1 the results' stride 8, `+8` the runtime, `0xA1CC9E`–`0xA1CCC7`), then each atom's rows.
pub(crate) fn build_joint(data: &JointData, runtime: &mut Runtime, motors: &Slab<PositionMotor>, q: &QueryIn, a: JointBody, b: JointBody, acc_ab: (usize, usize), joint: usize, schema: &mut Vec<SchemaRecord>) {
    schema.push(SchemaRecord::JointHeader { acc_a: acc_ab.0, acc_b: acc_ab.1, joint });
    // Case 2 (`0xA1CD64`–`0xA1D00D`).
    let f = data.frames();
    let pivot = |body: &JointBody, p: V3| {
        let r = rotate(&body.axes, p);
        [0, 1, 2].map(|k| st(ld(body.translation[k]) + ld(r[k])))
    };
    let mut w = Walk {
        q,
        fa: f.axes_a.map(|v| rotate(&a.axes, v)),
        fb: f.axes_b.map(|v| rotate(&b.axes, v)),
        pa: pivot(&a, f.pivot_a),
        pb: pivot(&b, f.pivot_b),
        a,
        b,
        result: 0,
    };
    match data {
        // Cases 0xB, 0xA, 0xD, 7, 7 and 9 (`0xA1D55E`–`0xA1DA8C`, `0xA1DBCA`–`0xA1DCE0`), and no BALL_SOCKET.
        JointData::Prismatic(p) => {
            w.linear_motor(p, runtime, motors, schema);
            w.linear_friction(&p.friction, runtime, schema);
            w.angular_lock(p.first_angular_axis, p.num_angular_axes, schema);
            for axis in p.locked_axes {
                w.linear_lock(axis, schema);
            }
            w.linear_limit(&p.limit, schema);
            return;
        }
        JointData::LimitedHinge(h) => {
            w.angular_motor(h, runtime, motors, schema);
            w.angular_friction(&h.friction, runtime, schema);
            w.angular_limit(&h.limit, runtime, schema);
            w.two_angular(h.free_axis, schema);
        }
        JointData::Ragdoll(r) => {
            w.ragdoll_motor(r, runtime, motors, schema);
            w.angular_friction(&r.friction, runtime, schema);
            w.twist_limit(&r.twist, schema);
            w.cone_limit(&r.cone, runtime, schema);
            w.cone_limit(&r.plane, runtime, schema);
        }
        // Case 4, SET_LOCAL_ROTATIONS (`0xA1D12F`–`0xA1D34D`): the frames' axes as case 2 turns them, no pivot; then
        // the three limits, and no BALL_SOCKET.
        JointData::RagdollLimits(r) => {
            w.twist_limit(&r.twist, schema);
            w.cone_limit(&r.cone, runtime, schema);
            w.cone_limit(&r.plane, runtime, schema);
            return;
        }
    }
    w.ball_socket(schema);
}

impl Walk<'_, '_> {
    /// An angular row's Jacobian and K (`0xA1E569`–`0xA1E7A9`, `0xA1EAA4`–`0xA1ECCE`, `0xA222FA`–`0xA224BE`,
    /// `0xA22587`–`0xA22748`): the axis in A's frame and the negated axis in B's, K = f32(Σ invI·ang² + ε).
    fn angular_row(&self, axis: V3) -> (V3, V3, f32) {
        let (a, b) = (self.a.accumulator, self.b.accumulator);
        let ang_a = a.rotate(axis);
        let ang_b = b.rotate(neg(axis));
        let k = st(ld(effective_mass_sum(a, b, &ang_a, &ang_b, false)) + EPS);
        (ang_a, ang_b, k)
    }

    /// The limit tail `0xA1E54D`: opcode 0xC, [3] f32(tau/K), [7] f32(angle·−1/dt), [8] and [9] the two bounds as
    /// f32((bound·−1/dt)·tau), [10] tau; 1/dt the substep's.
    fn limit_row(&mut self, axis: V3, angle: f32, (min, max): (f32, f32), tau: f32, schema: &mut Vec<SchemaRecord>) {
        let (ang_a, ang_b, k) = self.angular_row(axis);
        let n = -ld(self.q.sub_inv_delta_time);
        schema.push(SchemaRecord::AngularLimit([
            tag(ang_a[0], 0x0C),
            ang_a[1],
            ang_a[2],
            st(ld(tau) / ld(k)),
            ang_b[0],
            ang_b[1],
            ang_b[2],
            st(ld(angle) * n),
            st((ld(min) * n) * ld(tau)),
            st((n * ld(max)) * ld(tau)),
            tau,
        ]));
        self.result += 8;
    }

    /// Opcode 3: `n` results no row solves.
    fn skip(&mut self, n: usize, schema: &mut Vec<SchemaRecord>) {
        schema.push(SchemaRecord::Skip { results: n });
        self.result += 8 * n;
    }

    /// The motor row both motor atoms write (`0xA1ED43`–`0xA1EDA2`, `0xA1F60D`–`0xA1F671`): opcode 0xE, [3]
    /// f32(1/K), [7] f32(1/dt·memory), [8] and [9] the force bounds over the microstep, [10] the target velocity,
    /// [11] tau, [12] damping.
    fn motor_row(&self, axis: V3, o: &MotorOutput, schema: &mut Vec<SchemaRecord>) {
        let (ang_a, ang_b, k) = self.angular_row(axis);
        let micro = ld(self.q.micro_sub_delta_time);
        schema.push(SchemaRecord::AngularMotor([
            tag(ang_a[0], 0x0E),
            ang_a[1],
            ang_a[2],
            st(1.0 / ld(k)),
            ang_b[0],
            ang_b[1],
            ang_b[2],
            st(ld(o.position_memory) * ld(self.q.sub_inv_delta_time)),
            st(ld(o.max_force) * micro),
            st(ld(o.min_force) * micro),
            o.target_velocity,
            o.tau,
            o.damping,
        ]));
    }

    /// The hinge's angle about frame axis `i` (`0xA1E907`–`0xA1E99F`, `0xA1DDE0`–`0xA1DEB4`): the second axis of A
    /// against the plane of B's other two.
    fn hinge_angle(&self, i: usize) -> f32 {
        let (u, v) = (self.fa[(i + 1) % 3], self.fb[(i + 2) % 3]);
        let c = cross(v, self.fb[i]);
        angle(dot(v, u), dot(c, u))
    }

    /// Case 0x12, ANG_MOTOR (`0xA1E8A9`–`0xA1EDF9`): a skip without a motor or when off; else the row, after which
    /// the runtime remembers the target (set when it changed or on the first run).
    fn angular_motor(&mut self, h: &LimitedHinge, rt: &mut Runtime, motors: &Slab<PositionMotor>, schema: &mut Vec<SchemaRecord>) {
        let (Some(motor), true) = (h.motor, h.motor_enabled) else { return self.skip(1, schema) };
        let i = usize::from(h.motor_axis);
        let now = unwrap(self.hinge_angle(i), rt.float(self.result + HINGE_LIMIT_RESULT + 4));
        if rt.byte(self.result + HINGE_INITIALIZED) == 0 {
            rt.set_float(self.result + HINGE_LAST_TARGET, now);
        }
        let last = rt.float(self.result + HINGE_LAST_TARGET);
        let o = motors[motor].run(st(ld(h.target_angle) - ld(last)), st(ld(last) - ld(now)), rt.float(self.result + 4), self.q);
        self.motor_row(self.fa[i], &o, schema);
        if last != h.target_angle || rt.byte(self.result + HINGE_INITIALIZED) == 0 {
            rt.set_float(self.result + HINGE_LAST_TARGET, h.target_angle);
            rt.set_byte(self.result + HINGE_INITIALIZED, 1);
        }
        self.result += 8;
    }

    /// The axis halfway between two unit axes, or `b` when they are opposite (a sum no longer than
    /// [`MIN_LENGTH`], or unordered), and half the sum's length.
    fn halfway(a: V3, b: V3) -> (V3, f32) {
        let sum = [0, 1, 2].map(|k| st(ld(a[k]) + ld(b[k])));
        let n = st(ld(dot(sum, sum)).sqrt());
        if not_greater(ld(n), MIN_LENGTH) {
            return (b, 0.0);
        }
        (scale(st(1.0 / ld(n)), sum), st(HALF * ld(n)))
    }

    /// The twist of `reference` about `axis`, measured from B's reference axis `zero` (`0xA1E3F1`–`0xA1E4D2`,
    /// `0xA1EFD4`–`0xA1F0EF`, `0xA1F20C`–`0xA1F30D`).
    fn twist_angle(axis: V3, zero: V3, reference: V3) -> f32 {
        let c = cross(axis, zero);
        let d = cross(c, axis);
        angle(dot(c, reference), dot(d, reference))
    }

    /// Case 0x13, RAGDOLL_MOTOR (`0xA1EDFE`–`0xA1F6FF`): one skip of 3 when off; else an axis at a time (the twist
    /// axis, then the two planes', each measured by the twist of a perpendicular one: `0xA1EE5F`–`0xA1EE86`), a skip
    /// without a motor, else the angle of A's frame and of the target frame against B's, and a row about the axis
    /// halfway between the target's and B's. An axis's first run takes its angle as the last target.
    fn ragdoll_motor(&mut self, r: &Ragdoll, rt: &mut Runtime, motors: &Slab<PositionMotor>, schema: &mut Vec<SchemaRecord>) {
        if !r.motors_enabled {
            return self.skip(3, schema);
        }
        let base = self.result;
        // `0x894400`: the target frame in the world.
        let target = r.target_axes.map(|v| rotate(&self.b.axes, v));
        for (i, p) in [(0, 1), (1, 0), (2, 0)] {
            let Some(motor) = r.motors[i] else {
                self.skip(1, schema);
                continue;
            };
            let (axis, _) = Self::halfway(self.fa[i], self.fb[i]);
            let now = Self::twist_angle(axis, self.fb[p], self.fa[p]);
            let (axis, _) = Self::halfway(target[i], self.fb[i]);
            let goal = Self::twist_angle(axis, self.fb[p], target[p]);
            if rt.byte(base + RAGDOLL_INITIALIZED + i) == 0 {
                rt.set_float(base + RAGDOLL_LAST_TARGETS + 4 * i, now);
                rt.set_byte(base + RAGDOLL_INITIALIZED + i, 1);
            }
            let last = rt.float(base + RAGDOLL_LAST_TARGETS + 4 * i);
            let o = motors[motor].run(st(ld(goal) - ld(last)), st(ld(last) - ld(now)), rt.float(self.result + 4), self.q);
            self.motor_row(axis, &o, schema);
            if last != goal {
                rt.set_float(base + RAGDOLL_LAST_TARGETS + 4 * i, goal);
            }
            self.result += 8;
        }
    }

    /// Case 0x11, ANG_FRICTION (`0xA1E809`–`0xA1E8A4`): a skip when off or without torque (an unordered torque is
    /// not 0), else `FUN_00A22510`: a row an axis of A's frame, opcode 0xD, [3] f32(1/K), [7] f32(1/dt·memory),
    /// [8] the torque over the microstep.
    fn angular_friction(&mut self, f: &AngularFriction, rt: &Runtime, schema: &mut Vec<SchemaRecord>) {
        if !f.enabled || f.max_torque == 0.0 {
            return self.skip(usize::from(f.num_axes), schema);
        }
        for i in 0..usize::from(f.num_axes) {
            let (ang_a, ang_b, k) = self.angular_row(self.fa[usize::from(f.first_axis) + i]);
            schema.push(SchemaRecord::AngularFriction([
                tag(ang_a[0], 0x0D),
                ang_a[1],
                ang_a[2],
                st(1.0 / ld(k)),
                ang_b[0],
                ang_b[1],
                ang_b[2],
                st(ld(self.q.sub_inv_delta_time) * ld(rt.float(self.result + 4))),
                st(ld(self.q.micro_sub_delta_time) * ld(f.max_torque)),
            ]));
            self.result += 8;
        }
    }

    /// Case 0xE, ANG_LIMIT (`0xA1DCEA`–`0xA1DF6F`): a skip when off.
    fn angular_limit(&mut self, l: &AngularLimit, rt: &Runtime, schema: &mut Vec<SchemaRecord>) {
        if !l.enabled {
            return self.skip(1, schema);
        }
        let i = usize::from(l.axis);
        let now = unwrap(self.hinge_angle(i), rt.float(self.result + 4));
        self.limit_row(self.fa[i], now, (l.min_angle, l.max_angle), st(ld(l.tau) * ld(self.q.tau)), schema);
    }

    /// Case 0xF, TWIST_LIMIT (`0xA1E292`–`0xA1E548`): about the axis halfway between the two twist axes; tau falls
    /// with the square of the cosine of half the angle between them.
    fn twist_limit(&mut self, l: &TwistLimit, schema: &mut Vec<SchemaRecord>) {
        let (t, r) = (usize::from(l.twist_axis), usize::from(l.reference_axis));
        let (axis, half) = Self::halfway(self.fa[t], self.fb[t]);
        let now = Self::twist_angle(axis, self.fb[r], self.fa[r]);
        let tau = st(((ld(l.tau) * ld(self.q.tau)) * ld(half)) * ld(half));
        self.limit_row(axis, now, (l.min_angle, l.max_angle), tau, schema);
    }

    /// Case 0x10, CONE_LIMIT (`0xA1DF9C`–`0xA1E28D`): a skip when the two axes are parallel (the cross product's
    /// squared length under ε); else the angle between them by the atom's mode, about their normalized cross
    /// product. With an offset memory, the angle past the cone when the joint was made is held there and taken back
    /// by 5% a step, at most half the frame step, faster by what the joint itself moved back; it never falls under ε.
    fn cone_limit(&mut self, l: &ConeLimit, rt: &mut Runtime, schema: &mut Vec<SchemaRecord>) {
        let (a, b) = (self.fa[usize::from(l.axis_a)], self.fb[usize::from(l.axis_b)]);
        let mode = usize::from(l.mode);
        let c = cross(a, b);
        let n2 = dot(c, c);
        if n2 < EPS_F32 {
            return self.skip(1, schema);
        }
        let n = st(ld(n2).sqrt());
        let mut now = st(ld(angle(n, dot(b, a))) * ld(CONE_ANGLE_FACTOR[mode]) + ld(CONE_ANGLE_OFFSET[mode]));
        let tau = st(ld(l.tau) * ld(self.q.tau));
        let axis = scale(CONE_AXIS_SIGN[mode], scale(st(1.0 / ld(n)), c));
        if l.offset_memory > 1 {
            let at = self.result + usize::from(l.offset_memory);
            let mut held = rt.float(at);
            let memory = rt.float(self.result + 4);
            let frame_half = st(ld(self.q.frame_delta_time) * HALF);
            let mut over = st(ld(now) - ld(held));
            let moved = st(-ld(memory) - ld(over));
            let share = st(ld(held) * CONE_OFFSET_RECOVERY);
            let back = if frame_half > share { share } else { frame_half };
            held = st(ld(held) - ld(back));
            over = st(ld(back) + ld(over));
            if st(((ld(back) + ld(back)) + ld(frame_half)) * HALF) < -moved && memory != 0.0 {
                held = st(ld(held) - ld(moved));
                over = st(ld(moved) + ld(over));
            }
            rt.set_float(at, if EPS_F32 < held { held } else { EPS_F32 });
            now = over;
        }
        self.limit_row(axis, now, (l.min_angle, l.max_angle), tau, schema);
    }

    /// Case 0xC, 2D_ANG (`0xA1DA91`–`0xA1DBBA`) with `FUN_00A222B0` twice: opcode 0xB, two rows that keep A's free
    /// axis square to B's other two, [3] f32(1.1·/K) (virtMassFactor over K), [7] f32(−(other · free)·rhsFactor).
    fn two_angular(&mut self, free: u8, schema: &mut Vec<SchemaRecord>) {
        let i = usize::from(free);
        let (u, v) = (self.fb[(i + 1) % 3], self.fb[(i + 2) % 3]);
        for (axis, other) in [(v, u), (neg(u), v)] {
            self.angular_equality_row(axis, other, self.fa[i], schema);
        }
    }

    /// `FUN_00A222B0(P, q, &cursor)`: the opcode-0xB row about `axis` that takes `from` square to `to`: [3]
    /// f32(virtMassFactor / K), [7] f32(−(from · to)·rhsFactor).
    fn angular_equality_row(&mut self, axis: V3, from: V3, to: V3, schema: &mut Vec<SchemaRecord>) {
        let (ang_a, ang_b, k) = self.angular_row(axis);
        schema.push(SchemaRecord::Angular([
            tag(ang_a[0], 0x0B),
            ang_a[1],
            ang_a[2],
            st(ld(self.q.virt_mass_factor) / ld(k)),
            ang_b[0],
            ang_b[1],
            ang_b[2],
            st(-ld(dot(from, to)) * ld(self.q.rhs_factor)),
        ]));
        self.result += 8;
    }

    /// Case 0xD, ANG (`0xA1DBCA`–`0xA1DCE0`): a row about each locked axis i of frame A, which holds A's axis i + 1
    /// square to B's axis i + 2.
    fn angular_lock(&mut self, first: u8, count: u8, schema: &mut Vec<SchemaRecord>) {
        for i in usize::from(first)..usize::from(first) + usize::from(count) {
            self.angular_equality_row(self.fa[i % 3], self.fb[(i + 2) % 3], self.fa[(i + 1) % 3], schema);
        }
    }

    /// Case 0xB, LIN_MOTOR (`0xA1D8DD`–`0xA1DA8C`): [`linear_motor_row`] along B's axis at the pivots, its runtime
    /// bytes at the atom's offsets from the results' cursor; a skip when off or without a motor.
    fn linear_motor(&mut self, p: &Prismatic, rt: &mut Runtime, motors: &Slab<PositionMotor>, schema: &mut Vec<SchemaRecord>) {
        let frame_b = self.fb.map(|[x, y, z]| [x, y, z, 0.0]);
        let (initialised, last_target) = (self.result + PRISMATIC_INITIALIZED, self.result + PRISMATIC_LAST_TARGET);
        let mut runtime = LinearMotorRuntime { initialised: rt.byte(initialised), last_target: rt.float(last_target), memory: rt.float(self.result + 4) };
        let motor = p.motor.map(|m| &motors[m]);
        let Some(row) = linear_motor_row((self.a.accumulator, self.b.accumulator), &p.motor_atom, motor, &frame_b, [self.pa, self.pb], &mut runtime, self.q) else { return self.skip(1, schema) };
        rt.set_byte(initialised, runtime.initialised);
        rt.set_float(last_target, runtime.last_target);
        schema.push(SchemaRecord::LinearMotor(row));
        self.result += 8;
    }

    /// Case 0xA, LIN_FRICTION (`0xA1D7F8`–`0xA1D8D8`): a skip when off or unless 0 < the force (an unordered one
    /// skips), else [`linear_row_op8`] along B's axis at A's pivot.
    fn linear_friction(&mut self, f: &LinearFriction, rt: &Runtime, schema: &mut Vec<SchemaRecord>) {
        if !(f.enabled && 0.0 < f.max_force) {
            return self.skip(1, schema);
        }
        let row = linear_row_op8(self.a.accumulator, self.b.accumulator, self.pa, self.fb[usize::from(f.axis)], rt.float(self.result + 4), f.max_force, self.q);
        schema.push(SchemaRecord::LinearFriction(row));
        self.result += 8;
    }

    /// Case 7, LIN (`0xA1D572`–`0xA1D63B`): [`linear_axis_row`] from A's pivot to B's along B's axis, opcode 5.
    fn linear_lock(&mut self, axis: u8, schema: &mut Vec<SchemaRecord>) {
        let row = linear_axis_row(self.a.accumulator, self.b.accumulator, self.pa, self.pb, self.fb[usize::from(axis)], self.q);
        schema.push(SchemaRecord::Ball(row));
        self.result += 8;
    }

    /// Case 9, LIN_LIMIT (`0xA1D71C`–`0xA1D7F3`): [`linear_row_op7`] between the pivots along B's axis.
    fn linear_limit(&mut self, l: &LinearLimit, schema: &mut Vec<SchemaRecord>) {
        let row = linear_row_op7(self.a.accumulator, self.b.accumulator, self.pa, self.pb, self.fb[usize::from(l.axis)], [l.min, l.max], self.q);
        schema.push(SchemaRecord::LinearLimit(row));
        self.result += 8;
    }

    /// Case 5, BALL_SOCKET, `FUN_00A19490(q, frameA, frameB, &w)`: opcode 5, a row a world axis. The error is the
    /// pivots' distance after the turn the bodies' spin gives them over 1/rhsFactor (`0xA1953D`–`0xA19683`).
    fn ball_socket(&mut self, schema: &mut Vec<SchemaRecord>) {
        let h = ld(st(1.0 / ld(self.q.rhs_factor)));
        let arm = |body: &JointBody, p: V3| {
            let com = body.accumulator.center_of_mass();
            [0, 1, 2].map(|k| st(ld(p[k]) - ld(com[k])))
        };
        let (ra, rb) = (arm(&self.a, self.pa), arm(&self.b, self.pb));
        // `0x41BC80` with the accumulator's rows, whatever its identity byte; then r × ω.
        let turn = |body: &JointBody, r: V3| {
            let w = rotate_inverse_sse(&body.accumulator.rotation.map(xyz), xyz(body.accumulator.angular_velocity));
            cross(r, w)
        };
        let (ta, tb) = (turn(&self.a, ra), turn(&self.b, rb));
        let error = [0, 1, 2].map(|k| {
            let d = st(ld(self.pb[k]) - ld(self.pa[k]));
            let e = st(ld(tb[k]) * h + ld(d));
            st(ld(e) - ld(ta[k]) * h)
        });
        let (a, b) = (self.a.accumulator, self.b.accumulator);
        for k in 0..3 {
            let lin = IDENTITY[k];
            let ang_a = a.rotate(cross(ra, lin));
            let ang_b = b.rotate(cross(lin, rb));
            let mass = st(ld(effective_mass_sum(a, b, &ang_a, &ang_b, true)) + EPS);
            schema.push(SchemaRecord::Ball([
                tag(lin[0], 0x05),
                lin[1],
                lin[2],
                st(ld(error[k]) * ld(self.q.rhs_factor)),
                ang_a[0],
                ang_a[1],
                ang_a[2],
                st(ld(self.q.virt_mass_factor) / ld(mass)),
                ang_b[0],
                ang_b[1],
                ang_b[2],
                mass,
            ]));
            self.result += 8;
        }
    }
}

/// The Jacobian every linear row writer shares (`0xA227A0`–`0xA22A8F`, `0xA22A90`, `0xA230D0`, `0xA23690`, `0xA239D0`,
/// `0xA24650`): the arms f32(pivot − centre of mass) of A and B, A's angular row `rotate(rA × axis)`, B's `rotate(axis × rB)`,
/// and K = f32(sum + FLT_EPSILON) over both bodies' inverse inertia and mass. Returns (angA, angB, K).
fn linear_jacobian(a: &Accumulator, b: &Accumulator, pivot_a: V3, pivot_b: V3, axis: V3) -> (V3, V3, f32) {
    let (ca, cb) = (a.center_of_mass(), b.center_of_mass());
    let ra = [0, 1, 2].map(|k| st(fsub(ld(pivot_a[k]), ld(ca[k]))));
    let rb = [0, 1, 2].map(|k| st(fsub(ld(pivot_b[k]), ld(cb[k]))));
    let ang_a = a.rotate(cross(ra, axis));
    let ang_b = b.rotate(cross(axis, rb));
    let k = st(fadd(ld(effective_mass_sum(a, b, &ang_a, &ang_b, true)), EPS));
    (ang_a, ang_b, k)
}

/// The gap along `axis` from `from` to `to` (`0xA22DA1`–`0xA22DD7`): f32((axis.x·d.x + axis.y·d.y) + axis.z·d.z) with
/// each difference d = f32(to − from) stored first.
fn gap_along(axis: V3, from: V3, to: V3) -> f32 {
    let d = |k: usize| ld(st(fsub(ld(to[k]), ld(from[k]))));
    st(fadd(fadd(fmul(ld(axis[0]), d(0)), fmul(ld(axis[1]), d(1))), fmul(ld(axis[2]), d(2))))
}

/// `FUN_00A22A90(P, q, &cursor)`: the opcode-5 row for the axis `P[8..11]` at the point `P[0..3]` (both bodies' arm),
/// rhs = f32(gap from `P[0..3]` to `P[4..7]` along the axis · q.rhsFactor); [7] = f32(q.virtMassFactor / K).
/// Returns the 12 floats of the 0x30-byte row the cursor moves past.
pub fn linear_axis_row(a: &Accumulator, b: &Accumulator, point: V3, target: V3, axis: V3, q: &QueryIn) -> [f32; 12] {
    let (ang_a, ang_b, k) = linear_jacobian(a, b, point, point, axis);
    [
        tag(axis[0], 0x05),
        axis[1],
        axis[2],
        st(fmul(ld(gap_along(axis, point, target)), ld(q.rhs_factor))),
        ang_a[0],
        ang_a[1],
        ang_a[2],
        st(fdiv(ld(q.virt_mass_factor), ld(k))),
        ang_b[0],
        ang_b[1],
        ang_b[2],
        k,
    ]
}

/// `FUN_00A230D0(P, q, &cursor, rhs)`: as [`linear_axis_row`] with the rhs given: f32(q.rhsFactor · rhs).
pub fn linear_axis_row_with_rhs(a: &Accumulator, b: &Accumulator, point: V3, axis: V3, rhs: f32, q: &QueryIn) -> [f32; 12] {
    let (ang_a, ang_b, k) = linear_jacobian(a, b, point, point, axis);
    [
        tag(axis[0], 0x05),
        axis[1],
        axis[2],
        st(fmul(ld(q.rhs_factor), ld(rhs))),
        ang_a[0],
        ang_a[1],
        ang_a[2],
        st(fdiv(ld(q.virt_mass_factor), ld(k))),
        ang_b[0],
        ang_b[1],
        ang_b[2],
        k,
    ]
}

/// The rows opcodes 6 and 7 share: A's arm to `P[0..3]`, B's to `P[4..7]`, the axis `P[8..11]`, rhs = f32(gap from
/// `P[0..3]` to `P[4..7]` along the axis · q.rhsFactor), the 12 floats then `P[0xC]`, `P[0xD]` after them.
fn two_point_row(a: &Accumulator, b: &Accumulator, [pa, pb, axis]: [V3; 3], op: u8, inv_k: impl Fn(f32) -> f32, q: &QueryIn, tail: [f32; 2]) -> [f32; 14] {
    let (ang_a, ang_b, k) = linear_jacobian(a, b, pa, pb, axis);
    [
        tag(axis[0], op),
        axis[1],
        axis[2],
        st(fmul(ld(gap_along(axis, pa, pb)), ld(q.rhs_factor))),
        ang_a[0],
        ang_a[1],
        ang_a[2],
        inv_k(k),
        ang_b[0],
        ang_b[1],
        ang_b[2],
        k,
        tail[0],
        tail[1],
    ]
}

/// `FUN_00A23690(P, q, &cursor)`: the opcode-6 row, 0x40 bytes: [7] = f32(1 / K), `P[0xC]` and `P[0xD]` kept at [0xC], [0xD].
pub fn linear_row_op6(a: &Accumulator, b: &Accumulator, pa: V3, pb: V3, axis: V3, tail: [f32; 2], q: &QueryIn) -> [f32; 14] {
    two_point_row(a, b, [pa, pb, axis], 0x06, |k| st(fdiv(1.0, ld(k))), q, tail)
}

/// `FUN_00A239D0(P, q, &cursor)`: the opcode-7 row, 0x40 bytes: [7] = f32(q.virtMassFactor / K), [0xC] and [0xD] the
/// tail floats times −q.rhsFactor.
pub fn linear_row_op7(a: &Accumulator, b: &Accumulator, pa: V3, pb: V3, axis: V3, tail: [f32; 2], q: &QueryIn) -> [f32; 14] {
    // The factor negated, then multiplied by the tail float, as the x87 does: two NaNs keep the larger significand (the
    // vectors' cases 4 and 5 hold two).
    let scaled = tail.map(|t| st(fmul(-ld(q.rhs_factor), ld(t))));
    two_point_row(a, b, [pa, pb, axis], 0x07, |k| st(fdiv(ld(q.virt_mass_factor), ld(k))), q, scaled)
}

/// `FUN_00A227A0(P, q, &cursor)`: the opcode-8 row, 0x40 bytes, at the point `P[0..3]` (both bodies' arm) along the axis
/// `P[4..7]`: [3] = f32(`*(P[9] + 4)` · q.rhsFactor) (`limit`), [7] = f32(q.virtMassFactor / K), [0xC] = f32(`P[8]` ·
/// q.microSubDeltaTime) (`rate`); the four floats after are not written.
pub fn linear_row_op8(a: &Accumulator, b: &Accumulator, point: V3, axis: V3, limit: f32, rate: f32, q: &QueryIn) -> [f32; 13] {
    let (ang_a, ang_b, k) = linear_jacobian(a, b, point, point, axis);
    [
        tag(axis[0], 0x08),
        axis[1],
        axis[2],
        st(fmul(ld(limit), ld(q.rhs_factor))),
        ang_a[0],
        ang_a[1],
        ang_a[2],
        st(fdiv(ld(q.virt_mass_factor), ld(k))),
        ang_b[0],
        ang_b[1],
        ang_b[2],
        k,
        st(fmul(ld(rate), ld(q.micro_sub_delta_time))),
    ]
}

/// `FUN_00A24920(P, q, &rhs, &cursor)`: the opcode-9 tail of the 0x50-byte record the cursor holds, whose first 12 floats
/// an earlier writer (`0xA24650`) put there. `rhs_dest` (the exe's `[arg3 + 0xC]`) takes f32(q.subInvDeltaTime · `P[0]`);
/// the record's first float is tagged 9, [0xC] and [0xD] are f32(`P[2]` · q.microSubDeltaTime) and f32(`P[3]` · the
/// same), [0xE]–[0x10] are `P[1]`, `P[4]`, `P[5]`.
pub fn linear_row_op9_tail(record: &mut [f32; 17], rhs_dest: &mut f32, p: [f32; 6], q: &QueryIn) {
    *rhs_dest = st(fmul(ld(q.sub_inv_delta_time), ld(p[0])));
    record[0] = tag(record[0], 0x09);
    record[0xC] = st(fmul(ld(p[2]), ld(q.micro_sub_delta_time)));
    record[0xD] = st(fmul(ld(p[3]), ld(q.micro_sub_delta_time)));
    record[0xE] = p[1];
    record[0xF] = p[4];
    record[0x10] = p[5];
}

/// `FUN_00A24650(axis, point, q, &row, &inv_k)`: the 0x30-byte row for the axis (its fourth float kept at [3]) at the
/// point (both bodies' arm), untagged, [7] = f32(1 / K); `inv_k` is the same float.
pub fn linear_row_plain(a: &Accumulator, b: &Accumulator, axis: [f32; 4], point: V3) -> [f32; 12] {
    let (ang_a, ang_b, k) = linear_jacobian(a, b, point, point, [axis[0], axis[1], axis[2]]);
    [
        axis[0],
        axis[1],
        axis[2],
        axis[3],
        ang_a[0],
        ang_a[1],
        ang_a[2],
        st(fdiv(1.0, ld(k))),
        ang_b[0],
        ang_b[1],
        ang_b[2],
        k,
    ]
}

/// `FUN_00A179D0(atom, q, &cursor)`, transform A in `eax`, B in `ecx`: [`linear_axis_row`] at A's origin, towards B's
/// origin, along the axis of B's frame that the atom's byte `+2` names.
pub fn linear_atom_row(a: &Accumulator, b: &Accumulator, origin_a: V3, frame_b: &Axes, origin_b: V3, axis: u8, q: &QueryIn) -> [f32; 12] {
    linear_axis_row(a, b, origin_a, origin_b, frame_b[usize::from(axis)], q)
}

/// `FUN_00A19A20(atom, q, &cursor)`, the transforms as [`linear_atom_row`]'s: [`linear_row_op6`] between the two origins,
/// the atom's floats `+4` and `+8` in the row's tail.
pub fn linear_atom_row_op6(a: &Accumulator, b: &Accumulator, [origin_a, origin_b]: [V3; 2], frame_b: &Axes, axis: u8, tail: [f32; 2], q: &QueryIn) -> [f32; 14] {
    linear_row_op6(a, b, origin_a, origin_b, frame_b[usize::from(axis)], tail, q)
}

/// `FUN_00A19AB0(atom, q, &cursor)`: as [`linear_atom_row_op6`] with [`linear_row_op7`].
pub fn linear_atom_row_op7(a: &Accumulator, b: &Accumulator, [origin_a, origin_b]: [V3; 2], frame_b: &Axes, axis: u8, tail: [f32; 2], q: &QueryIn) -> [f32; 14] {
    linear_row_op7(a, b, origin_a, origin_b, frame_b[usize::from(axis)], tail, q)
}

/// `FUN_00A17860(atom, q, &cursor)`, transform A in `ecx`, B in `eax`: the row along the unit vector from B's origin to
/// A's, at A's origin, rhs = f32(the atom's length `+4` − the distance). A distance that is not above 0 (an unordered
/// one too) takes the axis (1, 0, 0) of `0xBF65A0` and the distance 0 (`0xA17944`–`0xA1799B`).
pub fn distance_row(a: &Accumulator, b: &Accumulator, origin_a: V3, origin_b: V3, length: f32, q: &QueryIn) -> [f32; 12] {
    let d = [0, 1, 2].map(|k| st(fsub(ld(origin_a[k]), ld(origin_b[k]))));
    let [x, y, z] = d.map(ld);
    let squared = st(fadd(fadd(fmul(x, x), fmul(y, y)), fmul(z, z)));
    let mut distance = st(fsqrt(squared));
    let axis = if 0.0 < distance {
        let inverse = ld(st(fdiv(1.0, ld(distance))));
        d.map(|c| st(fmul(inverse, ld(c))))
    } else {
        distance = 0.0;
        [1.0, 0.0, 0.0]
    };
    linear_axis_row_with_rhs(a, b, origin_a, axis, st(fsub(ld(length), ld(distance))), q)
}

/// A LIN_MOTOR atom as `FUN_00A1C7E0` reads it, its motor apart.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LinearMotorAtom {
    /// `+2` isEnabled.
    pub enabled: bool,
    /// `+3` the axis of frame B.
    pub axis: u8,
    /// `+8` targetPosition.
    pub target: f32,
}

/// The runtime values a LIN_MOTOR atom's row reads and writes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LinearMotorRuntime {
    /// The byte the atom's offset `+4` names: nonzero once a target has been kept.
    pub initialised: u8,
    /// The float the atom's offset `+6` names: the last step's target.
    pub last_target: f32,
    /// The row's stored result (runtime word 1).
    pub memory: f32,
}

/// `FUN_00A1C7E0(q, A, B, &cursor)` with the atom in `esi`; of A its origin is read, of B its frame's columns and
/// origin. Off, or without a motor, it answers `None` and writes no runtime value (the exe writes the opcode-3 record
/// that passes one result, [`SchemaRecord::Skip`]). Otherwise the motor's 0x50-byte row along B's axis `atom.axis` at
/// A's origin, the position being the gap from B's origin to A's along that axis; the runtime keeps the target.
pub fn linear_motor_row(
    (a, b): (&Accumulator, &Accumulator),
    atom: &LinearMotorAtom,
    motor: Option<&PositionMotor>,
    frame_b: &[[f32; 4]; 3],
    [origin_a, origin_b]: [V3; 2],
    runtime: &mut LinearMotorRuntime,
    q: &QueryIn,
) -> Option<[f32; 17]> {
    let (true, Some(motor)) = (atom.enabled, motor) else { return None };
    if runtime.initialised == 0 {
        runtime.last_target = atom.target;
    }
    let axis = frame_b[usize::from(atom.axis)];
    let mut record = [0.0; 17];
    record[..12].copy_from_slice(&linear_row_plain(a, b, axis, origin_a));
    let position = gap_along([axis[0], axis[1], axis[2]], origin_b, origin_a);
    let last = runtime.last_target;
    let o = motor.run(st(fsub(ld(atom.target), ld(last))), st(fsub(ld(last), ld(position))), runtime.memory, q);
    let mut rhs = 0.0;
    linear_row_op9_tail(&mut record, &mut rhs, [o.position_memory, o.target_velocity, o.max_force, o.min_force, o.tau, o.damping], q);
    record[3] = rhs;
    // `FUCOMPP` `0xA1C8F4`: an equal target over a kept one is not stored again (−0 stays where +0 is asked).
    if atom.target != runtime.last_target || runtime.initialised == 0 {
        runtime.last_target = atom.target;
        runtime.initialised = 1;
    }
    Some(record)
}

/// The exe's own bytes (`tests/fn_vectors/<va>.vec`, run by `mercs2_probe fn-vectors`) against the private items above:
/// each returned case's inputs go to the port's item, and every captured output is compared bit for bit.
#[cfg(test)]
mod fn_vectors {
    use super::{angle, to_local, Axes, V3};
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// The little-endian f32 at byte `off`.
    fn f32_at(b: &[u8], off: usize) -> f32 {
        f32::from_bits(u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]]))
    }

    /// The little-endian words of a byte buffer.
    fn words(b: &[u8]) -> Vec<u32> {
        b.as_chunks::<4>().0.iter().map(|w| u32::from_le_bytes(*w)).collect()
    }

    /// A signalling single: exponent all ones, fraction not zero, top fraction bit clear.
    fn is_snan(w: u32) -> bool {
        (w & 0x7F80_0000) == 0x7F80_0000 && (w & 0x007F_FFFF) != 0 && (w & 0x0040_0000) == 0
    }

    /// The NaN an invalid operation gives (0 times an infinity, infinity minus infinity, 0/0): `0xFFC00000` on the exe's
    /// x86 and `0x7FC00000` on this arm64 machine for the same Rust (brief, "The NaN an invalid operation gives"). Only
    /// that exact pair is taken as equal, and only where the exe wrote it.
    fn invalid_operation_pair(exe: u32, port: u32) -> bool {
        exe == 0xFFC0_0000 && port == 0x7FC0_0000
    }

    /// Compare a port result with the exe's captured bytes, bit for bit. The signalling-NaN rule (main's note on this
    /// lane, 2026-12-21): the harness keeps a signalling NaN's bits through `fld m32`, and a real x87 quiets it at the
    /// load, as the port's `ld` does. On a row whose float inputs include a signalling NaN, the top fraction bit of every
    /// NaN float at `float_offsets` is set on both sides before the comparison; on every other row nothing is changed.
    fn compare(port: &[u8], exe: &[u8], input_words: &[u32], float_offsets: &[usize], case: u32) {
        let snan_row = input_words.iter().any(|&w| is_snan(w));
        let word = |b: &[u8], o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
        let mut port = port.to_vec();
        for &o in float_offsets {
            let (p, e) = (word(&port, o), word(exe, o));
            if invalid_operation_pair(e, p) {
                port[o..o + 4].copy_from_slice(&e.to_le_bytes());
            }
        }
        let quiet = |b: &[u8]| {
            let mut b = b.to_vec();
            if snan_row {
                for &o in float_offsets {
                    let mut w = word(&b, o);
                    if (w & 0x7F80_0000) == 0x7F80_0000 && (w & 0x007F_FFFF) != 0 {
                        w |= 0x0040_0000;
                    }
                    b[o..o + 4].copy_from_slice(&w.to_le_bytes());
                }
            }
            b
        };
        assert_eq!(quiet(&port), quiet(exe), "case {case}");
    }

    /// 0x88EAA0 (`to_local`): the point in the frame's space, into the output's first three floats; the fourth is zero.
    /// The exe's frame has its axes at 16·k (the three components of axis k at 16·k, 16·k+4, 16·k+8) and its translation
    /// at +0x30.
    #[test]
    fn fn_0088eaa0_to_local() {
        let v = load(include_str!("../../tests/fn_vectors/0088eaa0.vec"), "0x0088eaa0");
        let ok: Vec<_> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!(ok.len(), v.cases.len(), "every case returns");
        assert!(!ok.is_empty());
        for c in ok {
            // The file lists the output first (an empty field), then arg1 and arg2.
            let t = &c.inputs[1];
            let p_bytes = &c.inputs[2];
            let axes: Axes = [0usize, 1, 2].map(|k| [0usize, 1, 2].map(|j| f32_at(t, 16 * k + 4 * j)));
            let translation: V3 = [f32_at(t, 0x30), f32_at(t, 0x34), f32_at(t, 0x38)];
            let p: V3 = [f32_at(p_bytes, 0), f32_at(p_bytes, 4), f32_at(p_bytes, 8)];
            let local = to_local((&axes, translation), p);
            let mut port: Vec<u8> = local.iter().flat_map(|x| x.to_le_bytes()).collect();
            port.extend(0u32.to_le_bytes());
            let mut input_words = words(t);
            input_words.extend(words(p_bytes));
            compare(&port, &c.outputs[0], &input_words, &[0, 4, 8], c.index);
        }
    }

    /// An x87 register's ten bytes (64-bit significand, then sign and 15-bit exponent) as the f32 the code stored: the
    /// returned `st0` is always a float's value (the last step is `FLD dword`). A NaN keeps its sign and the top 23 bits
    /// of its fraction.
    fn f32_of_st0(b: &[u8]) -> f32 {
        let mant = u64::from_le_bytes(b[0..8].try_into().expect("eight bytes"));
        let se = u16::from_le_bytes([b[8], b[9]]);
        let (sign, exp) = (u32::from(se >> 15), i32::from(se & 0x7FFF));
        if exp == 0x7FFF {
            let fraction = mant & 0x7FFF_FFFF_FFFF_FFFF;
            let low = if fraction == 0 { 0 } else { ((fraction >> 40) as u32) & 0x007F_FFFF };
            return f32::from_bits((sign << 31) | 0x7F80_0000 | low);
        }
        let magnitude = (mant as f64) * 2f64.powi(exp - 16383 - 63);
        let value = magnitude as f32;
        if sign == 1 {
            -value
        } else {
            value
        }
    }

    /// 0xA07480 (`angle`, the walk's atan2 of (y, x)): the returned `st0` is the f32 the code produced.
    #[test]
    fn fn_00a07480_angle() {
        let v = load(include_str!("../../tests/fn_vectors/00a07480.vec"), "0x00a07480");
        let ok: Vec<_> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!(ok.len(), v.cases.len(), "every case returns");
        assert!(!ok.is_empty());
        for c in ok {
            let port = angle(c.input_f32(0), c.input_f32(1)).to_le_bytes();
            let exe = f32_of_st0(&c.outputs[0]).to_le_bytes();
            compare(&port, &exe, &[c.input_u32(0), c.input_u32(1)], &[0], c.index);
        }
    }
}

/// The slider against the exe's own bytes: the walk, the solver and the export over one island, and the constructor,
/// setters and builder of its data.
#[cfg(test)]
mod fn_vectors_prismatic_data {
    use super::*;
    use crate::hkp::solver::{export, joint_header_words, solve, AccumulatorKind, ExportTargets};
    use crate::hkp::world::{SolverInfo, Step, StepInfo, World};
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(!v.cases.is_empty() && v.cases.iter().all(|c| c.end == End::Returned), "every case returns");
        v
    }

    fn word(b: &[u8], o: usize) -> u32 {
        u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
    }

    fn float(b: &[u8], o: usize) -> f32 {
        f32::from_bits(word(b, o))
    }

    fn v3(b: &[u8], o: usize) -> V3 {
        [float(b, o), float(b, o + 4), float(b, o + 8)]
    }

    fn v4(b: &[u8], o: usize) -> [f32; 4] {
        [float(b, o), float(b, o + 4), float(b, o + 8), float(b, o + 12)]
    }

    fn axes(b: &[u8], o: usize) -> Axes {
        [v3(b, o), v3(b, o + 16), v3(b, o + 32)]
    }

    /// The words of the exe and the port compared one by one. An invalid operation gives `0xFFC00000` on the exe's x86
    /// and `0x7FC00000` on arm64 for the same Rust; only that exact pair is taken as equal.
    fn assert_words(port: &[u32], exe: &[u8], case: u32, what: &str) {
        assert_eq!(exe.len(), 4 * port.len(), "case {case}: {what} length");
        for (k, &p) in port.iter().enumerate() {
            let e = word(exe, 4 * k);
            assert!(p == e || (e == 0xFFC0_0000 && p == 0x7FC0_0000), "case {case}: {what} word {k}: exe {e:08X} port {p:08X}");
        }
    }

    /// The data of an atom stream (the object's `+0x10`, 0xC0 bytes).
    fn stream(b: &[u8], motor: Option<usize>) -> Prismatic {
        assert_eq!([b[0x00], b[0x90], b[0xA0], b[0xA8], b[0xAC], b[0xB0], b[0xB4]], [2, 11, 10, 13, 7, 7, 9], "the atoms' types");
        assert!(b[0x93] < 3 && b[0xA3] < 3 && b[0xAA] < 3 && b[0xAB] <= 3 && b[0xAE] < 3 && b[0xB2] < 3 && b[0xB6] < 3, "an axis or count out of range");
        assert_eq!([b[0x94], b[0x96]], [PRISMATIC_INITIALIZED as u8, PRISMATIC_LAST_TARGET as u8]);
        Prismatic {
            frames: LocalFrames { axes_a: axes(b, 0x10), pivot_a: v3(b, 0x40), axes_b: axes(b, 0x50), pivot_b: v3(b, 0x80) },
            motor_atom: LinearMotorAtom { enabled: b[0x92] != 0, axis: b[0x93], target: float(b, 0x98) },
            motor,
            friction: LinearFriction { enabled: b[0xA2] != 0, axis: b[0xA3], max_force: float(b, 0xA4) },
            first_angular_axis: b[0xAA],
            num_angular_axes: b[0xAB],
            locked_axes: [b[0xAE], b[0xB2]],
            limit: LinearLimit { axis: b[0xB6], min: float(b, 0xB8), max: float(b, 0xBC) },
        }
    }

    fn accumulator(b: &[u8]) -> Accumulator {
        let kind = match b[0] {
            0 => AccumulatorKind::Dynamic { deactivation_class: b[4] },
            1 => AccumulatorKind::Fixed,
            t => panic!("accumulator type {t}"),
        };
        Accumulator { kind, matrix_is_identity: b[1] != 0, linear_velocity: v4(b, 0x10), angular_velocity: v4(b, 0x20), inv_inertia_and_mass: v4(b, 0x30), sum_linear_velocity: v4(b, 0x40), rotation: [v4(b, 0x50), v4(b, 0x60), v4(b, 0x70)] }
    }

    fn query(b: &[u8]) -> QueryIn {
        let f = |o| float(b, o);
        QueryIn { sub_delta_time: f(0x00), micro_sub_delta_time: f(0x04), sub_inv_delta_time: f(0x08), frame_delta_time: f(0x0C), frame_inv_delta_time: f(0x10), inv_num_steps: f(0x14), friction_max_factor: f(0x18), rhs_factor: f(0x1C), virt_mass_factor: f(0x20), friction_rhs_factor: f(0x24), tau: f(0x40), damping: f(0x44) }
    }

    fn solver(b: &[u8]) -> (SolverInfo, Step) {
        let mut si = World::default().solver_info;
        si.one = float(b, 0x00);
        si.integrate_velocity_factor = v4(b, 0x30);
        si.inv_integrate_velocity_factor = v4(b, 0x40);
        si.damp_div_tau = float(b, 0x50);
        si.num_steps = word(b, 0x114) as i32;
        si.num_micro_steps = word(b, 0x118) as i32;
        si.inv_num_steps = float(b, 0x120);
        assert!((1..=4).contains(&si.num_steps) && (1..=3).contains(&si.num_micro_steps), "step counts out of range");
        si.deactivation_classes[2].slow_velocity = v4(b, 0x64 + 2 * 0x1C);
        let step = Step { info: StepInfo { start_time: 0.0, end_time: 0.0, delta_time: 0.0, inv_delta_time: 0.0 }, global_accel_per_step: [0.0; 4], global_accel_per_substep: v4(b, 0x10), substep_delta_time: float(b, 0x10C), substep_inv_delta_time: 0.0, time_reset: None };
        (si, step)
    }

    /// The stream of records in the exe's bytes: each record's words, the unwritten ones 0, as the buffer was.
    fn record_words(r: &SchemaRecord, runtime: u32, elem: &[f32]) -> Vec<u32> {
        let row = |xs: &[f32], len: usize| {
            let mut w: Vec<u32> = xs.iter().map(|x| x.to_bits()).collect();
            w.resize(len, 0);
            w
        };
        match r {
            SchemaRecord::JointHeader { .. } => joint_header_words(r, 0.0, 8, runtime).expect("a header").to_vec(),
            // Opcode 3 over a zero word: FLT_EPSILON tagged, then the count of results in byte 4.
            SchemaRecord::Skip { results } => vec![tag(0.0, 3).to_bits(), *results as u32, 0, 0],
            SchemaRecord::Ball(r) => row(r, 12),
            SchemaRecord::Angular(r) => row(r, 8),
            SchemaRecord::LinearLimit(r) => row(r, 16),
            SchemaRecord::LinearFriction(r) => row(r, 16),
            // The export writes the rhs it used back over `[3]` (`0xA3D459`).
            SchemaRecord::LinearMotor(r) => {
                let mut r = *r;
                r[3] = st(ld(elem[2]) + ld(r[3]));
                row(&r, 20)
            }
            other => panic!("a slider's walk wrote {other:?}"),
        }
    }

    /// What the island rows reached: rows by opcode, the skips among them, the branches of the three solves (rows of one
    /// step and one microstep only) and the motor rows whose last impulse was scaled.
    #[derive(Default)]
    struct Reached {
        records: std::collections::BTreeMap<u32, usize>,
        skips: usize,
        branches: std::collections::BTreeMap<&'static str, usize>,
        motor_saturated: usize,
        /// By row: the motor's and the limit's summed impulse, and the motor's last scale.
        impulses: std::collections::BTreeMap<u32, (Option<(f32, f32)>, f32)>,
    }

    /// Runs the port's walk, solver and export over every row of an island vectors file and compares every word. Body A
    /// and B are the accumulators the row's query names (`+0x50`, `+0x54`; 0 is the fixed one).
    fn island(v: &Vectors) -> Reached {
        let Reached { mut records, mut skips, mut branches, mut motor_saturated, mut impulses } = Reached::default();
        for c in &v.cases {
            let [atoms, q, si, accs, ta, tb, motor, runtime] = [0, 2, 4, 9, 10, 11, 12, 13].map(|i| c.inputs[i].as_slice());
            let mut motors = Slab::default();
            let held = (!motor.is_empty()).then(|| motors.insert(PositionMotor::new(float(motor, 0x0C), float(motor, 0x10), float(motor, 0x14), float(motor, 0x18), float(motor, 0x1C), float(motor, 0x20))));
            let data = JointData::Prismatic(stream(atoms, held));
            let query = query(q);
            let mut acc: Vec<Accumulator> = (0..3).map(|k| accumulator(&accs[0x80 * k..])).collect();
            let mut joint = Joint::new(0, 1, data, 1);
            joint.runtime = Runtime(std::array::from_fn(|k| word(runtime, 4 * k)));
            let body = |t: &[u8], k: usize| JointBody { accumulator: &acc[k], axes: axes(t, 0), translation: v3(t, 0x30) };
            let mut schema = Vec::new();
            let (ia, ib) = (word(q, 0x50) as usize, word(q, 0x54) as usize);
            assert!(ia < 3 && ib < 3, "case {}: an accumulator index out of range", c.index);
            build_joint(&joint.data, &mut joint.runtime, &motors, &query, body(ta, ia), body(tb, ib), (ia, ib), 0, &mut schema);
            let mut joints: Slab<Joint> = Slab::default();
            joints.insert(joint);
            let (si, step) = solver(si);
            let mut elem = vec![0.0f32; schema.iter().map(SchemaRecord::elem_temps).sum()];
            solve(&si, &step, &schema, &mut acc, &mut elem);
            export(&si, &step, &elem, &schema, &acc, ExportTargets { managers: &mut Slab::default(), joints: &mut joints, chains: &mut Slab::default() });

            // The rows, the header's runtime pointer taken from the exe's own.
            let rows = &c.outputs[0];
            let mut port = Vec::new();
            let mut e = 0;
            for record in &schema {
                port.extend(record_words(record, word(rows, 8), &elem[e..]));
                e += record.elem_temps();
                let first = port.len() - record_words(record, 0, &[0.0; 3]).len();
                *records.entry(port[first] & 0xFF).or_default() += 1;
                skips += usize::from(matches!(record, SchemaRecord::Skip { .. }));
            }
            assert!(4 * port.len() < rows.len(), "case {}: the rows' buffer", c.index);
            port.resize(rows.len() / 4, 0);
            // The export ends by clearing the stream's first word (`0xA3E999`); the port drops its records instead.
            port[0] = 0;
            assert_words(&port, rows, c.index, "rows");
            let mut temps: Vec<u32> = elem.iter().map(|x| x.to_bits()).collect();
            temps.resize(c.outputs[1].len() / 4, 0);
            assert_words(&temps, &c.outputs[1], c.index, "elemTemp");
            for (k, a) in acc.iter().enumerate() {
                let words: Vec<u32> = [a.linear_velocity, a.angular_velocity, a.inv_inertia_and_mass, a.sum_linear_velocity, a.rotation[0], a.rotation[1], a.rotation[2]].into_iter().flatten().map(f32::to_bits).collect();
                assert_words(&words, &c.outputs[2][0x80 * k + 0x10..0x80 * (k + 1)], c.index, "accumulator");
            }
            assert_words(&joints[0].runtime.0, &c.outputs[3], c.index, "runtime");
            let mut e = 0;
            for record in &schema {
                motor_saturated += usize::from(matches!(record, SchemaRecord::LinearMotor(_)) && elem[e + 1] != 1.0);
                let row = impulses.entry(c.index).or_default();
                match record {
                    SchemaRecord::LinearMotor(_) => row.0 = Some((elem[e], elem[e + 1])),
                    SchemaRecord::LinearLimit(_) => row.1 = elem[e],
                    _ => {}
                }
                e += record.elem_temps();
            }
            // Which branch each row's solve took, where one walk leaves it to be read: the impulse and its scale.
            if (si.num_steps, si.num_micro_steps) == (1, 1) {
                let mut e = 0;
                for record in &schema {
                    let branch = match record {
                        SchemaRecord::LinearMotor(_) if elem[e + 1] == 1.0 => Some("motor inside its bounds"),
                        SchemaRecord::LinearMotor(r) if elem[e] == r[12] => Some("motor at its most"),
                        SchemaRecord::LinearMotor(r) if elem[e] == r[13] => Some("motor at its least"),
                        SchemaRecord::LinearFriction(_) if elem[e + 1] == 1.0 => Some("friction under its most"),
                        SchemaRecord::LinearFriction(_) => Some("friction scaled"),
                        SchemaRecord::LinearLimit(r) if r[12] < r[13] => Some("limit with crossed bounds"),
                        SchemaRecord::LinearLimit(_) if elem[e] > 0.0 => Some("limit pushed from below"),
                        SchemaRecord::LinearLimit(_) if elem[e] < 0.0 => Some("limit pushed from above"),
                        SchemaRecord::LinearLimit(_) => Some("limit between its bounds"),
                        _ => None,
                    };
                    if let Some(branch) = branch {
                        *branches.entry(branch).or_default() += 1;
                    }
                    e += record.elem_temps();
                }
            }
        }
        Reached { records, skips, branches, motor_saturated, impulses }
    }

    /// 0x00A1C940 (its prismatic cases), 0x00A2F840 (opcodes 7, 8 and 9 with 5 and 0xB) and 0x00A3CE20 over one island
    /// of random and hand-made sliders between two dynamic accumulators: the rows, the solver's impulses and
    /// accumulators and the joint's runtime, every word. Case 16 has crossed limits, where both of `0xA3423F`'s bounds
    /// push on one correction.
    #[test]
    fn fn_00a1c940_prismatic_island() {
        let got = island(&load(include_str!("../../tests/fn_vectors/00a1c940_prismatic.vec"), "0x00404000"));
        let branches = got.branches;
        for branch in ["motor inside its bounds", "motor at its most", "motor at its least", "friction under its most", "friction scaled", "limit with crossed bounds", "limit pushed from below", "limit pushed from above", "limit between its bounds"] {
            assert!(branches.contains_key(branch), "no row reaches: {branch} ({branches:?})");
        }
        for op in [1, 3, 5, 7, 8, 9, 0xB] {
            assert!(got.records.get(&op).copied().unwrap_or(0) > 2, "opcode {op}: {:?}", got.records);
        }
        assert!(got.skips > 2);
    }

    /// The same three functions on a gate as the game has it: body A the fixed accumulator 0, the live frames, limits
    /// [-7, -0] and motor, four solver steps, a door under gravity told to open, to hold, to close, past either limit,
    /// and with its motor off. No friction row: a powered gate's friction is off.
    #[test]
    fn fn_00a1c940_prismatic_gate_island() {
        let v = load(include_str!("../../tests/fn_vectors/00a1c940_prismatic_gate.vec"), "0x00404000");
        assert!(v.cases.iter().all(|c| word(&c.inputs[2], 0x50) == 0 && c.inputs[9][0] == 1), "body A is the fixed one");
        let got = island(&v);
        assert!(got.records.get(&9).copied().unwrap_or(0) > 60 && !got.records.contains_key(&8), "{:?}", got.records);
        assert!(got.motor_saturated > 0, "no row saturates the motor");
        // Rows 5 and 6 are past the open and the closed limit: the limit pushes, each its own way; row 7, between
        // them, gets nothing from it.
        let limit = |case| got.impulses[&case].1;
        assert!(limit(5) != 0.0 && limit(6) != 0.0 && (limit(5) > 0.0) != (limit(6) > 0.0), "{} {}", limit(5), limit(6));
        assert_eq!(limit(7), 0.0);
        // Row 8 has its motor off and so no motor row.
        assert!(got.impulses[&8].0.is_none());
        // Rows 2 and 3 hold the door open and closed against gravity, inside the motor's force.
        assert!([2, 3].iter().all(|case| matches!(got.impulses[case].0, Some((impulse, scale)) if impulse < 0.0 && scale == 1.0)));
    }

    fn is_nan_bits(w: u32) -> bool {
        (w & 0x7F80_0000) == 0x7F80_0000 && (w & 0x007F_FFFF) != 0
    }

    /// The words of a float result compared bit for bit, with the brief's two NaN allowances. The harness keeps a
    /// signalling NaN's bits through `fld m32` where an x87 quiets it, as the port does: on a row whose inputs hold one,
    /// every NaN word is quietened on both sides.
    fn assert_float_words(port: &[u8], exe: &[u8], inputs: &[&[u8]], case: u32, what: &str) {
        assert_eq!(port.len(), exe.len(), "case {case}: {what} length");
        let snan = inputs.iter().any(|b| b.as_chunks::<4>().0.iter().map(|w| u32::from_le_bytes(*w)).any(|w| is_nan_bits(w) && w & 0x0040_0000 == 0));
        for k in (0..port.len()).step_by(4) {
            let (mut p, mut e) = (word(port, k), word(exe, k));
            if snan && is_nan_bits(p) && is_nan_bits(e) {
                (p, e) = (p | 0x0040_0000, e | 0x0040_0000);
            }
            assert!(p == e || (e == 0xFFC0_0000 && p == 0x7FC0_0000), "case {case}: {what} +0x{k:X}: exe {e:08X} port {p:08X}");
        }
    }

    /// Writes into `o` the bytes of the data object that hold `p` (vtable, references and every atom field); the others
    /// are left as they are. `motor` is the object's `+0xAC`.
    fn write_object(p: &Prismatic, motor: u32, o: &mut [u8]) {
        fn put(o: &mut [u8], at: usize, bytes: &[u8]) {
            o[at..at + bytes.len()].copy_from_slice(bytes);
        }
        put(o, 0x00, &0x00B5_95A4u32.to_le_bytes());
        put(o, 0x06, &1u16.to_le_bytes());
        put(o, 0x08, &0u32.to_le_bytes());
        write_frames(&p.frames, o);
        for (at, kind) in [(0x10, 2u16), (0xA0, 0xB), (0xB0, 0xA), (0xB8, 0xD), (0xBC, 7), (0xC0, 7), (0xC4, 9)] {
            put(o, at, &kind.to_le_bytes());
        }
        put(o, 0xA2, &[u8::from(p.motor_atom.enabled), p.motor_atom.axis]);
        put(o, 0xA4, &(PRISMATIC_INITIALIZED as u16).to_le_bytes());
        put(o, 0xA6, &(PRISMATIC_LAST_TARGET as u16).to_le_bytes());
        put(o, 0xA8, &p.motor_atom.target.to_le_bytes());
        put(o, 0xAC, &motor.to_le_bytes());
        put(o, 0xB2, &[u8::from(p.friction.enabled), p.friction.axis]);
        put(o, 0xB4, &p.friction.max_force.to_le_bytes());
        put(o, 0xBA, &[p.first_angular_axis, p.num_angular_axes]);
        put(o, 0xBE, &[p.locked_axes[0]]);
        put(o, 0xC2, &[p.locked_axes[1]]);
        put(o, 0xC6, &[p.limit.axis]);
        put(o, 0xC8, &p.limit.min.to_le_bytes());
        put(o, 0xCC, &p.limit.max.to_le_bytes());
    }

    /// The SET_LOCAL_TRANSFORMS atom's sixteen words a body (`+0x20`, `+0x60`), the w words 0.
    fn write_frames(f: &LocalFrames, o: &mut [u8]) {
        for (at, axes, pivot) in [(0x20, &f.axes_a, f.pivot_a), (0x60, &f.axes_b, f.pivot_b)] {
            for (i, v) in axes.iter().chain([&pivot]).enumerate() {
                for k in 0..4 {
                    let x = v.get(k).copied().unwrap_or(0.0);
                    o[at + 16 * i + 4 * k..][..4].copy_from_slice(&x.to_le_bytes());
                }
            }
        }
    }

    /// 0x008E05C0 (with its callee 0x008E0AF0): every byte the constructor writes, and every byte it leaves.
    #[test]
    fn fn_008e05c0_prismatic_new() {
        let v = load(include_str!("../../tests/fn_vectors/008e05c0.vec"), "0x008e05c0");
        for c in &v.cases {
            let mut port = c.inputs[0].clone();
            write_object(&Prismatic::new(), 0, &mut port);
            assert_eq!(port, c.outputs[0], "case {}", c.index);
        }
    }

    /// 0x008E0110: the two frames from a pivot, an axis and a perpendicular a body; no other byte written.
    #[test]
    fn fn_008e0110_set_in_body_space() {
        let v = load(include_str!("../../tests/fn_vectors/008e0110.vec"), "0x008e0110");
        for c in &v.cases {
            let [pa, pb, aa, ab, qa, qb] = [1, 2, 3, 4, 5, 6].map(|i| v3(&c.inputs[i], 0));
            let mut data = Prismatic::new();
            data.set_in_body_space(pa, pb, aa, ab, qa, qb);
            let mut port = c.inputs[0].clone();
            write_frames(&data.frames, &mut port);
            let inputs: Vec<&[u8]> = c.inputs.iter().map(Vec::as_slice).skip(1).collect();
            // The port's vectors have no fourth lane. In an axis the exe's is 0 times the factor: 0, or a NaN after a
            // NaN length; it is taken from the exe's once that holds.
            // Each lane's axis, the inputs that make it: the frame's own two, and both for the cross product.
            let unordered = |i: usize| (0..3).any(|k| float(&c.inputs[i], 4 * k).is_nan());
            for (at, axis, perp) in [(0x2C, 3, 3), (0x3C, 5, 5), (0x4C, 3, 5), (0x6C, 4, 4), (0x7C, 6, 6), (0x8C, 4, 6)] {
                let w = word(&c.outputs[0], at);
                assert!(w == 0 || (is_nan_bits(w) && (unordered(axis) || unordered(perp))), "case {}: the fourth lane +0x{at:X} {w:08X}", c.index);
                port[at..at + 4].copy_from_slice(&w.to_le_bytes());
            }
            assert_float_words(&port[0x20..0xA0], &c.outputs[0][0x20..0xA0], &inputs, c.index, "frames");
            assert_eq!((&port[..0x20], &port[0xA0..]), (&c.outputs[0][..0x20], &c.outputs[0][0xA0..]), "case {}: the rest", c.index);
        }
    }

    /// The joint the setters' tests work on: a slider between two fixed bodies.
    fn slider_joint(entities: &mut crate::hkp::entities::Entities) -> usize {
        let bodies = [0.0, 1.0].map(|x| {
            let motion = Motion::new_fixed([x, 0.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1);
            entities.add_body(crate::hkp::entity::RigidBody::new(motion, crate::hkp::narrowphase_scenes::material(), 0xFFFF_FFFF, 0xFFFF))
        });
        entities.create_joint(bodies[0], bodies[1], JointData::Prismatic(Prismatic::new()), 1)
    }

    /// 0x008E0430: the references of the new and the old motor, the data's slot, and the old one's end at 0.
    #[test]
    fn fn_008e0430_set_motor() {
        let v = load(include_str!("../../tests/fn_vectors/008e0430.vec"), "0x008e0430");
        let half = |b: &[u8], o: usize| u16::from_le_bytes([b[o], b[o + 1]]);
        for c in &v.cases {
            let (new, old) = (c.inputs[1].as_slice(), c.inputs[2].as_slice());
            let mut entities = crate::hkp::entities::Entities::default();
            let joint = slider_joint(&mut entities);
            let motor = |entities: &mut crate::hkp::entities::Entities, refs: u16| {
                let handle = entities.create_motor(PositionMotor::new(0.0, 0.0, 0.0, 0.0, 0.0, 0.0));
                entities.motors[handle].references = refs;
                handle
            };
            let old_handle = motor(&mut entities, half(old, 6));
            let new_handle = (!new.is_empty()).then(|| motor(&mut entities, half(new, 6)));
            let JointData::Prismatic(p) = &mut entities.joints[joint].data else { unreachable!() };
            // The data may hold no motor yet; the old block is then one nothing names, and stays as it was.
            let named = word(&c.inputs[0], 0xAC) != 0;
            p.motor = named.then_some(old_handle);
            entities.set_joint_motor(joint, 0, new_handle);
            let JointData::Prismatic(p) = entities.joints[joint].data else { unreachable!() };
            assert_eq!(p.motor, new_handle, "case {}", c.index);
            assert_eq!(word(&c.outputs[0], 0xAC) == 0, new_handle.is_none(), "case {}: the exe's slot", c.index);
            if let Some(h) = new_handle {
                assert_eq!(entities.motors[h].references, half(&c.outputs[1], 6), "case {}: the new one's", c.index);
            }
            // The exe destroys the old motor (one call, flag 1) exactly when its count reaches 0.
            let calls = v.calls(c.index as usize, 3).expect("calls");
            assert_eq!(entities.motors.get(old_handle).map(|m| m.references), Some(half(&c.outputs[2], 6)).filter(|&r| r != 0), "case {}: the old one's", c.index);
            assert_eq!(calls.len(), usize::from(named && half(&c.outputs[2], 6) == 0), "case {}", c.index);
            assert!(calls.iter().all(|k| k.args[1].word & 0xFF == 1), "case {}", c.index);
        }
    }

    /// 0x008E0580: the motor's and the friction's enable bytes, and the runtime's first four words for an instance in a
    /// world.
    #[test]
    fn fn_008e0580_set_motors_active() {
        let v = load(include_str!("../../tests/fn_vectors/008e0580.vec"), "0x008e0580");
        let mut cleared = 0;
        for c in &v.cases {
            let (data, instance, runtime) = (c.inputs[0].as_slice(), c.inputs[1].as_slice(), c.inputs[4].as_slice());
            let on = c.input_u32(2) != 0;
            let mut joint = Joint::new(0, 1, JointData::Prismatic(Prismatic::new()), 1);
            joint.island = (!instance.is_empty()).then_some(0);
            joint.runtime = Runtime(std::array::from_fn(|k| if 4 * k < runtime.len() { word(runtime, 4 * k) } else { 0 }));
            joint.set_motors_active(on);
            let JointData::Prismatic(p) = joint.data else { unreachable!() };
            let mut port = data.to_vec();
            (port[0xA2], port[0xB2]) = (u8::from(p.motor_atom.enabled), u8::from(p.friction.enabled));
            assert_eq!(port, c.outputs[0], "case {}: the data", c.index);
            let after: Vec<u8> = joint.runtime.0.iter().take(runtime.len() / 4).flat_map(|w| w.to_le_bytes()).collect();
            assert_eq!(after, c.outputs[1], "case {}: the runtime", c.index);
            cleared += usize::from(after != runtime);
        }
        assert!(cleared > 5);
    }

    /// 0x00419DA0: the data of a kind-7 record between two bodies, the whole 0xD0-byte object.
    #[test]
    fn fn_00419da0_from_record() {
        let v = load(include_str!("../../tests/fn_vectors/00419da0.vec"), "0x00419da0");
        for c in &v.cases {
            let (rec, a, b) = (c.inputs[0].as_slice(), c.inputs[1].as_slice(), c.inputs[2].as_slice());
            let record = PrismaticRecord { pivot: v3(rec, 0x0C), travel: [float(rec, 0x98), float(rec, 0x9C)], axis: v3(rec, 0xA0), perpendicular_a: v3(rec, 0xB8), perpendicular_b: v3(rec, 0xC4) };
            let transform = |m: &[u8]| -> Transform { std::array::from_fn(|k| float(m, 0xE0 + 4 * k)) };
            let data = Prismatic::from_record(&record, &transform(a), &transform(b));
            // The block is zero from the allocator; the builder writes its size at +4.
            let mut port = vec![0u8; 0xD0];
            write_object(&data, 0, &mut port);
            port[4..6].copy_from_slice(&0xD0u16.to_le_bytes());
            assert_float_words(&port, &c.outputs[1], &[rec, a, b], c.index, "data");
        }
    }

    /// 0x00A222B0: the row that takes one axis square to another, over two accumulators.
    #[test]
    fn fn_00a222b0_angular_equality_row() {
        let v = load(include_str!("../../tests/fn_vectors/00a222b0.vec"), "0x00a222b0");
        for c in &v.cases {
            let (p, q) = (c.inputs[0].as_slice(), c.inputs[1].as_slice());
            let block = |b: &[u8]| Accumulator { kind: AccumulatorKind::Fixed, matrix_is_identity: b[1] != 0, linear_velocity: [0.0; 4], angular_velocity: [0.0; 4], inv_inertia_and_mass: v4(b, 0x30), sum_linear_velocity: [0.0; 4], rotation: [v4(b, 0x50), v4(b, 0x60), v4(b, 0x70)] };
            let (a, b) = (block(&c.inputs[4]), block(&c.inputs[5]));
            let mut query = QueryIn::new(&World::default().solver_info, &Step { info: StepInfo { start_time: 0.0, end_time: 0.0, delta_time: 0.0, inv_delta_time: 0.0 }, global_accel_per_step: [0.0; 4], global_accel_per_substep: [0.0; 4], substep_delta_time: 0.0, substep_inv_delta_time: 0.0, time_reset: None });
            (query.rhs_factor, query.virt_mass_factor) = (float(q, 0x1C), float(q, 0x20));
            let body = |accumulator| JointBody { accumulator, axes: IDENTITY, translation: [0.0; 3] };
            let mut walk = Walk { q: &query, a: body(&a), b: body(&b), fa: IDENTITY, fb: IDENTITY, pa: [0.0; 3], pb: [0.0; 3], result: 0 };
            let mut schema = Vec::new();
            walk.angular_equality_row(v3(p, 0x10), v3(p, 0x00), v3(p, 0x20), &mut schema);
            let [SchemaRecord::Angular(row)] = schema.as_slice() else { panic!("{schema:?}") };
            let port: Vec<u8> = row.iter().flat_map(|x| x.to_le_bytes()).collect();
            assert_float_words(&port, &c.outputs[0], &[p, q, &c.inputs[4], &c.inputs[5]], c.index, "row");
        }
    }

    /// Words as bytes.
    fn bytes(words: &[u32]) -> Vec<u8> {
        words.iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    /// The live slider of the mid-mission dump (`20261021_chris-jacobs-mid-mission.dmp`): the data object `0x1CDCFB00`,
    /// shared by the two `ocoutpost_wallgate` instances, from its `PHY2` record `0x2201A2C0` and the first gate's body A
    /// (`0x1E427A00`, transform `+0xE0`). B was built where A is (the node translations are 0); since then both doors have
    /// moved. The port's constructor, builder and setters give the captured bytes wherever the exe writes, but the
    /// reference count (5 live), which is left out. The test itself supplies the motor's address, the motor-on call and
    /// the target -7; what it checks of the port is the constructor, the frames with pivot B's rounding residue and the
    /// limits.
    #[test]
    fn the_captured_slider_is_reproduced() {
        #[rustfmt::skip]
        let live = bytes(&[
            0x00B5_95A4, 0x0005_00D0, 0x0000_0000, 0x0000_0000, 0x8000_0002, 0x0000_0000, 0x8000_0000, 0x3F80_0000,
            0x0000_0000, 0x3F80_0000, 0x0000_0000, 0x0000_0000, 0x3F80_0000, 0x0000_0000, 0x0000_0000, 0x0000_0000,
            0x0000_0000, 0x0000_0000, 0xBF80_0000, 0x0000_0000, 0x0000_0000, 0x0000_0000, 0x0000_0000, 0x0000_0000,
            0x0000_0000, 0x3F80_0000, 0x0000_0000, 0x0000_0000, 0x3F80_0000, 0x0000_0000, 0x0000_0000, 0x0000_0000,
            0x0000_0000, 0x0000_0000, 0xBF80_0000, 0x0000_0000, 0x3807_75EC, 0x0000_0000, 0x38A9_9A3C, 0x0000_0000,
            0x0001_000B, 0x0044_0040, 0xC0E0_0000, 0x1CBE_A1F0, 0x0000_000A, 0x0000_0000, 0x0300_000D, 0x0001_0007,
            0x0002_0007, 0x0000_0009, 0xC0E0_0000, 0x8000_0000,
        ]);
        let record = PrismaticRecord { pivot: [0.0; 3], travel: [0.0, 7.0], axis: [0.0, 1.0, 0.0], perpendicular_a: [1.0, 0.0, 0.0], perpendicular_b: [1.0, 0.0, 0.0] };
        let body_a: Transform = [
            0x3440_0000, 0x0000_0000, 0x3F7F_FFFE, 0x0000_0000, 0x0000_0000, 0x3F80_0000, 0x0000_0000, 0x0000_0000,
            0xBF7F_FFFE, 0x0000_0000, 0x3440_0000, 0x0000_0000, 0x451E_B521, 0xC207_FFE3, 0x44BA_41E8, 0x0000_0000,
        ]
        .map(f32::from_bits);
        let mut data = Prismatic::from_record(&record, &body_a, &body_a);
        // The powered row: `0x8E0430`, `0x8E0580(.., 1)`, and the target `Object.OpenGate` wrote.
        data.motor = Some(0);
        let mut joint = Joint::new(0, 1, JointData::Prismatic(data), 1);
        joint.set_motors_active(true);
        let JointData::Prismatic(mut data) = joint.data else { unreachable!() };
        data.motor_atom.target = -7.0;
        // Zero where the exe writes nothing: the capture holds allocator residue there, masked off below.
        let mut port = vec![0u8; 0xD0];
        write_object(&data, 0x1CBE_A1F0, &mut port);
        let mut written = vec![0u8; 0xD0];
        write_object(&data, 0x1CBE_A1F0, &mut written);
        let mut filled = vec![0xFFu8; 0xD0];
        write_object(&data, 0x1CBE_A1F0, &mut filled);
        for k in (0..0xD0).filter(|&k| written[k] == filled[k] && !(6..8).contains(&k)) {
            assert_eq!(port[k], live[k], "+0x{k:X}");
        }
        // The block's size at +4, which the builder writes (as `fn_00419da0_from_record` has it).
        assert_eq!(live[4..6], 0x00D0u16.to_le_bytes());
    }

    /// 0x008E0480: the stream's sizes, with each count of locked angular axes (the exe's `+0` is 0, `+0x14` the
    /// stream's 0xC0; the port's [`ConstraintInfo`] has no field for them).
    #[test]
    fn fn_008e0480_prismatic_constraint_info() {
        let v = load(include_str!("../../tests/fn_vectors/008e0480.vec"), "0x008e0480");
        for c in &v.cases {
            assert!(c.inputs[0][0xBB] <= 3, "case {}: a count out of range", c.index);
            let data = Prismatic { num_angular_axes: c.inputs[0][0xBB], ..Prismatic::new() };
            let info = JointData::Prismatic(data).info();
            let out = c.outputs[0].as_slice();
            assert_eq!((word(out, 0), word(out, 0x14)), (0, 0xC0), "case {}", c.index);
            assert_eq!([word(out, 4), word(out, 8), word(out, 0xC)].map(|w| w as usize), [info.schema_bytes, info.solver_results, info.elem_temps], "case {}", c.index);
        }
    }

    /// 0x008E04A0: the runtime's size and its results.
    #[test]
    fn fn_008e04a0_prismatic_runtime_info() {
        let v = load(include_str!("../../tests/fn_vectors/008e04a0.vec"), "0x008e04a0");
        let data = JointData::Prismatic(Prismatic::new());
        for c in &v.cases {
            let out = c.outputs[0].as_slice();
            assert_eq!([word(out, 0), word(out, 4)].map(|w| w as usize), [data.runtime_bytes(), data.info().solver_results], "case {}", c.index);
        }
    }
}

/// The whole island step of one limited hinge against the exe over many steps: the exe runs its accumulator build,
/// walk, solver, export and integrator on its own state from one start, the port its own from the same start.
#[cfg(test)]
mod fn_vectors_joint_diverge {
    use super::*;
    use crate::hkp::integrate::{build_accumulator, integrate_from_solver};
    use crate::hkp::joint_gate::{parse, Object};
    use crate::hkp::solver::{export, solve, AccumulatorKind, ExportTargets};
    use crate::hkp::world::{Step, StepInfo, World};
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";
    const STEPS: usize = 45;
    /// The motion block's size, and the part of it the steps compare: `+0x08`..`+0x117`.
    const MOTION: usize = 0x118;

    fn words(b: &[u8]) -> Vec<u32> {
        b.as_chunks::<4>().0.iter().map(|w| u32::from_le_bytes(*w)).collect()
    }

    fn motion_of(w: &[u32]) -> Motion {
        let at = |o: usize| w[(o - 8) / 4];
        let f = |o: usize| f32::from_bits(w[(o - 8) / 4]);
        let v4 = |o: usize| [f(o), f(o + 4), f(o + 8), f(o + 12)];
        let mut m = Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0, 0, 0);
        [m.motion_type, m.deactivation_integrate_counter] = [at(8) as u8, (at(8) >> 8) as u8];
        m.deactivation_num_inactive_frames = [(at(8) >> 16) as u16, at(0xC) as u16];
        m.rotation = [v4(0x10), v4(0x20), v4(0x30)];
        [m.translation, m.com0, m.com1, m.rot0, m.rot1, m.com_local, m.delta_angle] = [v4(0x40), v4(0x50), v4(0x60), v4(0x70), v4(0x80), v4(0x90), v4(0xA0)];
        [m.object_radius, m.linear_damping, m.angular_damping] = [f(0xB0), f(0xB4), f(0xB8)];
        [m.max_linear_velocity, m.max_angular_velocity, m.deactivation_class] = [at(0xBC) as u8, (at(0xBC) >> 8) as u8, (at(0xBC) >> 16) as u8];
        [m.inertia_and_mass_inv, m.linear_velocity, m.angular_velocity] = [v4(0xC0), v4(0xD0), v4(0xE0)];
        m.deactivation_ref_position = [v4(0xF0), v4(0x100)];
        m.deactivation_ref_orientation = [at(0x110), at(0x114)];
        m
    }

    fn motion_words(m: &Motion) -> Vec<u32> {
        let mut w = vec![u32::from(m.motion_type) | u32::from(m.deactivation_integrate_counter) << 8 | u32::from(m.deactivation_num_inactive_frames[0]) << 16, u32::from(m.deactivation_num_inactive_frames[1])];
        let lanes = m.rotation.iter().chain([&m.translation, &m.com0, &m.com1, &m.rot0, &m.rot1, &m.com_local, &m.delta_angle]);
        w.extend(lanes.flatten().map(|x| x.to_bits()));
        w.extend([m.object_radius, m.linear_damping, m.angular_damping].map(f32::to_bits));
        w.push(u32::from(m.max_linear_velocity) | u32::from(m.max_angular_velocity) << 8 | u32::from(m.deactivation_class) << 16);
        let lanes = [&m.inertia_and_mass_inv, &m.linear_velocity, &m.angular_velocity].into_iter().chain(&m.deactivation_ref_position);
        w.extend(lanes.flatten().map(|x| x.to_bits()));
        w.extend(m.deactivation_ref_orientation);
        w
    }

    /// What one case's run showed: the largest pivot gap and vertical speed after a step, and at the last step.
    struct Run {
        gap: f32,
        speed: f32,
    }

    fn run(c: &mercs2_formats::fn_vectors::Case) -> Run {
        let input = |i: usize| words(&c.inputs[i]);
        let (stepinfo, s, q, atoms, start, fixed, mw, rt) = (input(0), input(2), input(3), input(4), input(9), input(12), input(13), input(14));
        let motion_bytes = &start[2..];
        assert_eq!(motion_bytes.len(), MOTION / 4 - 2, "case {}: the motion block", c.index);
        let mut motion = motion_of(motion_bytes);
        let f = |b: &[u32], o: usize| f32::from_bits(b[o / 4]);
        let v4 = |b: &[u32], o: usize| [f(b, o), f(b, o + 4), f(b, o + 8), f(b, o + 12)];
        let mut motors = Slab::default();
        let held = motors.insert(PositionMotor::new(f(&mw, 0x0C), f(&mw, 0x10), f(&mw, 0x14), f(&mw, 0x18), f(&mw, 0x1C), f(&mw, 0x20)));
        let data = parse("H", &Object::new(atoms[..0x32].to_vec()), &[Some(held)]);
        let query = QueryIn { sub_delta_time: f(&q, 0), micro_sub_delta_time: f(&q, 4), sub_inv_delta_time: f(&q, 8), frame_delta_time: f(&q, 0xC), frame_inv_delta_time: f(&q, 0x10), inv_num_steps: f(&q, 0x14), friction_max_factor: f(&q, 0x18), rhs_factor: f(&q, 0x1C), virt_mass_factor: f(&q, 0x20), friction_rhs_factor: f(&q, 0x24), tau: f(&q, 0x40), damping: f(&q, 0x44) };
        let mut si = World::default().solver_info;
        si.set_tau_and_damping(f(&s, 4), f(&s, 8));
        assert_eq!((si.one.to_bits(), si.damp_div_tau.to_bits(), si.integrate_velocity_factor[0].to_bits(), si.num_steps as u32), (s[0], s[0x50 / 4], s[0x30 / 4], s[0x114 / 4]), "case {}: the solver info is the world's", c.index);
        for (k, class) in si.deactivation_classes.iter().enumerate() {
            assert_eq!(class.slow_velocity.map(f32::to_bits), v4(&s, 0x64 + 0x1C * k).map(f32::to_bits), "case {}: class {k}", c.index);
        }
        let pivot = |m: &Motion, p: V3| {
            let r = rotate(&m.rotation.map(xyz), p);
            [0, 1, 2].map(|k| m.translation[k] + r[k])
        };
        let holder_axes: Axes = [0, 1, 2].map(|j| xyz(v4(&fixed, 0x10 * j)));
        let holder_at = xyz(v4(&fixed, 0x30));
        let frames = *data.frames();
        let anchor: V3 = std::array::from_fn(|k| holder_at[k] + rotate(&holder_axes, frames.pivot_a)[k]);
        let mut joint = Joint::new(0, 1, data, 1);
        joint.runtime = Runtime(std::array::from_fn(|k| rt[k]));
        let mut joints: Slab<Joint> = Slab::default();
        let handle = joints.insert(joint);
        let dt = f32::from_bits(stepinfo[2]);
        let mut info = StepInfo { start_time: f32::from_bits(stepinfo[0]), end_time: f32::from_bits(stepinfo[1]), delta_time: dt, inv_delta_time: f32::from_bits(stepinfo[3]) };
        let exe = words(&c.outputs[0]);
        assert_eq!(exe.len(), STEPS * MOTION / 4, "case {}: the steps' motions", c.index);
        let mut run = Run { gap: 0.0, speed: 0.0 };
        for step_index in 0..STEPS {
            let step = Step { info: StepInfo { ..info }, global_accel_per_step: [0.0; 4], global_accel_per_substep: v4(&s, 0x10), substep_delta_time: f(&s, 0x10C), substep_inv_delta_time: 0.0, time_reset: None };
            let mut acc = vec![Accumulator::fixed(), build_accumulator(&step.info, &mut motion)];
            let mut schema = Vec::new();
            {
                let joint = &mut joints[handle];
                let a = JointBody { accumulator: &acc[0], axes: holder_axes, translation: holder_at };
                build_joint(&joint.data, &mut joint.runtime, &motors, &query, a, JointBody::new(&acc[1], &motion), (0, 1), handle, &mut schema);
            }
            let mut elem = vec![0.0f32; schema.iter().map(SchemaRecord::elem_temps).sum()];
            solve(&si, &step, &schema, &mut acc, &mut elem);
            export(&si, &step, &elem, &schema, &acc, ExportTargets { managers: &mut Slab::default(), joints: &mut joints, chains: &mut Slab::default() });
            integrate_from_solver(&si, &step.info, &acc[1..], &mut [&mut motion]);
            let block = &exe[step_index * MOTION / 4..(step_index + 1) * MOTION / 4];
            for (k, (&p, &e)) in motion_words(&motion).iter().zip(&block[2..]).enumerate() {
                assert_eq!(p, e, "case {} step {}: motion +0x{:X}: port {p:08X} exe {e:08X}", c.index, step_index + 1, 8 + 4 * k);
            }
            let at = pivot(&motion, frames.pivot_b);
            let gap = (0..3).map(|k| (anchor[k] - at[k]).powi(2)).sum::<f32>().sqrt();
            run.gap = run.gap.max(gap);
            run.speed = run.speed.max(motion.linear_velocity[1].abs());
            info.start_time = st(ld(info.start_time) + ld(dt));
            info.end_time = st(ld(info.start_time) + ld(dt));
        }
        assert_eq!(joints[handle].runtime.0.to_vec(), words(&c.outputs[1]), "case {}: the joint's runtime after the last step", c.index);
        run
    }

    /// 0x8EDCF0, 0x00A1C940, 0x00A2F840, 0x00A3CE20 and 0x008EE2D0 in turn, 45 steps: the gate leaf of model
    /// 0x6307D65B on its fixed holder. The motion block and the runtime agree word for word. The leaf comes off its
    /// pivot at yaw 0 and 90 (cases 0, 1, 2, with the motor on 5, and at the captured worlds' steps and 1/30 s 8, 9,
    /// 11) and stays on it at yaw 135 and -45 (3, 4) and in the shipped placement, the builder's yaw 45 (6, 7, 10).
    #[test]
    fn fn_00a1c940_hinge_loop_over_45_steps() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/00a1c940_hinge_loop.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x00404000"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert_eq!(v.cases.len(), 12);
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every case returns");
        let runs: Vec<Run> = v.cases.iter().map(run).collect();
        for (k, r) in runs.iter().enumerate() {
            println!("case {k}: largest gap {} m, largest vertical speed {} m/s", r.gap, r.speed);
        }
        for k in [0, 1, 2, 5, 8, 9, 11] {
            assert!(runs[k].gap > 0.1 && runs[k].speed > 30.0, "case {k} diverges");
        }
        for k in [3, 4, 6, 7, 10] {
            assert!(runs[k].gap < 0.01 && runs[k].speed < 1.0, "case {k} holds");
        }
    }

    /// 0x00A19490 ([`Walk::ball_socket`]): the three rows, every word, over both values of each body's identity byte.
    #[test]
    fn fn_00a19490_ball_socket_rows() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/00a19490.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x00a19490"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(!v.cases.is_empty() && v.cases.iter().all(|c| c.end == End::Returned), "every case returns");
        let mut identity = std::collections::BTreeSet::new();
        for c in &v.cases {
            // The arguments' buffers: q, frame A, frame B, cursor, rows, accumulator A, accumulator B.
            let [q, fa, fb, a, b] = [0, 1, 2, 5, 6].map(|i| words(&c.inputs[i]));
            let f = |b: &[u32], o: usize| f32::from_bits(b[o / 4]);
            let v4 = |b: &[u32], o: usize| [f(b, o), f(b, o + 4), f(b, o + 8), f(b, o + 12)];
            let accumulator = |w: &[u32]| Accumulator { kind: AccumulatorKind::Dynamic { deactivation_class: 0 }, matrix_is_identity: w[0] & 0xFF00 != 0, linear_velocity: v4(w, 0x10), angular_velocity: v4(w, 0x20), inv_inertia_and_mass: v4(w, 0x30), sum_linear_velocity: v4(w, 0x40), rotation: [v4(w, 0x50), v4(w, 0x60), v4(w, 0x70)] };
            let (acc_a, acc_b) = (accumulator(&a), accumulator(&b));
            identity.insert((acc_a.matrix_is_identity, acc_b.matrix_is_identity));
            let query = QueryIn { rhs_factor: f(&q, 0x1C), virt_mass_factor: f(&q, 0x20), sub_delta_time: 0.0, micro_sub_delta_time: 0.0, sub_inv_delta_time: 0.0, frame_delta_time: 0.0, frame_inv_delta_time: 0.0, inv_num_steps: 0.0, friction_max_factor: 0.0, friction_rhs_factor: 0.0, tau: 0.0, damping: 0.0 };
            let body = |accumulator| JointBody { accumulator, axes: IDENTITY, translation: [0.0; 3] };
            let mut walk = Walk { q: &query, a: body(&acc_a), b: body(&acc_b), fa: IDENTITY, fb: IDENTITY, pa: xyz(v4(&fa, 0x30)), pb: xyz(v4(&fb, 0x30)), result: 0 };
            let mut schema = Vec::new();
            walk.ball_socket(&mut schema);
            let port: Vec<u32> = schema.iter().flat_map(|r| match r { SchemaRecord::Ball(r) => r.map(f32::to_bits), other => panic!("not a ball row: {other:?}") }).collect();
            let exe = words(&c.outputs[0]);
            assert_eq!((port.len(), exe.len(), walk.result), (36, 36, 24), "case {}: three rows", c.index);
            let snan = c.inputs.iter().any(|b| words(b).iter().any(|w| w & 0x7FC0_0000 == 0x7F80_0000 && w & 0x003F_FFFF != 0));
            for (k, (&p, &e)) in port.iter().zip(&exe).enumerate() {
                // The harness keeps a signalling NaN's bits through `fld` where an x87 quiets it, and an invalid
                // operation is `0xFFC00000` on the exe's x86 and `0x7FC00000` on arm64.
                let both_nan = f32::from_bits(p).is_nan() && f32::from_bits(e).is_nan();
                let (p, e) = if snan && both_nan { (p | 0x0040_0000, e | 0x0040_0000) } else { (p, e) };
                assert!(p == e || (e == 0xFFC0_0000 && p == 0x7FC0_0000), "case {}: word {k}: exe {e:08X} port {p:08X}", c.index);
            }
        }
        assert_eq!(identity.len(), 4, "both values of both identity bytes");
    }
}
