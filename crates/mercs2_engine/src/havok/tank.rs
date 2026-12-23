//! The tank owner (vtable [`TANK_OWNER`]) and its actor (vtable [`TANK_ACTOR`], 0x3DC bytes) in the Havok world,
//! as the car's are in `havok.rs` (a file of its own only because that one is long): the build slot `0x441BB0`
//! ([`tank`]), the action create `0x441AB0` with the actor ctor `0x4549A0` and its record copy `0x454DE0`
//! ([`tank_actor`]), the actor's slot 9, the probe casts `0x454AE0` / `0x456250` ([`TankActor::probe_casts`]), its
//! applyAction `0x454D80` ([`TankActor::apply_action`]: slope `0x4565B0`, suspension and grip `0x456840`, drive
//! `0x455AA0`, steering `0x4555E0`, extra gravity and angular damping `0x4552D0`) and the owner's command slot
//! `0x441900` ([`TankActor::command`]).
//!
//! The owner's slots the car's share: physics on `0x4301A0` / off `0x430280` (vtable `+0x1C` / `+0x20`), the link
//! event `0x433430` (`+0xE8`), the owner update `0x42F910` (`+0xD0`: the phantom's box move `0x432940` alone) and
//! the owner raycast `0x432A30` with its phantom ([`CarRayOwner`]), which the probes cast through.
//!
//! Every step is SSE in the listing's operand order unless said; `x87` marks the x87 parts (53-bit precision, as the
//! game's main thread runs).

use super::*;
use mercs2_physics::hkp::sse::{add, div, mul, sub};
use mercs2_physics::hkp::x87::{fmul, fsub, ld, st};

/// The tank owner's vtable (`PgPhysicsActorTank`), written by its ctors at `0x44189B` and `0x669FD6`: build slot
/// `+0x120` = `0x441BB0`, action create `+0x124` = `0x441AB0`, command slot `+0x134` = `0x441900`, kind `+0xE0` =
/// `0x69F800` (3), buoyancy `+0xA4` = `0x772570` (yes).
pub const TANK_OWNER: u32 = 0x00BA_9F68;
/// The tank actor's vtable (`0x4549C8`): slot 3 applyAction `0x454D80`, slot 8 `0x772570` (the body may sleep),
/// slot 9 the probe casts `0x454AE0`.
pub const TANK_ACTOR: u32 = 0x00BA_A470;
/// What the tank owner's vtable `+0xE0` answers (`0x69F800`: `mov eax, 3`).
pub const TANK_KIND: i32 = 3;

/// The six probe nodes' name hashes, `.data` `0x117CFE4`..`0x117CFF8` in slot order (the image's words, the same in the
/// snapshot `driving/tank_body_dump`): `pandemic_hash_m2` of `hp_wheel_fl`, `_fr`, `_rl`, `_rr`, `_ml`, `_mr`.
pub const TANK_PROBE_NODES: [u32; TANK_PROBES] = [0x3B64_791A, 0x1B23_9F64, 0xFA34_01BE, 0x9A7E_9F50, 0x6BEC_C147, 0x43FB_8CD9];
/// The probe slots: six records of 0x80 bytes at actor `+0x30` (`0x4549B4`).
pub const TANK_PROBES: usize = 6;

// `_TankPhysics` record offsets (the class's schema, in the order the record copy `0x454DE0` reads them).
const MASS: usize = 0x00;
const MAX_SPEED: usize = 0x04;
const BRAKE: usize = 0x08;
const STEER_SPEED: usize = 0x0C;
const STEER_INERTIA: usize = 0x10;
const STEER_INERTIA_NO_INPUT: usize = 0x14;
const SPRING_DAMP: usize = 0x18;
const SPRING_STRENGTH: usize = 0x1C;
const FWD_FRICTION: usize = 0x20;
const SIDE_FRICTION: usize = 0x24;
const SPRING_EXP_LENGTH: usize = 0x28;
const SPRING_CMP_LENGTH: usize = 0x2C;
const ENGINE_OFFSET_Y: usize = 0x30;
const GRAVITY_FACTOR: usize = 0x34;
const HI_SPEED_STEER_LOSS: usize = 0x38;
const HI_SPEED_GRIP: usize = 0x3C;
const ANG_DAMP: usize = 0x40;
const CENTER_OF_MASS_OFFSET: usize = 0x4C;
const ENGINE_TORQUE: usize = 0x58;
const ENGINE_INERTIA: usize = 0x5C;
const ENGINE_TORQUE_RATIO: usize = 0x60;
const ENGINE_TORQUE_POS: usize = 0x70;

/// `f32 [0xB9B664]` = 1.0.
const ONE: f32 = 1.0;
/// `f32 [0xBEAA2C]` = −0.0, the minuend of every negation here.
const MINUS_ZERO: f32 = -0.0;
/// `.data [0xD69C0C]` = π/180 (`0x3C8EFA35`; the image and the snapshot).
const DEGREE: u32 = 0x3C8E_FA35;
/// `.data [0xD1E430]` = 45 and `[0xD2D898]` = 60: the slope's start and end in degrees at no and full engine; `[0xB9B980]`
/// = 20, its span (the image and the snapshot).
const SLOPE_START_DEGREES: f32 = 45.0;
const SLOPE_START_FULL_DEGREES: f32 = 60.0;
const SLOPE_SPAN_DEGREES: f32 = 20.0;
/// `f32 [0xB977F8]` = 1e-4: the least squared ray length across the hit plane (`0x456BE0`).
const PLANE_EPSILON: u32 = 0x38D1_B717;
/// `f32 [0xB92B58]` = 0.1: the throttle times the forward speed above which the grip brakes and the drive stops.
const BRAKING: u32 = 0x3DCC_CCCD;
/// `.data [0xDFDDC4]` = 0.95: the forward grip's lerp rate (`0x456EBB`) and the probes' normal test (`0x454CA8`).
const FORWARD_GRIP_RATE: u32 = 0x3F73_3333;
/// `f32 [0xB9852C]` = 0.8: the side grip's lerp rate (`0x456EFF`).
const SIDE_GRIP_RATE: u32 = 0x3F4C_CCCD;
/// `f32 [0xBA8734]` = 3.6: km/h per m/s (`0x4556BD`, `0x455DF1`).
const KMH: u32 = 0x4066_6666;
/// `.data [0xDFDB5C]` = −1.0: the engine's least value (`0x455EE0`).
const ENGINE_LEAST: f32 = -1.0;
/// `f32 [0xB984A8]` = 200.0: the drive's torque scale (`0x45611F`).
const DRIVE_SCALE: f32 = 200.0;
/// `f32 [0xBEAF3C]` = −0.01: the steering's sign test (`0x455740`).
const STEER_SIGN: u32 = 0xBC23_D70A;
/// `.data [0x198D860]` = 0.0: the steering couple's lift along the body's up axis (`0x4558A9`). No instruction writes it
/// and it is 0 in the image and in the snapshot `driving/tank_body_dump`.
const STEER_LIFT: f32 = 0.0;
/// `f32 [0xBB3B64]` = −1.5: the extra gravity per probe off the ground (`0x4553FA`).
const EXTRA_GRAVITY: f32 = -1.5;
/// `f32 [0xBEB5DC]` = 625.0: the body's squared speed, squared again, above which a probe is cast (`0x454C95`).
const CAST_SPEED: f32 = 625.0;
/// `f32 [0xB9776C]` = 0.75 and `[0xBEB5D8]` = 1.666: the push on a dynamic body a probe hits (`0x456490`, `0x45645A`).
const HIT_PUSH_SPEED: u32 = 0x3F40_0000;
const HIT_PUSH_SIDE: u32 = 0x3FD5_3F7D;
/// The round robin's index for "cast every probe" (`0x4549D6`, `0x454D4E`).
const CAST_ALL: u8 = 6;

/// One probe slot (0x80 bytes at actor `+0x30` + 0x80·k).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TankProbe {
    /// `+0x00`: the hit fraction along the probe.
    pub fraction: f32,
    /// `+0x04`, `+0x08`: the forward and side grip over their caps.
    pub fwd_state: f32,
    pub side_state: f32,
    /// `+0x0C`: the probe's start in the world (the node).
    pub start: [f32; 3],
    /// `+0x18`: its end, the contact point with the ground in contact.
    pub end: [f32; 3],
    /// `+0x24`, `+0x30`: the last cast's hit normal and point.
    pub normal: [f32; 3],
    pub point: [f32; 3],
    /// `+0x3C`: the last cast's hit owner's guid, 0 for a miss.
    pub hit_guid: u32,
    /// `+0x40`, `+0x44`: the hit's surface words and byte, which only `0x4339D0` reads.
    pub surface: [u16; 2],
    pub surface_flag: u8,
    /// `+0x48`: the hit link's index in its owner's list.
    pub link_index: u32,
    /// `+0x4C`: the hit body's getMass, 0 for a body without one.
    pub hit_mass: f32,
    /// `+0x50`: on the ground.
    pub contact: bool,
    /// `+0x54`, `+0x58`: the forward and side grip.
    pub fwd_grip: f32,
    pub side_grip: f32,
    /// `+0x5C`: the node's model point, lifted by `SpringCmpLength`.
    pub local: [f32; 3],
    /// `+0x68`: `SpringExpLength` + `SpringCmpLength`.
    pub length: f32,
    /// `+0x6C` `SpringStrength`, `+0x70` `SpringDamp`, `+0x74` `SideFriction`, `+0x78` `FwdFriction`, `+0x7C` `Brake`.
    pub spring: f32,
    pub damper: f32,
    pub side_friction: f32,
    pub fwd_friction: f32,
    pub brake: f32,
}

