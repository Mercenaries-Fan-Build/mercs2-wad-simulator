//! `hkpCharacterProxy` as the game's subclass (vtables `0xBA8EE0` / `0xBA8EF4` / `0xBA8F08`, 0xF0
//! bytes) and the human physics actor that owns it (`PgPhysicsActorHuman`, vtable `0xBA8D90`), as
//! `HumanPhysics::Activate` `FUN_004255C0` builds them for every human, hero and NPC alike.
//!
//! Sources: the notes repo's
//! [`character_proxy/README.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/character_proxy/README.md)
//! §1, each function read again in the asm of the unpacked exe at the addresses given; the captures of
//! that page's `captures/` hold every field this module writes.

use mercs2_core::glam::Vec3;
use mercs2_formats::human_physics::HumanPhysics;

use super::body::next_system_group;
use super::havok_world::{EntityListener, HavokWorld, NoListener};
use super::phantom::CachingShapePhantom;
use super::shape::{CapsuleShape, Convex, RootShape, Transform, Vec4};
use super::x87::{ld, st};

/// Default gravity magnitude (world units/s²), downward.
///
/// `// CONFIRM-LIVE:` the retail value is `hkpWorldCinfo`'s gravity `hkVector4` (`FUN_008e2da0`),
/// initialized in a VMX128/SSE setup path that **does not decode** in either build
/// (`physics_code_map.md` §1/§10). This is a faithful modern default, not the exe's exact constant —
/// read it live off `hkpWorldCinfo` to pin.
pub const DEFAULT_GRAVITY: f32 = -9.81;

/// `f32 [0xB92874]`: 2.0, the capsule's least height in radii (`0x4259B3`).
const TWO: f32 = 2.0;
/// `f32 [0xB92B58]`: 0.1, the low capsules' height over the radius (`0x4259F5`) and the cinfo's
/// keepContactTolerance (`0x425E19`).
const TENTH: f32 = f32::from_bits(0x3DCC_CCCD);
/// `f32 [0xBEAD4C]`: 1.12, the height of capsules 4 and 5 (`0x425BD2`, `0x425C2D`).
const SHOULDER: f32 = f32::from_bits(0x3F8F_5C29);
/// `f32 [0xB98748]`: 0.05, keepDistance (`0x425D81`), which activation also adds to the position's y
/// (`0x425E07`).
const KEEP_DISTANCE: f32 = f32::from_bits(0x3D4C_CCCD);
/// `f32 [0xB9C174]`: 10, contactAngleSensitivity and maxCharacterSpeedForSolver (`0x425E22`).
const TEN: f32 = 10.0;
/// `f32 [0xB9B664]`: 1.0.
const ONE: f32 = 1.0;
/// `f32 [0xD69BBC]`: degrees to radians, which turns ImpassableSlopeAngle into maxSlope (`0x425E46`).
const DEGREES_TO_RADIANS: f32 = f32::from_bits(0x3C8E_FA35);
/// The cinfo's userPlanes (`0x425EA3`) and maxCastIterations (`0x425ED6`).
const USER_PLANES: i32 = 4;
const MAX_CAST_ITERATIONS: i32 = 5;
/// The phantom's collision layer: filterInfo = (group << 16) | 0x15 (`0x425D4D`).
pub const HUMAN_LAYER: u32 = 0x15;
/// The context's state at construction (`push 0x2` at `0x4261BB` into `FUN_0094D2E0`).
pub const INITIAL_STATE: u32 = 2;
/// `f32 [0xBEB5DC]` = 625 and `f32 [0xB595D4]` = 20: the context's `+0x1C` and `+0x20` (`0x94D2E0`).
const CONTEXT_1C: f32 = 625.0;
const CONTEXT_20: f32 = 20.0;
/// The OnGround state's constructor `0x94CE90`: `+0x08` = `[0xB5AF50]` 0.95, `+0x10` = `[0xB58A1C]` 200.
const ON_GROUND_GAIN: f32 = f32::from_bits(0x3F73_3333);
const ON_GROUND_10: f32 = 200.0;
/// The InAir state: `+0x08` = `[0xBEB4D0]` 0.07 through `0x94D760` (`0x426078`), `+0x10` = `[0xB5AF64]`
/// 50 from its constructor `0x94D7B0`.
const IN_AIR_GAIN: f32 = f32::from_bits(0x3D8F_5C29);
const IN_AIR_10: f32 = 50.0;

