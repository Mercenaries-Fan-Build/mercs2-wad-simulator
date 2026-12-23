//! `hkpMotion` and its subclasses: the motion a rigid body carries at `hkpEntity` `+0xD0`, with the
//! `hkMotionState` at its `+0x10`. One struct holds the fields of every motion type; the type byte
//! at `+0x08` is data the constructor writes, and it selects the vtable ([`VTABLES`]), so a virtual
//! that differs between the classes dispatches on it. `hkpBoxMotion` (vtable `0xB5921C`) and
//! `hkpSphereMotion` (vtable `0xB58A4C`) are the two whose virtuals are here; a slot of another class
//! is refused with its address.
//!
//! Field offsets are the motion's (entity `+0xD0` + offset) and come from the `hkpMotion` /
//! `hkMotionState` reflection tables the executable ships (`0xCE0DF0`, `0xB91F30`). An `hkVector4` is
//! `[f32; 4]`, lanes x, y, z, w; a quaternion is (x, y, z, w). The rotation is stored as three columns:
//! R·v = col0·v.x + col1·v.y + col2·v.z.
//!
//! Every virtual here is x87 code ([`super::x87`]); where a formula below writes `f32(…)` the exe
//! stores a float, and nothing in between is rounded. Source: `step_and_integrate.md` §4 and
//! `s2/fork_motion.md` §4.1.1 for the box's impulses; the sphere's virtuals
//! ([`n9/sphere/sphere_inertia.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n9/sphere/sphere_inertia.md)
//! §A.3, §A.4), the constructors and the two placing virtuals are read from their disassembly at the
//! addresses given.

use super::shape::Transform;
use super::x87::{fadd, fdiv, fmul, fsqrt, fsub, ld, st};
use mercs2_core::glam::{Quat, Vec3};

/// `hkpMotion::MotionType` 2, `MOTION_SPHERE_INERTIA`: the byte the sphere constructor `0x8D5DF0` writes at
/// `+0x08` (`0x8D5E0C`).
pub const MOTION_SPHERE_INERTIA: u8 = 2;

/// `hkpMotion::MotionType` 3, `MOTION_STABILIZED_SPHERE_INERTIA`: the byte the stabilized-sphere
/// constructor `0x8D5E20` writes at `+0x08` (`0x8D5E3C`).
pub const MOTION_STABILIZED_SPHERE_INERTIA: u8 = 3;

/// `hkpMotion::MotionType` 4, `MOTION_BOX_INERTIA`: the byte the box constructor writes at `+0x08`
/// (`0x8F6068`).
pub const MOTION_BOX_INERTIA: u8 = 4;

/// `hkpMotion::MotionType` 5, `MOTION_STABILIZED_BOX_INERTIA`: the byte the stabilized-box
/// constructor `0x8F5FB0` writes at `+0x08` (`0x8F5FCA`).
pub const MOTION_STABILIZED_BOX_INERTIA: u8 = 5;

/// `hkpMotion::MotionType` 6, `MOTION_KEYFRAMED`: the byte the keyframed constructor `FUN_008F4740`
/// writes at `+0x08` (`0x8F478B`).
pub const MOTION_KEYFRAMED: u8 = 6;

/// `hkpMotion::MotionType` 7, `MOTION_FIXED`: the byte the fixed constructor writes at `+0x08`
/// (`0x8EF48A`).
pub const MOTION_FIXED: u8 = 7;

/// `hkpMotion::MotionType` 8, `MOTION_THIN_BOX_INERTIA`: the byte the thin-box constructor `0x8F5FE0`
/// writes at `+0x08` (`0x8F5FFA`).
pub const MOTION_THIN_BOX_INERTIA: u8 = 8;

/// `hkpMotion::MotionType` 9: the byte the `hkpCharacterMotion` constructor `0x8D5E50` writes at
/// `+0x08` (`0x8D5E6C`).
pub const MOTION_CHARACTER: u8 = 9;

/// `+0x09` when the body never deactivates: what the motion constructor writes when it is not asked
/// to deactivate (`0x8DF629`), and what the integrator keeps there (`0x8ED96D`).
pub const NEVER_DEACTIVATE: u8 = 0xFF;

/// The double 0.0 at `0xBEA968` the exe adds to a lane it copies through the x87 stack, and
/// multiplies the inverse mass by in the sphere's applyPointImpulse (`0x8F58DB`).
const ZERO: f64 = 0.0;

/// `f64 [0xBEB950]`, the constant term of the sweep's inverse-root estimate.
const SWEEP_START: f64 = 0.75;
/// `f64 [0xB149A0]`, the slope of that estimate.
const SWEEP_SLOPE: f64 = 0.125;
/// `f64 [0xBEA940]` and `f64 [0xBEA9F0]`: the Newton step's 0.5 and 1.5.
const SWEEP_HALF: f64 = 0.5;
const SWEEP_THREE_HALVES: f64 = 1.5;
/// `f32 [0xB1499C]`: the fraction at which the sweep's rotation passes from its first segment to its
/// second.
const SWEEP_SPLIT: f32 = 0.5;

/// The vtable slots whose function is not the same in the box, sphere, stabilized, thin-box and
/// character vtables (slots 3, 5–10 and 19–23; the vtable offset is 4·slot).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slot {
    /// Slot 3 (`+0x0C`) setMass.
    SetMass,
    /// Slot 5 (`+0x14`) getInertiaLocal.
    GetInertiaLocal,
    /// Slot 6 (`+0x18`) getInertiaWorld.
    GetInertiaWorld,
    /// Slot 7 (`+0x1C`) setInertiaLocal.
    SetInertiaLocal,
    /// Slot 8 (`+0x20`) setInertiaInvLocal.
    SetInertiaInvLocal,
    /// Slot 9 (`+0x24`) getInertiaInvLocal.
    GetInertiaInvLocal,
    /// Slot 10 (`+0x28`) getInertiaInvWorld.
    GetInertiaInvWorld,
    /// Slot 19 (`+0x4C`) applyPointImpulse.
    ApplyPointImpulse,
    /// Slot 20 (`+0x50`) applyAngularImpulse.
    ApplyAngularImpulse,
    /// Slot 21 (`+0x54`) applyForce(dt, force, point).
    ApplyForceAt,
    /// Slot 22 (`+0x58`) applyForce(dt, force).
    ApplyForce,
    /// Slot 23 (`+0x5C`) applyTorque(dt, torque).
    ApplyTorque,
}

/// The slot number of each [`Slot`], in its order.
const SLOT_NUMBERS: [u32; 12] = [3, 5, 6, 7, 8, 9, 10, 19, 20, 21, 22, 23];