/// The object at actor `+0x3D0` (0x20 bytes, ctor `0x453EC0`, vtables `0xBAA49C` / `0xBAA4B0`), which the step
/// `0x4552D0` gives the engine (`+0x14`) and the probes on the ground (`+0x1C`); `+0x18` is the body's box volume.
/// Its readers are not read: the port keeps the words (logged once, [`TankActor::apply_action`]).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TankTread {
    pub engine: f32,
    pub volume: f32,
    pub contacts: i32,
}

/// The tank actor (vtable [`TANK_ACTOR`]): the words its step reads and writes.
#[derive(Clone, Debug, PartialEq)]
pub struct TankActor {
    /// `+0x28`: the throttle (the command `0x7D3B632C`'s value; forward is negative).
    pub throttle: f32,
    /// `+0x2C`: the turn (−0.0 − the command `0x3483DBF1`'s value), scaled and cleared by the steering.
    pub turn: f32,
    /// `+0x30`: the probes in slot order ([`TANK_PROBE_NODES`]).
    pub probes: [TankProbe; TANK_PROBES],
    /// `+0x330`: the engine, eased toward the throttle.
    pub engine: f32,
    /// `+0x334` `EngineInertia`.
    pub engine_inertia: f32,
    /// `+0x338`..`+0x354`: the torque curve's points (position, ratio): (0, Ratio0), (Pos1, Ratio1), (Pos2, Ratio2),
    /// (1, Ratio3).
    pub curve: [[f32; 2]; 4],
    /// `+0x358` `EngineTorque`.
    pub engine_torque: f32,
    /// `+0x35C`: the steering, eased toward the turn.
    pub steer: f32,
    /// `+0x360`: the probe the round robin casts next, [`CAST_ALL`] for all six.
    pub cast_index: u8,
    /// `+0x364`: the speed over `MaxSpeed` (km/h), at most 1, as the drive last stored it.
    pub speed_ratio: f32,
    /// `+0x368`: the slope's share, 1 on the level.
    pub slope: f32,
    /// `+0x36C` `MaxSpeed` (km/h), `+0x370` `SteerSpeed`, `+0x374` `SteerInertia`, `+0x378` `SteerInertiaNoInput`.
    pub max_speed: f32,
    pub steer_speed: f32,
    pub steer_inertia: f32,
    pub steer_no_input: f32,
    /// `+0x37C`: the body's getMass after the build.
    pub mass: f32,
    /// `+0x380`: the body shape's box volume.
    pub volume: f32,
    /// `+0x39C` `EngineOffsetY`, `+0x3A0` `GravityFactor`, `+0x3A4` `HiSpeedSteerLoss`, `+0x3A8` `HiSpeedGrip`.
    pub engine_offset_y: f32,
    pub gravity_factor: f32,
    pub steer_loss: f32,
    pub hi_speed_grip: f32,
    /// `+0x3AC`..`+0x3B4` `AngDampX`, `Y`, `Z`.
    pub ang_damp: [f32; 3],
    /// `+0x3D0`.
    pub tread: TankTread,
}

/// `0x401740` (x87 at 53 bits) of an `f32` sum: the root.
fn root(x: f32) -> f64 {
    ld(x).sqrt()
}

/// `if 0 > x { 0 } else if x > 1 { 1 } else { x }` (`comiss`: a NaN kept).
fn clamp01(x: f32) -> f32 {
    if 0.0 > x {
        0.0
    } else if x > ONE {
        ONE
    } else {
        x
    }
}

/// `max(1.0, x)` as `comiss xmm(1.0), x; jbe`: 1.0 only when it is above x (a NaN kept).
fn at_least_one(x: f32) -> f32 {
    if ONE > x {
        ONE
    } else {
        x
    }
}

/// The probe slot's grip cap `max(Brake, FwdFriction)` (`comiss brake, fwd; ja`: the brake when above).
fn grip_cap(p: &TankProbe) -> f32 {
    if p.brake > p.fwd_friction {
        p.brake
    } else {
        p.fwd_friction
    }
}

/// The body's transform as D3DX reads it (`+0xE0`..`+0x11C`), the translation's w 1.0 (`[0xB9B664]`, `0x456CC4`,
/// `0x454B63`).
fn body_matrix(body: &mercs2_physics::hkp::RigidBody) -> [f32; 16] {
    let mut t = body_transform(body);
    t[15] = ONE;
    t
}

fn col(m: &mercs2_physics::hkp::motion::Motion, k: usize) -> [f32; 3] {
    [m.rotation[k][0], m.rotation[k][1], m.rotation[k][2]]
}

/// D3DXVec3TransformCoord `0x96BC70` with the port's `rcpps` model.
fn transform_coord(v: [f32; 3], m: &[f32; 16]) -> Result<[f32; 3], String> {
    mercs2_core::d3dx::vec3_transform_coord(v, m, mercs2_core::d3dx::RCPPS_ONE_CAPTURE_CPU)
}

/// The action create `0x441AB0` on a tank owner without an actor (`+0x140`), whose main link's body is `body`: a 0x3DC
/// actor on the body (`0x88CB70`, the base ctor `0x8E83A0`), the probe slots by `0x454AD0` (their `+0x40`..`+0x44` 0,
/// the rest the allocator's), `+0x360` = [`CAST_ALL`], `+0x28`, `+0x2C`, `+0x364`, `+0x35C` 0 (`0x4549D3`–`0x4549F5`),
/// then the record copy `0x454DE0` with `record` (the `_TankPhysics` lookup `0x5857E0` on `0x17BC2C8`):
///
/// 1. The words: `+0x36C` `MaxSpeed`, `+0x370`.. as [`TankActor`] names them, `+0x37C` `Mass`, `+0x334` `EngineInertia`,
///    the curve's ratios and positions, `+0x330` and `+0x338` 0, `+0x350` 1.0 (x87 `fld`/`fstp`).
/// 2. `+0x37C` = the body's getMass (`0x454F39`); the tread object (`0x84AC20`, `0x453EC0`) at `+0x3D0`.
/// 3. Each probe node of [`TANK_PROBE_NODES`] found by the hardpoint lookup `0x688720` on the owner's model
///    (`+0x3D4`): its slot's words (`0x454F96`–`0x455111`). The port reads the node's model matrix from the HIER
///    (INFERRED: the instance is at its bind pose when the action is created). A node the model lacks leaves its slot
///    as the allocator left it: retail reads that memory, the port has zeros and logs one line.
/// 4. The centre of mass: setCenterOfMassLocal `0x8D5290` of the body's centre (`+0x160`) plus `CenterOfMassOffset`,
///    w 0; the old centre kept at `+0x3C4`.
/// 5. `+0x380`: ((max.z − min.z)·(max.y − min.y))·(max.x − min.x) of the body shape's getAabb at the identity
///    `[0xBF65A0]`, tolerance 0. A body without a shape is an error (the virtual call on its null shape).
pub fn tank_actor(record: &mercs2_formats::tank_physics::TankPhysics, hier: &[HierNode], guid: u32, body: &mut BuiltBody) -> Result<TankActor, String> {
    let copy = |at: usize| st(ld(record.f32(at)));
    let mut a = TankActor {
        throttle: 0.0,
        turn: 0.0,
        probes: [TankProbe::default(); TANK_PROBES],
        engine: 0.0,
        engine_inertia: copy(ENGINE_INERTIA),
        curve: [
            [0.0, copy(ENGINE_TORQUE_RATIO)],
            [copy(ENGINE_TORQUE_POS), copy(ENGINE_TORQUE_RATIO + 4)],
            [copy(ENGINE_TORQUE_POS + 4), copy(ENGINE_TORQUE_RATIO + 8)],
            [ONE, copy(ENGINE_TORQUE_RATIO + 12)],
        ],
        engine_torque: copy(ENGINE_TORQUE),
        steer: 0.0,
        cast_index: CAST_ALL,
        speed_ratio: 0.0,
        slope: 0.0,
        max_speed: copy(MAX_SPEED),
        steer_speed: copy(STEER_SPEED),
        steer_inertia: copy(STEER_INERTIA),
        steer_no_input: copy(STEER_INERTIA_NO_INPUT),
        mass: body.body.motion.mass(),
        volume: 0.0,
        engine_offset_y: copy(ENGINE_OFFSET_Y),
        gravity_factor: copy(GRAVITY_FACTOR),
        steer_loss: copy(HI_SPEED_STEER_LOSS),
        hi_speed_grip: copy(HI_SPEED_GRIP),
        ang_damp: [copy(ANG_DAMP), copy(ANG_DAMP + 4), copy(ANG_DAMP + 8)],
        tread: TankTread::default(),
    };
    let (exp, cmp) = (copy(SPRING_EXP_LENGTH), copy(SPRING_CMP_LENGTH));
    for (slot, &hash) in a.probes.iter_mut().zip(TANK_PROBE_NODES.iter()) {
        let Some(node) = hier.iter().find(|h| h.hash == hash) else {
            println!("[havok] tank 0x{guid:08X}: its model has no probe node 0x{hash:08X}: the record copy 0x454DE0 leaves that slot as the allocator left it (retail reads that memory; the port's slot is zeros)");
            continue;
        };
        let m = car_bone_matrix(hier, node.index).map_err(|e| format!("tank 0x{guid:08X}: {e}"))?;
        let (x, y, z) = (m[12], add(m[13], cmp), m[14]);
        let length = add(exp, cmp);
        let hsg = at_least_one(a.hi_speed_grip);
        let mut p = TankProbe {
            fraction: ONE,
            start: [x, y, z],
            end: [x, sub(y, length), z],
            normal: [0.0, ONE, 0.0],
            surface: [0xFFFF, 0xFFFF],
            contact: true,
            fwd_grip: copy(FWD_FRICTION),
            side_grip: copy(SIDE_FRICTION),
            local: [x, y, z],
            length,
            spring: copy(SPRING_STRENGTH),
            damper: copy(SPRING_DAMP),
            side_friction: copy(SIDE_FRICTION),
            fwd_friction: copy(FWD_FRICTION),
            brake: copy(BRAKE),
            ..TankProbe::default()
        };
        let f = mul(grip_cap(&p), hsg);
        p.fwd_state = if f > 0.0 { div(p.fwd_grip, f) } else { 0.0 };
        let s = mul(hsg, p.side_friction);
        p.side_state = if s > 0.0 { div(p.side_grip, s) } else { 0.0 };
        *slot = p;
    }
    let old = body.body.motion.com_local;
    let off = record.vec3(CENTER_OF_MASS_OFFSET);
    body.set_center_of_mass_local([add(old[0], off[0]), add(off[1], old[1]), add(off[2], old[2]), 0.0]).map_err(|e| format!("tank 0x{guid:08X}: {e}"))?;
    let shape = body.shape.as_ref().ok_or_else(|| format!("tank 0x{guid:08X}: node {}: the record copy takes the box of the body's shape (0x4551C6), and the body has none", body.node))?;
    let b = shape.get_aabb(&CAR_VOLUME_TRANSFORM, 0.0).map_err(|e| format!("tank 0x{guid:08X}: {e}"))?;
    a.volume = mul(mul(sub(b.max[2], b.min[2]), sub(b.max[1], b.min[1])), sub(b.max[0], b.min[0]));
    a.tread.volume = a.volume;
    Ok(a)
}

