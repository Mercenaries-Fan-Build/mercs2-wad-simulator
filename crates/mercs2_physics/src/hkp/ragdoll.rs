//! A person's ragdoll as pc-v10 builds it from the shipped model `0xB9BAC8B5` (`FUN_0043D800`, the build slot
//! `+0x120` of the owner class `0xBA9E00`): twelve bodies and the eleven joints between them.
//!
//! ```text
//! FUN_0043D800
//!   FUN_0041B0D0         the bodies, from the model's PHY2 records (super::body), quality 3, layer 20, motion type 5
//!                        (its third argument is the physics system they go into, 0x43DA38)
//!   0x41A1D0             a joint per PHY2 joint record: kind 4 → 0x418760, kind 5 → 0x4194F0
//!   0x9463A0             the joint's motor(s)
//!   FUN_00889D10         each joint's pivot in its body moved to that body's origin, the other side following
//!   0x24BB8F0(20.0)      the mass of Bone_Spine2's body (0x43DDEB; the callee runs in the SecuROM VM)
//!   FUN_0094B9F0(1.5)    the inertias evened out along the joint tree (FUN_0094B6E0)
//!   per body             max velocities 50 m/s and 4 rad/s (0x43DE69, 0x43DE87), damping 0.3 / 0.4
//!                        (+0x184, +0x188), setMotionType 5 (FUN_008D50D0)
//! ```
//!
//! The exe makes this once a process (`[0x1175070]`) and clones the bodies for every further person; [`RagdollTemplate`]
//! is that template and [`RagdollTemplate::instance`] the clone. `mercs2_engine`'s `ragdoll_template_is_the_captured_one`
//! builds it from the shipped bytes and compares it with the template in the mid-mission capture.
//!
//! Departure: the exe's people share the template's joint data and motors, so one man's switch between limp and powered
//! writes everybody's; here every person holds his own.

use mercs2_formats::phy2_wrapper::JointRecord;

use super::body::{build_bodies, BuildArgs, EnableBits, ModelPhysics, SystemGroups, IDENTITY_MATRIX};
use super::entity::RigidBody;
use super::joint::{rotate, Axes, JointData, LimitedHinge, LocalFrames, PositionMotor, Ragdoll};
use super::motion::{Motion, MOTION_FIXED, MOTION_KEYFRAMED, MOTION_STABILIZED_BOX_INERTIA};
use super::shape::RootShape;
use super::ufloat8;
use super::x87::{ld, st};
use super::{EntityListener, HavokWorld};

/// The model `FUN_0043D800` asks the MESH registry for (`0x43D81B`).
pub const RAGDOLL_MODEL: u32 = 0xB9BA_C8B5;
/// `pandemic_hash_m2("Bone_Hips")` and `("Bone_Spine2")`: the root, and the body whose mass is replaced.
pub const BONE_HIPS: u32 = 0x24C5_009C;
const BONE_SPINE2: u32 = 0x66A2_6CFF;
/// `f32 [0xB9B980]`.
const SPINE_MASS: f32 = 20.0;
/// `f32 [0xB9C650]`: the largest ratio of a body's inertia to the one it had.
const INERTIA_RATIO: f32 = 1.5;
/// `f32 [0xB984AC]`, `[0xB97744]`.
const MAX_LINEAR_VELOCITY: f32 = 50.0;
const MAX_ANGULAR_VELOCITY: f32 = 4.0;
/// `f32 [0xB9B688]` and `[0xBA8724]`.
const LINEAR_DAMPING: f32 = 0.3;
const ANGULAR_DAMPING: f32 = 0.4;
/// The layer record `FUN_0043D800` builds (`0x43D93E`..): slot `+0x08` 20, every other −1.
const LAYER_RECORD: [Option<i32>; 8] = [Some(-1), Some(-1), Some(20), Some(-1), Some(-1), Some(-1), Some(-1), Some(-1)];
/// `f32 [0xD69BA0]` = π/180.
const DEGREE: f32 = f32::from_bits(0x3C8E_FA35);
/// The filter word of a person's bodies that are in no world: layer 20, group 0 (every idle person of the mid-mission
/// capture; the template's hold the group its build drew, 9). Layer 20 does not meet layer 20, so the group changes no pair.
const PERSON_FILTER: u32 = 20;