/// hkpCharacterProxyCinfo as `FUN_004255C0` fills it on its stack (`0x425D7E`..`0x425ED6`, cinfo at
/// `esp + 0xA0`), by the reflected member order (hkClass `0xE46960`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CharacterProxyCinfo {
    /// `+0x00`: the actor's position (`FUN_00433C90`) with keepDistance added to y, w 0.
    pub position: Vec4,
    /// `+0x10`.
    pub velocity: Vec4,
    /// `+0x20`, `+0x24`, `+0x28`.
    pub dynamic_friction: f32,
    pub static_friction: f32,
    pub keep_contact_tolerance: f32,
    /// `+0x30`.
    pub up: Vec4,
    /// `+0x40`, `+0x44`.
    pub extra_up_static_friction: f32,
    pub extra_down_static_friction: f32,
    /// `+0x48`: the phantom.
    pub shape_phantom: usize,
    /// `+0x4C` .. `+0x60`.
    pub keep_distance: f32,
    pub contact_angle_sensitivity: f32,
    pub user_planes: i32,
    pub max_character_speed_for_solver: f32,
    pub character_strength: f32,
    pub character_mass: f32,
    /// `+0x64`: radians.
    pub max_slope: f32,
    /// `+0x68`, `+0x6C`, byte `+0x70`.
    pub penetration_recovery_speed: f32,
    pub max_cast_iterations: i32,
    pub refresh_manifold_in_check_support: bool,
}

/// The game's `hkpCharacterProxy` (0xF0 bytes): what its constructors write.
///
/// The Havok constructor `0x94F2C0` sets the reference count, the three vtables, `+0x30` = 0 and the
/// four array headers (`+0x74` manifold, `+0x80` listeners, `+0x8C` bodies, `+0x98` phantoms, each
/// empty with capacity flag `0x80000000`), then calls setCinfo `0x94DD30`; the game constructor
/// `0x4241C0` then puts the game vtables in and writes `+0xC0`..`+0xE0`. The manifold, body and phantom
/// arrays are empty after activation and are not held here; the listener array gets the actor's listener
/// (`0x425F5F`, `FUN_0094EAE0`), whose callbacks are not read, and is not held either. The words
/// `+0xB4`..`+0xBC` and `+0xE4`..`+0xEC` are written by none of the three (`0x4241C0` listing).
#[derive(Clone, Debug, PartialEq)]
pub struct CharacterController {
    /// `+0x10` velocity.
    pub velocity: Vec4,
    /// `+0x20` oldDisplacement.
    pub old_displacement: Vec4,
    /// `+0x30` the shape phantom, by its handle in the world's phantom store.
    pub shape_phantom: usize,
    /// `+0x34`, `+0x38`.
    pub dynamic_friction: f32,
    pub static_friction: f32,
    /// `+0x40` up, normalised.
    pub up: Vec4,
    /// `+0x50`, `+0x54`.
    pub extra_up_static_friction: f32,
    pub extra_down_static_friction: f32,
    /// `+0x58`, `+0x5C`.
    pub keep_distance: f32,
    pub keep_contact_tolerance: f32,
    /// `+0x60`, `+0x64`, `+0x68`.
    pub contact_angle_sensitivity: f32,
    pub user_planes: i32,
    pub max_character_speed_for_solver: f32,
    /// `+0x6C`, `+0x70`.
    pub character_strength: f32,
    pub character_mass: f32,
    /// `+0xA4`: cos(maxSlope).
    pub max_slope_cosine: f32,
    /// `+0xA8`, `+0xAC`, byte `+0xB0`.
    pub penetration_recovery_speed: f32,
    pub max_cast_iterations: i32,
    pub refresh_manifold_in_check_support: bool,
    /// Game, `+0xC0` / `+0xC4`: the time on a steep / on a walkable contact (README §3.2), 0.
    pub steep_time: f32,
    pub walkable_time: f32,
    /// Game, byte `+0xC8`: which of the two times gates the slope plane, 0.
    pub slope_gate: bool,
    /// Game, `+0xD0`: the extra plane normal, `DAT_01176700` (no plane). That global is zero in the
    /// running process (the unpacked image is a dump of one; every captured proxy holds zero there).
    pub extra_plane: Vec4,
}

/// `DAT_01176700`, the "no extra plane" value (see [`CharacterController::extra_plane`]).
pub const NO_EXTRA_PLANE: Vec4 = [0.0; 4];