/// What the tank owner's build slot `0x441BB0` and the common owner setup `0x431760` leave on a tank's links and owner.
pub struct TankBuild {
    /// The links' bodies, in link order.
    pub bodies: Vec<BuiltBody>,
    /// The instance's system-group slots.
    pub groups: [u16; GROUP_SLOTS],
    /// Each body's buoyancy action (`0x431080`), in the bodies' order.
    pub buoyancy: Vec<BuoyancyAction>,
    /// Each body's gravity scaler (`0x431760`, `0x4318C4`): the entity's `PhysicsPropertyGravityScaler` row on each body
    /// that is neither fixed nor keyframed.
    pub gravity: Vec<Option<GravityScalerAction>>,
    /// The owner the links point at.
    pub owner: LinkOwner,
    /// Each link's `+0x5A`: neither slot sets it; the common setup sets it on every link for an entity whose
    /// `PhysicsDefaultActivator` byte is not 0.
    pub wake_on_add: Vec<bool>,
    /// The actor (`+0x140`), on link 0's body; `None` when the owner's `+0x15` is set (`0x441ACE`).
    pub actor: Option<TankActor>,
}

/// A tank entity's build, waiting for [`HavokGame::sync_tanks`] to put it in the world.
pub struct TankBuilt(pub TankBuild);

/// The tank whose record is `record`, entity `guid` (whose physics rows are `physics`), on `model` at `matrix`, with
/// the node-enable bitset `enable` and the system groups `groups`: the build slot `0x441BB0` and the common owner
/// setup's actions.
///
/// - CreatePhysics (vtable `+0x128`, `0x430E90`) with the layer record `0x417A10` writes for index 0 (`xor ecx, ecx` at
///   `0x441C21`, the car's), quality 3, the record's `Mass` as it is (`fld [ebx]`, `0x441C32`), two-pass 1
///   (`0x441C44`) and the merge byte from `+0x15` ([`class_record`] of [`TANK_OWNER`]). No link: the slot returns 0
///   (`0x441C63`); what its caller does then is not read, an error.
/// - The action create `0x441AB0` ([`tank_actor`]) on the main link (link 0) before `0x431080` (`0x441C73`), so the
///   actor is first on link 0's action list, then the buoyancy action, then the gravity scaler.
/// - `0x431080`: a buoyancy action on every link, as the car's ([`BuoyancyAction::init`]).
/// - Physics on (`+0x1C`) when the owner's `+0x130` is 1 (`0x441C7B`): the caller's ([`HavokGame::sync_tanks`]).
/// - Property `0x2004` of every link's body = the largest getMass of the links' bodies (`0x441C8D`–`0x441D6B`:
///   setProperty `0x8DC8B0` when the body has one, else addProperty `0x8DC7A0`; the value the float's bits, high word 0).
/// - The common setup `0x431760` (`0x43184B`–`0x4318B6`): every link's `+0x5A` when the entity's `PhysicsDefaultActivator`
///   byte is not 0, or else when its `PendingSceneObject` record (`0xDF9C10`, `0x520EF0`) has bit 3 (the activation's
///   second argument: 1 on every runtime spawn's path, 0 on the grid's). `pending_a2` is that bit as the caller knows
///   it. The snapshot `driving/tank_body_dump` holds a script-spawned AMX30 (no `PhysicsDefaultActivator` row) with
///   `+0x5A` = 1 on its link.
///
/// `place` is the entity matrix and the node-enable bitset.
pub fn tank(record: &mercs2_formats::tank_physics::TankPhysics, model: &UnitModel, guid: u32, physics: &crate::worldutil::EntityPhysics, place: (Matrix, EnableBits), groups: SystemGroups, pending_a2: bool) -> Result<TankBuild, String> {
    let (matrix, enable) = place;
    let class = class_record(TANK_OWNER)?;
    let owner = link_owner(guid, TANK_OWNER, physics.uncrushable)?;
    let (mut bodies, slots) = create_physics(&model.physics, &build_args(class, matrix, enable)?, groups, record.f32(MASS))?;
    if bodies.is_empty() {
        return Err(format!("tank 0x{guid:08X}: CreatePhysics built no link, so the build slot returns 0 (0x441C63); what its caller does then is not read"));
    }
    let actor = if owner.flag_15 { None } else { Some(tank_actor(record, &model.hier, guid, &mut bodies[0])?) };
    let component = physics.buoyancy.map(|b| b.floats());
    let mut buoyancy = Vec::new();
    for b in &bodies {
        let aabb = b.shape.as_ref().map(|s| s.get_aabb(&IDENTITY_TRANSFORM, 0.0)).transpose().map_err(|e| format!("tank 0x{guid:08X}: node {}: {e}", b.node))?;
        let mut a = BuoyancyAction::new();
        a.init(guid, aabb.as_ref(), &b.body.motion.get_inertia_local(), b.body.motion.mass(), component, Some(owner.type_id));
        buoyancy.push(a);
    }
    let mut most = 0.0f32;
    for b in &bodies {
        let m = b.body.motion.mass();
        if m > most {
            most = m;
        }
    }
    for b in &mut bodies {
        let value = u64::from(most.to_bits());
        if b.body.has_property(PROPERTY_LINK_MASS) {
            b.body.set_property(PROPERTY_LINK_MASS, value);
        } else {
            b.body.add_property(PROPERTY_LINK_MASS, value);
        }
    }
    let gravity = bodies.iter().map(|b| physics.gravity_scale.filter(|_| gravity_scaler::attaches_to(b.body.motion.motion_type)).map(GravityScalerAction::new)).collect();
    let wake = physics.default_activate.is_some_and(|a| a != 0) || pending_a2;
    let wake_on_add = vec![wake; bodies.len()];
    Ok(TankBuild { bodies, groups: slots, buoyancy, gravity, owner, wake_on_add, actor })
}

/// The property the tank's build slot writes on every link's body: the largest link mass (`push 0x2004`, `0x441D57`).
pub const PROPERTY_LINK_MASS: u32 = 0x2004;

/// What the command slot `0x441900` asks of the world: wake link 0's body.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TankCommand {
    pub wake: bool,
    /// `0x262E1E47`: each link's body set upright at its place and 3.0 (`[0xBA8990]`) higher through `0x41D9B0`
    /// (`0x441994`–`0x441A58`), which is not ported.
    pub upright: bool,
}

impl TankActor {
    /// The actor's part of the command slot `0x441900` (owner vtable `+0x134`): a value that is not 0 (`ucomiss`, a NaN
    /// not 0) wakes the body when its island is not marked active (`0x8DD630`, `0x8DDA50`); then `0x3483DBF1` (Turn)
    /// `+0x2C` = −0.0 − value, `0x6C5F1491` `+0x28` = `+0x2C` = 0, `0x7D3B632C` `+0x28` = value (x87 `fld`/`fstp`),
    /// `0x262E1E47` the upright, any other nothing.
    pub fn command(&mut self, hash: u32, value: f32) -> TankCommand {
        let mut c = TankCommand { wake: value != 0.0, upright: false };
        match hash {
            CAR_COMMAND_STEER => self.turn = sub(MINUS_ZERO, value),
            CAR_COMMAND_RELEASE => {
                self.throttle = 0.0;
                self.turn = 0.0;
            }
            CAR_COMMAND_THROTTLE => self.throttle = value,
            CAR_COMMAND_UPRIGHT => c.upright = true,
            _ => {}
        }
        c
    }