/// A motor as the template build makes it: minForce the constructor's (`0x8DF700`: `[0xB59524]`), then the five words
/// `[0x198D82C]`, `[0xB9852C]`, `[0xB9B664]` twice, `[0xBBB99C]`.
fn template_motor() -> PositionMotor {
    PositionMotor::new(-1_000_000.0, 0.0, 0.8, 1.0, 1.0, 0.5)
}

/// One body of the template.
pub struct TemplateBody {
    /// The name hash of its bone.
    pub bone: u32,
    /// The body its joint holds it to; `None` for the root.
    pub parent: Option<usize>,
    pub motion: Motion,
    pub friction: f32,
    pub allowed_penetration_depth: f32,
    pub quality_type: u16,
    shape: RootShape,
}

/// The joint of a body to its parent, as built (no motors).
pub struct TemplateJoint {
    pub body: usize,
    pub parent: usize,
    pub data: JointData,
}

/// The process's template `[0x1175070]`.
pub struct RagdollTemplate {
    pub bodies: Vec<TemplateBody>,
    pub joints: Vec<TemplateJoint>,
}

type V3 = [f32; 3];

fn axes_of(m: &Motion) -> Axes {
    m.rotation.map(|c| [c[0], c[1], c[2]])
}

fn origin_of(m: &Motion) -> V3 {
    [m.translation[0], m.translation[1], m.translation[2]]
}

/// `0x88EA10(out; T, p)`: ((m1·y + m0·x) + m2·z) + t per lane, rounded once (the lane z adds its x and y products the
/// other way round).
fn to_world(axes: &Axes, t: V3, p: V3) -> V3 {
    [0, 1, 2].map(|k| st(((ld(axes[1][k]) * ld(p[1]) + ld(axes[0][k]) * ld(p[0])) + ld(axes[2][k]) * ld(p[2])) + ld(t[k])))
}

/// The inverse transform `0x8931E0` of (axes, t): the transposed rotation, and −t turned by it.
fn inverse(axes: &Axes, t: V3) -> (Axes, V3) {
    let r: Axes = [0, 1, 2].map(|c| [axes[0][c], axes[1][c], axes[2][c]]);
    (r, rotate(&r, t.map(|x| -x)))
}

/// `0x4194F0`: the ragdoll joint of `j` between body A and body B.
pub(super) fn ragdoll_joint(j: &JointRecord, a: &Motion, b: &Motion) -> Ragdoll {
    let (ra, rb) = (axes_of(a), axes_of(b));
    let (inv, inv_t) = inverse(&rb, origin_of(b));
    let into_b = |v: V3| rotate(&inv, rotate(&ra, v));
    let pivot_b = to_world(&inv, inv_t, to_world(&ra, origin_of(a), j.pivot));
    let mut r = Ragdoll::new();
    r.set_in_body_space((j.pivot, j.plane_axis, j.twist_axis), (pivot_b, into_b(j.plane_axis), into_b(j.twist_axis)));
    let radians = |d: f32| d * DEGREE;
    (r.twist.min_angle, r.twist.max_angle) = (radians(j.twist[0]), radians(j.twist[1]));
    (r.plane.min_angle, r.plane.max_angle) = (radians(j.plane[0]), radians(j.plane[1]));
    r.set_asymmetric_cone(-0.0 - radians(j.cone[1]), -0.0 - radians(j.cone[0]));
    if j.friction != 0.0 {
        r.friction.max_torque = j.friction;
    }
    r
}

/// `0x418760` with limits (`+0x5C` set): the hinge of `j`, about its axis negated.
pub(super) fn hinge_joint(j: &JointRecord, a: &Motion, b: &Motion) -> LimitedHinge {
    let (ra, rb) = (axes_of(a), axes_of(b));
    let (ta, tb) = (origin_of(a), origin_of(b));
    let mut h = LimitedHinge::new();
    h.set_in_world_space((&ra, ta), (&rb, tb), to_world(&ra, ta, j.pivot), rotate(&ra, j.hinge_axis.map(|x| -0.0 - x)));
    h.limit.min_angle = (j.hinge[1] - j.hinge[0]) * DEGREE;
    h.limit.max_angle = j.hinge[1] * DEGREE;
    h.friction.max_torque = j.friction;
    h
}