impl CharacterController {
    /// The game constructor `0x4241C0(cinfo)`: the Havok constructor `0x94F2C0` and its setCinfo
    /// `0x94DD30`, then the game's fields. setCinfo takes a reference on the cinfo's phantom
    /// (`FUN_008DC740`; the proxy held none before, `+0x30` = 0) and copies the cinfo; maxSlopeCosine is
    /// `_CIcos` of maxSlope on the x87 stack, stored as a float; up is scaled by
    /// 1/F(sqrt((z·z + x·x) + y·y)), or by 0 when that sum is 0; oldDisplacement = 0. Its setPosition
    /// branch runs for a phantom already in a world, which the one caller `0x425F00` never passes
    /// (`FUN_004255C0` makes the phantom just before): such a phantom is a hard error here. The property
    /// `0x1300` it puts on the phantom (the proxy) is not held: the port reaches the proxy through the
    /// actor.
    pub fn new(cinfo: &CharacterProxyCinfo, world: &mut HavokWorld) -> CharacterController {
        if world.phantom(cinfo.shape_phantom).in_world() {
            panic!("0x94DD30: phantom {} is in a world; its setPosition branch has no caller here", cinfo.shape_phantom);
        }
        world.reference_phantom(cinfo.shape_phantom);
        let [x, y, z, w] = cinfo.up;
        let squared = ld(z) * ld(z) + ld(x) * ld(x) + ld(y) * ld(y);
        let scale = if squared == 0.0 { 0.0 } else { st(1.0 / ld(st(squared.sqrt()))) };
        let up = [st(ld(scale) * ld(x)), st(ld(y) * ld(scale)), st(ld(z) * ld(scale)), st(ld(scale) * ld(w))];
        CharacterController {
            velocity: cinfo.velocity,
            old_displacement: [0.0; 4],
            shape_phantom: cinfo.shape_phantom,
            dynamic_friction: cinfo.dynamic_friction,
            static_friction: cinfo.static_friction,
            up,
            extra_up_static_friction: cinfo.extra_up_static_friction,
            extra_down_static_friction: cinfo.extra_down_static_friction,
            keep_distance: cinfo.keep_distance,
            keep_contact_tolerance: cinfo.keep_contact_tolerance,
            contact_angle_sensitivity: cinfo.contact_angle_sensitivity,
            user_planes: cinfo.user_planes,
            max_character_speed_for_solver: cinfo.max_character_speed_for_solver,
            character_strength: cinfo.character_strength,
            character_mass: cinfo.character_mass,
            max_slope_cosine: st(ld(cinfo.max_slope).cos()),
            penetration_recovery_speed: cinfo.penetration_recovery_speed,
            max_cast_iterations: cinfo.max_cast_iterations,
            refresh_manifold_in_check_support: cinfo.refresh_manifold_in_check_support,
            steep_time: 0.0,
            walkable_time: 0.0,
            slope_gate: false,
            extra_plane: NO_EXTRA_PLANE,
        }
    }

    /// setPosition `0x94DB90(position)`: the phantom's setPosition `0x8E7860` with the extra tolerance
    /// F(keepContactTolerance + keepDistance). Out of a world the phantom only moves; in one the world
    /// sets its new box ([`HavokWorld::set_phantom_position`]), whose pair changes reach `l`.
    fn set_position(&self, world: &mut HavokWorld, position: Vec4, l: &mut dyn EntityListener) {
        let extra = st(ld(self.keep_contact_tolerance) + ld(self.keep_distance));
        world.set_phantom_position(self.shape_phantom, position, extra, l);
    }
}

/// `hkpCharacterContext` (vtable `0xB5AF58`, 0x28 bytes) as `FUN_0094D2E0(stateManager, 2)` builds it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CharacterContext {
    /// `+0x08` characterType, 0.
    pub character_type: u32,
    /// `+0x10` current state, `+0x14` previous state: both the constructor's argument.
    pub current_state: u32,
    pub previous_state: u32,
    /// Byte `+0x18` = 1, then `+0x1C` = 625, `+0x20` = 20, `+0x24` = 1.0 (names by Havok 5.5, HK:
    /// filterEnable, maxLinearAcceleration, maxLinearVelocity, gain).
    pub filter_enable: bool,
    pub max_linear_acceleration: f32,
    pub max_linear_velocity: f32,
    pub gain: f32,
}

/// The five states `FUN_004255C0` registers with the state manager (`0x951CB0(state, id)`, ids 0, 2, 1,
/// 5, 6 in that order), each field as the state's constructor and the activation's setters leave it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CharacterStates {
    /// Id 0, OnGround (`0x94CE90`, game vtable `0xBA8CE4`, 0x2C bytes): `+0x08` gain 0.95; `+0x0C`
    /// the walk speed set by `0x94CE20` to the actor's maximum speed; `+0x10` 200; bytes `+0x14` = 1,
    /// `+0x15` = `+0x16` = 0; game `+0x18` = 0 (the capsule mode), `+0x1C` and `+0x20` the maximum speed,
    /// `+0x24` = `+0x28` = 0.
    pub on_ground: [u32; 9],
    /// Id 2, InAir (`0x94D7B0`, game vtable `0xBA8F1C`, 0x14 bytes): `+0x08` gain 0.07, `+0x0C`
    /// MaxAirSpeed (`0x94D780`), `+0x10` 50.
    pub in_air: [f32; 3],
    /// Id 1, Jumping (`0x951EF0`, vtable `0xB5B07C`, 0x10 bytes): `+0x08` JumpHeight (`0x951ED0`).
    /// `+0x0C` is written by neither.
    pub jumping: f32,
    /// Id 5 (vtable `0xBA8F3C`, 0x10 bytes): `+0x08` the actor's swim speed `+0x25C`, `+0x0C` the
    /// capsule radius.
    pub state_5: [f32; 2],
    /// Id 6 (vtable `0xBA8F5C`, 0x14 bytes): `+0x08` the swim speed, `+0x0C` the radius; `+0x10` is
    /// not written.
    pub state_6: [f32; 2],
}