/// The functions at [`SLOT_NUMBERS`] of `hkpSphereMotion` `0xB58A4C` and `hkpStabilizedSphereMotion`
/// `0xB58AB4`.
const SPHERE_SLOTS: [u32; 12] = [0x8DF370, 0x8F5570, 0x8F55D0, 0x8F5630, 0x8F56C0, 0x8F5730, 0x8F5780, 0x8F57D0, 0x8F5900, 0x8F59F0, 0x8F5960, 0x8F5A40];
/// Those of `hkpBoxMotion` `0xB5921C`, `hkpStabilizedBoxMotion` `0xB59284` and `hkpThinBoxMotion`
/// `0xB59364`.
const BOX_SLOTS: [u32; 12] = [0x8F6010, 0x8F6070, 0x8F62D0, 0x8F60F0, 0x8F61C0, 0x8F6150, 0x8F6210, 0x8F6480, 0x8F6670, 0x8F63E0, 0x8F6350, 0x8F6430];
/// Those of `hkpKeyframedRigidMotion` `0xB58C04` and `hkpFixedRigidMotion` `0xB592EC`.
const KEYFRAMED_SLOTS: [u32; 12] = [0x8F4640, 0x8F47E0, 0x8F4820, 0x8F4660, 0x8F4670, 0x8F4860, 0x8F48A0, 0x8F4690, 0x8F46A0, 0x8F46C0, 0x8F46B0, 0x8F46D0];
/// Those of `hkpCharacterMotion` `0xB58B1C`.
const CHARACTER_SLOTS: [u32; 12] = [0x8DF370, 0x8F5A90, 0x8F5AF0, 0x8F5B50, 0x8F5BE0, 0x8F5C50, 0x8F5CA0, 0x8F5CF0, 0x8F5E20, 0x8F5F10, 0x8F5E80, 0x8F5F60];

/// The vtable of each motion type, (type byte, vtable address, its functions at [`SLOT_NUMBERS`]),
/// read from the image. Which vtable a type byte has is the jump table `0x8DDDA4` of the entity
/// constructor `FUN_008DDB00`, which restores the embedded motion's vtable from the byte
/// (`0x8DDCCF`–`0x8DDD8F`), and each constructor's own store. No vtable belongs to a byte under 2 or
/// over 9.
const VTABLES: [(u8, u32, [u32; 12]); 8] = [
    (MOTION_SPHERE_INERTIA, 0xB58A4C, SPHERE_SLOTS),
    (MOTION_STABILIZED_SPHERE_INERTIA, 0xB58AB4, SPHERE_SLOTS),
    (MOTION_BOX_INERTIA, 0xB5921C, BOX_SLOTS),
    (MOTION_STABILIZED_BOX_INERTIA, 0xB59284, BOX_SLOTS),
    (MOTION_KEYFRAMED, 0xB58C04, KEYFRAMED_SLOTS),
    (MOTION_FIXED, 0xB592EC, KEYFRAMED_SLOTS),
    (MOTION_THIN_BOX_INERTIA, 0xB59364, BOX_SLOTS),
    (MOTION_CHARACTER, 0xB58B1C, CHARACTER_SLOTS),
];

/// A dynamic rigid body's motion: its transform, its swept transform between the start and the end of
/// the step, its mass properties, its velocities and its deactivation state.
#[derive(Clone, Debug, PartialEq)]
pub struct Motion {
    /// `+0x08` type.
    pub motion_type: u8,
    /// `+0x09` deactivationIntegrateCounter: counts the steps between deactivation samples;
    /// [`NEVER_DEACTIVATE`] stops them.
    pub deactivation_integrate_counter: u8,
    /// `+0x0A`, `+0x0C` deactivationNumInactiveFrames: bits 0–6 the inactive count of sample 0 and 1,
    /// bits 7–13 the count before, bits 14–15 the world's select flag.
    pub deactivation_num_inactive_frames: [u16; 2],
    /// `+0x10`, `+0x20`, `+0x30` motionState.transform.rotation: three columns, w lanes 0.
    pub rotation: [[f32; 4]; 3],
    /// `+0x40` motionState.transform.translation: the body's origin.
    pub translation: [f32; 4],
    /// `+0x50` sweptTransform.centerOfMass0: the centre of mass at the step's start, w the start time.
    pub com0: [f32; 4],
    /// `+0x60` sweptTransform.centerOfMass1: the centre of mass now, w the step's inverse length.
    pub com1: [f32; 4],
    /// `+0x70` sweptTransform.rotation0: the rotation at the step's start.
    pub rot0: [f32; 4],
    /// `+0x80` sweptTransform.rotation1: the rotation now.
    pub rot1: [f32; 4],
    /// `+0x90` sweptTransform.centerOfMassLocal: the centre of mass in the body's frame.
    pub com_local: [f32; 4],
    /// `+0xA0` deltaAngle: the last step's turn, w its angle.
    pub delta_angle: [f32; 4],
    /// `+0xB0` objectRadius.
    pub object_radius: f32,
    /// `+0xB4` linearDamping.
    pub linear_damping: f32,
    /// `+0xB8` angularDamping.
    pub angular_damping: f32,
    /// `+0xBC` maxLinearVelocity, an `hkUFloat8` index ([`super::ufloat8`]).
    pub max_linear_velocity: u8,
    /// `+0xBD` maxAngularVelocity, an `hkUFloat8` index.
    pub max_angular_velocity: u8,
    /// `+0xBE` deactivationClass: the world's [`super::DeactivationClass`] record it samples against.
    pub deactivation_class: u8,
    /// `+0xC0` inertiaAndMassInv: the inverse inertia about the body's x, y, z, and the inverse mass.
    /// A sphere motion's three inverse inertias are one value (`0x8F5630`, `0x8F56C0`).
    pub inertia_and_mass_inv: [f32; 4],
    /// `+0xD0` linearVelocity, world space.
    pub linear_velocity: [f32; 4],
    /// `+0xE0` angularVelocity, world space.
    pub angular_velocity: [f32; 4],
    /// `+0xF0`, `+0x100` deactivationRefPosition: the centre of mass at each sample's last reset, w the
    /// highest energy since.
    pub deactivation_ref_position: [[f32; 4]; 2],
    /// `+0x110`, `+0x114` deactivationRefOrientation: rot1 at each sample's last reset, packed
    /// (`0xA06EA0`).
    pub deactivation_ref_orientation: [u32; 2],
}

impl Motion {
    /// `hkpBoxMotion(position, rotation)` (`0x8F6030`) at `position` turned by the unit quaternion
    /// `rotation`: the motion constructor `0x8DF590` without deactivation (`push 0` at `0x8F6035`),
    /// then the box's vtable, inertiaAndMassInv (1, 1, 1, 1) and type 4.
    ///
    /// The base constructor zeroes both velocities, the damping and the deactivation state, sets the
    /// integrate counter to [`NEVER_DEACTIVATE`], and initialises the motion state (`0xA071D0`):
    /// com0 = com1 = (position, 0), rot0 = rot1 = rotation, comLocal = 0 (`0xA06F60`), the rotation
    /// matrix from the quaternion (`0x88D070`), translation = position, deltaAngle = 0,
    /// objectRadius = 1.
    ///
    /// The three bytes `+0xBC`, `+0xBD`, `+0xBE` are not written by either constructor; the rigid
    /// body that owns the motion sets them, so they are the caller's.
    pub fn new(position: [f32; 4], rotation: [f32; 4], max_linear_velocity: u8, max_angular_velocity: u8, deactivation_class: u8) -> Motion {
        Motion {
            motion_type: MOTION_BOX_INERTIA,
            deactivation_integrate_counter: NEVER_DEACTIVATE,
            deactivation_num_inactive_frames: [0, 0],
            rotation: quat_to_matrix(rotation),
            translation: position,
            com0: [position[0], position[1], position[2], 0.0],
            com1: [position[0], position[1], position[2], 0.0],
            rot0: rotation,
            rot1: rotation,
            com_local: [0.0; 4],
            delta_angle: [0.0; 4],
            object_radius: 1.0,
            linear_damping: 0.0,
            angular_damping: 0.0,
            max_linear_velocity,
            max_angular_velocity,
            deactivation_class,
            inertia_and_mass_inv: [1.0; 4],
            linear_velocity: [0.0; 4],
            angular_velocity: [0.0; 4],
            deactivation_ref_position: [[0.0; 4]; 2],
            deactivation_ref_orientation: [0, 0],
        }
    }

