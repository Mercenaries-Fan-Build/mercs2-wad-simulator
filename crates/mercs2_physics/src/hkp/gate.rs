//! The joints of a prop's `PHY2` model and the powered gates over them.
//!
//! ```text
//! FUN_0041B0D0           body build; when 0x41B040 does not merge: 0x41A570 -> 0x68F940
//!   0x68F940             every joint record of every node that holds one: body A the node's, body B the
//!                        record's other node, both of this instance
//!     0x41A1D0           the data of the record, built once and shared (record +0x110), and the instance
//! FUN_004101C0           once the entity's bodies are in a world: a row per joint of kind 4 or 7
//!   0x4100F0 0x4108E0 0x410870
//! 0x410AB0, 0x410C30     over an entity's rows: all done, how many stuck
//! Object.OpenGate 0x5D18E0 -> 0x4103E0, Object.CloseGate 0x5D19E0: the data's target
//! FUN_00410620           per row and frame: moving, stuck, arrived
//!   0x410D50             the position (0x401200 hinge, 0x401080 slider, both over 0x401000)
//!   0x410490             the share of the travel between it and another position
//! ```
//!
//! The constraint data belongs to the joint record, so it belongs to every instance of the model: opening one
//! gate gives the new target to every loaded gate built from the same record. A [`super::Joint`] holds its data
//! by value, so [`PoweredGates`] keeps each record's data and writes every change to all the joints made from
//! it.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};

use mercs2_core::d3dx::neg_zero_minus;
use mercs2_formats::phy2_wrapper::{JointRecord, Node};

use super::body::{instance_body, merges, node_world_matrix, BuildArgs, InstanceBody, Matrix, ModelPhysics, RCPPS_ONE_CAPTURE_CPU};
use super::joint::{JointData, PositionMotor, Prismatic, PrismaticRecord};
use super::motion::Motion;
use super::ragdoll::{hinge_joint, ragdoll_joint};
use super::shape::motion_transform;
use super::x87::{ld, st};
use super::{Deactivator, EntityListener, HavokWorld, DO_NOT_ACTIVATE};

/// The joint kinds that get a gate row (`0x410133`–`0x410141`).
pub const KIND_HINGE: u32 = 4;
pub const KIND_SLIDER: u32 = 7;

/// `[0xBEB5E4]`, `[0xBA9050]`: the squared linear and angular speeds above which body B counts as moving.
const MOVING_LINEAR_SQ: f32 = f32::from_bits(0x3B23_D70B);
const MOVING_ANGULAR_SQ: f32 = f32::from_bits(0x3C23_D70B);
/// `[0xB92B58]`: the share of the travel that counts as arrived (below) and as unstuck (above).
const TRAVEL_TOLERANCE: f32 = 0.1;
/// `[0xD69ABC]`: π/180.
const DEGREE: f32 = f32::from_bits(0x3C8E_FA35);
/// `[0xB9285C]`, `[0x17D40B8]` (set once by the initializer `0xA7DEC0`), `[0xDFCB90]` = `[0xD69AB8]` = `[0xD2FA50]`.
const PI: f32 = f32::from_bits(0x4049_0FDB);
const INVERSE_TWO_PI: f32 = f32::from_bits(0x3E22_F983);
const TWO_PI: f32 = f32::from_bits(0x40C9_0FDB);
/// `[0xB977F8]`, `[0xB9B664]`: an angular travel below the first counts as the second.
const ANGLE_TRAVEL_FLOOR: f32 = f32::from_bits(0x38D1_B717);
/// `[0xB97EEC]`: how far a squared length may be from 1 before the readers normalize the axis.
const AXIS_LENGTH_TOLERANCE: f32 = f32::from_bits(0x3C23_D70A);
/// `[0xB984AC]`, `[0xBEAB30]`: the motor's maxForce is the mass of body B times the first, at least the second.
const FORCE_PER_MASS: f32 = 50.0;
const FORCE_FLOOR: f32 = 5000.0;
/// `[0xB59524]`: the minForce the motor's constructor `0x8DF700` leaves.
const MOTOR_MIN_FORCE: f32 = -1_000_000.0;
/// `[0xD2D840]`, `[0xB92B58]`: a hinge gate's tau and constant recovery velocity.
const HINGE_TAU: f32 = 0.6;
const HINGE_CONSTANT_RECOVERY: f32 = 0.1;
/// The priority `0x41A353` gives the instance.
pub const JOINT_PRIORITY: u8 = 1;

/// The record a joint's data belongs to: the model's name hash and the joint record's index.
pub type RecordKey = (u32, usize);

/// One joint of one instance (the 0x28-byte record `0x41A1D0` answers: bodies A and B, the joint record, the
/// instance), with what the position readers take from the record and the two nodes.
#[derive(Clone, Debug)]
pub struct PropJoint {
    pub body_a: usize,
    pub body_b: usize,
    pub record: RecordKey,
    /// The instance in the world ([`super::Entities::joints`]).
    pub joint: usize,
    reader: Reader,
}