/// The part of `FUN_00889D10` that leaves a mark in the capture: every joint's pivot in body A is A's origin, and the one in
/// B the same point (INFERRED from the eleven joints of the capture, whose pivots the records hold within 1.1e-6 m of it;
/// the function's reordering has nothing to do, the bodies are in the joints' order already).
fn align_pivot(f: &mut LocalFrames, a: &Motion, b: &Motion) {
    let (inv, inv_t) = inverse(&axes_of(b), origin_of(b));
    f.pivot_a = [0.0; 3];
    f.pivot_b = to_world(&inv, inv_t, origin_of(a));
}

/// `FUN_0094B6E0(constraints, root, ratio)`: each body's inertia diagonal raised so that it carries the bodies hanging
/// from it: no element under max(largest child, min(sum of the children, ratio · own largest)). `open` are the joints not
/// walked yet; the answer is the share the body hands its own parent.
fn even_inertias(bodies: &mut [TemplateBody], open: &mut Vec<(usize, usize)>, root: usize, ratio: f32) -> f32 {
    let mut children = Vec::new();
    for i in (0..open.len()).rev() {
        let (a, b) = open[i];
        let other = if a == root {
            b
        } else if b == root {
            a
        } else {
            continue;
        };
        open.swap_remove(i);
        children.push(other);
    }
    let (mut sum, mut largest) = (0.0f32, 0.0f32);
    for &c in children.iter().rev() {
        let i = even_inertias(bodies, open, c, ratio);
        sum = st(ld(i) + ld(sum));
        if largest < i {
            largest = i;
        }
    }
    let m = &mut bodies[root].motion;
    if matches!(m.motion_type, MOTION_FIXED | MOTION_KEYFRAMED) {
        return 0.0;
    }
    let local = m.get_inertia_local();
    let mut diagonal = [local[0][0], local[1][1], local[2][2]];
    let own = diagonal[0].max(diagonal[1]).max(diagonal[2]);
    if sum == 0.0 {
        return own;
    }
    let cap = st(ld(own) * ld(ratio));
    let floor = cap.min(sum).max(largest);
    for d in &mut diagonal {
        if *d < floor {
            *d = floor;
        }
    }
    m.set_inertia_local(diagonal);
    cap.min(st(ld(own) + ld(sum))).max(floor)
}