    /// `hkpFixedRigidMotion(position, rotation)` (`FUN_008EF470`, vtable `0xB592EC`; its vtable store
    /// is SecuROM-spliced at `0x8EF484` into the gadget `0x5484C8`): the keyframed constructor
    /// `FUN_008F4740`, which is the motion constructor `0x8DF590` without deactivation followed by
    /// inertiaAndMassInv = 0 and type 6, then type 7. The motion has the same layout as the box's;
    /// [`MOTION_FIXED`] at `+0x08` tells them apart. `+0xBC`..`+0xBE` are the caller's, as for
    /// [`Self::new`].
    pub fn new_fixed(position: [f32; 4], rotation: [f32; 4], max_linear_velocity: u8, max_angular_velocity: u8, deactivation_class: u8) -> Motion {
        Motion {
            motion_type: MOTION_FIXED,
            inertia_and_mass_inv: [0.0; 4],
            ..Motion::new(position, rotation, max_linear_velocity, max_angular_velocity, deactivation_class)
        }
    }

    /// `hkpKeyframedRigidMotion(position, rotation)` (`FUN_008F4740`, vtable `0xB58C04`): the motion constructor
    /// `0x8DF590` without deactivation, inertiaAndMassInv = 0 and type [`MOTION_KEYFRAMED`] at `+0x08` (`0x8F478B`).
    /// [`Self::new_fixed`] is this motion with the type then set to [`MOTION_FIXED`].
    pub fn new_keyframed(position: [f32; 4], rotation: [f32; 4], max_linear_velocity: u8, max_angular_velocity: u8, deactivation_class: u8) -> Motion {
        Motion { motion_type: MOTION_KEYFRAMED, ..Motion::new_fixed(position, rotation, max_linear_velocity, max_angular_velocity, deactivation_class) }
    }

    /// The motion-state copy `0x6B2590(dst = motion + 0x10; src)`: the rotation (`0x41F2C0`, 0x30 bytes), the translation
    /// (`+0x30`..`+0x3C`), the swept transform and centre of mass (`0x6B2650`, 0x50 bytes at `+0x40`), the delta angle,
    /// object radius and both dampings (`+0x90`..`+0xA8`) and the three bytes `+0xAC`..`+0xAE`, which are motion
    /// `+0xBC`..`+0xBE`. The type, the counter, the inactive counts, the inverse mass and inertia, the velocities and
    /// the deactivation reference are not touched.
    pub fn copy_state_from(&mut self, src: &Motion) {
        self.rotation = src.rotation;
        self.translation = src.translation;
        self.com0 = src.com0;
        self.com1 = src.com1;
        self.rot0 = src.rot0;
        self.rot1 = src.rot1;
        self.com_local = src.com_local;
        self.delta_angle = src.delta_angle;
        self.object_radius = src.object_radius;
        self.linear_damping = src.linear_damping;
        self.angular_damping = src.angular_damping;
        self.max_linear_velocity = src.max_linear_velocity;
        self.max_angular_velocity = src.max_angular_velocity;
        self.deactivation_class = src.deactivation_class;
    }

    /// The motion's vtable address and its function at `slot`, by the type byte ([`VTABLES`]). A byte
    /// with no vtable is refused: no constructor writes it.
    fn virtual_function(&self, slot: Slot) -> (u32, u32) {
        let t = self.motion_type;
        let (_, vtable, functions) = VTABLES
            .iter()
            .find(|v| v.0 == t)
            .unwrap_or_else(|| panic!("hkpMotion: motion type {t} has no vtable (the entity constructor's table 0x8DDDA4 covers types 2..9); slot {} was called on it", SLOT_NUMBERS[slot as usize]));
        (*vtable, functions[slot as usize])
    }

    /// The hard error of a virtual whose function for this motion's type is not ported.
    fn not_ported(&self, slot: Slot) -> ! {
        let (vtable, function) = self.virtual_function(slot);
        let n = SLOT_NUMBERS[slot as usize];
        panic!("hkpMotion: motion type {} calls {slot:?} through vtable 0x{vtable:X} slot {n} (+0x{:02X}), which is 0x{function:X}; that function is not ported", self.motion_type, 4 * n);
    }

    /// The body's origin and rotation (`+0x40`, `+0x80`).
    pub fn transform(&self) -> (Vec3, Quat) {
        let (t, q) = (self.translation, self.rot1);
        (Vec3::new(t[0], t[1], t[2]), Quat::from_xyzw(q[0], q[1], q[2], q[3]))
    }

    /// The centre of mass now (`+0x60`).
    pub fn center_of_mass(&self) -> Vec3 {
        Vec3::new(self.com1[0], self.com1[1], self.com1[2])
    }

    /// The linear velocity (`+0xD0`).
    pub fn linear_velocity(&self) -> Vec3 {
        let v = self.linear_velocity;
        Vec3::new(v[0], v[1], v[2])
    }

    /// The angular velocity (`+0xE0`).
    pub fn angular_velocity(&self) -> Vec3 {
        let w = self.angular_velocity;
        Vec3::new(w[0], w[1], w[2])
    }

    /// The inverse inertia about the body's x, y, z (`+0xC0`..`+0xC8`).
    pub fn inertia_inv_local(&self) -> Vec3 {
        let i = self.inertia_and_mass_inv;
        Vec3::new(i[0], i[1], i[2])
    }

    /// getMass (`FUN_008DF470`): 0 for an inverse mass of 0, else f32(1 / invMass).
    pub fn mass(&self) -> f32 {
        let inv = self.inertia_and_mass_inv[3];
        if inv == 0.0 {
            0.0
        } else {
            st(1.0 / ld(inv))
        }
    }

    /// setMass (slot 3). The box's `0x8F6010`: setMassInv(f32(1 / mass)), with no test of the mass.
    /// The sphere's `0x8DF370` (the `hkpMotion` base's): setMassInv(0.0) when the mass equals 0
    /// (`fucom; test ah, 0x44; jp`, so not for a NaN), else setMassInv(f32(1 / mass)).
    pub fn set_mass(&mut self, mass: f32) {
        match self.virtual_function(Slot::SetMass).1 {
            0x8F6010 => self.set_mass_inv(st(1.0 / ld(mass))),
            0x8DF370 => self.set_mass_inv(if mass == 0.0 { 0.0 } else { st(1.0 / ld(mass)) }),
            _ => self.not_ported(Slot::SetMass),
        }
    }

    /// setMassInv (slot 4, `0x8DF4A0`).
    pub fn set_mass_inv(&mut self, inv: f32) {
        self.inertia_and_mass_inv[3] = inv;
    }