/// The record's and the nodes' part of a position reading.
#[derive(Clone, Copy, Debug)]
struct Reader {
    kind: u32,
    pivot: [f32; 3],
    axis: [f32; 3],
    rest_a: Matrix,
    rest_b: Matrix,
}

/// A record's data (`record +0x110`) and the instances that use it.
struct Shared {
    data: JointData,
    joints: Vec<usize>,
}

/// One powered joint (`RtPoweredGate`, pool `0xDF9890`, stride 0x30).
#[derive(Clone, Debug, PartialEq)]
pub struct GateRow {
    /// `+0x00`.
    pub entity: u32,
    /// `+0x04` the instance, and with it `+0x08` the data; `None` once released (`0x410360`).
    pub joint: Option<usize>,
    /// `+0x0C`, `+0x10` the bodies A and B.
    pub body_a: usize,
    pub body_b: usize,
    /// `+0x14`.
    pub motor: Option<usize>,
    /// `+0x18`: [`KIND_HINGE`] or [`KIND_SLIDER`].
    pub kind: u32,
    /// `+0x1C`, `+0x20`.
    pub open_target: f32,
    pub closed_target: f32,
    /// `+0x24` told to open.
    pub open: bool,
    /// `+0x25` body B moved at the last update.
    pub moving: bool,
    /// `+0x26` arrived.
    pub done: bool,
    /// `+0x27` stopped short.
    pub stuck: bool,
    /// `+0x28` at rest at the last update.
    pub at_rest: bool,
    /// `+0x2C` the position where it stuck.
    pub stuck_position: f32,
}

impl GateRow {
    /// A row as `0x4101C0` clears it before `0x4100F0` fills it: told nothing.
    pub fn new(entity: u32, kind: u32, body_a: usize, body_b: usize, targets: (f32, f32)) -> GateRow {
        GateRow { entity, joint: None, body_a, body_b, motor: None, kind, open_target: targets.0, closed_target: targets.1, open: false, moving: false, done: false, stuck: false, at_rest: false, stuck_position: 0.0 }
    }
}

/// What one [`PoweredGates::update`] reports, for the sound messages (`Started` `0x5FB1F0`, `Stopped` `0x5FB2B0`)
/// and the event queue `0x410DB0` (`Open` 1, `Closed` 2, `Stuck` 3, `Unstuck` 4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GateEventKind {
    Started,
    Stopped,
    Open,
    Closed,
    Stuck,
    Unstuck,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GateEvent {
    pub entity: u32,
    pub kind: GateEventKind,
}

impl GateEventKind {
    /// The type word `0x410DB0` queues (`ObjectPhysicsEvent`); `None` for the two sound messages, which do not go
    /// through the queue.
    pub fn queue_type(self) -> Option<u32> {
        match self {
            GateEventKind::Open => Some(1),
            GateEventKind::Closed => Some(2),
            GateEventKind::Stuck => Some(3),
            GateEventKind::Unstuck => Some(4),
            GateEventKind::Started | GateEventKind::Stopped => None,
        }
    }
}

/// `0x410BC0` (a row arrived open) and `0x410B80` (closed): the entity's event, once all its rows are done
/// (`0x410AB0`). The rest of `0x410BC0` is the anti-tamper check [`PoweredGates::open`] leaves out.
pub fn arrived_event(open: bool, all_done: bool) -> Option<GateEventKind> {
    all_done.then_some(if open { GateEventKind::Open } else { GateEventKind::Closed })
}

/// `0x410CD0`: a row stopped short; the entity's event when exactly one of its rows is stuck (`0x410C30`).
pub fn stuck_event(stuck_rows: usize) -> Option<GateEventKind> {
    (stuck_rows == 1).then_some(GateEventKind::Stuck)
}

/// `0x410D10`: a row's stuck mark came off; the entity's event when none of its rows is stuck.
pub fn unstuck_event(stuck_rows: usize) -> Option<GateEventKind> {
    (stuck_rows == 0).then_some(GateEventKind::Unstuck)
}

/// The reader `0x410D50` calls for a row's kind; `None` for a kind it answers 0 for.
pub fn reader_of(kind: u32) -> Option<u32> {
    match kind {
        KIND_HINGE => Some(0x0040_1200),
        KIND_SLIDER => Some(0x0040_1080),
        _ => None,
    }
}

/// `0x410870`: each body of a gate woken and never to sleep again, A then B. Opening and closing wake nothing.
///
/// Body B's deactivator is the plain `push 1` (Never) at `0x246F9D8`. Body A's argument (`0x246F9B5`) comes from a
/// protected call; that it is Never too is INFERRED from the dump, where both live gates' frame bodies hold `0xFF`
/// at `+0xD9`. The exe does this only for an entity with a `PhysicsActor` row, which is the caller's to say.
pub fn wake_gate(world: &mut HavokWorld, body_a: usize, body_b: usize) {
    for body in [body_a, body_b] {
        world.activate(body);
        world.entities.bodies[body].set_deactivator(Deactivator::Never, None);
    }
}