impl RagdollTemplate {
    /// The template from the model's `PHY2` records, as `FUN_0043D800` builds it with the identity matrix. The joint kinds
    /// 3, 7, 8 and 9 (`0x418B80`, `0x419DA0`, `0x419990`) and a hinge without limits (`0x8E5D80`) are errors: the model
    /// has none.
    pub fn build(model: &ModelPhysics) -> Result<RagdollTemplate, String> {
        let nodes = &model.records.nodes;
        let words = nodes.iter().map(|n| (n.hier_index.max(0) as usize >> 5) + 1).max().unwrap_or(1);
        let mut counter = 0u16;
        let args = BuildArgs {
            matrix: IDENTITY_MATRIX,
            layer_record: LAYER_RECORD,
            quality: 3,
            extra_shape: None,
            subsystem_bits: 0,
            owner_merges: false,
            enable: EnableBits { words: vec![u32::MAX; words] },
            quality_promotion: false,
            layer_global: 30,
            stabilized: true,
            two_pass: false,
        };
        let (built, _) = build_bodies(model, &args, SystemGroups::Allocate { counter: &mut counter })?;
        let place = |n: usize| built.iter().position(|b| b.node == n);
        let mut joints = Vec::new();
        for (k, b) in built.iter().enumerate() {
            let Some(j) = nodes[b.node].joint else { continue };
            let j = &model.records.joints[j];
            let parent = j.other.and_then(place).ok_or_else(|| format!("0x41A1D0: the joint of bone 0x{:08X} names no body", nodes[b.node].hash))?;
            let (ma, mb) = (&b.body.motion, &built[parent].body.motion);
            let mut data = match (j.kind, j.limited) {
                (4, true) => JointData::LimitedHinge(hinge_joint(j, ma, mb)),
                (5, _) => JointData::Ragdoll(ragdoll_joint(j, ma, mb)),
                (kind, _) => return Err(format!("0x41A1D0: the joint of bone 0x{:08X} is of kind {kind}, whose builder is not ported", nodes[b.node].hash)),
            };
            align_pivot(data.frames_mut(), ma, mb);
            joints.push(TemplateJoint { body: k, parent, data });
        }
        let mut bodies = Vec::with_capacity(built.len());
        for (k, b) in built.into_iter().enumerate() {
            let shape = b.shape.as_ref().ok_or_else(|| format!("FUN_0043D800: the body of node {} has no shape", b.node))?.to_root_shape()?;
            bodies.push(TemplateBody {
                bone: nodes[b.node].hash,
                parent: joints.iter().find(|j| j.body == k).map(|j| j.parent),
                friction: b.body.material.friction,
                allowed_penetration_depth: b.allowed_penetration_depth,
                quality_type: b.quality_type,
                motion: b.body.motion,
                shape,
            });
        }
        if let Some(spine) = bodies.iter_mut().find(|b| b.bone == BONE_SPINE2) {
            spine.motion.set_mass(SPINE_MASS);
        }
        let root = bodies.iter().position(|b| b.bone == BONE_HIPS).ok_or("FUN_0043D800: the model has no Bone_Hips body")?;
        let mut open: Vec<(usize, usize)> = joints.iter().map(|j| (j.body, j.parent)).collect();
        even_inertias(&mut bodies, &mut open, root, INERTIA_RATIO);
        for b in &mut bodies {
            let m = &mut b.motion;
            m.max_linear_velocity = ufloat8::encode(MAX_LINEAR_VELOCITY);
            m.max_angular_velocity = ufloat8::encode(MAX_ANGULAR_VELOCITY);
            m.linear_damping = LINEAR_DAMPING;
            m.angular_damping = ANGULAR_DAMPING;
            m.motion_type = MOTION_STABILIZED_BOX_INERTIA;
        }
        Ok(RagdollTemplate { bodies, joints })
    }

    /// One person's bodies and joints, outside the world: the template's bodies cloned, each joint held by its motors
    /// (`0x9463A0`: the hinge's one slot, the ragdoll joint's three on one motor), limp.
    pub fn instance(&self, world: &mut HavokWorld) -> RagdollInstance {
        let bodies: Vec<usize> = self
            .bodies
            .iter()
            .map(|b| {
                let mut body = RigidBody::new(b.motion.clone(), super::Material { response_type: super::entity::RESPONSE_SIMPLE_CONTACT, friction: b.friction, restitution: 0.0 }, u32::MAX, 0xFFFF);
                body.set_deactivator(super::Deactivator::Spatial, None);
                body.motion.linear_damping = b.motion.linear_damping;
                body.motion.angular_damping = b.motion.angular_damping;
                world.create_entity(body, b.shape.clone(), PERSON_FILTER, b.quality_type)
            })
            .collect();
        let joints = self
            .joints
            .iter()
            .map(|j| {
                let motor = world.entities.create_motor(template_motor());
                let joint = world.entities.create_joint(bodies[j.body], bodies[j.parent], j.data, 1);
                let slots = if matches!(j.data, JointData::Ragdoll(_)) { 3 } else { 1 };
                for s in 0..slots {
                    world.entities.set_joint_motor(joint, s, Some(motor));
                }
                world.entities.release_motor(motor);
                joint
            })
            .collect();
        RagdollInstance { bodies, joints, in_world: false }
    }
}

/// One person's twelve bodies and eleven joints.
#[derive(Debug)]
pub struct RagdollInstance {
    /// The bodies, in the template's order (body 0 the hips).
    pub bodies: Vec<usize>,
    pub joints: Vec<usize>,
    in_world: bool,
}

impl RagdollInstance {
    pub fn in_world(&self) -> bool {
        self.in_world
    }