    /// getInertiaLocal (slot 5). The sphere's `0x8F5570`: a 3×4 matrix of zeros with
    /// [0][0] = [1][1] = [2][2] = f32(1 / invI.x). The box's `0x8F6070`: zeros with [0][0] =
    /// f32(1 / invI.x), [1][1] = f32(1 / invI.y), [2][2] = f32(1 / invI.z) (x87 `fdivr`, each stored
    /// as a float). The keyframed and fixed motions' `0x8F47E0`: all zeros.
    pub fn get_inertia_local(&self) -> [[f32; 4]; 3] {
        match self.virtual_function(Slot::GetInertiaLocal).1 {
            0x8F5570 => diagonal_matrix(st(1.0 / ld(self.inertia_and_mass_inv[0]))),
            0x8F6070 => {
                let i = self.inertia_and_mass_inv;
                let mut m = [[0.0f32; 4]; 3];
                for k in 0..3 {
                    m[k][k] = st(1.0 / ld(i[k]));
                }
                m
            }
            0x8F47E0 => [[0.0f32; 4]; 3],
            _ => self.not_ported(Slot::GetInertiaLocal),
        }
    }

    /// getInertiaWorld (slot 6). The sphere's `0x8F55D0`, the same code as its slot 5: no rotation.
    /// The box's `0x8F62D0` is not ported.
    pub fn get_inertia_world(&self) -> [[f32; 4]; 3] {
        match self.virtual_function(Slot::GetInertiaWorld).1 {
            0x8F55D0 => diagonal_matrix(st(1.0 / ld(self.inertia_and_mass_inv[0]))),
            _ => self.not_ported(Slot::GetInertiaWorld),
        }
    }

    /// setInertiaLocal (slot 7) for the diagonal (I00, I11, I22) of the 3×4 inertia; the inverse mass
    /// is kept. The box's `0x8F60F0`: `+0xC0`..`+0xC8` = f32(1 / each). The sphere's `0x8F5630`:
    /// t = (I11 < I00) ? I00 : I11, then t = (I22 < t) ? t : I22 (`fcom; test ah, 5; jp`, so an
    /// unordered pair takes the later one); all three lanes = f32(1 / t) when t > 0, else 0.0
    /// (`test ah, 0x41; jne`: 0 for t ≤ 0 and for a NaN).
    pub fn set_inertia_local(&mut self, diagonal: [f32; 3]) {
        match self.virtual_function(Slot::SetInertiaLocal).1 {
            0x8F60F0 => {
                for (k, i) in diagonal.into_iter().enumerate() {
                    self.inertia_and_mass_inv[k] = st(1.0 / ld(i));
                }
            }
            0x8F5630 => {
                let [a, b, c] = diagonal;
                let t = if b < a { a } else { b };
                let t = if c < t { t } else { c };
                let inv = if t > 0.0 { st(1.0 / ld(t)) } else { 0.0 };
                self.inertia_and_mass_inv[..3].copy_from_slice(&[inv; 3]);
            }
            _ => self.not_ported(Slot::SetInertiaLocal),
        }
    }

    /// setInertiaInvLocal (slot 8) for the diagonal of the 3×4 inverse inertia; the inverse mass is
    /// kept. The box's `0x8F61C0`: copied. The sphere's `0x8F56C0`: t = (b > a) ? a : b, then
    /// t = (c > t) ? t : c (`fcom; test ah, 0x41; jne`, so an unordered pair takes the later one), in
    /// all three lanes, with no test of its sign.
    pub fn set_inertia_inv_local(&mut self, diagonal: [f32; 3]) {
        match self.virtual_function(Slot::SetInertiaInvLocal).1 {
            0x8F61C0 => self.inertia_and_mass_inv[..3].copy_from_slice(&diagonal),
            0x8F56C0 => {
                let [a, b, c] = diagonal;
                let t = if b > a { a } else { b };
                let t = if c > t { t } else { c };
                self.inertia_and_mass_inv[..3].copy_from_slice(&[t; 3]);
            }
            _ => self.not_ported(Slot::SetInertiaInvLocal),
        }
    }

    /// getInertiaInvLocal (slot 9). The sphere's `0x8F5730`: a 3×4 matrix of zeros with
    /// [0][0] = [1][1] = [2][2] = invI.x. The box's `0x8F6150` is not ported.
    pub fn get_inertia_inv_local(&self) -> [[f32; 4]; 3] {
        match self.virtual_function(Slot::GetInertiaInvLocal).1 {
            0x8F5730 => diagonal_matrix(self.inertia_and_mass_inv[0]),
            _ => self.not_ported(Slot::GetInertiaInvLocal),
        }
    }

    /// getInertiaInvWorld (slot 10). The sphere's `0x8F5780`, the same code as its slot 9: no
    /// rotation. The box's `0x8F6210` is not ported.
    pub fn get_inertia_inv_world(&self) -> [[f32; 4]; 3] {
        match self.virtual_function(Slot::GetInertiaInvWorld).1 {
            0x8F5780 => diagonal_matrix(self.inertia_and_mass_inv[0]),
            _ => self.not_ported(Slot::GetInertiaInvWorld),
        }
    }

    /// setLinearVelocity (slot 16, `0x8DF4D0`): four lanes copied.
    pub fn set_linear_velocity(&mut self, v: [f32; 4]) {
        self.linear_velocity = v;
    }

    /// setAngularVelocity (slot 17, `0x8DF500`): four lanes copied.
    pub fn set_angular_velocity(&mut self, w: [f32; 4]) {
        self.angular_velocity = w;
    }

    /// applyLinearImpulse (slot 18, `0x8DF530`): v_i = f32(J_i·invMass + v_i) on all four lanes.
    pub fn apply_linear_impulse(&mut self, impulse: [f32; 4]) {
        let m = ld(self.inertia_and_mass_inv[3]);
        for (v, j) in self.linear_velocity.iter_mut().zip(impulse) {
            *v = st(fadd(fmul(ld(j), m), ld(*v)));
        }
    }

    /// applyPointImpulse (slot 19). The box's `0x8F6480`: the linear part as slot 18, then
    /// ω += R·(invI ∘ Rᵀ·((p − com1) × J)).
    ///
    /// The sphere's `0x8F57D0`: the linear part as slot 18 (`0x8F57D9`–`0x8F582E`), r = f32(p − com1)
    /// and c = r × J rounded as the box's (`0x8F5834`–`0x8F588F`), then with no rotation
    /// ω_k = f32(invI_k·c_k + ω_k) for x, y, z and ω.w = f32(invMass·0.0 + ω.w) (the double at
    /// `0xBEA968`, `0x8F58D5`–`0x8F58E7`).
    pub fn apply_point_impulse(&mut self, impulse: [f32; 4], point: [f32; 4]) {
        let function = self.virtual_function(Slot::ApplyPointImpulse).1;
        if function != 0x8F6480 && function != 0x8F57D0 {
            self.not_ported(Slot::ApplyPointImpulse);
        }
        self.apply_linear_impulse(impulse);
        let r = [0, 1, 2].map(|k| st(fsub(ld(point[k]), ld(self.com1[k]))));
        let j = impulse.map(ld);
        let (rx, ry, rz) = (ld(r[0]), ld(r[1]), ld(r[2]));
        let c = [st(fsub(fmul(ry, j[2]), fmul(rz, j[1]))), st(fsub(fmul(rz, j[0]), fmul(rx, j[2]))), st(fsub(fmul(rx, j[1]), fmul(ry, j[0])))];
        if function == 0x8F6480 {
            self.add_world_inverse_inertia_times(c);
        } else {
            let inv = self.inertia_and_mass_inv.map(ld);
            for (k, c) in c.into_iter().enumerate() {
                self.angular_velocity[k] = st(fadd(fmul(inv[k], ld(c)), ld(self.angular_velocity[k])));
            }
            self.angular_velocity[3] = st(fadd(fmul(inv[3], ZERO), ld(self.angular_velocity[3])));
        }
    }