    /// `0x455210(ecx = actor; a, b)` (`ret 8`, slot 10 of [`TANK_ACTOR`], `0xBAA498`): the velocity of the body's material at the
    /// end point of probe slot `a + 2·b` (`0x455230`–`0x455246`, the slot's `+0x18`; the point velocity `0x412710`,
    /// [`mercs2_physics::hkp::motion::Motion::point_velocity`]) along the body's third rotation column (`+0x100`), summed as
    /// (z·c.z + y·c.y) + x·c.x in SSE. 0.0 for an actor without a body (`+0x18` null, `0x455221`). A slot outside the six
    /// probes is read by the exe from the actor's other words; here it is an error.
    pub fn probe_point_speed(&self, body: Option<&mercs2_physics::hkp::motion::Motion>, a: i32, b: i32) -> Result<f32, String> {
        let Some(m) = body else { return Ok(0.0) };
        let k = a.wrapping_add(b.wrapping_mul(2));
        let probe = usize::try_from(k).ok().and_then(|k| self.probes.get(k)).ok_or_else(|| format!("tank probe slot {a} + 2·{b}: the exe reads the actor's words past the six probes (0x455230), which the port does not hold"))?;
        let v = m.point_velocity([probe.end[0], probe.end[1], probe.end[2], 0.0]);
        let c = col(m, 2);
        Ok(add(add(mul(v[2], c[2]), mul(v[1], c[1])), mul(v[0], c[0])))
    }

    /// The probes on the ground (`+0x50`), counted in slot order.
    pub fn contacts(&self) -> i32 {
        self.probes.iter().filter(|p| p.contact).count() as i32
    }

    /// The actor's slot 9, the probe casts `0x454AE0(ecx = actor; dt, first)` (`ret 8`), on the body `body` (link 0's)
    /// with the owner's `+0x40` `owner_flag_40` and the world of the owner's phantom:
    ///
    /// 1. With `+0x360` = [`CAST_ALL`]: every probe in slot order ([`Self::probe_cast`], `0x454C20`).
    /// 2. Else a probe is cast when `first` is set, or the body's squared speed ((x² + y²) + z²) squared is above
    ///    [`CAST_SPEED`], or a probe after the first has a normal whose cosine with the first's ((z·z′ + x·x′) + y′·y) is
    ///    below 0.95 ([`FORWARD_GRIP_RATE`], the same word); that probe is the one `+0x360` names. Without one nothing.
    /// 3. After a cast: the owner's vtable `+0x30` (`0x42C090`, its `+0x40`) set gives `+0x360` = [`CAST_ALL`], else
    ///    (`+0x360` + 1) mod 6.
    pub fn probe_casts(&mut self, body: &mercs2_physics::hkp::RigidBody, owner_flag_40: bool, rays: &mut CarRays<BroadphaseHandle>, dt: f32, first: bool) -> Result<Vec<TankHitPush>, String> {
        let m = body_matrix(body);
        let mut pushes = Vec::new();
        if self.cast_index == CAST_ALL {
            for k in 0..TANK_PROBES {
                pushes.extend(self.probe_cast(k, &m, body, rays, dt)?);
            }
        } else {
            let v = body.motion.linear_velocity;
            let s = add(add(mul(v[0], v[0]), mul(v[1], v[1])), mul(v[2], v[2]));
            let mut cast = first || mul(s, s) > CAST_SPEED;
            if !cast {
                let n0 = self.probes[0].normal;
                let cos = f32::from_bits(FORWARD_GRIP_RATE);
                cast = self.probes[1..].iter().any(|p| cos > add(add(mul(p.normal[2], n0[2]), mul(p.normal[0], n0[0])), mul(n0[1], p.normal[1])));
            }
            if !cast {
                return Ok(pushes);
            }
            let k = usize::from(self.cast_index);
            pushes.extend(self.probe_cast(k, &m, body, rays, dt)?);
        }
        self.cast_index = if owner_flag_40 { CAST_ALL } else { ((u32::from(self.cast_index) + 1) % 6) as u8 };
        Ok(pushes)
    }

    /// The probe cast `0x456250(dt, owner, body, volume)` (esi = slot `k`, edi = the body's matrix `m`; `ret 0x10`):
    ///
    /// 1. From the node (D3DXVec3TransformCoord of `+0x5C` by `m`) down the body's up axis by `+0x68`: from − up·len.
    /// 2. The owner raycast `0x432A30` (the phantom on, [`CarRayOwner::phantom_on`]; [`phantom_game_ray`] with the
    ///    owner's guid as the ignore key). A miss: `+0x3C` = 0 and nothing else (`0x45659B`).
    /// 3. A hit: `+0x24` the normal, `+0x30` the point, `+0x40` / `+0x44` the surface words; with the hit link's owner
    ///    set (`0x45635C`): `+0x4C` its body's getMass (0 without a body), `+0x3C` the owner's guid, `+0x48` the link's
    ///    index.
    /// 4. A hit body of mass above 0 (x87 `fcomip`, `0x4563AE`) is pushed (`0x4563B8`–`0x456560`): the answer
    ///    [`TankHitPush`] for the caller's applyPointImpulse `0x8D5CD0` on that body, and `0x4339D0` with the speed along
    ///    the tank at the point, which is not ported (logged once by the caller).
    fn probe_cast(&mut self, k: usize, m: &[f32; 16], body: &mercs2_physics::hkp::RigidBody, rays: &mut CarRays<BroadphaseHandle>, dt: f32) -> Result<Option<TankHitPush>, String> {
        let p = &self.probes[k];
        let from = transform_coord(p.local, m)?;
        let len = p.length;
        let to = [sub(from[0], mul(len, m[4])), sub(from[1], mul(m[5], len)), sub(from[2], mul(m[6], len))];
        let ph = {
            let (world, listener) = rays.world.havok();
            rays.owner.phantom_on(world, rays.main_link, listener)?
        };
        let aabb = {
            let b = &rays.world.havok().0.aabb_phantom(ph).aabb;
            [b.min, b.max]
        };
        let (hit, owner) = {
            let links: &dyn CarRayWorld<BroadphaseHandle> = &*rays.world;
            let hit = phantom_game_ray(&mut CarPhantomCast { world: links, phantom: ph }, &aabb, from, to, rays.owner.guid, &|r| links.owner_of(r), &mut |r| links.shape(r))?;
            let owner = match &hit {
                Some(h) => links.owner_of(h.root).map(|g| links.link_index(h.root).map(|i| (g, i))).transpose()?,
                None => None,
            };
            (hit, owner)
        };
        let p = &mut self.probes[k];
        let Some(h) = hit else {
            p.hit_guid = 0;
            return Ok(None);
        };
        p.normal = h.normal;
        p.point = h.point;
        p.surface = h.surface;
        p.surface_flag = h.surface_flag;
        // The link's body `+0x38`: a phantom's link has none.
        let body_mass = match h.root {
            BroadphaseHandle::Entity(e) => Some((rays.world.havok().0.entities.bodies[e].motion.mass(), e)),
            BroadphaseHandle::Phantom(_) => None,
        };
        if let Some((guid, index)) = owner {
            p.hit_mass = body_mass.map_or(0.0, |(m, _)| m);
            p.hit_guid = guid;
            p.link_index = index;
        }
        let Some((mass, hit_body)) = body_mass else { return Ok(None) };
        if !(ld(mass) > 0.0) {
            return Ok(None);
        }
        let c0 = col(&body.motion, 0);
        let c2 = col(&body.motion, 2);
        let a = [sub(MINUS_ZERO, c0[0]), sub(MINUS_ZERO, c0[1]), sub(MINUS_ZERO, c0[2])];
        let v = body.motion.point_velocity([h.point[0], h.point[1], h.point[2], 0.0]);
        let along = add(add(mul(c2[2], v[2]), mul(c2[1], v[1])), mul(c2[0], v[0]));
        let s = mul(along, f32::from_bits(HIT_PUSH_SPEED));
        let side = f32::from_bits(HIT_PUSH_SIDE);
        let push = [sub(mul(a[0], side), mul(c2[0], s)), sub(mul(a[1], side), mul(c2[1], s)), sub(mul(a[2], side), mul(c2[2], s))];
        let j = st(fmul(ld(body.motion.mass()), ld(dt)));
        Ok(Some(TankHitPush { body: hit_body, impulse: [mul(push[0], j), mul(push[1], j), mul(push[2], j), 0.0], point: [h.point[0], h.point[1], h.point[2], 0.0], speed: along }))
    }

    /// applyAction `0x454D80(stepInfo)` on the actor's body `car` (nothing without one, `0x454D8C`) with the step's
    /// `dt` (stepInfo `+8`): the slope `0x4565B0`, the suspension and grip `0x456840`, the drive `0x455AA0`, the steering
    /// `0x4555E0`, then the extra gravity and angular damping `0x4552D0`.
    pub fn apply_action(&mut self, car: &mut dyn CarBody, dt: f32) -> Result<(), String> {
        self.slope_step(car.body());
        self.suspension(car, dt)?;
        self.drive(car, dt);
        self.steering(car, dt);
        self.damping(car, dt);
        Ok(())
    }