/// The physics actor of one human (`PgPhysicsActorHuman`), the part of it `FUN_004255C0` builds for the
/// proxy: the two system groups, the six capsules, the proxy over the phantom, the context and the
/// states.
#[derive(Clone, Debug, PartialEq)]
pub struct HumanPhysicsActor {
    /// `+0x16`, `+0x18`: the two system groups drawn at activation; the phantom's filter takes the
    /// first.
    pub groups: [u16; 2],
    /// `+0x258`: the larger of UprightRunSpeed and UprightSprintSpeed (`0x425FDD`).
    pub max_speed: f32,
    /// `+0x25C`: the larger of the record's `+0x38` and `+0x3C` (SwimRunSpeed, SwimSprintSpeed;
    /// `0x426126`).
    pub swim_speed: f32,
    /// `+0x2AC`: ProxyCapsuleRadius.
    pub capsule_radius: f32,
    /// `+0x2B0`.
    pub proxy: CharacterController,
    /// `+0x2B8`..`+0x2CC`; the first is the phantom's shape.
    pub capsules: [CapsuleShape; 6],
    /// `+0x2D8`.
    pub context: CharacterContext,
    /// `+0x2DC`..`+0x2EC`.
    pub states: CharacterStates,
    /// Byte `+0x224`: the human is seated, which `FUN_00428C70` tests before the move. Activation
    /// writes 0 (`0x4257B2`); a rider's creation (`0x66A3A8`) and a seat entry (`0x534BAD`) write 1, a
    /// seat exit (`0x534FF3`) 0.
    pub seated: bool,
    /// `+0x160`, `+0x164`, `+0x168`: the heading vector. Activation stores 0.0 to each (`xorps xmm0, xmm0`
    /// at `0x4255DA`; `movss` stores at `0x425639`, `0x425641`, `0x425649`). Its only per-frame writer is
    /// `FUN_0042A2F0` (stores `0x42A648`, `0x42A658`, `0x42A6ED`, `0x42A6FD`), called from `FUN_00428C70`
    /// at `0x428D8A`; the field holds the activation value until that is ported.
    pub heading: Vec3,
    /// `+0x3EC`, `+0x3F0`, `+0x3F4`: the surface velocity, stored 0.0 each by activation (`movss` at
    /// `0x4258CC`, `0x4258D4`, `0x4258DC`, xmm0 zeroed at `0x4255DA`). The civilian stance node reads x and
    /// z (`0x7396CC`). Its per-frame writer is PRE's checkSupport wrapper `FUN_00428380`: the
    /// hkpSurfaceInfo velocity checkSupport `0x9500F0` returns (`0x42846D`, `0x42847B`, `0x428489`), beside
    /// the supported bytes `+0x3E8`/`+0x3E9` and the normal `+0x404`..`+0x40C`; the field holds the
    /// activation value until that is ported.
    pub surface_velocity: Vec3,
}

/// hkpCapsuleShape's constructor `0x8A9D00(vertexA, vertexB, radius)`: radius `+0x10`, the two
/// vertices with their w lanes the radius.
fn capsule(a_y: f32, b_y: f32, radius: f32) -> CapsuleShape {
    CapsuleShape { radius, vertex_a: [0.0, a_y, 0.0, radius], vertex_b: [0.0, b_y, 0.0, radius] }
}

/// The larger of `a` and `b` as the listing picks it: `comiss a, b; ja` keeps `a` only when it is
/// greater (`0x4259BB`, `0x4259D7`, `0x425FE7`, `0x426130`).
fn above(a: f32, b: f32) -> f32 {
    if a > b {
        a
    } else {
        b
    }
}