    /// applyAngularImpulse (slot 20). The box's `0x8F6670`: ω += R·(invI ∘ Rᵀ·J). J's three lanes are
    /// copied through float slots first.
    ///
    /// The sphere's `0x8F5900`: ω_k = f32(invI_k·J_k + ω_k) for x, y, z, with no rotation, and
    /// ω.w = f32(invMass·J.w + ω.w): the fourth lane of inertiaAndMassInv is the inverse mass
    /// (`0x8F5942`–`0x8F5951`).
    pub fn apply_angular_impulse(&mut self, impulse: [f32; 4]) {
        match self.virtual_function(Slot::ApplyAngularImpulse).1 {
            0x8F6670 => self.add_world_inverse_inertia_times([impulse[0], impulse[1], impulse[2]]),
            0x8F5900 => {
                for k in 0..4 {
                    self.angular_velocity[k] = st(fadd(fmul(ld(self.inertia_and_mass_inv[k]), ld(impulse[k])), ld(self.angular_velocity[k])));
                }
            }
            _ => self.not_ported(Slot::ApplyAngularImpulse),
        }
    }

    /// applyForce(dt, force, point) (slot 21, the box's `0x8F63E0` and the sphere's `0x8F59F0`):
    /// J = f32(dt·f) on four lanes, then slot 19 through the vtable.
    pub fn apply_force_at(&mut self, dt: f32, force: [f32; 4], point: [f32; 4]) {
        match self.virtual_function(Slot::ApplyForceAt).1 {
            0x8F63E0 | 0x8F59F0 => self.apply_point_impulse(force.map(|f| st(fmul(ld(dt), ld(f)))), point),
            _ => self.not_ported(Slot::ApplyForceAt),
        }
    }

    /// applyForce(dt, force) (slot 22, the box's `0x8F6350` and the sphere's `0x8F5960`):
    /// t_i = f32(f_i·dt), v_i = f32(invMass·t_i + v_i).
    pub fn apply_force(&mut self, dt: f32, force: [f32; 4]) {
        match self.virtual_function(Slot::ApplyForce).1 {
            0x8F6350 | 0x8F5960 => {
                let m = ld(self.inertia_and_mass_inv[3]);
                for (v, f) in self.linear_velocity.iter_mut().zip(force) {
                    let t = st(fmul(ld(f), ld(dt)));
                    *v = st(fadd(fmul(m, ld(t)), ld(*v)));
                }
            }
            _ => self.not_ported(Slot::ApplyForce),
        }
    }

    /// applyTorque(dt, torque) (slot 23, the box's `0x8F6430` and the sphere's `0x8F5A40`):
    /// J = f32(dt·τ) on four lanes, then slot 20 through the vtable.
    pub fn apply_torque(&mut self, dt: f32, torque: [f32; 4]) {
        match self.virtual_function(Slot::ApplyTorque).1 {
            0x8F6430 | 0x8F5A40 => self.apply_angular_impulse(torque.map(|t| st(fmul(ld(dt), ld(t))))),
            _ => self.not_ported(Slot::ApplyTorque),
        }
    }

    /// Steps 4–7 of the box's slot 19 (`0x8F6543`–`0x8F665F`), shared with its slot 20:
    /// l_k = f32(invI_k · f32((col_k.y·c.y + col_k.x·c.x) + col_k.z·c.z)),
    /// w_j = f32((col1_j·l.y + col0_j·l.x) + col2_j·l.z), ω_j = f32(w_j + ω_j), ω.w = f32(ω.w + 0.0).
    fn add_world_inverse_inertia_times(&mut self, c: [f32; 3]) {
        let col = self.rotation;
        let c = c.map(ld);
        let l = [0, 1, 2].map(|k| {
            let rt = st(fadd(fadd(fmul(ld(col[k][1]), c[1]), fmul(ld(col[k][0]), c[0])), fmul(ld(col[k][2]), c[2])));
            st(fmul(ld(self.inertia_and_mass_inv[k]), ld(rt)))
        });
        let l = l.map(ld);
        for (j, omega) in self.angular_velocity.iter_mut().take(3).enumerate() {
            let w = st(fadd(fadd(fmul(ld(col[1][j]), l[1]), fmul(ld(col[0][j]), l[0])), fmul(ld(col[2][j]), l[2])));
            *omega = st(fadd(ld(w), ld(*omega)));
        }
        self.angular_velocity[3] = st(fadd(ld(self.angular_velocity[3]), ZERO));
    }

    /// The velocity of the body's material at the world point `p` (`FUN_00412710`, called on the
    /// entity; SSE, so `f32` throughout): v + ω × (p − com1), w = v.w. The order of the final "+ v"
    /// adds is the decomp's.
    pub fn point_velocity(&self, p: [f32; 4]) -> [f32; 4] {
        let (v, w) = (self.linear_velocity, self.angular_velocity);
        let r = [p[0] - self.com1[0], p[1] - self.com1[1], p[2] - self.com1[2]];
        [(w[1] * r[2] - w[2] * r[1]) + v[0], (w[2] * r[0] - w[0] * r[2]) + v[1], (w[0] * r[1] - w[1] * r[0]) + v[2], v[3]]
    }

    /// setPosition (slot 12, `0x8DF3E0` → `0x897F30`): deltaAngle = 0, translation = p,
    /// com0.xyz = p + R·comLocal (w kept), com1 = (com0.xyz, 0), rot0 = rot1. The rotation is kept.
    pub fn set_position(&mut self, p: [f32; 4]) {
        self.delta_angle = [0.0; 4];
        self.translation = p;
        self.place_center_of_mass(p);
        self.rot0 = self.rot1;
    }

    /// setPositionAndRotation (slot 14, `0x8DF420` → `0x897CA0`): deltaAngle = 0, rot0 = rot1 = q,
    /// R from q (`0x88D070`), translation = p, com0.xyz = p + R·comLocal (w kept),
    /// com1 = (com0.xyz, 0).
    pub fn set_position_and_rotation(&mut self, p: [f32; 4], q: [f32; 4]) {
        self.delta_angle = [0.0; 4];
        self.rot0 = q;
        self.rot1 = q;
        self.rotation = quat_to_matrix(q);
        self.translation = p;
        self.place_center_of_mass(p);
    }

    /// `FUN_00896B00(motionState, time, out)` (x87): the body's transform at `time` of its sweep. The
    /// fraction is u = f32((time − com0.w) · com1.w), one store, then [`Motion::swept_transform`].
    pub fn transform_at(&self, time: f32) -> Transform {
        self.swept_transform(st(fmul(fsub(ld(time), ld(self.com0[3])), ld(self.com1[3]))))
    }

    /// `FUN_00896E60(motionState, time, dt, out)` (x87): the body's transform `dt` after `time`. The
    /// fraction is u = f32(f32(f32(time − com0.w) + dt) · com1.w), a store after each operation
    /// (`0x896E74`, `0x896E7F`, `0x896E8A`), so it differs from [`Motion::transform_at`] at dt = 0 when
    /// time − com0.w is not a float. The rest is [`Motion::swept_transform`].
    pub fn transform_after(&self, time: f32, dt: f32) -> Transform {
        let elapsed = st(fsub(ld(time), ld(self.com0[3])));
        let later = st(fadd(ld(elapsed), ld(dt)));
        self.swept_transform(st(fmul(ld(later), ld(self.com1[3]))))
    }