    /// `0x4565B0`: the slope's share `+0x368` = 1 − clamp01((s − (lo − w)) / w), where s is the larger in square of the
    /// asin of the body's forward axis' y (`0x401630` of the third column) and of the side axis' y over its length
    /// (the length x87, 0 for a zero length), lo = (60° − 45°)·|engine| + 45°, w = (20° − 20°)·|engine| + 20°, each
    /// in radians (`[0xD69C0C]` times the degrees). The asin is MSVCR80's on the double (`0xA74BA6`); the port takes
    /// Rust's (INFERRED equal after the rounding to `f32`).
    fn slope_step(&mut self, body: &mercs2_physics::hkp::RigidBody) {
        let deg = f32::from_bits(DEGREE);
        let a = mul(deg, SLOPE_START_DEGREES);
        let t = self.engine.abs();
        let lo = add(mul(sub(mul(deg, SLOPE_START_FULL_DEGREES), a), t), a);
        let c = mul(deg, SLOPE_SPAN_DEGREES);
        let w = add(mul(sub(c, c), t), c);
        let m = &body.motion;
        let f = col(m, 2);
        let fy = normalised_y(f);
        let s1 = (f64::from(fy)).asin() as f32;
        let x = col(m, 0);
        let len = root(add(add(mul(x[1], x[1]), mul(x[2], x[2])), mul(x[0], x[0])));
        let sy = if len == 0.0 { 0.0 } else { mul(div(ONE, len as f32), x[1]) };
        let s2 = (f64::from(sy)).asin() as f32;
        let s = if mul(s1, s1) > mul(s2, s2) { s1 } else { s2 };
        let r = clamp01(div(sub(s, sub(lo, w)), w));
        self.slope = sub(ONE, r);
    }

    /// `0x456840(dt)`: nothing for a body of getMass 0 (x87 `fucomip`) or a dt of 0 (`ucomiss`). Else, with the body's
    /// frame, velocity and the speed ratio r (|v| (x87) over `MaxSpeed` without the 3.6, 0 below 0, 1 above 1) read once,
    /// and `brake` = throttle · (v · forward) above [`BRAKING`], for each probe in slot order:
    ///
    /// 1. The grips scaled back from their states: `+0x54` = (max(1, `HiSpeedGrip`)·cap)·`+0x04`, `+0x58` =
    ///    (`SideFriction`·max(1, …))·`+0x08`; the start (TransformCoord of `+0x5C`) and the end at the full length.
    /// 2. The fraction: 1, or with a hit (`+0x3C`) and a squared length across the hit plane above 1e-4 the plane's
    ///    crossing, clamped to [0, 1]. Below 1: the end at that length and `+0x50` set, else `+0x50` clear.
    /// 3. The spring, below 1 and when the hit body's mass is 0 or above the tank's (x87): c = len − cur; damping
    ///    ((cur − prev)/dt)·`SpringDamp`, at least 0; J = max(0, (K·c − damping)·getMass)·c·dt (x87 for the first
    ///    product), along the up axis with x and z times (1 − slope).
    /// 4. The grips on the ground: k = `HiSpeedGrip`·r + (1 − r); forward toward `Brake` when braking, else
    ///    (1 − |throttle|)·`FwdFriction`, from `+0x54`·k at rate 0.95; side toward `SideFriction` from `+0x58`·k at 0.8
    ///    ([`car_lerp`] = `0x714D90`), each at least 0. Off the ground both 0.
    /// 5. The friction `0x4571B0` ([`car_axle_friction`]) at the end with the forward and side axes and the two grips,
    ///    times dt, its y times (1 − slope); the states `+0x04`, `+0x08` from the grips over their caps (0 for a cap
    ///    not above 0).
    ///
    /// Then for each probe: wake and applyPointImpulse of the spring at the start, wake and applyPointImpulse of the
    /// friction at the end (`0x457071`–`0x457198`).
    fn suspension(&mut self, car: &mut dyn CarBody, dt: f32) -> Result<(), String> {
        let (frame, v, mass) = {
            let b = car.body();
            (body_matrix(b), b.motion.linear_velocity, b.motion.mass())
        };
        if mass == 0.0 || dt == 0.0 {
            return Ok(());
        }
        let up = [frame[4], frame[5], frame[6]];
        let forward = [frame[8], frame[9], frame[10]];
        let side = [frame[0], frame[1], frame[2]];
        let r64 = root(add(add(mul(v[0], v[0]), mul(v[2], v[2])), mul(v[1], v[1]))) / ld(self.max_speed);
        let r32 = st(r64);
        let ratio = if 0.0 > r64 {
            0.0
        } else if r32 > ONE {
            ONE
        } else {
            r32
        };
        let along = add(add(mul(v[0], forward[0]), mul(v[2], forward[2])), mul(v[1], forward[1]));
        let braking = mul(along, self.throttle) > f32::from_bits(BRAKING);
        let keep = sub(ONE, self.slope);
        let mut springs = [[0.0f32; 4]; TANK_PROBES];
        let mut frictions = [[0.0f32; 4]; TANK_PROBES];
        for k in 0..TANK_PROBES {
            let p = &mut self.probes[k];
            let len = p.length;
            let prev = mul(len, p.fraction);
            let hsg = at_least_one(self.hi_speed_grip);
            p.fwd_grip = mul(mul(hsg, grip_cap(p)), p.fwd_state);
            p.side_grip = mul(mul(p.side_friction, hsg), p.side_state);
            let start = transform_coord(p.local, &frame)?;
            p.start = start;
            p.end = [sub(start[0], mul(up[0], len)), sub(start[1], mul(up[1], len)), sub(start[2], mul(up[2], len))];
            let mut fraction = ONE;
            if p.hit_guid != 0 {
                let (s, e, n, q) = (p.start, p.end, p.normal, p.point);
                let d = add(add(mul(sub(e[1], s[1]), n[1]), mul(sub(e[2], s[2]), n[2])), mul(sub(e[0], s[0]), n[0]));
                if mul(d, d) > f32::from_bits(PLANE_EPSILON) {
                    let num = sub(sub(sub(add(add(mul(q[0], n[0]), mul(q[2], n[2])), mul(n[1], q[1])), mul(s[0], n[0])), mul(s[1], n[1])), mul(s[2], n[2]));
                    fraction = clamp01(div(num, d));
                }
            }
            p.fraction = fraction;
            let mut cur = len;
            p.contact = ONE > fraction;
            if p.contact {
                cur = mul(fraction, len);
                p.end = [sub(start[0], mul(up[0], cur)), sub(start[1], mul(up[1], cur)), sub(start[2], mul(up[2], cur))];
            }
            if ONE > p.fraction && (p.hit_mass == 0.0 || ld(p.hit_mass) > ld(mass)) {
                let c = sub(len, cur);
                let damping = mul(div(sub(cur, prev), dt), p.damper);
                let damping = if damping > 0.0 { damping } else { 0.0 };
                let kc = st(fmul(ld(p.spring), ld(c)));
                let f64v = fmul(fsub(ld(kc), ld(damping)), ld(mass));
                let f = if f64v > 0.0 { st(f64v) } else { 0.0 };
                let j = mul(mul(f, c), dt);
                springs[k] = [mul(mul(up[0], j), keep), mul(up[1], j), mul(mul(up[2], j), keep), 0.0];
            }
            if p.contact {
                let g = add(mul(self.hi_speed_grip, ratio), sub(ONE, ratio));
                let target = if braking { p.brake } else { mul(sub(ONE, self.throttle.abs()), p.fwd_friction) };
                let fwd = car_lerp(f32::from_bits(FORWARD_GRIP_RATE), dt, mul(p.fwd_grip, g), target);
                p.fwd_grip = if 0.0 > fwd { 0.0 } else { fwd };
                let sd = car_lerp(f32::from_bits(SIDE_GRIP_RATE), dt, mul(p.side_grip, g), p.side_friction);
                p.side_grip = if 0.0 > sd { 0.0 } else { sd };
            } else {
                p.fwd_grip = 0.0;
                p.side_grip = 0.0;
            }
            let axle = CarAxle { point: p.end, forward, side, coef: [p.fwd_grip, p.side_grip], count: 0 };
            let fr = car_axle_friction(car.body(), &axle);
            let p = &mut self.probes[k];
            frictions[k] = [mul(fr[0], dt), mul(keep, mul(fr[1], dt)), mul(fr[2], dt), 0.0];
            let hsg = at_least_one(self.hi_speed_grip);
            let f = mul(hsg, grip_cap(p));
            p.fwd_state = if f > 0.0 { div(p.fwd_grip, f) } else { 0.0 };
            let s = mul(p.side_friction, hsg);
            p.side_state = if s > 0.0 { div(p.side_grip, s) } else { 0.0 };
        }
        for k in 0..TANK_PROBES {
            let p = &self.probes[k];
            car.wake();
            car.body().motion.apply_point_impulse(springs[k], [p.start[0], p.start[1], p.start[2], 0.0]);
            car.wake();
            car.body().motion.apply_point_impulse(frictions[k], [p.end[0], p.end[1], p.end[2], 0.0]);
        }
        Ok(())
    }