/// `0x410AB0` (body `0x248D840`): every row of `entity` is done. True for an entity with no rows.
pub fn all_rows_done(rows: &[GateRow], entity: u32) -> bool {
    rows.iter().filter(|r| r.entity == entity).all(|r| r.done)
}

/// `0x410C30` (body `0x552E40`): how many of `entity`'s rows are stuck.
pub fn stuck_rows(rows: &[GateRow], entity: u32) -> usize {
    rows.iter().filter(|r| r.entity == entity && r.stuck).count()
}

/// `0x410360`: the row's references on its motor and its instance dropped.
pub fn release_row(world: &mut HavokWorld, row: &mut GateRow) {
    let Some(joint) = row.joint.take() else { return };
    if let Some(m) = row.motor.take() {
        world.entities.release_motor(m);
    }
    world.release_joint(joint);
}

/// `0x4100F0`'s targets (open, closed) for a record of a gate kind: a slider `-rec[0x9C]` and `rec[0x98]`, a
/// hinge `rec[0x64]` in radians and 0. `None` for any other kind.
pub fn row_targets(record: &JointRecord) -> Option<(f32, f32)> {
    match record.kind {
        KIND_HINGE => Some((record.hinge[1] * DEGREE, 0.0)),
        // `subss` from `[0xBEAA2C]` = −0.0 (`0x410154`): a NaN keeps its sign.
        KIND_SLIDER => Some((neg_zero_minus(record.slider_limits[1]), record.slider_limits[0])),
        _ => None,
    }
}

/// The position motor `0x4108E0` gives a row whose body B weighs `mass`; `None` for a kind that gets none.
pub fn gate_motor(kind: u32, mass: f32) -> Option<PositionMotor> {
    let (tau, constant) = match kind {
        KIND_HINGE => (HINGE_TAU, HINGE_CONSTANT_RECOVERY),
        KIND_SLIDER => (1.0, 1.0),
        _ => return None,
    };
    let scaled = mass * FORCE_PER_MASS;
    // `comiss floor, scaled; jbe`: a NaN stays.
    let max_force = if FORCE_FLOOR > scaled { FORCE_FLOOR } else { scaled };
    Some(PositionMotor::new(MOTOR_MIN_FORCE, max_force, tau, 1.0, 1.0, constant))
}

/// `0x401630`: `v` over its length (the squares summed in singles), the zero vector for a length of 0.
fn unit(v: [f32; 3]) -> [f32; 3] {
    let length = st(ld((v[0] * v[0] + v[1] * v[1]) + v[2] * v[2]).sqrt());
    if length == 0.0 {
        return [0.0; 3];
    }
    let inverse = 1.0 / length;
    v.map(|x| inverse * x)
}

/// The readers' axis in world space: turned by body A, and normalized when its squared length is off 1.
fn world_axis(axis: [f32; 3], a: &Matrix) -> [f32; 3] {
    let w = super::body::d3dx_vec3_transform_normal(axis, a);
    let off = ((w[1] * w[1] + w[2] * w[2]) + w[0] * w[0]) - 1.0;
    if off.abs() > AXIS_LENGTH_TOLERANCE {
        unit(w)
    } else {
        w
    }
}

/// `D3DXVec3TransformCoord`, with the value the CPU's `rcpps` gives for 1. A w with no reciprocal makes the
/// DLL's refinement step NaN.
fn point(v: [f32; 3], m: &Matrix, rcpps_one: u32) -> [f32; 3] {
    super::body::d3dx_vec3_transform_coord(v, m, rcpps_one).unwrap_or([f32::NAN; 3])
}

/// `0x892FA0` through `0x41DC50`: a body's world matrix, the rotation's columns as rows and the translation in
/// row 3.
pub fn body_matrix(m: &Motion) -> Matrix {
    let (r, t) = (&m.rotation, &m.translation);
    [r[0][0], r[0][1], r[0][2], 0.0, r[1][0], r[1][1], r[1][2], 0.0, r[2][0], r[2][1], r[2][2], 0.0, t[0], t[1], t[2], 1.0]
}

/// `0x4017A0`: the inverse of a rigid matrix: the rotation transposed, the translation turned by it and negated.
pub fn rigid_inverse(m: &Matrix) -> Matrix {
    let mut out = *m;
    for (i, j) in [(1, 4), (2, 8), (6, 9)] {
        out.swap(i, j);
    }
    let t = super::body::d3dx_vec3_transform_normal([m[12], m[13], m[14]], &out);
    for k in 0..3 {
        out[12 + k] = -0.0 - t[k];
    }
    out[15] = 1.0;
    out
}