    /// What `0x896B00` and `0x896E60` do after their fraction `u` (`0x896E8E`..`0x8971C6`; the same
    /// operations at `0x896B1B`..`0x896E53`).
    ///
    /// The rotation is a two-segment blend through m, the sum rot0 + rot1 scaled by one step of an
    /// inverse square root: d = f32(|sum|²), a = f32(0.75 − 0.125·d), r = f32((1.5 − ((0.5·d)·a)·a)·a),
    /// m = f32(sum·r) (the constants `0xBEB950`, `0xB149A0`, `0xBEA940`, `0xBEA9F0`). With v = 2u: below
    /// u = 0.5 (`0xB1499C`; ordered) q = v·m + f32(1 − v)·rot0, otherwise, with s = f32(v − 1),
    /// q = f32(1 − s)·m + s·rot1. q is normalised by f32(1 / f32(√|q|²)) (`_CIsqrt`), by 0 when |q|² is
    /// 0, and gives the columns (`0x88D070`). The translation is com0·f32(1 − u) + com1·u, stored, less
    /// R·comLocal; its w lane has 0 subtracted (`0xBEA968`).
    fn swept_transform(&self, u: f32) -> Transform {
        let (rot0, rot1) = (self.rot0, self.rot1);
        let sum: [f32; 4] = core::array::from_fn(|k| st(fadd(ld(rot1[k]), ld(rot0[k]))));
        let [x, y, z, w] = sum.map(ld);
        let d = ld(st(fadd(fmul(w, w), fadd(fadd(fmul(y, y), fmul(x, x)), fmul(z, z)))));
        let a = ld(st(fsub(SWEEP_START, fmul(d, SWEEP_SLOPE))));
        let half = fmul(d, SWEEP_HALF);
        let r = ld(st(fmul(fsub(SWEEP_THREE_HALVES, fmul(fmul(half, a), a)), a)));
        let mid = sum.map(|c| ld(st(fmul(ld(c), r))));

        let v = fadd(ld(u), ld(u));
        let blend: [f32; 4] = if ld(u) < ld(SWEEP_SPLIT) {
            let v = ld(st(v));
            let from = ld(st(fsub(1.0, v)));
            core::array::from_fn(|k| st(fadd(fmul(v, mid[k]), fmul(from, ld(rot0[k])))))
        } else {
            let s = ld(st(fsub(v, 1.0)));
            let from = ld(st(fsub(1.0, s)));
            core::array::from_fn(|k| st(fadd(fmul(from, mid[k]), fmul(s, ld(rot1[k])))))
        };

        let [bx, by, bz, bw] = blend.map(ld);
        let n = st(fadd(fadd(fadd(fmul(by, by), fmul(bx, bx)), fmul(bz, bz)), fmul(bw, bw)));
        let inv = if ld(n) == 0.0 { 0.0 } else { st(fdiv(1.0, ld(st(fsqrt(n))))) };
        let q = blend.map(|c| st(fmul(ld(inv), ld(c))));
        let col = quat_to_matrix(q);

        let from = ld(st(fsub(1.0, ld(u))));
        let u = ld(u);
        let mut t: [f32; 4] = core::array::from_fn(|k| st(fadd(fmul(ld(self.com0[k]), from), fmul(ld(self.com1[k]), u))));
        t[3] = st(fadd(fmul(u, ld(self.com1[3])), fmul(from, ld(self.com0[3]))));

        let [cx, cy, cz] = [ld(self.com_local[0]), ld(self.com_local[1]), ld(self.com_local[2])];
        let c = col.map(|c| c.map(ld));
        let offset = [
            st(fadd(fmul(c[2][0], cz), fadd(fmul(c[1][0], cy), fmul(c[0][0], cx)))),
            st(fadd(fadd(fmul(c[1][1], cy), fmul(c[0][1], cx)), fmul(c[2][1], cz))),
            st(fadd(fmul(c[2][2], cz), fadd(fmul(c[1][2], cy), fmul(c[0][2], cx)))),
        ];
        for k in 0..3 {
            t[k] = st(fsub(ld(t[k]), ld(offset[k])));
        }
        t[3] = st(fsub(ld(t[3]), ZERO));

        let mut out = [0.0f32; 16];
        for (k, lanes) in col.iter().chain(std::iter::once(&t)).enumerate() {
            out[4 * k..4 * k + 4].copy_from_slice(lanes);
        }
        out
    }

    /// The common tail of slots 12 and 14 (`0x897D92`–`0x897DE3`, `0x897FE8`–`0x89804F`). The exe
    /// saves com0.w, writes f32(p.w + 0.0) there, copies com0 to com1, then puts the saved com0.w back
    /// and zeroes com1.w; what is left is com0.w kept and com1.w = 0.
    fn place_center_of_mass(&mut self, p: [f32; 4]) {
        let r = self.rotated_com_local();
        self.com0 = [st(ld(p[0]) + ld(r[0])), st(ld(r[1]) + ld(p[1])), st(ld(p[2]) + ld(r[2])), self.com0[3]];
        self.com1 = [self.com0[0], self.com0[1], self.com0[2], 0.0];
    }

    /// R·comLocal as the motion code rounds it, comLocal's lanes copied through float slots first:
    /// lane j = f32((col1_j·c.y + col0_j·c.x) + col2_j·c.z) (`0x897D38`–`0x897D8E`; the integrator's
    /// transform rebuild `0x8ED893` has the same grouping).
    pub(crate) fn rotated_com_local(&self) -> [f32; 3] {
        let col = self.rotation;
        let c = [ld(self.com_local[0]), ld(self.com_local[1]), ld(self.com_local[2])];
        [0, 1, 2].map(|j| st((ld(col[1][j]) * c[1] + ld(col[0][j]) * c[0]) + ld(col[2][j]) * c[2]))
    }
}