impl HumanPhysicsActor {
    /// `HumanPhysics::Activate` `FUN_004255C0` for a human whose template's `_HumanPhysics` record is
    /// `physics`, standing at `position` (the actor's position, `FUN_00433C90`), in `world`, drawing
    /// its two system groups from `counter` (`[[0x117504C]+0x39C]`).
    ///
    /// In the listing's order (SSE `f32` arithmetic): 2r = r·2; capsule 0's vertexA.y =
    /// (h > 2r ? h : 2r) − r and capsule 1's (crouch > 2r ? crouch : 2r) − r, both with vertexB.y = r;
    /// capsule 2 (r + 0.1, r), capsule 3 (r, r + 0.1), capsules 4 and 5 (1.12, r); the two groups; the
    /// phantom `0x8E7D60(capsule 0, identity, (group << 16) | 0x15)` (made in the world's store, not added
    /// to the world); the cinfo and the proxy ([`CharacterController::new`]); the proxy's setPosition at
    /// the cinfo's position; the states and the context.
    pub fn activate(world: &mut HavokWorld, physics: &HumanPhysics, position: Vec3, counter: &mut u16) -> HumanPhysicsActor {
        let r = physics.proxy_capsule_radius;
        let two_r = r * TWO;
        let stand = above(physics.proxy_capsule_height, two_r);
        let crouch = above(physics.proxy_capsule_crouch_height, two_r);
        let low = r + TENTH;
        let capsules = [capsule(stand - r, r, r), capsule(crouch - r, r, r), capsule(low, r, r), capsule(r, low, r), capsule(SHOULDER, r, r), capsule(SHOULDER, r, r)];
        let groups = [next_system_group(counter), next_system_group(counter)];
        let identity: Transform = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        let filter = (u32::from(groups[0]) << 16) | HUMAN_LAYER;
        let phantom = world.create_phantom(CachingShapePhantom::new(RootShape::Convex(Convex::Capsule(capsules[0].clone())), &identity, filter));
        let cinfo = CharacterProxyCinfo {
            position: [position.x, position.y + KEEP_DISTANCE, position.z, 0.0],
            velocity: [0.0; 4],
            dynamic_friction: physics.dynamic_friction,
            static_friction: physics.static_friction,
            keep_contact_tolerance: TENTH,
            up: [0.0, ONE, 0.0, 0.0],
            extra_up_static_friction: 0.0,
            extra_down_static_friction: 0.0,
            shape_phantom: phantom,
            keep_distance: KEEP_DISTANCE,
            contact_angle_sensitivity: TEN,
            user_planes: USER_PLANES,
            max_character_speed_for_solver: TEN,
            character_strength: physics.character_strength,
            character_mass: physics.mass,
            max_slope: physics.impassable_slope_angle * DEGREES_TO_RADIANS,
            penetration_recovery_speed: ONE,
            max_cast_iterations: MAX_CAST_ITERATIONS,
            refresh_manifold_in_check_support: false,
        };
        let proxy = CharacterController::new(&cinfo, world);
        proxy.set_position(world, cinfo.position, &mut NoListener);
        let max_speed = above(physics.upright_run_speed, physics.upright_sprint_speed);
        let swim_speed = above(physics.swim_run_speed, physics.swim_sprint_speed);
        let bits = f32::to_bits;
        let states = CharacterStates {
            on_ground: [bits(ON_GROUND_GAIN), bits(max_speed), bits(ON_GROUND_10), 1, 0, bits(max_speed), bits(max_speed), 0, 0],
            in_air: [IN_AIR_GAIN, physics.max_air_speed, IN_AIR_10],
            jumping: physics.jump_height,
            state_5: [swim_speed, r],
            state_6: [swim_speed, r],
        };
        let context = CharacterContext {
            character_type: 0,
            current_state: INITIAL_STATE,
            previous_state: INITIAL_STATE,
            filter_enable: true,
            max_linear_acceleration: CONTEXT_1C,
            max_linear_velocity: CONTEXT_20,
            gain: ONE,
        };
        HumanPhysicsActor { groups, max_speed, swim_speed, capsule_radius: r, proxy, capsules, context, states, seated: false, heading: Vec3::ZERO, surface_velocity: Vec3::ZERO }
    }

    /// `+0x2B4`: the phantom (the proxy's `+0x30`).
    pub fn phantom(&self) -> usize {
        self.proxy.shape_phantom
    }

    /// The proxy's setPosition ([`CharacterController`]'s `0x94DB90`) at `position` (the actor's
    /// position, its feet) with keepDistance added to y, as activation places it (`0x425E07`).
    pub fn set_position(&self, world: &mut HavokWorld, position: Vec3, l: &mut dyn EntityListener) {
        self.proxy.set_position(world, [position.x, position.y + KEEP_DISTANCE, position.z, 0.0], l);
    }