/// `0x401000`: where body B now carries what was authored in body A's rest frame:
/// `(rest A · rest B⁻¹) · world B`.
pub fn carried_by_b(rest_a: &Matrix, rest_b: &Matrix, world_b: &Matrix) -> Matrix {
    let relative = super::body::d3dx_matrix_multiply(rest_a, &rigid_inverse(rest_b));
    super::body::d3dx_matrix_multiply(&relative, world_b)
}

/// `0x401080`: how far the slider of a kind-7 record has slid: the record's pivot as body A holds it minus the
/// same point as body B carries it, along the record's axis. `rcpps_one` as
/// [`super::body::d3dx_vec3_transform_coord`] takes it.
pub fn slider_position(pivot: [f32; 3], axis: [f32; 3], [rest_a, rest_b, world_a, world_b]: [&Matrix; 4], rcpps_one: u32) -> f32 {
    let axis = world_axis(axis, world_a);
    let a = point(pivot, world_a, rcpps_one);
    let b = point(pivot, &carried_by_b(rest_a, rest_b, world_b), rcpps_one);
    let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    (d[1] * axis[1] + d[2] * axis[2]) + d[0] * axis[0]
}

/// `0x401200`: the angle of the hinge of a kind-4 record, 0 to 2π: between a vector square to the record's axis
/// as body A turns it and as body B carries it.
pub fn hinge_position(axis: [f32; 3], rest_a: &Matrix, rest_b: &Matrix, world_a: &Matrix, world_b: &Matrix) -> f32 {
    let turned_axis = world_axis(axis, world_a);
    let size = axis.map(f32::abs);
    // `i` the larger of x and y, `j` the other of them when it is above |z|, else z (`0x401353`–`0x4013AE`).
    let (i, other) = if size[0] > size[1] { (0, 1) } else { (1, 0) };
    let j = if size[other] > size[2] { other } else { 2 };
    let mut v = [0.0f32; 3];
    v[j] = -0.0 - axis[i];
    v[i] = axis[j];
    let c = unit([axis[1] * v[2] - axis[2] * v[1], axis[2] * v[0] - v[2] * axis[0], v[1] * axis[0] - axis[1] * v[0]]);
    let a = super::body::d3dx_vec3_transform_normal(c, world_a);
    let b = super::body::d3dx_vec3_transform_normal(c, &carried_by_b(rest_a, rest_b, world_b));
    let dot = (b[2] * a[2] + b[1] * a[1]) + b[0] * a[0];
    let angle = st(f64::from(dot).acos());
    let x = (b[2] * a[1] - b[1] * a[2]) * turned_axis[0];
    let y = (a[2] * b[0] - b[2] * a[0]) * turned_axis[1];
    let z = (b[1] * a[0] - a[1] * b[0]) * turned_axis[2];
    if 0.0 > (y + z) + x {
        TWO_PI - angle
    } else {
        angle
    }
}

/// `0x410490`: the distance from `position` to `reference` as a share of the travel from `open` to `closed`.
/// For angles both differences are taken between the angles brought into (−π, π] and then the short way round,
/// and a travel below 1e-4 counts as 1. The answer stays on the x87 stack, so it is not rounded to a single.
pub fn travel_fraction(position: f32, reference: f32, open: f32, closed: f32, angle: bool) -> f64 {
    if !angle {
        return ld((position - reference).abs()) / ld((closed - open).abs());
    }
    // `floor((x + π) · 1/2π) · 2π`, the argument of floor rounded to a single.
    let turns = |x: f32| ld((x + PI) * INVERSE_TWO_PI).floor() * ld(TWO_PI);
    let short = |d: f32| if d > PI { TWO_PI - d } else { d };
    let wrapped = st(ld(position) - turns(position));
    let distance = short(st(ld(wrapped) - (ld(reference) - turns(reference))).abs());
    let closed = st(ld(closed) - turns(closed));
    let mut travel = short(st(ld(closed) - (ld(open) - turns(open))).abs());
    if ANGLE_TRAVEL_FLOOR > travel {
        travel = 1.0;
    }
    ld(distance) / ld(travel)
}

/// What one update of one row did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RowStep {
    /// The stuck mark came off (`0x410D10`).
    pub unstuck: bool,
    /// Body B began to move (`0x5FB1F0`).
    pub started: bool,
    /// Body B came to rest (`0x5FB2B0`).
    pub stopped: bool,
    /// The row arrived (`0x410BC0` open, `0x410B80` closed): the direction it was told.
    pub arrived: Option<bool>,
    /// The row stopped short (`0x410CD0`).
    pub stuck: bool,
}