/// The 3×4 matrix the sphere's inertia getters write (`0x8F558A`–`0x8F55B8`): twelve zeros, then `d`
/// at `+0x00`, `+0x14` and `+0x28`.
fn diagonal_matrix(d: f32) -> [[f32; 4]; 3] {
    [[d, 0.0, 0.0, 0.0], [0.0, d, 0.0, 0.0], [0.0, 0.0, d, 0.0]]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body() -> Motion {
        let mut m = Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2);
        m.set_mass(8000.0);
        m.set_inertia_inv_local([1.0e-5, 2.0e-5, 1.0e-4]);
        m.com_local = [0.0, 0.5, 0.0, 0.0];
        // A quarter turn about +Y: the body's +X is the world's −Z.
        let h = std::f32::consts::FRAC_1_SQRT_2;
        m.set_position_and_rotation([10.0, 0.0, 0.0, 0.0], [0.0, h, 0.0, h]);
        m
    }

    /// `0x8930B0`'s lanes: a difference of exactly epsilon is equal and one ulp more is not, in every
    /// column and the translation; the w lanes do not count; a NaN difference is not equal.
    #[test]
    fn approximately_equal_transforms_compare_x_y_z_within_epsilon() {
        let eps = f32::from_bits(0x3C23_D70A);
        let above = f32::from_bits(eps.to_bits() + 1);
        let a: crate::hkp::shape::Transform = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
        assert!(transform_approximately_equal(&a, &a, eps));
        for k in [0, 1, 2, 4, 5, 6, 8, 9, 10, 12, 13, 14] {
            let mut b = a;
            for (v, equal) in [(eps, true), (-eps, true), (above, false), (-above, false), (f32::NAN, false)] {
                b[k] = v;
                assert_eq!(transform_approximately_equal(&a, &b, eps), equal, "lane {k} at {v}");
            }
        }
        let mut b = a;
        for k in [3, 7, 11, 15] {
            b[k] = 50.0;
        }
        assert!(transform_approximately_equal(&a, &b, eps), "the w lanes do not count");
    }

    /// `0x88D4F0` executed from the exe's bytes (the notes repo's `character_proxy/gates/gate_matrix_to_quat.py`
    /// on the clean-load capture's `_CIsqrt` import): 4817 rotations (random, near 180° about each axis,
    /// yaws, the identity, chosen diagonals, non-orthonormal matrices, NaN and ±inf entries) give the
    /// exe's quaternion bit for bit.
    #[test]
    fn matrix_to_quat_equals_the_exes_on_4817_rotations() {
        let table = include_str!("gate_data/character_proxy/matrix_to_quat.tsv");
        let hex = |s: &str| u32::from_str_radix(s, 16).unwrap_or_else(|e| panic!("{s}: {e}"));
        let mut n = 0;
        for line in table.lines().filter(|l| !l.starts_with('#') && !l.is_empty()) {
            let t: Vec<&str> = line.split('\t').collect();
            let w: Vec<f32> = t[1].split(',').map(|s| f32::from_bits(hex(s))).collect();
            let want: Vec<u32> = t[2].split(',').map(hex).collect();
            let r = [[w[0], w[1], w[2], w[3]], [w[4], w[5], w[6], w[7]], [w[8], w[9], w[10], w[11]]];
            assert_eq!(matrix_to_quat(&r).map(f32::to_bits).to_vec(), want, "{line}");
            n += 1;
        }
        assert_eq!(n, 4817);
    }

    /// Placed, the centre of mass is the origin plus the turned comLocal, com1's w is 0, and the
    /// rotation's columns are the turned axes.
    #[test]
    fn placing_lays_the_centre_of_mass_on_the_turned_offset() {
        let m = body();
        assert_eq!(m.com1, [10.0, 0.5, 0.0, 0.0]);
        assert!((Vec3::from_slice(&m.rotation[0][..3]) - Vec3::new(0.0, 0.0, -1.0)).length() < 1e-6, "{:?}", m.rotation);
        assert_eq!(m.rot0, m.rot1);
        assert_eq!(m.delta_angle, [0.0; 4]);
    }

    /// An impulse through the centre of mass only moves it; one off it turns the body about the world
    /// axis its inverse inertia gives, through the stored rotation.
    #[test]
    fn impulses_through_and_off_the_centre_of_mass() {
        let mut m = body();
        m.apply_point_impulse([0.0, 800.0, 0.0, 0.0], [10.0, 0.5, 0.0, 0.0]);
        assert!((m.linear_velocity()[1] - 0.1).abs() < 1e-6 && m.angular_velocity() == Vec3::ZERO, "{m:?}");
        // At +1 world Z of the centre, an upward impulse turns about world −X, which is the body's −Z:
        // inverse inertia 1e-4, so ω = (−800·1e-4, 0, 0).
        m.apply_point_impulse([0.0, 800.0, 0.0, 0.0], [10.0, 0.5, 1.0, 0.0]);
        assert!((m.angular_velocity() - Vec3::new(-0.08, 0.0, 0.0)).length() < 1e-6, "{:?}", m.angular_velocity());
        let mut n = body();
        n.apply_angular_impulse([0.0, 0.0, -800.0, 0.0]);
        assert!((n.angular_velocity() - Vec3::new(0.0, 0.0, -0.008)).length() < 1e-6, "{:?}", n.angular_velocity());
    }

    /// The material's velocity at a point is v + ω × (p − com1).
    #[test]
    fn the_point_velocity_adds_the_turning() {
        let mut m = body();
        m.set_linear_velocity([1.0, 0.0, 0.0, 0.0]);
        m.set_angular_velocity([0.0, 2.0, 0.0, 0.0]);
        assert_eq!(m.point_velocity([10.0, 0.5, 1.0, 0.0]), [3.0, 0.0, 0.0, 0.0]);
    }

    /// The sphere's setMass answers a mass of 0 with an inverse mass of 0 (`0x8DF370`); the box's has
    /// no such test and stores 1/0 (`0x8F6010`).
    #[test]
    fn the_zero_mass_guard_is_the_spheres_alone() {
        let mut sphere = Motion { motion_type: MOTION_SPHERE_INERTIA, ..body() };
        sphere.set_mass(0.0);
        assert_eq!(sphere.inertia_and_mass_inv[3].to_bits(), 0);
        let mut boxed = body();
        boxed.set_mass(0.0);
        assert_eq!(boxed.inertia_and_mass_inv[3], f32::INFINITY);
    }

    /// A sphere turns about the world axis of the impulse whatever its rotation, by its one inverse
    /// inertia; the same impulse on the box of [`body`] goes through the stored rotation.
    #[test]
    fn a_sphere_turns_without_its_rotation() {
        let mut m = Motion { motion_type: MOTION_SPHERE_INERTIA, ..body() };
        m.set_inertia_local([40.0, 50.0, 25.0]);
        assert_eq!(m.inertia_and_mass_inv[..3], [0.02f32; 3]);
        m.apply_angular_impulse([100.0, 0.0, 0.0, 8000.0]);
        assert_eq!(m.angular_velocity, [2.0, 0.0, 0.0, 1.0]);
    }

    /// A virtual of a class whose function is not ported names the vtable, the slot and the function.
    #[test]
    #[should_panic(expected = "motion type 7 calls SetMass through vtable 0xB592EC slot 3 (+0x0C), which is 0x8F4640")]
    fn a_fixed_motions_set_mass_is_refused() {
        Motion::new_fixed([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1).set_mass(1.0);
    }

    /// The box's inertia getters are refused by their addresses.
    #[test]
    #[should_panic(expected = "motion type 4 calls GetInertiaInvWorld through vtable 0xB5921C slot 10 (+0x28), which is 0x8F6210")]
    fn a_box_motions_world_inverse_inertia_is_refused() {
        body().get_inertia_inv_world();
    }
}

/// `f64 [0xBEA990]` = 1.0 and `f64 [0xBEA940]` = 0.5, the constants of [`matrix_to_quat`].
const M2Q_ONE: f64 = 1.0;
const M2Q_HALF: f64 = 0.5;