    /// `0x455AA0(dt)` (esi = the actor, edi = the body): the drive.
    ///
    /// 1. The forward speed (v.x·f.x + v.z·f.z) + v.y·f.y; the probes on the ground counted and their normals summed in
    ///    slot order (the first one's copied); the ratio |v| (x87) / `MaxSpeed` · 3.6, 1 at and above 1 (x87 compare).
    /// 2. The engine `+0x330` eased toward the throttle at `EngineInertia` ([`car_lerp`]), clamped to [−1, 1].
    /// 3. The curve's segment: the first of Pos1, Pos2 above the ratio, else the last.
    /// 4. No probe on the ground: `+0x364` = the ratio and nothing else. Else the mean normal n, the direction d =
    ///    (−0.0 − side) × n normalised (`0x401740` x87, 0 for a zero length), or the forward axis when its square is not
    ///    above 0; the force F = |engine|·curve(ratio)·`EngineTorque`·200·throttle·dt; the impulse (−0.0 − F)·d.
    /// 5. Unless throttle · forward speed is above 0.1 or the ratio is not below 1: wake and applyPointImpulse at the
    ///    centre of mass (`+0x130`) moved `EngineOffsetY` along the up axis. `+0x364` = the ratio.
    fn drive(&mut self, car: &mut dyn CarBody, dt: f32) {
        let (c0, c1, c2, v, com) = {
            let m = &car.body().motion;
            (col(m, 0), col(m, 1), col(m, 2), m.linear_velocity, m.com1)
        };
        let fs = add(add(mul(v[0], c2[0]), mul(v[2], c2[2])), mul(v[1], c2[1]));
        let mut count = 0i32;
        let mut sum = [0.0f32; 3];
        for (k, p) in self.probes.iter().enumerate() {
            if !p.contact {
                continue;
            }
            count += 1;
            sum = if k == 0 { p.normal } else { [add(p.normal[0], sum[0]), add(p.normal[1], sum[1]), add(p.normal[2], sum[2])] };
        }
        let r64 = fmul(root(add(add(mul(v[0], v[0]), mul(v[2], v[2])), mul(v[1], v[1]))) / ld(self.max_speed), ld(f32::from_bits(KMH)));
        let ratio = if 1.0 > r64 { st(r64) } else { ONE };
        let e = car_lerp(self.engine_inertia, dt, self.engine, self.throttle);
        self.engine = if ENGINE_LEAST > e {
            ENGINE_LEAST
        } else if e > ONE {
            ONE
        } else {
            e
        };
        let mut seg = 1;
        while seg < 3 && !(self.curve[seg][0] > ratio) {
            seg += 1;
        }
        if count <= 0 {
            self.speed_ratio = ratio;
            return;
        }
        let inv = div(ONE, count as f32);
        let n = [mul(inv, sum[0]), mul(sum[1], inv), mul(sum[2], inv)];
        let a = [sub(MINUS_ZERO, c0[0]), sub(MINUS_ZERO, c0[1]), sub(MINUS_ZERO, c0[2])];
        let d = [sub(mul(a[2], n[1]), mul(a[1], n[2])), sub(mul(n[2], a[0]), mul(a[2], n[0])), sub(mul(a[1], n[0]), mul(n[1], a[0]))];
        let l2 = add(add(mul(d[0], d[0]), mul(d[2], d[2])), mul(d[1], d[1]));
        let dir = if l2 > 0.0 {
            let l = root(l2);
            if l == 0.0 {
                [0.0; 3]
            } else {
                let inv = div(ONE, l as f32);
                [mul(inv, d[0]), mul(d[1], inv), mul(d[2], inv)]
            }
        } else {
            c2
        };
        let (lo, hi) = (self.curve[seg - 1], self.curve[seg]);
        let t = div(sub(ratio, lo[0]), sub(hi[0], lo[0]));
        let curve = add(mul(sub(ONE, t), lo[1]), mul(hi[1], t));
        let force = mul(mul(mul(mul(mul(self.engine.abs(), curve), self.engine_torque), DRIVE_SCALE), self.throttle), dt);
        let s = sub(MINUS_ZERO, force);
        let impulse = [mul(dir[0], s), mul(dir[1], s), mul(dir[2], s), 0.0];
        self.speed_ratio = ratio;
        if mul(self.throttle, fs) > f32::from_bits(BRAKING) || !(ONE > ratio) {
            return;
        }
        let y = self.engine_offset_y;
        let point = [add(mul(y, c1[0]), com[0]), add(mul(c1[1], y), com[1]), add(mul(c1[2], y), com[2]), 0.0];
        car.wake();
        car.body().motion.apply_point_impulse(impulse, point);
    }

    /// `0x4555E0(dt)` (edi = the actor): the steering.
    ///
    /// 1. k = clamp01(1 − `HiSpeedSteerLoss`·ratio), the ratio as the drive's (x87, 1 at and above 1); the turn `+0x2C`
    ///    times k. A turn of 0, or the steering times the turn below −0.01, or a steering larger than the turn (|·|)
    ///    eases at `SteerInertiaNoInput` toward 0 (the turn cleared); else at `SteerInertia` toward the turn.
    /// 2. `+0x35C` = [`car_lerp`] of the steering; a = getMass·(`SteerSpeed`·k)·steering.
    /// 3. Two impulses along the forward axis, (−0.0 − f)·a·dt at the centre of mass (`+0x130`) less the side axis and
    ///    f·a·dt at it plus the side axis (each plus [`STEER_LIFT`] along the up axis): a couple about the up axis, with
    ///    no ground test (`0x455A0D`, `0x455A7E`).
    fn steering(&mut self, car: &mut dyn CarBody, dt: f32) {
        let (c0, c1, c2, v, com, mass) = {
            let m = &car.body().motion;
            (col(m, 0), col(m, 1), col(m, 2), m.linear_velocity, m.com1, m.mass())
        };
        let r64 = fmul(root(add(add(mul(v[2], v[2]), mul(v[1], v[1])), mul(v[0], v[0]))) / ld(self.max_speed), ld(f32::from_bits(KMH)));
        let ratio = if 1.0 > r64 { st(r64) } else { ONE };
        let k = clamp01(sub(ONE, mul(self.steer_loss, ratio)));
        let speed = mul(self.steer_speed, k);
        self.turn = mul(self.turn, k);
        let no_input = self.turn == 0.0 || f32::from_bits(STEER_SIGN) > mul(self.steer, self.turn) || self.steer.abs() > self.turn.abs();
        let inertia = if no_input {
            self.turn = 0.0;
            self.steer_no_input
        } else {
            self.steer_inertia
        };
        self.steer = car_lerp(inertia, dt, self.steer, self.turn);
        let a = mul(mul(mass, speed), self.steer);
        let i1 = [mul(mul(sub(MINUS_ZERO, c2[0]), a), dt), mul(mul(sub(MINUS_ZERO, c2[1]), a), dt), mul(mul(sub(MINUS_ZERO, c2[2]), a), dt), 0.0];
        let i2 = [mul(mul(c2[0], a), dt), mul(mul(c2[1], a), dt), mul(mul(c2[2], a), dt), 0.0];
        let u = [mul(c1[0], STEER_LIFT), mul(c1[1], STEER_LIFT), mul(c1[2], STEER_LIFT)];
        let p1 = [add(sub(com[0], c0[0]), u[0]), add(sub(com[1], c0[1]), u[1]), add(sub(com[2], c0[2]), u[2]), 0.0];
        let p2 = [add(add(com[0], c0[0]), u[0]), add(add(com[1], c0[1]), u[1]), add(add(com[2], c0[2]), u[2]), 0.0];
        car.wake();
        car.body().motion.apply_point_impulse(i1, p1);
        car.wake();
        car.body().motion.apply_point_impulse(i2, p2);
    }

    /// `0x4552D0(dt)` (edi = the actor): with n the probes on the ground, wake and applyForce(dt, (0, F, 0)) with F =
    /// f32(getMass·((`GravityFactor` − 1)·(6 − n))·−1.5) (x87); the tread object's `+0x14` = `+0x330` and `+0x1C` = n; then
    /// the angular damping: d_i = (ω·col_i)·`AngDamp`_i, the impulse Σ col_i·d_i (in column order) times
    /// f32(−(getMass·dt)) (x87), wake and applyAngularImpulse.
    fn damping(&mut self, car: &mut dyn CarBody, dt: f32) {
        static TREAD_LOGGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let n = self.contacts();
        let mass = car.body().motion.mass();
        let fy = st(fmul(fmul(ld(mass), fmul(fsub(ld(self.gravity_factor), 1.0), f64::from(6 - n))), ld(EXTRA_GRAVITY)));
        car.wake();
        car.body().motion.apply_force(dt, [0.0, fy, 0.0, 0.0]);
        self.tread.engine = self.engine;
        self.tread.contacts = n;
        if !TREAD_LOGGED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            println!("[unported] 0x00453EC0 tank: the actor's +0x3D0 object (ctor 0x453EC0, vtables 0xBAA49C / 0xBAA4B0) holds the engine and the probes on the ground; who reads it is not read (owner: vehicles, the treads' look and sound)");
        }
        let (c0, c1, c2, w) = {
            let m = &car.body().motion;
            (col(m, 0), col(m, 1), col(m, 2), m.angular_velocity)
        };
        let dot = |c: [f32; 3]| add(add(mul(w[2], c[2]), mul(w[1], c[1])), mul(w[0], c[0]));
        let d2 = mul(dot(c2), self.ang_damp[2]);
        let d1 = mul(dot(c1), self.ang_damp[1]);
        let d0 = mul(dot(c0), self.ang_damp[0]);
        let x = add(add(mul(d0, c0[0]), mul(d1, c1[0])), mul(d2, c2[0]));
        let y = add(add(mul(c0[1], d0), mul(c1[1], d1)), mul(c2[1], d2));
        let z = add(add(mul(c0[2], d0), mul(c1[2], d1)), mul(c2[2], d2));
        let k = st(-fmul(ld(mass), ld(dt)));
        car.wake();
        car.body().motion.apply_angular_impulse([mul(x, k), mul(y, k), mul(z, k), 0.0]);
    }
}