/// `0x410620` for one row whose body B has these velocities; `position` is `0x410D50`, asked at most once.
pub fn step_row(row: &mut GateRow, linear: [f32; 3], angular: [f32; 3], mut position: impl FnMut() -> f32) -> RowStep {
    let mut step = RowStep::default();
    if row.done {
        return step;
    }
    let square = |v: [f32; 3]| (v[0] * v[0] + v[1] * v[1]) + v[2] * v[2];
    let was_moving = row.moving;
    row.moving = square(linear) > MOVING_LINEAR_SQ || square(angular) > MOVING_ANGULAR_SQ;
    let angle = row.kind == KIND_HINGE;
    let mut here = None;
    if row.stuck && row.moving {
        let at = position();
        here = Some(at);
        if travel_fraction(at, row.stuck_position, row.open_target, row.closed_target, angle) > ld(TRAVEL_TOLERANCE) {
            row.stuck = false;
            row.stuck_position = 0.0;
            step.unstuck = true;
        }
    }
    row.at_rest = !row.moving;
    if row.stuck {
        return step;
    }
    if !was_moving {
        step.started = row.moving;
        return step;
    }
    if row.moving {
        return step;
    }
    step.stopped = true;
    let at = here.unwrap_or_else(&mut position);
    let target = if row.open { row.open_target } else { row.closed_target };
    if travel_fraction(at, target, row.open_target, row.closed_target, angle) < ld(TRAVEL_TOLERANCE) {
        row.done = true;
        step.arrived = Some(row.open);
    } else {
        row.stuck = true;
        row.stuck_position = at;
        step.stuck = true;
    }
    step
}

/// The joints of the loaded props and the rows of the powered gates among them.
#[derive(Default)]
pub struct PoweredGates {
    shared: HashMap<RecordKey, Shared>,
    /// The records whose builder is not ported and has been logged.
    unbuilt: HashSet<RecordKey>,
    joints: Vec<PropJoint>,
    rows: Vec<GateRow>,
}

impl PoweredGates {
    /// The joints of the loaded props.
    pub fn joints(&self) -> &[PropJoint] {
        &self.joints
    }

    /// The gate rows, in the order they were made.
    pub fn rows(&self) -> &[GateRow] {
        &self.rows
    }

    /// The joint loop `0x68F940`, which `0x41B0D0` runs (`0x41B1C2`) for a build that does not merge: every joint
    /// record of every node that holds one, in node order, between the instance's body of that node and of the
    /// record's other node. A record with a body missing, or whose body A has a constraint from it already, is
    /// passed over. `bodies` are the instance's bodies in the order the build gave them.
    pub fn make_prop_joints(&mut self, world: &mut HavokWorld, model: &ModelPhysics, args: &BuildArgs, bodies: &[InstanceBody], l: &mut dyn EntityListener) -> Result<(), String> {
        if merges(model, args)? {
            return Ok(());
        }
        let hash = model.records.header.name_hash;
        let made = |a: usize, record: usize| self.joints.iter().any(|j| j.body_a == a && j.record == (hash, record));
        for site in joint_sites(&model.records.nodes, &model.records.joints, bodies, made) {
            self.make_joint(world, model, site, l);
        }
        Ok(())
    }

    /// The factory `0x41A1D0` on the path a prop takes (no motor, no physics system, not breakable): the record's
    /// data, built from these two bodies if no instance has built it yet, an instance of it in the world, and both
    /// bodies woken. A record of a kind whose builder is not ported logs it and makes nothing. A body that is in
    /// no world yet is added first, as `0x416A50` does.
    fn make_joint(&mut self, world: &mut HavokWorld, model: &ModelPhysics, site: JointSite, l: &mut dyn EntityListener) -> Option<usize> {
        let JointSite { node: node_a, record, body_a: a, body_b: b } = site;
        let j = &model.records.joints[record];
        let node_b = j.other?;
        let key = (model.records.header.name_hash, record);
        let shared = match self.shared.entry(key) {
            Entry::Occupied(e) => e.into_mut(),
            Entry::Vacant(e) => match build_data(j, world.motion(a), world.motion(b)) {
                Ok(data) => e.insert(Shared { data, joints: Vec::new() }),
                Err(missing) => {
                    if let Some(missing) = missing {
                        if self.unbuilt.insert(key) {
                            eprintln!("[unported] 0x{missing:08X}: the kind-{} joint of model 0x{:08X} record {} gets no constraint", j.kind, key.0, key.1);
                        }
                    }
                    return None;
                }
            },
        };
        let joint = world.entities.create_joint(a, b, shared.data, JOINT_PRIORITY);
        shared.joints.push(joint);
        let outside: Vec<usize> = [a, b].into_iter().filter(|&e| !world.entities.bodies[e].in_world).collect();
        for e in outside {
            world.add_entity(e, DO_NOT_ACTIVATE, l);
        }
        world.add_joint(joint, l);
        world.activate(a);
        world.activate(b);
        let nodes = &model.records.nodes;
        let axis = if j.kind == KIND_SLIDER { j.slider_axis } else { j.hinge_axis };
        let reader = Reader { kind: j.kind, pivot: j.pivot, axis, rest_a: node_world_matrix(nodes, Some(node_a)), rest_b: node_world_matrix(nodes, Some(node_b)) };
        self.joints.push(PropJoint { body_a: a, body_b: b, record: key, joint, reader });
        Some(joint)
    }