/// `hkQuaternion::set(const hkRotation&)` `0x88D4F0` (x87; ESI = the rotation's three columns), which
/// the shape phantom's constructor reaches through `0x88D690`. m(r, c) is column c's lane r.
/// - trace = F((m00 + m11) + m22). When trace > 0 (`fcom; test ah, 0x41; jne`, so 0 and NaN take the
///   other path): s = F(√F(trace + 1)); f = F(0.5 / s); x = F(f·(m21 − m12)), y = F((m02 − m20)·f),
///   z = F(f·(m10 − m01)), w = F(0.5·s), each difference unrounded.
/// - Else i = 1 when m00 < m11, then i = 2 when m_ii < m22 (ordered compares; NaN keeps i); j, k the
///   next two of (1, 2, 0) after i; s = F(√F((m_ii − (m_kk + m_jj)) + 1)); f = F(0.5 / s);
///   q_i = F(0.5·s), w = F(f·(m_kj − m_jk)), q_j = F((m_ij + m_ji)·f), q_k = F(f·(m_ik + m_ki)).
/// The square root is `_CIsqrt` (thunk `0x9EE730`) at the x87 precision; every operation keeps the x87
/// NaN rule ([`fadd`] and its kin, the operands in the listing's order).
pub(crate) fn matrix_to_quat(r: &[[f32; 4]; 3]) -> [f32; 4] {
    let m = |row: usize, col: usize| ld(r[col][row]);
    let trace = st(fadd(fadd(m(0, 0), m(1, 1)), m(2, 2)));
    if ld(trace) > 0.0 {
        let s = ld(st(fsqrt(st(fadd(ld(trace), M2Q_ONE)))));
        let f = ld(st(fdiv(M2Q_HALF, s)));
        return [st(fmul(fsub(m(2, 1), m(1, 2)), f)), st(fmul(fsub(m(0, 2), m(2, 0)), f)), st(fmul(f, fsub(m(1, 0), m(0, 1)))), st(fmul(s, M2Q_HALF))];
    }
    const NEXT: [usize; 3] = [1, 2, 0];
    let mut i = 0;
    if m(0, 0) < m(1, 1) {
        i = 1;
    }
    if m(i, i) < m(2, 2) {
        i = 2;
    }
    let (j, k) = (NEXT[i], NEXT[NEXT[i]]);
    let s = ld(st(fsqrt(st(fadd(fsub(m(i, i), fadd(m(k, k), m(j, j))), M2Q_ONE)))));
    let f = ld(st(fdiv(M2Q_HALF, s)));
    let mut q = [0.0f32; 4];
    q[i] = st(fmul(s, M2Q_HALF));
    q[3] = st(fmul(fsub(m(k, j), m(j, k)), f));
    q[j] = st(fmul(fadd(m(i, j), m(j, i)), f));
    q[k] = st(fmul(f, fadd(m(i, k), m(k, i))));
    q
}

/// The rotation matrix of a quaternion (`0x88D070`, x87): three columns with w lanes 0. Each product
/// is stored as a float; in the three diagonal entries the inner sum is not.
pub(crate) fn quat_to_matrix(q: [f32; 4]) -> [[f32; 4]; 3] {
    let [qx, qy, qz, qw] = q;
    let (x2, y2, z2) = (qx + qx, qy + qy, qz + qz);
    let (xx, xy, xz) = (qx * x2, qx * y2, qx * z2);
    let (yy, yz, zz) = (qy * y2, qy * z2, qz * z2);
    let (wx, wy, wz) = (qw * x2, qw * y2, qw * z2);
    let one_minus = |a: f32, b: f32| st(1.0 - (ld(a) + ld(b)));
    [
        [one_minus(zz, yy), xy + wz, xz - wy, 0.0],
        [xy - wz, one_minus(zz, xx), wx + yz, 0.0],
        [xz + wy, yz - wx, one_minus(xx, yy), 0.0],
    ]
}

/// hkTransform::isApproximatelyEqual `0x8930B0(this = a; other = b, epsilon)`: the rotation's
/// `0x893C20` over the three columns, then the translation, each a lane mask of
/// F(|F(a − b)|) ≤ epsilon (x87 compares: a NaN difference fails), of which only x, y and z count
/// (`and eax, 0xE; cmp al, 0xE` at `0x893D0B`, `0x893DEF`, `0x893EC8` and `0x8931AE`).
pub fn transform_approximately_equal(a: &super::shape::Transform, b: &super::shape::Transform, epsilon: f32) -> bool {
    let near = |k: usize| st(fsub(ld(a[k]), ld(b[k]))).abs() <= epsilon;
    [0, 4, 8, 12].iter().all(|&c| (c..c + 3).all(near))
}

#[cfg(test)]
mod fn_vectors {
    use super::{matrix_to_quat, quat_to_matrix};
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// The little-endian word at `off` of a captured buffer.
    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// A signalling single: exponent all ones, fraction not zero, top fraction bit clear.
    fn is_snan(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 && bits & 0x0040_0000 == 0
    }

    /// A NaN's bits with the top fraction bit set; any other value unchanged (the x87 `fld` quiets a signalling NaN).
    fn quieted(bits: u32) -> u32 {
        if bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 {
            bits | 0x0040_0000
        } else {
            bits
        }
    }

    /// The NaN an invalid operation gives on the two machines (main, 2026-12-22): the exe's x86 indefinite `0xFFC00000`
    /// against the port's arm64 default NaN `0x7FC00000`. Only that exact pair is equal.
    fn invalid_nan_pair(exe: u32, port: u32) -> bool {
        exe == 0xFFC0_0000 && port == 0x7FC0_0000
    }

    /// The four lanes at `off` of a captured buffer must equal the port's bit for bit, or on a signalling-NaN row after
    /// [`quieted`] on both sides; the pair of [`invalid_nan_pair`] is equal too.
    fn check_lanes(exe: &[u8], off: usize, port: &[f32], case: u32, snan: bool) {
        let norm = |b: u32| if snan { quieted(b) } else { b };
        for (k, lane) in port.iter().enumerate() {
            let (p, e) = (norm(lane.to_bits()), norm(word(exe, off + 4 * k)));
            assert!(p == e || invalid_nan_pair(e, p), "case {case} matrix lane {k} at +{off:#x}: exe {e:#010x} port {p:#010x}");
        }
    }

    /// `0x88D070`, `quat_to_matrix` (run as its own item): the three columns at +0, +0x10 and +0x20 of `out`, each four
    /// lanes with w `+0`. Every returned row compares bit for bit; a row with a signalling-NaN input compares after
    /// [`quieted`] on both sides.
    #[test]
    fn fn_0088d070_quat_to_matrix() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/0088d070.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x0088d070"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!((ok.len(), v.cases.len() - ok.len()), (276, 0));
        for c in ok {
            let q: [f32; 4] = core::array::from_fn(|k| f32::from_bits(word(&c.inputs[1], 4 * k)));
            let m = quat_to_matrix(q);
            let snan = (0..4).any(|k| is_snan(word(&c.inputs[1], 4 * k)));
            for (col, lanes) in m.iter().enumerate() {
                check_lanes(&c.outputs[0], 16 * col, lanes, c.index, snan);
            }
        }
    }

    /// `0x88D690` (the forwarder) and `0x88D4F0` (the quaternion it calls), run as one item: `matrix_to_quat`
    /// (`hkQuaternion::set(const hkRotation&)`). The rotation is three columns of four lanes at +0, +0x10 and +0x20
    /// of the input; the quaternion is four lanes at +0 of `out`. Every returned row compares bit for bit; a row with
    /// a signalling-NaN input compares after [`quieted`] on both sides.
    #[test]
    fn fn_0088d690_matrix_to_quat() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/0088d690.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x0088d690"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!((ok.len(), v.cases.len() - ok.len()), (352, 0));
        for c in ok {
            let m: [[f32; 4]; 3] = core::array::from_fn(|col| core::array::from_fn(|row| f32::from_bits(word(&c.inputs[1], 16 * col + 4 * row))));
            let q = matrix_to_quat(&m);
            let snan = (0..12).any(|k| is_snan(word(&c.inputs[1], 4 * k)));
            check_lanes(&c.outputs[0], 0, &q, c.index, snan);
        }
    }
}