    /// The bodies into the world (awake, with their velocities), then the joints between them. The motors are off and the
    /// joints' friction on (`0x88A6C0`, which the physics-on slot `0x43EEB0` calls).
    pub fn add(&mut self, world: &mut HavokWorld, l: &mut dyn EntityListener) {
        if self.in_world {
            return;
        }
        world.entities.limp_ragdoll(&self.joints);
        world.add_entities(&self.bodies, super::ACTIVATE, l);
        for &j in &self.joints {
            world.add_joint(j, l);
        }
        self.in_world = true;
    }

    /// The joints and the bodies out of the world.
    pub fn remove(&mut self, world: &mut HavokWorld, l: &mut dyn EntityListener) {
        if !self.in_world {
            return;
        }
        for &j in &self.joints {
            world.remove_joint(j, l);
        }
        for &b in &self.bodies {
            world.remove_entity(b, l);
        }
        self.in_world = false;
    }

    /// The person's references dropped; the bodies and joints go with them. Out of the world first ([`Self::remove`]).
    pub fn release(self, world: &mut HavokWorld) {
        for j in self.joints {
            world.release_joint(j);
        }
        for b in self.bodies {
            world.release_entity(b);
        }
    }

    /// Whether every body of the person sleeps: none is in an active island.
    pub fn asleep(&self, world: &HavokWorld) -> bool {
        self.bodies.iter().all(|&b| world.entities.bodies[b].island().is_none_or(|i| !world.island(i).is_marked_active()))
    }

    /// The largest distance between the two pivots of a joint: how far the person comes apart.
    pub fn largest_gap(&self, world: &HavokWorld) -> f32 {
        self.joints
            .iter()
            .map(|&j| {
                let joint = &world.entities.joints[j];
                let f = joint.data.frames();
                let at = |b: usize, p: V3| {
                    let (t, q) = world.motion(b).transform();
                    t + q * mercs2_core::glam::Vec3::from_array(p)
                };
                (at(joint.body_a, f.pivot_a) - at(joint.body_b, f.pivot_b)).length()
            })
            .fold(0.0, f32::max)
    }
}

/// The parts of [`Ragdoll`] only this build uses.
impl Ragdoll {
    /// setInBodySpace `0x8E1BC0(pivotA, pivotB, planeA, planeB, twistA, twistB)`, each side (pivot, plane axis, twist
    /// axis): the axes normalized, the third their cross product, and the motors' target the frame of B.
    pub fn set_in_body_space(&mut self, a: (V3, V3, V3), b: (V3, V3, V3)) {
        let frame = |(_, plane, twist): (V3, V3, V3)| {
            let (x, y) = (super::joint::normalize(twist), super::joint::normalize(plane));
            [x, y, super::joint::cross(x, y)]
        };
        self.frames.axes_a = frame(a);
        self.frames.pivot_a = a.0;
        self.frames.axes_b = frame(b);
        self.frames.pivot_b = b.0;
        self.target_axes = self.frames.axes_b;
    }

    /// The asymmetric cone `0x8E2780(min, max)` (radians): B's twist axis turned about its plane axis by −(min + max) / 2
    /// and the cone's half angle (max − min) / 2. The motors' target keeps the frame from before.
    pub fn set_asymmetric_cone(&mut self, min: f32, max: f32) {
        let [x, y, _] = self.frames.axes_b;
        let angle = st(-((ld(min) + ld(max)) * 0.5));
        let (s, w) = (ld(angle) * 0.5).sin_cos();
        let (q, w) = (y.map(|v| ld(st(s * ld(v)))), ld(st(w)));
        let v = x.map(ld);
        let d = ld(st((q[2] * v[2] + q[1] * v[1]) + q[0] * v[0]));
        let k = ld(st(w * w - 0.5));
        let c = [q[1] * v[2] - q[2] * v[1], q[2] * v[0] - q[0] * v[2], q[0] * v[1] - q[1] * v[0]];
        let turned = [0, 1, 2].map(|i| {
            let half = st((w * c[i] + d * q[i]) + k * v[i]);
            half + half
        });
        self.frames.axes_b = [turned, y, super::joint::cross(turned, y)];
        self.cone.max_angle = st((ld(max) - ld(min)) * 0.5);
    }
}