    /// `0x4101C0`, which `0x4324A0` calls for an entity with a `PoweredGate` row once its bodies are in a world:
    /// unless the entity has rows already, one for each joint of kind 4 or 7 its instance has, with its motor, its
    /// bodies woken and never to sleep. `has_actor` is whether the entity has a `PhysicsActor` row (pool
    /// `0x17BF888`, a row whose first word is not 0), whose object is the instance the bodies are read from
    /// (`0x432740`): without one there are no rows (`0x41020D`–`0x410218`).
    ///
    /// For an actor whose vtable `+0xE0` says 1 while the object of the entity's `0x17BF928` row has byte `+0x130`
    /// set, `0x432740` answers that object instead of the actor's (`0x432778`, `jne` `0x432785`): the instance the
    /// bodies are read from is then another one. The choice is the caller's: `bodies` are those of the instance it
    /// means.
    pub fn create_rows(&mut self, world: &mut HavokWorld, entity: u32, has_actor: bool, model: &ModelPhysics, bodies: &[InstanceBody]) {
        if !has_actor || self.rows.iter().any(|r| r.entity == entity) {
            return;
        }
        // The same walk as the joint loop's, without its test of what body A has (`0x410275`–`0x41031C`).
        for JointSite { record, body_a: a, body_b: b, .. } in joint_sites(&model.records.nodes, &model.records.joints, bodies, |_, _| false) {
            let j = &model.records.joints[record];
            // 0x4100F0.
            let Some(targets) = row_targets(j) else { continue };
            let key = (model.records.header.name_hash, record);
            let Some(joint) = self.joints.iter().find(|p| p.body_a == a && p.record == key).map(|p| p.joint) else { continue };
            let mut row = GateRow::new(entity, j.kind, a, b, targets);
            row.joint = Some(joint);
            world.entities.joints[joint].references += 1;
            self.give_motor(world, key, &mut row);
            wake_gate(world, a, b);
            self.rows.push(row);
            // `0x4102F4`, after each row goes in: `0x5022D0` (body `0x5F86B0`, not read) takes the entity.
            eprintln!("[unported] 0x005022D0: entity 0x{entity:08X} is not registered after its gate row");
        }
    }

    /// `0x4108E0`: the row's motor into the record's data, and the data's motor on.
    fn give_motor(&mut self, world: &mut HavokWorld, key: RecordKey, row: &mut GateRow) {
        let Some(joint) = row.joint else { return };
        let Some(motor) = gate_motor(row.kind, world.motion(row.body_b).mass()) else { return };
        let motor = world.entities.create_motor(motor);
        row.motor = Some(motor);
        let Some(shared) = self.shared.get_mut(&key) else { return };
        // setMotor (`0x8DFB20` hinge, `0x8E0430` slider): the data holds its own reference, so the motor outlives the
        // row for the next instance.
        world.entities.motors[motor].references += 1;
        if let Some((place, ..)) = motor_parts(&mut shared.data) {
            if let Some(old) = place.replace(motor) {
                world.entities.release_motor(old);
            }
        }
        // setMotorsActive (`0x8DFF10`, `0x8E0580`).
        motors_on(&mut shared.data);
        for &other in &shared.joints {
            world.entities.set_joint_motor(other, 0, Some(motor));
            // The exe clears the runtime of the instance it is handed only.
            if other == joint {
                world.entities.joints[other].set_motors_active(true);
            } else {
                motors_on(&mut world.entities.joints[other].data);
            }
        }
    }

    /// `Object.OpenGate` `0x5D18E0`: each of the entity's rows told to open (`0x4103E0`).
    ///
    /// The exe also counts opened rows and, at the thirtieth, stores a computed word that can later make
    /// `OpenGate` do nothing (`[0x117504C]+0x23B0`, `0x2490C75`, `0x410BF1`). That is read as an anti-tamper check
    /// a genuine game passes (INFERRED) and is not ported.
    pub fn open(&mut self, world: &mut HavokWorld, entity: u32) {
        self.command(world, entity, true);
    }

    /// `Object.CloseGate` `0x5D19E0`: each of the entity's rows told to close. Neither command wakes a body, and
    /// neither takes off the stuck mark.
    pub fn close(&mut self, world: &mut HavokWorld, entity: u32) {
        self.command(world, entity, false);
    }

    fn command(&mut self, world: &mut HavokWorld, entity: u32, open: bool) {
        for row in self.rows.iter_mut().filter(|r| r.entity == entity) {
            let Some(joint) = row.joint else { continue };
            let target = command_row(row, open);
            let Some(key) = self.joints.iter().find(|p| p.joint == joint).map(|p| p.record) else { continue };
            set_target(world, &mut self.shared, key, target);
        }
    }