/// `0x401630`'s y of `v`: the root (x87 at 53 bits) of (x² + y²) + z², then 1.0 / f32(root) times y; 0 for a zero root.
fn normalised_y(v: [f32; 3]) -> f32 {
    let r = root(add(add(mul(v[0], v[0]), mul(v[1], v[1])), mul(v[2], v[2])));
    if r == 0.0 {
        0.0
    } else {
        mul(div(ONE, r as f32), v[1])
    }
}

/// A probe's push on the dynamic body it hit (`0x4563B8`–`0x456560`): applyPointImpulse `0x8D5CD0` of `impulse` at
/// `point` on `body` (the world's handle), and the speed along the tank at the point that `0x4339D0` takes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TankHitPush {
    pub body: usize,
    pub impulse: [f32; 4],
    pub point: [f32; 4],
    pub speed: f32,
}

/// A tank in the Havok world ([`HavokGame::sync_tanks`]): its links' bodies, its actor and its owner as the probes'
/// owner raycast reads it.
pub struct TankHavok {
    pub bodies: Vec<usize>,
    pub actor: Option<TankActor>,
    pub owner: CarRayOwner,
}

impl HavokGame {
    /// The links, the actions and the tank of `build`, with the owner's physics off: each link's body an entity of
    /// `world` with its link to the owner (vtable [`TANK_OWNER`]); its actions in the list's order: on link 0 the actor,
    /// then each link's buoyancy action and gravity scaler (`0x441C73`, `0x431080`, `0x431760`).
    fn put_tank(&mut self, world: &mut HavokWorld, build: TankBuild) -> Result<(), String> {
        let TankBuild { bodies, groups, buoyancy, gravity, owner, wake_on_add, actor } = build;
        let guid = owner.guid;
        if self.tanks.contains_key(&guid) {
            return Err(format!("tank 0x{guid:08X} is put in the Havok world twice"));
        }
        if wake_on_add.len() != bodies.len() || buoyancy.len() != bodies.len() || gravity.len() != bodies.len() {
            return Err(format!("tank 0x{guid:08X}: {} bodies, {} link +0x5A bytes, {} buoyancy actions and {} gravity scaler slots", bodies.len(), wake_on_add.len(), buoyancy.len(), gravity.len()));
        }
        let mut handles = Vec::with_capacity(bodies.len());
        for (k, ((b, action), scaler)) in bodies.into_iter().zip(buoyancy).zip(gravity).enumerate() {
            let WorldBody { body, shape, collision_filter_info, quality_type } = b.into_world_body().map_err(|e| format!("tank 0x{guid:08X} link {k}: {e}"))?;
            let shape = shape.ok_or_else(|| format!("tank 0x{guid:08X} link {k}: its body has no shape, so no collidable to put in the world"))?;
            let e = world.create_entity(body, shape, collision_filter_info, quality_type);
            let mut actions = Vec::new();
            if k == 0 && actor.is_some() {
                let h = world.create_action(vec![e]);
                self.tank_actions.insert(h, guid);
                actions.push(h);
            }
            let h = world.create_action(vec![e]);
            self.buoyancy.insert(h, LinkedBuoyancy { action, body: e, submerged: 0.0 });
            actions.push(h);
            if let Some(s) = scaler {
                let h = world.create_action(vec![e]);
                self.gravity.insert(h, (s, e));
                actions.push(h);
            }
            self.links.insert_body(e, Link { owner, actions, wake_on_add: wake_on_add[k], physics_on: false });
            handles.push(e);
        }
        self.tanks.insert(guid, TankHavok { bodies: handles, actor, owner: CarRayOwner::new(guid, groups[0]) });
        Ok(())
    }

    /// The tank `build` becomes the tank owner's links in `world` ([`Self::put_tank`]) and the owner's physics goes on for
    /// each link in link order, as [`Self::insert_car`] does a car's.
    pub fn insert_tank(&mut self, world: &mut HavokWorld, build: TankBuild) -> Result<(), String> {
        let guid = build.owner.guid;
        self.note_built(guid);
        self.put_tank(world, build)?;
        for e in self.tanks[&guid].bodies.clone() {
            self.physics_on(world, e);
        }
        Ok(())
    }

    /// The tanks of `ecs` against the world, as [`Self::sync_cars`] does the cars: the ones whose entity is gone or has
    /// lost its [`Vehicle`](mercs2_vehicle::components::Vehicle) torn down ([`Self::remove_tank`]); each entity built since
    /// the last call ([`TankBuilt`]) put in the world ([`Self::put_tank`]) and followed by its entity from then on; then
    /// each tank's owner physics on, or off for a [`Dormant`](mercs2_vehicle::components::Dormant) entity.
    pub fn sync_tanks(&mut self, ecs: &mut World, world: &mut HavokWorld) -> Result<(), String> {
        let mut gone: Vec<CarEntity> = self.tank_entities.iter().filter(|(&e, _)| !ecs.contains(e) || ecs.get::<&mercs2_vehicle::components::Vehicle>(e).is_err()).map(|(_, &c)| c).collect();
        gone.sort_by_key(|c| c.guid);
        for c in gone {
            self.remove_tank(world, c.guid)?;
        }
        let built: Vec<Entity> = ecs.query::<(Entity, &TankBuilt)>().iter().map(|(e, _)| e).collect();
        for e in built {
            let at = ecs.get::<&mercs2_core::Transform>(e).map(|t| (t.translation, t.rotation)).map_err(|_| format!("tank entity {e:?} carries no Transform: where its body stands in its frame is not known"))?;
            let TankBuilt(build) = ecs.remove_one::<TankBuilt>(e).map_err(|_| format!("tank entity {e:?}: its build is gone between the query and its removal"))?;
            let guid = build.owner.guid;
            self.note_built(guid);
            self.put_tank(world, build)?;
            let (p, q) = world.motion(self.tanks[&guid].bodies[0]).transform();
            let inverse = at.1.inverse();
            self.tank_entities.insert(e, CarEntity { guid, offset: inverse * (p - at.0), turn: inverse * q });
        }
        let mut known: Vec<(Entity, CarEntity)> = self.tank_entities.iter().map(|(&e, &c)| (e, c)).collect();
        known.sort_by_key(|k| k.1.guid);
        for (e, c) in known {
            let on = ecs.get::<&mercs2_vehicle::components::Dormant>(e).is_err();
            for b in self.tanks[&c.guid].bodies.clone() {
                if on {
                    self.physics_on(world, b);
                } else {
                    self.physics_off(world, b);
                }
            }
        }
        Ok(())
    }

    /// Each tank entity that is not dormant and whose link 0's body is in the world placed where that body puts it,
    /// with the body's velocity ([`BodyVelocity`]).
    pub fn tank_transforms(&self, ecs: &mut World, world: &HavokWorld) {
        for (&e, c) in &self.tank_entities {
            let body = self.tanks[&c.guid].bodies[0];
            if !world.entities.bodies[body].in_world() || ecs.get::<&mercs2_vehicle::components::Dormant>(e).is_ok() {
                continue;
            }
            let Ok(mut t) = ecs.get::<&mut mercs2_core::Transform>(e) else { continue };
            let (p, q) = world.motion(body).transform();
            let rotation = q * c.turn.inverse();
            t.translation = p - rotation * c.offset;
            t.rotation = rotation;
            drop(t);
            let _ = ecs.insert_one(e, BodyVelocity(world.motion(body).linear_velocity()));
        }
    }

    /// The tank owner `guid`'s teardown (`0x42F340`, the owner base's, as the car's): each link's physics off, its link,
    /// actions and body released, then the phantom off.
    pub fn remove_tank(&mut self, world: &mut HavokWorld, guid: u32) -> Result<(), String> {
        let mut tank = self.tanks.remove(&guid).ok_or_else(|| format!("tank 0x{guid:08X} is taken out of the Havok world without being in it"))?;
        self.tank_entities.retain(|_, c| c.guid != guid);
        for e in tank.bodies {
            self.physics_off(world, e);
            if let Some(link) = self.links.remove_body(e) {
                for action in link.actions {
                    self.buoyancy.remove(&action);
                    self.gravity.remove(&action);
                    self.tank_actions.remove(&action);
                    world.release_action(action);
                }
            }
            world.release_entity(e);
        }
        tank.owner.phantom_off(world, &mut self.links);
        Ok(())
    }

    /// The tank of owner `guid` in the world.
    pub fn tank(&self, guid: u32) -> Option<&TankHavok> {
        self.tanks.get(&guid)
    }

    /// The command slot `0x441900` on tank `guid`: nothing without an actor (`0x441916`); else [`TankActor::command`] and
    /// its wake of link 0's body ([`HavokWorld::activate`], which does nothing for an island marked active: `0x8DD630`).
    /// The upright of `0x262E1E47` is not ported: an error after the words and the wake. A guid that is no tank in the
    /// world is an error.
    pub fn tank_command(&mut self, world: &mut HavokWorld, guid: u32, hash: u32, value: f32) -> Result<(), String> {
        let tank = self.tanks.get_mut(&guid).ok_or_else(|| format!("the command slot 0x441900 on tank 0x{guid:08X}, which is not in the world"))?;
        let Some(actor) = tank.actor.as_mut() else { return Ok(()) };
        let c = actor.command(hash, value);
        if c.wake {
            world.activate(tank.bodies[0]);
        }
        if c.upright {
            return Err(format!("tank 0x{guid:08X}: command 0x{hash:08X}: each link's body set upright and 3.0 higher through 0x41D9B0 (0x441994-0x441A58) is not ported"));
        }
        Ok(())
    }