    /// The actor's destructor `0x4263A0` after its physics went off: the proxy's release (its
    /// destructor `0x94F350` takes property `0x1300` off the phantom, `0x8DC800`, and drops the
    /// reference setCinfo `0x94DD30` took, `0x8DC750`) and the maker's (`0x4264C8`: `0x8DC750` on
    /// `+0x2B4`).
    /// The phantom must be out of the world; the link's reference is its owner's to drop.
    pub fn release(self, world: &mut HavokWorld) {
        let p = self.phantom();
        if world.phantom(p).in_world() {
            panic!("0x4263A0: phantom {p} is in the world at the actor's destruction; its physics goes off first (0x426B30)");
        }
        world.release_phantom(p);
        world.release_phantom(p);
    }

    /// The actor's slot `+0x4C` `0x4244A0`: the proxy's velocity (`0x94DBC0` = proxy `+0x10`), x, y, z.
    pub fn linear_velocity(&self) -> Vec3 {
        let [x, y, z, _] = self.proxy.velocity;
        Vec3::new(x, y, z)
    }

    /// The heading vector `+0x160..+0x168`.
    pub fn heading(&self) -> Vec3 {
        self.heading
    }

    /// The surface velocity `+0x3EC..+0x3F4`.
    pub fn surface_velocity(&self) -> Vec3 {
        self.surface_velocity
    }