    /// `0x410620` for every row that still has its instance (`0x6766D4`), in row order; what happened goes to
    /// `events`. A row whose entity `has_actor` says has no `PhysicsActor` row (pool `0x17BF888`, a row whose first
    /// word is not 0) is passed over, nothing written (`0x41062F`–`0x410647`). A row's entity is reported open or
    /// closed when all its rows are done (`0x410AB0`), stuck when exactly one of its rows is (`0x410C30`), unstuck
    /// when none is.
    pub fn update(&mut self, world: &HavokWorld, has_actor: impl Fn(u32) -> bool, events: &mut Vec<GateEvent>) {
        for i in 0..self.rows.len() {
            let row = &self.rows[i];
            let Some(joint) = row.joint else { continue };
            if !has_actor(row.entity) {
                continue;
            }
            let Some(prop) = self.joints.iter().find(|p| p.joint == joint) else { continue };
            if world.entities.bodies.get(row.body_b).is_none() {
                continue;
            }
            let (a, b) = (world.motion(row.body_a), world.motion(row.body_b));
            let velocity = |v: [f32; 4]| [v[0], v[1], v[2]];
            let (linear, angular) = (velocity(b.linear_velocity), velocity(b.angular_velocity));
            let reader = prop.reader;
            let entity = row.entity;
            let step = step_row(&mut self.rows[i], linear, angular, || position(&reader, a, b));
            let mut report = |kind| events.push(GateEvent { entity, kind });
            let stuck = || stuck_rows(&self.rows, entity);
            if let Some(kind) = step.unstuck.then(|| unstuck_event(stuck())).flatten() {
                report(kind);
            }
            if step.started {
                report(GateEventKind::Started);
            }
            if step.stopped {
                report(GateEventKind::Stopped);
            }
            if let Some(open) = step.arrived {
                if let Some(kind) = arrived_event(open, all_rows_done(&self.rows, entity)) {
                    report(kind);
                }
            }
            if let Some(kind) = step.stuck.then(|| stuck_event(stuck())).flatten() {
                report(kind);
            }
        }
    }

    /// `0x410360` on the rows of `entity` whose bodies are no longer both among `present` (`0x403180`): the row
    /// lets go of its motor and instance and stays.
    pub fn release_missing(&mut self, world: &mut HavokWorld, entity: u32, present: &[usize]) {
        for row in self.rows.iter_mut().filter(|r| r.entity == entity) {
            if !present.contains(&row.body_a) || !present.contains(&row.body_b) {
                release_row(world, row);
            }
        }
    }

    /// `0x410040`: every row of `entity` released and gone.
    pub fn release(&mut self, world: &mut HavokWorld, entity: u32) {
        for row in self.rows.iter_mut().filter(|r| r.entity == entity) {
            release_row(world, row);
        }
        self.rows.retain(|r| r.entity != entity);
    }

    /// The instances on any of `bodies` out of the world and released, for a prop whose bodies are going. The
    /// records keep their data.
    pub fn remove_joints(&mut self, world: &mut HavokWorld, bodies: &[usize], l: &mut dyn EntityListener) {
        let (gone, kept): (Vec<PropJoint>, Vec<PropJoint>) = std::mem::take(&mut self.joints).into_iter().partition(|p| bodies.contains(&p.body_a) || bodies.contains(&p.body_b));
        self.joints = kept;
        for p in gone {
            if let Some(shared) = self.shared.get_mut(&p.record) {
                shared.joints.retain(|&j| j != p.joint);
            }
            for row in self.rows.iter_mut().filter(|r| r.joint == Some(p.joint)) {
                release_row(world, row);
            }
            if world.entities.joints[p.joint].island().is_some() {
                world.remove_joint(p.joint, l);
            }
            world.release_joint(p.joint);
        }
    }

    /// The data of a model's records, for a model that is unloaded. INFERRED from the data word living in the
    /// loaded record (`+0x110`) that a model loaded again builds its data anew: what clears the word has not been
    /// read. Records still in use keep theirs.
    pub fn forget_model(&mut self, world: &mut HavokWorld, model: u32) {
        self.shared.retain(|key, shared| {
            if key.0 != model || !shared.joints.is_empty() {
                return true;
            }
            if let Some((&mut Some(m), ..)) = motor_parts(&mut shared.data) {
                world.entities.release_motor(m);
            }
            false
        });
    }
}

/// One call the joint walk makes: the record, the node that holds it and the instance's two bodies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JointSite {
    pub node: usize,
    pub record: usize,
    pub body_a: usize,
    pub body_b: usize,
}