    /// What `FUN_00514250` reads of the tank owner `guid` for its lamps: the actor's throttle `+0x28` and link 0's body's
    /// velocity along its forward axis. `None` for a guid that is no tank in the world.
    pub fn tank_lamp_inputs(&self, world: &HavokWorld, guid: u32) -> Option<mercs2_vehicle::lamps::TrackedInputs> {
        let tank = self.tanks.get(&guid)?;
        let m = world.motion(tank.bodies[0]);
        let (_, rot) = m.transform();
        Some(mercs2_vehicle::lamps::TrackedInputs { throttle: tank.actor.as_ref().map_or(0.0, |a| a.throttle), forward_speed: m.linear_velocity().dot(rot * Vec3::Z) })
    }

    /// The tank actor's slot 9 ([`TankActor::probe_casts`]) of tank `guid` as the substep walker calls it: link 0's body as
    /// the world holds it, the owner's `+0x40`, the game's world and links with the main link (link 0's body's shape and
    /// transform); then each push on a dynamic body hit ([`TankHitPush`]): the world's wake and applyPointImpulse on it,
    /// and `0x4339D0`, which is not ported (logged once).
    pub(super) fn tank_probe_casts(&mut self, world: &mut HavokWorld, guid: u32, dt: f32, first: bool) -> Result<(), String> {
        static HIT_LOGGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let HavokGame { tanks, links, .. } = self;
        let tank = tanks.get_mut(&guid).ok_or_else(|| format!("the walker reaches tank 0x{guid:08X}'s actor, which is not in the world"))?;
        let actor = tank.actor.as_mut().ok_or_else(|| format!("tank 0x{guid:08X}: an actor action without an actor"))?;
        let b0 = tank.bodies[0];
        let body = {
            let b = &world.entities.bodies[b0];
            mercs2_physics::hkp::RigidBody::new(b.motion.clone(), b.material, b.uid, b.process_contact_callback_delay)
        };
        let shape = world.narrowphase.body(b0).shape.clone();
        let main_link = shape.as_ref().map(|shape| CarMainLink { shape, transform: body_transform(&body) });
        let flag_40 = links.owner_flag_40(guid).ok_or_else(|| format!("tank 0x{guid:08X} has no owner record in the links"))?;
        let pushes = actor
            .probe_casts(&body, flag_40, &mut CarRays { owner: &mut tank.owner, main_link, world: &mut CarRayHavok { world: &mut *world, links: &mut *links } }, dt, first)
            .map_err(|e| format!("tank 0x{guid:08X}: {e}"))?;
        for p in pushes {
            world.activate(p.body);
            world.entities.bodies[p.body].motion.apply_point_impulse(p.impulse, p.point);
            if !HIT_LOGGED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                println!("[unported] 0x004339D0 tank 0x{guid:08X}: a probe pushed the dynamic body {} (speed along the tank {}): 0x4339D0 with the probe's surface words is not ported (owner: vehicles/damage)", p.body, p.speed);
            }
        }
        Ok(())
    }

    /// The tank actor's applyAction `0x454D80` in the world's step, on link 0's body.
    pub(super) fn tank_apply(tanks: &mut std::collections::BTreeMap<u32, TankHavok>, world: &mut HavokWorld, guid: u32, dt: f32) -> Result<(), String> {
        let tank = tanks.get_mut(&guid).ok_or_else(|| format!("tank 0x{guid:08X}'s action, which is not in the world"))?;
        let body = tank.bodies[0];
        let actor = tank.actor.as_mut().ok_or_else(|| format!("tank 0x{guid:08X}: an actor action without an actor"))?;
        actor.apply_action(&mut WorldCarBody { world, body }, dt).map_err(|e| format!("tank 0x{guid:08X}: {e}"))
    }

    /// The tank owners' update `0x42F910` (vtable `+0xD0`): the phantom's box move `0x432940` alone
    /// ([`CarRayOwner::move_phantom`]).
    pub(super) fn tank_owner_update(&mut self, world: &mut HavokWorld, guid: u32) {
        let HavokGame { tanks, links, .. } = self;
        let Some(tank) = tanks.get_mut(&guid) else { return };
        let b0 = tank.bodies[0];
        let shape = world.narrowphase.body(b0).shape.clone();
        let transform = body_transform(&world.entities.bodies[b0]);
        tank.owner.move_phantom(world, shape.as_ref().map(|shape| CarMainLink { shape, transform }), links);
    }
}

/// Game-gated: reads the retail `vz.wad` named by the repo-root `.mercs2-local.toml`, and fails when it is absent.
#[cfg(all(test, feature = "retail"))]
mod retail {
    use super::*;
    use crate::worldutil::schema_wire_tests::retail::{open_vz_wad, vz_wad_path};
    use mercs2_physics::hkp::body::IDENTITY_MATRIX;

    /// `AMX30 (Full)` and the AMX30's model `vz_veh_tank_amx30_base`.
    const AMX30: u32 = 0x8000_7254;
    const AMX30_MODEL: u32 = 0x1164_0B62;

    /// The words of the AMX30 actor (`0x1EFBA000`) and its body (`0x1F0C2000`) in the snapshot of scene
    /// `driving/tank_body_dump` (run `1217_190426`, an `AMX30` spawned by script with the hero in its driver's seat): the
    /// build's are the same bits. The probes' node points `+0x5C` per slot, the record copies `+0x330`..`+0x3B4`, `+0x37C`,
    /// `+0x380`, the old centre `+0x3C4`, the body's centre `+0x160` and its property `0x2004`.
    #[test]
    fn the_amx30_is_built_as_the_snapshots() {
        let templates = crate::worldutil::TemplateRecords::load(&mut crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap()).unwrap_or_else(|e| panic!("{e}"));
        let record = templates.tanks[&AMX30];
        let physics = templates.physics.get(&AMX30).cloned().unwrap_or_default();
        println!("[tank] AMX30 PhysicsDefaultActivator {:?}, gravity scale {:?}", physics.default_activate, physics.gravity_scale);
        let mut w = open_vz_wad();
        let c = crate::wad::extract_container(&mut w, AMX30_MODEL).unwrap_or_else(|e| panic!("{e}"));
        let m = UnitModel::from_container(&c).unwrap_or_else(|e| panic!("{e}")).expect("a PHY2");
        let mut counter = 0;
        let b = tank(&record, &m, AMX30, &physics, (IDENTITY_MATRIX, m.enable_bits(&m.intact)), groups(None, &mut counter), true).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(b.wake_on_add, vec![true; b.bodies.len()], "a runtime spawn's links wake on add, as the snapshot's");
        let a = b.actor.as_ref().expect("an actor");
        let x = 0x3F96_4A0E;
        let locals: [[u32; 3]; TANK_PROBES] = [
            [x, 0x3F33_3333, 0x401B_673C],
            [x | 0x8000_0000, 0x3F33_3333, 0x401B_5EC0],
            [x, 0x3F33_3333, 0xC003_83D8],
            [x | 0x8000_0000, 0x3F33_3333, 0xC003_83D8],
            [x, 0x3F33_3333, 0x3E16_20EF],
            [x | 0x8000_0000, 0x3F33_3333, 0x3E16_20EF],
        ];
        for (k, p) in a.probes.iter().enumerate() {
            assert_eq!(p.local.map(f32::to_bits), locals[k], "probe {k}'s node point");
            assert_eq!([p.length, p.spring, p.damper, p.side_friction, p.fwd_friction, p.brake].map(f32::to_bits), [0x3F86_6666, 0x41A0_0000, 0x4020_0000, 0x3F66_6666, 0x3DCC_CCCD, 0x4080_0000], "probe {k}'s copies");
        }
        let words = [a.engine_inertia, a.curve[1][0], a.curve[2][0], a.curve[0][1], a.curve[1][1], a.curve[2][1], a.curve[3][1], a.engine_torque, a.max_speed, a.steer_speed, a.steer_inertia, a.steer_no_input, a.engine_offset_y, a.gravity_factor, a.steer_loss, a.hi_speed_grip];
        assert_eq!(
            words.map(f32::to_bits),
            [0x3F59_999A, 0x3ECC_CCCD, 0x3F19_999A, 0x3F80_0000, 0x3EE6_6666, 0x3E99_999A, 0x3DCC_CCCD, 0x44FA_0000, 0x4234_0000, 0x4140_0000, 0x3F73_3333, 0x3F26_6666, 0xBE99_999A, 0x4000_0000, 0x3DCC_CCCD, 0x3F80_0000]
        );
        assert_eq!(a.ang_damp.map(f32::to_bits), [0x4110_0000, 0, 0x4110_0000]);
        assert_eq!((a.mass.to_bits(), a.volume.to_bits()), (0x46F9_FFFF, 0x41E9_2D98), "+0x37C and +0x380");
        let body = &b.bodies[0].body;
        assert_eq!(body.motion.com_local[..3].iter().map(|f| f.to_bits()).collect::<Vec<_>>(), [0xBC87_63D8, 0x3EF2_E968, 0x3D9A_6D56], "the centre of mass");
        assert_eq!(body.property(PROPERTY_LINK_MASS), 0x46F9_FFFF, "property 0x2004");
        assert_eq!(b.gravity.iter().map(|g| g.is_some()).collect::<Vec<_>>(), vec![true; b.bodies.len()], "a gravity scaler on each link");
    }
}