    /// The actor's slot `0x4244D0`: the proxy's characterMass (`+0x70`).
    pub fn mass(&self) -> f32 {
        self.proxy.character_mass
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `_HumanPhysics` record from its 33 words (`character_proxy/captures/we_template_HumanPhysics.txt`,
    /// the schema's field order).
    fn record(w: [u32; 33]) -> HumanPhysics {
        let f = w.map(f32::from_bits);
        HumanPhysics {
            mass: f[0],
            proxy_capsule_radius: f[1],
            proxy_capsule_height: f[2],
            proxy_capsule_crouch_height: f[3],
            static_friction: f[4],
            dynamic_friction: f[5],
            character_strength: f[6],
            jump_height: f[7],
            upright_walk_speed: f[8],
            upright_jog_speed: f[9],
            upright_run_speed: f[10],
            upright_sprint_speed: f[11],
            swim_walk_speed: f[12],
            swim_jog_speed: f[13],
            swim_run_speed: f[14],
            swim_sprint_speed: f[15],
            carry_walk_speed: f[16],
            carry_jog_speed: f[17],
            crouch_walk_speed: f[18],
            max_air_speed: f[19],
            max_fall_speed: f[20],
            max_rotation_speed: f[21],
            gravity: f[22],
            impassable_slope_angle: f[23],
            fall_distance_light: f[24],
            fall_distance_heavy: f[25],
            fall_distance_death: f[26],
            fall_damage_light: f[27],
            fall_damage_heavy: f[28],
            stagger_cooldown: f[29],
            stagger_reset_seconds: f[30],
            jump_grace_seconds: f[31],
            toss_getup_seconds: f[32],
        }
    }

    /// The record of template 0x800075E7 "Chris" (and his variants).
    pub(crate) const CHRIS: [u32; 33] = [
        0x42C80000, 0x3ECCCCCD, 0x3FE66666, 0x3F8CCCCD, 0x00000000, 0x3F800000, 0x43FA0000, 0x3F800000, 0x3FC00000, 0x40900000, 0x40C80000, 0x41200000, 0x3F800000, 0x40000000, 0x40400000,
        0x40A00000, 0x3FC00000, 0x4039999A, 0x3FC00000, 0x41200000, 0x40400000, 0x442F0000, 0x41840000, 0x42340000, 0x40A00000, 0x41700000, 0x41F00000, 0x41200000, 0x42480000, 0x00000000,
        0x3F800000, 0x3E99999A, 0x40400000,
    ];
    /// The record shared by template 0x8000437E "human" and every soldier and civilian.
    pub(crate) const HUMAN: [u32; 33] = [
        0x42C80000, 0x3EB33333, 0x3FE00000, 0x3FACCCCD, 0x00000000, 0x3F800000, 0x447A0000, 0x3FC00000, 0x3F99999A, 0x40200000, 0x40A00000, 0x41000000, 0x3F800000, 0x40000000, 0x40400000,
        0x40A00000, 0x3FC00000, 0x4039999A, 0x3FC00000, 0x40800000, 0x40E00000, 0x43B40000, 0x411CCCCD, 0x42700000, 0x40000000, 0x40400000, 0x40800000, 0x41200000, 0x42480000, 0x00000000,
        0x3F800000, 0x3E99999A, 0x40400000,
    ];

    fn words(v: &[f32]) -> Vec<u32> {
        v.iter().map(|x| x.to_bits()).collect()
    }

    /// One activated actor's fields against one captured actor's words (`captures/cleanload_hero_onfoot.txt`,
    /// `captures/midmission_hero_and_npc.txt`): the capsules' radius and vertices, the proxy's words the
    /// constructors write (`+0x30` is the phantom, compared through the handle), the context's
    /// `+0x08`, `+0x18`..`+0x24`, the states' written words. The words the frames after activation
    /// change (velocity, oldDisplacement, the context's states, the phantom's place and turn) are
    /// compared with the listing in `activation_leaves_what_the_listing_writes`.
    fn assert_captured(a: &HumanPhysicsActor, caps: [[u32; 3]; 6], proxy: [u32; 26], ctx: [u32; 4], states: ([u32; 9], [u32; 3], u32, [u32; 2])) {
        for (k, (c, want)) in a.capsules.iter().zip(caps).enumerate() {
            assert_eq!(words(&[c.radius, c.vertex_a[1], c.vertex_b[1]]), want, "capsule {k}");
            assert_eq!(words(&[c.vertex_a[0], c.vertex_a[2], c.vertex_b[0], c.vertex_b[2]]), [0; 4], "capsule {k} x, z");
            assert_eq!((c.vertex_a[3], c.vertex_b[3]), (c.radius, c.radius), "capsule {k} w lanes");
        }
        let p = &a.proxy;
        // +0x34, +0x38, +0x40 .. +0x70, +0xA4 .. +0xB0, +0xC0 .. +0xC8, +0xD0 .. +0xDC; the array
        // headers +0x74 .. +0xA0 and +0x3C are not in the record.
        let got = [
            p.dynamic_friction.to_bits(),
            p.static_friction.to_bits(),
            p.up[0].to_bits(),
            p.up[1].to_bits(),
            p.up[2].to_bits(),
            p.up[3].to_bits(),
            p.extra_up_static_friction.to_bits(),
            p.extra_down_static_friction.to_bits(),
            p.keep_distance.to_bits(),
            p.keep_contact_tolerance.to_bits(),
            p.contact_angle_sensitivity.to_bits(),
            p.user_planes as u32,
            p.max_character_speed_for_solver.to_bits(),
            p.character_strength.to_bits(),
            p.character_mass.to_bits(),
            p.max_slope_cosine.to_bits(),
            p.penetration_recovery_speed.to_bits(),
            p.max_cast_iterations as u32,
            u32::from(p.refresh_manifold_in_check_support),
            p.steep_time.to_bits(),
            p.walkable_time.to_bits(),
            u32::from(p.slope_gate),
            p.extra_plane[0].to_bits(),
            p.extra_plane[1].to_bits(),
            p.extra_plane[2].to_bits(),
            p.extra_plane[3].to_bits(),
        ];
        assert_eq!(got, proxy, "proxy words +0x34 .. +0xDC");
        let c = &a.context;
        assert_eq!([c.character_type, u32::from(c.filter_enable), c.max_linear_acceleration.to_bits(), c.max_linear_velocity.to_bits()], [ctx[0], ctx[1], ctx[2], ctx[3]], "context");
        assert_eq!(c.gain, 1.0);
        let s = &a.states;
        assert_eq!(s.on_ground, states.0, "OnGround +0x08..+0x28");
        assert_eq!(words(&s.in_air), states.1, "InAir +0x08..+0x10");
        assert_eq!(s.jumping.to_bits(), states.2, "Jumping +0x08");
        assert_eq!(words(&s.state_5), states.3, "state 5 +0x08..+0x0C");
        assert_eq!(words(&s.state_6), states.3, "state 6 +0x08..+0x0C");
    }

    /// The proxy's captured words +0x34, +0x38, +0x40..+0x70, +0xA4..+0xB0 (byte), +0xC0, +0xC4,
    /// +0xC8 (byte), +0xD0..+0xDC, in [`assert_captured`]'s order.
    fn proxy_words(strength: u32, slope_cosine: u32) -> [u32; 26] {
        [0x3F80_0000, 0, 0, 0x3F80_0000, 0, 0, 0, 0, 0x3D4C_CCCD, 0x3DCC_CCCD, 0x4120_0000, 4, 0x4120_0000, strength, 0x42C8_0000, slope_cosine, 0x3F80_0000, 5, 0, 0, 0, 0, 0, 0, 0, 0]
    }

    /// Chris activated from his template's record equals the clean-load hero (actor `0x1F2B0800`, proxy
    /// `0x1F3A9100`) and the mid-mission hero (the same actor, proxy `0x1F3A9200`) word for word; the
    /// shared NPC record equals the mid-mission NPC `0x1F2B4000` (proxy `0x1EA55C00`). maxSlopeCosine is
    /// the x87 cosine of the degrees times `[0xD69BBC]`: 0x3F3504F3 for 45°, 0x3EFFFFFF for 60°.
    #[test]
    fn activation_equals_the_captured_hero_and_npc() {
        let mut world = HavokWorld::default();
        let mut counter = 0u16;
        let hero = HumanPhysicsActor::activate(&mut world, &record(CHRIS), Vec3::new(3794.04, 450.76, -3911.03), &mut counter);
        // Capsule 1's 1.1 − 0.4 lies halfway between two floats and rounds to the even 0x3F333334, as
        // the captured capsule `0x1EB6E640` holds.
        let (r, a0, a1, low) = (0x3ECC_CCCD, 0x3FB3_3333, 0x3F33_3334, 0x3F00_0000);
        let caps = [[r, a0, r], [r, a1, r], [r, low, r], [r, r, low], [r, 0x3F8F_5C29, r], [r, 0x3F8F_5C29, r]];
        let ctx = [0, 1, 0x441C_4000, 0x41A0_0000];
        let og = [0x3F73_3333, 0x4120_0000, 0x4348_0000, 1, 0, 0x4120_0000, 0x4120_0000, 0, 0];
        assert_captured(&hero, caps, proxy_words(0x43FA_0000, 0x3F35_04F3), ctx, (og, [0x3D8F_5C29, 0x4120_0000, 0x4248_0000], 0x3F80_0000, [0x40A0_0000, 0x3ECC_CCCD]));
        assert_eq!(hero.mass(), 100.0);

        let npc = HumanPhysicsActor::activate(&mut world, &record(HUMAN), Vec3::ZERO, &mut counter);
        // The captured capsules `0x1CF80A00`, `0x1CFBA900`, `0x1CB4F9C0`, `0x1CB95880`, `0x1CB95900`,
        // `0x1CB95B00` (mid-mission, `dump-read`).
        let (r, a0, a1, low) = (0x3EB3_3333, 0x3FB3_3333, 0x3F80_0000, 0x3EE6_6666);
        let caps = [[r, a0, r], [r, a1, r], [r, low, r], [r, r, low], [r, 0x3F8F_5C29, r], [r, 0x3F8F_5C29, r]];
        let og = [0x3F73_3333, 0x4100_0000, 0x4348_0000, 1, 0, 0x4100_0000, 0x4100_0000, 0, 0];
        assert_captured(&npc, caps, proxy_words(0x447A_0000, 0x3EFF_FFFF), ctx, (og, [0x3D8F_5C29, 0x4080_0000, 0x4248_0000], 0x3FC0_0000, [0x40A0_0000, 0x3EB3_3333]));
    }

    /// What activation leaves that the captures hold changed by the frames after it, against the
    /// listing: the context in state 2 (prev 2; the captured on-foot actors are in 0 or 2); velocity and
    /// oldDisplacement 0; the phantom made with an identity turn at the position plus keepDistance on y
    /// (`0x425E07`; the clean-load hero's phantom stands 0.05 above its manifold point), out of the world,
    /// with two references (the maker's and the proxy's); the filter (group << 16) | 0x15 with the first
    /// of two consecutive draws, the hero's 0x63 / 0x64 in both captures; the wrap 0xFFFF → 1.
    #[test]
    fn activation_leaves_what_the_listing_writes() {
        let mut world = HavokWorld::default();
        let mut counter = 0x62u16;
        let a = HumanPhysicsActor::activate(&mut world, &record(CHRIS), Vec3::new(1.0, 2.0, 3.0), &mut counter);
        assert_eq!((a.groups, counter), ([0x63, 0x64], 0x64));
        assert_eq!((a.context.current_state, a.context.previous_state), (2, 2));
        assert_eq!((a.proxy.velocity, a.proxy.old_displacement), ([0.0; 4], [0.0; 4]));
        let ph = world.phantom(a.phantom());
        assert_eq!(ph.collision_filter_info, 0x0063_0015);
        assert!(!ph.in_world());
        assert_eq!(ph.references, 2);
        assert_eq!(ph.motion.translation, [1.0, 2.0 + KEEP_DISTANCE, 3.0, 0.0]);
        assert_eq!(ph.motion.rotation, [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]]);
        assert_eq!(ph.shape, RootShape::Convex(Convex::Capsule(a.capsules[0].clone())));

        let mut counter = 0xFFFDu16;
        let b = HumanPhysicsActor::activate(&mut world, &record(HUMAN), Vec3::ZERO, &mut counter);
        assert_eq!(b.groups, [0xFFFE, 1]);
        assert_eq!(world.phantom(b.phantom()).collision_filter_info, 0xFFFE_0015);
    }
}