/// The walk of `0x68F940`: every record of the chain of every node that holds one, with the instance's body of
/// that node (A) and of the record's other node (B). The exe takes the holders from the model object's list
/// (`+0x34`); node order for that list is INFERRED. A record with a body missing, or that
/// `made` says body A has a constraint from already, gives nothing.
pub fn joint_sites(nodes: &[Node], joints: &[JointRecord], bodies: &[InstanceBody], made: impl Fn(usize, usize) -> bool) -> Vec<JointSite> {
    let mut out = Vec::new();
    for (node, holder) in nodes.iter().enumerate() {
        let mut next = holder.joint;
        // A chain cannot be longer than the records there are.
        for _ in 0..joints.len() {
            let Some(record) = next else { break };
            next = joints[record].next;
            let Some(body_a) = instance_body(bodies, node) else { continue };
            let Some(body_b) = joints[record].other.and_then(|n| instance_body(bodies, n)) else { continue };
            if !made(body_a, record) {
                out.push(JointSite { node, record, body_a, body_b });
            }
        }
    }
    out
}

/// The builder `0x41A1D0` switches to for a kind (table `0x41A550`, kinds 3 to 9); `None` for a kind with none.
pub fn builder(kind: u32) -> Option<u32> {
    match kind {
        3 | 8 => Some(0x0041_8B80),
        KIND_HINGE => Some(0x0041_8760),
        5 => Some(0x0041_94F0),
        KIND_SLIDER => Some(0x0041_9DA0),
        9 => Some(0x0041_9990),
        _ => None,
    }
}

/// The data the ported builders give, or the address of the builder that is not ported (a hinge without limits
/// is the arm of `0x418760` that builds `0x8E5D80`); `Err(None)` for a kind with no builder.
fn build_data(j: &JointRecord, a: &Motion, b: &Motion) -> Result<JointData, Option<u32>> {
    match j.kind {
        KIND_HINGE if j.limited => Ok(JointData::LimitedHinge(hinge_joint(j, a, b))),
        5 => Ok(JointData::Ragdoll(ragdoll_joint(j, a, b))),
        // 0x419DA0.
        KIND_SLIDER => {
            let record = PrismaticRecord { pivot: j.pivot, travel: j.slider_limits, axis: j.slider_axis, perpendicular_a: j.slider_vectors[0], perpendicular_b: j.slider_vectors[1] };
            Ok(JointData::Prismatic(Prismatic::from_record(&record, &motion_transform(a), &motion_transform(b))))
        }
        KIND_HINGE => Err(Some(0x008E_5D80)),
        kind => Err(builder(kind)),
    }
}

/// The motor slot, the motor's enabled byte and the friction's of a gate's data; `None` for a data that is not a
/// gate's.
fn motor_parts(data: &mut JointData) -> Option<(&mut Option<usize>, &mut bool, &mut bool)> {
    match data {
        JointData::LimitedHinge(h) => Some((&mut h.motor, &mut h.motor_enabled, &mut h.friction.enabled)),
        JointData::Prismatic(p) => Some((&mut p.motor, &mut p.motor_atom.enabled, &mut p.friction.enabled)),
        JointData::Ragdoll(_) | JointData::RagdollLimits(_) => None,
    }
}

/// The motor on and the friction off.
fn motors_on(data: &mut JointData) {
    if let Some((_, motor, friction)) = motor_parts(data) {
        (*motor, *friction) = (true, false);
    }
}

/// Where a gate's data keeps its target: `+0xAC` of the hinge, `+0xA8` of the slider.
fn target_of(data: &mut JointData) -> Option<&mut f32> {
    match data {
        JointData::LimitedHinge(h) => Some(&mut h.target_angle),
        JointData::Prismatic(p) => Some(&mut p.motor_atom.target),
        JointData::Ragdoll(_) | JointData::RagdollLimits(_) => None,
    }
}

/// The row's part of `0x4103E0` (open) and of `0x5D19E0`'s row loop (close), for a row with an instance: the
/// flags, and the target that goes into the data.
pub fn command_row(row: &mut GateRow, open: bool) -> f32 {
    row.open = open;
    row.done = false;
    row.at_rest = false;
    if open {
        row.open_target
    } else {
        row.closed_target
    }
}

/// The target into the record's data, so into every instance of it (`0x410471`, `0x41047F`, `0x5D1AAE`).
fn set_target(world: &mut HavokWorld, shared: &mut HashMap<RecordKey, Shared>, key: RecordKey, target: f32) {
    let Some(shared) = shared.get_mut(&key) else { return };
    if let Some(t) = target_of(&mut shared.data) {
        *t = target;
    }
    for &j in &shared.joints {
        if let Some(t) = target_of(&mut world.entities.joints[j].data) {
            *t = target;
        }
    }
}

/// `0x410D50`.
fn position(reader: &Reader, a: &Motion, b: &Motion) -> f32 {
    let (wa, wb) = (body_matrix(a), body_matrix(b));
    match reader_of(reader.kind) {
        Some(0x0040_1200) => hinge_position(reader.axis, &reader.rest_a, &reader.rest_b, &wa, &wb),
        Some(_) => slider_position(reader.pivot, reader.axis, [&reader.rest_a, &reader.rest_b, &wa, &wb], RCPPS_ONE_CAPTURE_CPU),
        None => 0.0,
    }
}
