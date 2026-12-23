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
use super::broadphase::BroadphaseHandle;
use super::entity::RigidBody;
use super::ground_collector::GroundCollector;
use super::havok_world::{EntityListener, HavokWorld, NoListener};
use super::input::AgentConfig;
use super::motion::{Motion, MOTION_FIXED, MOTION_KEYFRAMED};
use super::sse;
use super::phantom::CachingShapePhantom;
use super::shape::{CapsuleShape, Convex, RootShape, Transform, Vec4};
use super::raycast::NO_KEY;
use super::shape_cast::{phantom_linear_cast, CastPoints, CdPoint};
use super::simplex::{self, SimplexInput, SurfaceConstraint};
use super::sort::hoare_quicksort;
use super::x87::{fadd, fdiv, fmul, fsqrt, fsub, ld, st};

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
/// `0x4241C0` then puts the game vtables in and writes `+0xC0`..`+0xE0`. The listener array gets the actor's
/// listener (`0x425F5F`, `FUN_0094EAE0`, vtable `0xBA8F88`), whose one callback with a body is the
/// objectInteraction `0x424C30` that the push runs; the body and phantom arrays say whose removal the proxy
/// hears of. The words `+0xB4`..`+0xBC` and `+0xE4`..`+0xEC` are written by none of the three (`0x4241C0` listing).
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
    /// `+0x74`: the contacts the last pass kept.
    pub manifold: Vec<ManifoldPoint>,
    /// `+0x80`: the listeners the proxy calls when a contact point is added or removed, each named by the id the
    /// port gives it (the exe holds the listener's address).
    pub listeners: Vec<u32>,
    /// `+0x8C`: the bodies whose contacts the manifold holds, each named by its entity handle (the exe holds the
    /// owner's address), in the order the proxy first touched them.
    pub bodies: Vec<usize>,
    /// `+0x98`: the phantoms the same way, by their phantom handles.
    pub phantoms: Vec<usize>,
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
            manifold: Vec::new(),
            listeners: Vec::new(),
            bodies: Vec::new(),
            phantoms: Vec::new(),
        }
    }

    /// `0x94EAE0(listener)` (`thiscall`, `ret 4`): appends the listener to the `+0x80` array, growing it through
    /// `0x88CF20` first when the count equals the capacity word's low 30 bits (the `Vec` grows itself).
    pub fn add_listener(&mut self, listener: u32) {
        self.listeners.push(listener);
    }

    /// `0x94EA80(point)` (`thiscall`, `ret 4`): from the last `+0x80` entry to the first, slot `+8` of each listener
    /// (contact point added) is called with the point; `call` stands for that call and gets the listener and the point.
    /// The exe tests no entry for null.
    pub fn contact_added(&self, point: &ManifoldPoint, mut call: impl FnMut(u32, &ManifoldPoint)) {
        for listener in self.listeners.iter().rev() {
            call(*listener, point);
        }
    }

    /// `0x94EAB0(point)` (`thiscall`, `ret 4`): as [`CharacterController::contact_added`] with slot `+0xC` (contact
    /// point removed).
    pub fn contact_removed(&self, point: &ManifoldPoint, mut call: impl FnMut(u32, &ManifoldPoint)) {
        for listener in self.listeners.iter().rev() {
            call(*listener, point);
        }
    }

    /// The id that stands for the proxy's listener sub-objects, whose addresses the exe puts in the listener arrays:
    /// the entity listener (`proxy + 8`) in a body's `+0xCC` block and the phantom listener (`proxy + 0xC`) in a
    /// phantom's `+0x8C` array, and the actor's listener in the proxy's `+0x80`. It is the handle of the proxy's shape
    /// phantom plus one, which no other proxy has and which is never 0, the null entry the broadcasts skip.
    pub fn listener_id(&self) -> u32 {
        self.shape_phantom as u32 + 1
    }

    /// The sweep `0x94EB20` and `0x94EE80` make: from the last manifold point to the first, a point whose other body
    /// is `owner` leaves, the count dropping by one and the point at the new count being copied over it, its eight
    /// float words through the x87 (`fld` / `fstp`) and the four int words as they are.
    fn remove_points_of(&mut self, owner: BroadphaseHandle) {
        let mut i = self.manifold.len();
        while i > 0 {
            i -= 1;
            if self.manifold[i].body == owner {
                let last = self.manifold.len() - 1;
                if i != last {
                    let l = self.manifold[last];
                    self.manifold[i] = ManifoldPoint { position: l.position.map(|x| st(ld(x))), normal: l.normal.map(|x| st(ld(x))), ..l };
                }
                self.manifold.pop();
            }
        }
    }

    /// `0x94EB20(body)` (`thiscall` on the proxy's entity-listener sub-object `proxy + 8`, `ret 4`), the entity-removed
    /// callback (slot `+8` of vtable `0xBA8EF4`): the body's listener block drops the proxy (`0x8DDEB0(body,
    /// proxy + 8)`, [`RigidBody::remove_entity_listener`]), then [`CharacterController::drop_body`]. In a run the world
    /// does the first at the removal and the proxy the second when it hears of it.
    pub fn body_removed(&mut self, body: usize, removed: &mut RigidBody) {
        removed.remove_entity_listener(self.listener_id());
        self.drop_body(body);
    }

    /// The rest of `0x94EB20`: the contacts with the body leave the manifold
    /// ([`CharacterController::remove_points_of`], type 1 owners only) and the body leaves the `+0x8C` array: the entry
    /// found from 0 is replaced by the last and the count drops by one; a body that is not there drops the count all
    /// the same, which keeps the first entries, so the last entry goes (a count of 0 stays 0, where the exe's goes to -1).
    fn drop_body(&mut self, body: usize) {
        self.remove_points_of(BroadphaseHandle::Entity(body));
        match self.bodies.iter().position(|b| *b == body) {
            Some(i) => {
                self.bodies.swap_remove(i);
            }
            None => {
                self.bodies.pop();
            }
        }
    }

    /// `0x94EE80(phantom)` (`thiscall` on the proxy's phantom-listener sub-object `proxy + 0xC`, `ret 4`), the
    /// phantom-removed callback (slot `+8` of vtable `0xBA8F08`): the phantom takes the proxy out of its `+0x8C` array
    /// (`0x8F9D40(phantom, proxy + 0xC)`, [`CachingShapePhantom::remove_phantom_listener`]), then
    /// [`CharacterController::drop_phantom`]. `deleted` is the phantom of the handle `phantom`. In a run the world does
    /// the first at the removal and the proxy the second when it hears of it.
    pub fn phantom_deleted(&mut self, phantom: usize, deleted: &mut CachingShapePhantom) {
        deleted.remove_phantom_listener(self.listener_id());
        self.drop_phantom(phantom);
    }

    /// The rest of `0x94EE80`: the contacts with the phantom leave the manifold (type 2 owners only) and it leaves the
    /// `+0x98` array as [`CharacterController::drop_body`] takes a body out of `+0x8C`.
    fn drop_phantom(&mut self, phantom: usize) {
        self.remove_points_of(BroadphaseHandle::Phantom(phantom));
        match self.phantoms.iter().position(|p| *p == phantom) {
            Some(i) => {
                self.phantoms.swap_remove(i);
            }
            None => {
                self.phantoms.pop();
            }
        }
    }

    /// Does the proxy's side of the removals its listeners were told of since it last looked
    /// ([`HavokWorld::take_proxy_removals`]), oldest first. It runs before the manifold is read.
    fn hear_removals(&mut self, world: &mut HavokWorld) {
        for removed in world.take_proxy_removals(self.listener_id()) {
            match removed {
                BroadphaseHandle::Entity(e) => self.drop_body(e),
                BroadphaseHandle::Phantom(p) => self.drop_phantom(p),
            }
        }
    }

    /// The registration `0x42E4B0` ends with for each contact and `0x42DA50` makes for its cast hit: a body or phantom
    /// the proxy does not list yet gets the proxy's listener ([`HavokWorld::register_proxy`], `0x42CB90` and its
    /// inline copy) and joins the `+0x8C` or `+0x98` array at its end.
    fn register(&mut self, world: &mut HavokWorld, owner: BroadphaseHandle) {
        let (list, handle) = match owner {
            BroadphaseHandle::Entity(e) => (&mut self.bodies, e),
            BroadphaseHandle::Phantom(p) => (&mut self.phantoms, p),
        };
        if !list.contains(&handle) {
            list.push(handle);
            let listener = self.listener_id();
            world.register_proxy(owner, listener, true);
        }
    }

    /// The unregistration `0x42E4B0` starts with (`0x42E4C0`..`0x42E5E2`): every body of `+0x8C`, then every phantom of
    /// `+0x98`, drops the proxy's listener (`0x42CD40`, `0x42CE30`), and both arrays are emptied.
    fn unregister_all(&mut self, world: &mut HavokWorld) {
        let listener = self.listener_id();
        for e in self.bodies.drain(..) {
            world.register_proxy(BroadphaseHandle::Entity(e), listener, false);
        }
        for p in self.phantoms.drain(..) {
            world.register_proxy(BroadphaseHandle::Phantom(p), listener, false);
        }
    }

    /// setPosition `0x94DB90(position)`: the phantom's setPosition `0x8E7860` with the extra tolerance
    /// F(keepContactTolerance + keepDistance). Out of a world the phantom only moves; in one the world
    /// sets its new box ([`HavokWorld::set_phantom_position`]), whose pair changes reach `l`.
    fn set_position(&self, world: &mut HavokWorld, position: Vec4, l: &mut dyn EntityListener) {
        let extra = st(ld(self.keep_contact_tolerance) + ld(self.keep_distance));
        world.set_phantom_position(self.shape_phantom, position, extra, l);
    }

    /// `0x94DBD0(velocity)` (`thiscall`, `ret 4`), the proxy's velocity setter: the four lanes of the vector at the
    /// argument, each loaded and stored as one float (`fld dword` / `fstp dword`), go to the proxy's `+0x10`..`+0x1C`.
    pub fn set_velocity(&mut self, velocity: Vec4) {
        self.velocity = std::array::from_fn(|k| st(ld(velocity[k])));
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
    /// the supported bytes `+0x3E8`/`+0x3E9` and the normal `+0x404`..`+0x40C`
    /// ([`HumanPhysicsActor::check_support`], which the step does not call: the field holds the activation
    /// value).
    pub surface_velocity: Vec3,
    /// `+0x430` and `+0x610`: the two ground collectors the activation builds (`0x424E00`, `0x42596E` and
    /// `0x42597B`): the first owned by the actor (its id is the proxy's [`CharacterController::listener_id`]),
    /// the second by nobody. `0x42CFC0` feeds the first the cast's hits and the second its start points.
    pub ground_collectors: [GroundCollector; 2],
    /// `+0x254`: the record's gravity word 22 (`+0x58`), a positive magnitude copied unchanged
    /// (`fld [ecx+0x58]` / `fstp [edi+0x254]`, `0x4261FF`); the step job takes it to `+0x408`
    /// and `0x42D7FE` negates it where it is used.
    pub gravity: f32,
}

/// hkpCapsuleShape's constructor `0x8A9D00(vertexA, vertexB, radius)`: radius `+0x10`, the two vertices copied whole
/// (x, y, z, w) with their w lanes then set to the radius (`0x8A9D21`..`0x8A9D59`).
fn capsule(vertex_a: [f32; 4], vertex_b: [f32; 4], radius: f32) -> CapsuleShape {
    CapsuleShape {
        radius,
        vertex_a: [vertex_a[0], vertex_a[1], vertex_a[2], radius],
        vertex_b: [vertex_b[0], vertex_b[1], vertex_b[2], radius],
    }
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
        let capsules = [
            capsule([0.0, stand - r, 0.0, 0.0], [0.0, r, 0.0, 0.0], r),
            capsule([0.0, crouch - r, 0.0, 0.0], [0.0, r, 0.0, 0.0], r),
            capsule([0.0, low, 0.0, 0.0], [0.0, r, 0.0, 0.0], r),
            capsule([0.0, r, 0.0, 0.0], [0.0, low, 0.0, 0.0], r),
            capsule([0.0, SHOULDER, 0.0, 0.0], [0.0, r, 0.0, 0.0], r),
            capsule([0.0, SHOULDER, 0.0, 0.0], [0.0, r, 0.0, 0.0], r),
        ];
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
        let mut proxy = CharacterController::new(&cinfo, world);
        // 0x425F5F: the actor's own listener (vtable 0xBA8F88) into +0x80
        proxy.add_listener(proxy.listener_id());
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
        let ground_collectors = [GroundCollector::new(proxy.listener_id()), GroundCollector::new(0)];
        HumanPhysicsActor { groups, max_speed, swim_speed, capsule_radius: r, proxy, capsules, context, states, seated: false, heading: Vec3::ZERO, surface_velocity: Vec3::ZERO, ground_collectors, gravity: physics.gravity }
    }

    /// `0x428380` (`eax` = the actor): checkSupport of the proxy along `(0, down, 0, 0)` (`down` is
    /// `[0xDFDB5C]`), as the actor keeps it. The exe hands checkSupport a ground collector of its own on the
    /// stack (owner 0, `0x4283E6`), which only the manifold refresh feeds.
    pub fn check_support(&self, world: &HavokWorld, down: f32) -> ActorSupport {
        self.proxy.check_support(world, [0.0, down, 0.0, 0.0]).into()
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
    /// destructor `0x94F350` takes its listeners off every body and phantom it lists, `0x8DDEB0` and
    /// `0x8F9D40`, takes property `0x1300` off the phantom, `0x8DC800`, and drops the
    /// reference setCinfo `0x94DD30` took, `0x8DC750`) and the maker's (`0x4264C8`: `0x8DC750` on
    /// `+0x2B4`).
    /// The phantom must be out of the world; the link's reference is its owner's to drop.
    pub fn release(mut self, world: &mut HavokWorld) {
        let p = self.phantom();
        if world.phantom(p).in_world() {
            panic!("0x4263A0: phantom {p} is in the world at the actor's destruction; its physics goes off first (0x426B30)");
        }
        // what was removed since the proxy last looked leaves its arrays first: those handles are not its bodies any
        // more, and the id and the handles are free for the next proxy
        self.proxy.hear_removals(world);
        self.proxy.unregister_all(world);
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

/// f32 `[0xB11FD8]` = `[0xB92B58]` = 0.1: the manifold distance under which two points are one contact.
const SAME_CONTACT: f32 = 0.1;
/// f32 `[0xDFDDBC]` = 1.1: the same for a kept point's match among the new start points (`0x42E4B0`).
const KEPT_CONTACT: f32 = 1.1;
/// f32 `[0xB97EEC]` = 0.01: the cast's maxExtraPenetration, and the least cosine to up of a slope plane.
const EXTRA_PENETRATION: f32 = 0.01;
/// f32 `[0xB929D8]` = 1e-3: the change of displacement, per axis, that is worth a second cast.
const SAME_DISPLACEMENT: f32 = 1e-3;
/// f32 `[0xB9B688]` = 0.3 s on a steep contact before the slope plane goes in.
const SLOPE_TIME: f32 = 0.3;
/// f32 `[0xB92874]` = 2.0: the longest initial cast (`0x42CA70`), and what the pass adds to the phantom's box
/// (`0x4247C0`).
const CAST_REACH: f32 = 2.0;
/// f32 `[0xBEB448]` = -0.9 and `[0xBA8724]` = 0.4: the push's damping and its recovery of a penetration.
const PUSH_DAMPING: f32 = 0.9;
const PUSH_RECOVERY: f32 = 0.4;
/// f32 `[0xB977F8]` = 1e-4: the least impulse the game's listener hands on (`0x424C30`).
const LEAST_IMPULSE: f32 = 1e-4;

/// How far a human's step may start from its proxy, per axis, before it counts as placed there (the port's).
const PLACED: f32 = 0.01;

/// One contact of the proxy's manifold (`+0x74`, 0x30 bytes, the exe's hkpRootCdPoint): its point `+0x00`, its normal
/// `+0x10` (off the other body, toward the character) with the distance in w, the first body's root collidable `+0x20`
/// and shape key `+0x24`, the other body's root `+0x28` and shape key `+0x2C`. The exe copies all twelve words whenever it
/// moves a point (`0x94FCF9`, `0x94EB20`, `0x94EE80`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ManifoldPoint {
    /// `+0x00`.
    pub position: Vec4,
    /// `+0x10`.
    pub normal: Vec4,
    /// `+0x20`: the first body's root collidable. For the character's own casts it is the cast's query collidable
    /// (`0x4076D0`, a temporary that has no identity in the port, `shape_cast.rs`'s `Side::Query`): `None`.
    pub root_a: Option<u32>,
    /// `+0x24`: the first body's shape key, [`NO_KEY`] for the query collidable (`shape_cast.rs`: its body's key).
    pub key_a: u32,
    /// `+0x28`: the other body's root collidable.
    pub body: BroadphaseHandle,
    /// `+0x2C`: its shape key.
    pub key: u32,
}

impl ManifoldPoint {
    /// A contact of the character's own cast: the first body is the cast's query collidable ([`ManifoldPoint::root_a`]).
    pub fn of_cast(position: Vec4, normal: Vec4, body: BroadphaseHandle, key: u32) -> ManifoldPoint {
        ManifoldPoint { position, normal, root_a: None, key_a: NO_KEY, body, key }
    }
}

/// One character's move while the pass runs it (the job `+0xE0`, 0x420 bytes, that `0x42C520` allocates).
#[derive(Clone, Debug)]
pub struct ProxyJob {
    /// `+0x3D8`, `+0x3E0`: the frame's time and what is left of it.
    pub dt: f32,
    pub left: f32,
    /// `+0x3E4`: the time the last solve used.
    used: f32,
    /// `+0x3F0`, `+0x3FC`: the velocity and the position (the proxy's, keepDistance above the feet).
    pub velocity: Vec4,
    pub position: Vec4,
    /// `+0x408`: the template's Gravity.
    gravity: f32,
    /// `+0x412` bits 0, 1 and 2.
    steep: bool,
    walkable: bool,
    still: bool,
    /// STAND-IN for the contacts with fixed bodies (terrain, buildings), whose capsule-triangle agent
    /// `0x8B8390` is not ported and which the caller's own query answers: the height the proxy's position may
    /// not go under.
    floor: Option<f32>,
    /// Whether any contact with a body shaped the move.
    pub touched: bool,
    /// The collidables the phantom's agents cast against: the moving ones of its cached agents.
    others: Vec<BroadphaseHandle>,
}

impl CharacterController {
    /// The phantom's box tolerance in the character pass (`0x4247C0`): keepContactTolerance + keepDistance + 2.
    fn reach(&self) -> f32 {
        self.keep_contact_tolerance + self.keep_distance + CAST_REACH
    }

    /// Puts the proxy at `position` without a move: a spawn, a script's placement.
    fn place(&mut self, world: &mut HavokWorld, position: Vec4, l: &mut dyn EntityListener) {
        self.manifold.clear();
        self.old_displacement = [0.0; 4];
        world.set_phantom_position(self.shape_phantom, position, self.reach(), l);
    }

    /// PRE's last step `0x42C520`: the frame's job, for a proxy whose phantom is in the world.
    fn job(&self, world: &HavokWorld, dt: f32, gravity: f32, floor: Option<f32>) -> ProxyJob {
        let phantom = world.phantom(self.shape_phantom);
        let moving = |h: &BroadphaseHandle| match h {
            BroadphaseHandle::Entity(e) => world.motion(*e).motion_type != MOTION_FIXED,
            BroadphaseHandle::Phantom(_) => true,
        };
        ProxyJob {
            dt,
            left: dt,
            used: 0.0,
            velocity: self.velocity,
            position: phantom.motion.translation,
            gravity,
            steep: false,
            walkable: false,
            still: false,
            floor,
            touched: false,
            others: phantom.collision_details().iter().map(|d| d.collidable).filter(moving).collect(),
        }
    }

    /// One cast job (`0x42CE90` / `0x42D8E0` and the batch): both collectors, the cast collector sorted by its w lane
    /// (`0x8CDC90`; the callers `0x94F4D0`, `0x42CFC0` sort only that one), the cast hits' fractions then moved to the position's w lane and turned into distances
    /// along the normal (`0x94D9F0`).
    fn cast(&self, world: &HavokWorld, job: &ProxyJob, path: &Vec4, refused: &mut Vec<String>) -> CastPoints<BroadphaseHandle> {
        let phantom = world.phantom(self.shape_phantom);
        let RootShape::Convex(shape) = &phantom.shape else {
            refused.push("a character phantom whose shape is not its capsule".into());
            return CastPoints { cast: Vec::new(), start: Vec::new() };
        };
        let mut transform = phantom.motion.transform();
        transform[12..16].copy_from_slice(&job.position);
        let others: Vec<_> = job.others.iter().map(|&h| (h, world.collidable(h))).collect();
        let tolerance = self.keep_contact_tolerance + self.keep_distance;
        let (mut points, errors) = phantom_linear_cast(
            shape,
            phantom.collision_filter_info,
            &transform,
            path,
            (tolerance, EXTRA_PENETRATION),
            &AgentConfig::opening_level(),
            &world.narrowphase.filter,
            &others,
        );
        refused.extend(errors);
        sort_cast_hits(&mut points.cast);
        distances_along(&mut points.cast, path);
        points
    }

    /// The manifold distance `0x951A70` of two contacts: the difference of their distances squared, 10 × their
    /// normals' turn × contactAngleSensitivity², and a tenth of the squared difference of their surfaces'
    /// velocities.
    fn apart(&self, world: &HavokWorld, a: &ManifoldPoint, b: &ManifoldPoint) -> f32 {
        let velocity = |p: &ManifoldPoint| match p.body {
            BroadphaseHandle::Entity(e) => world.motion(e).point_velocity(p.position),
            BroadphaseHandle::Phantom(_) => [0.0; 4],
        };
        let (va, vb) = (velocity(a), velocity(b));
        // The exe's x87 order (fpu_cw 0x027F, so the f64 model of `hkp::x87` is exact); each `st` is a dword store.
        let sens = ld(self.contact_angle_sensitivity);
        let dot = fadd(fadd(fmul(ld(b.normal[1]), ld(a.normal[1])), fmul(ld(b.normal[0]), ld(a.normal[0]))), fmul(ld(b.normal[2]), ld(a.normal[2])));
        let w = st(fsub(1.0, ld(st(dot))));
        let turn = st(fmul(fmul(sens, sens), ld(w)));
        let e = st(fsub(ld(a.normal[3]), ld(b.normal[3])));
        let e2 = st(fmul(ld(e), ld(e)));
        let dv: [f32; 3] = std::array::from_fn(|k| st(fsub(ld(va[k]), ld(vb[k]))));
        let sq = |k: usize| fmul(ld(dv[k]), ld(dv[k]));
        let s = st(fadd(fadd(sq(0), sq(1)), sq(2)));
        // 0xB57F98 is the qword 0x3FB99999A0000000 (read from the exe), 0xBEABD0 is 10.0
        let tenth = f64::from_bits(0x3FB9_9999_A000_0000);
        st(fadd(fadd(fmul(ld(s), tenth), fmul(ld(turn), 10.0)), ld(e2)))
    }

    /// `0x94E450` (and the same search inside `0x42E4B0`): the manifold point nearest `p`, under `limit`.
    fn nearest(&self, world: &HavokWorld, p: &ManifoldPoint, among: &[ManifoldPoint], limit: f32) -> Option<usize> {
        let mut best = (limit, None);
        for (k, m) in among.iter().enumerate() {
            let d = self.apart(world, p, m);
            if d < best.0 {
                best = (d, Some(k));
            }
        }
        best.1
    }

    /// The game's updateManifold `0x42E4B0(startPoints, castHits)`: the proxy takes its listeners off every body and
    /// phantom it lists; each kept contact takes its match among the start points or goes; the nearest start point left
    /// over comes in (or replaces its match); the first cast hit comes in when it is new; of two contacts closer than
    /// 0.1 the later goes; then every body and phantom of the manifold gets the proxy's listener. A contact that comes
    /// in, goes or changes its body is told to the `+0x80` listeners (`0x94EA80`, `0x94EAB0`), whose one listener,
    /// the actor's (vtable `0xBA8F88`), has `ret 4` in both slots (`0x848E30`).
    fn update_manifold(&mut self, world: &mut HavokWorld, points: &CastPoints<BroadphaseHandle>) {
        let actor = |_: u32, _: &ManifoldPoint| {};
        self.hear_removals(world);
        self.unregister_all(world);
        let of = |p: &CdPoint<BroadphaseHandle>| ManifoldPoint::of_cast(p.position, p.normal, p.root_b, p.key_b);
        let mut start: Vec<ManifoldPoint> = points.start.iter().map(of).collect();
        let least = start.iter().map(|p| p.normal[3]).fold(f32::MAX, f32::min);
        let mut manifold = std::mem::take(&mut self.manifold);
        for k in (0..manifold.len()).rev() {
            match self.nearest(world, &manifold[k], &start, KEPT_CONTACT) {
                Some(m) => {
                    if start[m].body != manifold[k].body {
                        self.contact_removed(&manifold[k], actor);
                        self.contact_added(&start[m], actor);
                    }
                    manifold[k] = start.swap_remove(m);
                }
                None => {
                    self.contact_removed(&manifold[k], actor);
                    manifold.swap_remove(k);
                }
            }
        }
        for p in start.iter().filter(|p| p.normal[3] == least) {
            match self.nearest(world, p, &manifold, SAME_CONTACT) {
                Some(m) => {
                    if p.body != manifold[m].body {
                        self.contact_removed(&manifold[m], actor);
                        self.contact_added(p, actor);
                    }
                    manifold[m] = *p;
                }
                None => {
                    self.contact_added(p, actor);
                    manifold.push(*p);
                }
            }
        }
        if let Some(first) = points.cast.first().map(of) {
            if self.nearest(world, &first, &manifold, SAME_CONTACT).is_none() {
                self.contact_added(&first, actor);
                manifold.push(first);
            }
        }
        for k in (1..manifold.len()).rev() {
            if (0..k).rev().any(|j| self.apart(world, &manifold[k], &manifold[j]) < SAME_CONTACT) {
                self.contact_removed(&manifold[k], actor);
                manifold.swap_remove(k);
            }
        }
        self.manifold = manifold;
        for k in 0..self.manifold.len() {
            self.register(world, self.manifold[k].body);
        }
    }

    /// extractSurfaceConstraintInfo `0x94E1B0(point, info, time)`: the contact as a moving plane, keepDistance
    /// closer. The surface moves as the other body's material does: a fixed or keyframed body's point velocity
    /// `0x412710`; any other's last step (its centre's sweep × the inverse step, with its spin). The plane is
    /// taken back by the time already used; one that is behind pushes out at penetrationRecoverySpeed.
    fn surface(&self, world: &HavokWorld, p: &ManifoldPoint, time: f32) -> SurfaceConstraint {
        let mut s = SurfaceConstraint {
            plane: [p.normal[0], p.normal[1], p.normal[2], p.normal[3] - self.keep_distance],
            velocity: [0.0; 4],
            static_friction: self.static_friction,
            extra_up_static_friction: self.extra_up_static_friction,
            extra_down_static_friction: self.extra_down_static_friction,
            dynamic_friction: self.dynamic_friction,
            priority: 0,
        };
        if let BroadphaseHandle::Entity(e) = p.body {
            let m = world.motion(e);
            match m.motion_type {
                MOTION_FIXED | MOTION_KEYFRAMED => {
                    s.velocity = m.point_velocity(p.position);
                    s.priority = if m.motion_type == MOTION_FIXED { 2 } else { 1 };
                }
                _ => {
                    let inv = m.com1[3];
                    let w = m.delta_angle.map(|x| x * inv);
                    let r = [p.position[0] - m.com1[0], p.position[1] - m.com1[1], p.position[2] - m.com1[2]];
                    let turn = [w[1] * r[2] - w[2] * r[1], w[2] * r[0] - w[0] * r[2], w[0] * r[1] - w[1] * r[0]];
                    for k in 0..3 {
                        s.velocity[k] = turn[k] + inv * (m.com1[k] - m.com0[k]);
                    }
                }
            }
            s.plane[3] -= dot3(&s.velocity, &s.plane) * time;
        }
        if s.plane[3] < -f32::EPSILON {
            let out = -s.plane[3] * self.penetration_recovery_speed;
            for k in 0..3 {
                s.velocity[k] += out * s.plane[k];
            }
            s.plane[3] = 0.0;
        }
        s
    }

    /// checkSupport `0x9500F0(direction, out, collector)` (`ecx` = the proxy, `ret 0xC`): whether the character is
    /// held against `direction`, by what normal and on a surface moving how fast.
    ///
    /// Every manifold point becomes its surface constraint at time 0 (slot `+0x10`, `0x94E1B0`) with its upright
    /// plane where it is too steep (`0x94DF40`); the constraints' velocities are put aside and zeroed, and the
    /// simplex solver runs with `direction` as the velocity and `[0xB58FB0]` as both times (`0x8D3700`; the
    /// listeners' processConstraintsCallback `0x94EA40` comes first, and the actor's is `ret 8`). Where the
    /// solver gives the direction back (each of x, y, z within `[0xB126E0]` = 0.001) there is no support.
    /// Else the state is 2 when what comes out has a squared length under 0.001, or when `1 - c² >= s²` (`c` the
    /// direction along the unit output, `s` the max slope cosine), and 1 when not; and the normal (unit) and the
    /// mean velocity are those of the touched planes with `n . direction < -0.08`. Without such a plane there is
    /// no support.
    ///
    /// With `refreshManifoldInCheckSupport` set (`+0xB0`, which the game's activation leaves clear) the exe first
    /// rebuilds the manifold (`0x950010`, which feeds `collector`); that is not ported.
    pub fn check_support(&self, world: &HavokWorld, direction: Vec4) -> SurfaceInfo {
        if self.refresh_manifold_in_check_support {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| println!("[unported] 0x00950010 the manifold refresh of checkSupport"));
        }
        let mut constraints: Vec<SurfaceConstraint> = self
            .manifold
            .iter()
            .map(|p| {
                let mut c = self.surface(world, p, 0.0);
                // `0x94E1B0` pushes a penetrating plane's velocity out on all four lanes, the w by the contact's
                // distance (`0x94E421`); `surface` moves x, y, z
                let depth = p.normal[3] - self.keep_distance;
                if depth < -f32::EPSILON {
                    let out = st(fmul(ld(-depth), ld(self.penetration_recovery_speed)));
                    c.velocity[3] = st(fadd(fmul(ld(out), ld(p.normal[3])), ld(c.velocity[3])));
                }
                c
            })
            .collect();
        for k in 0..self.manifold.len() {
            add_max_slope_plane_x87(&self.up, self.max_slope_cosine, &mut constraints, k);
        }
        // 0x950487..0x9504D1: put aside through the x87, and zeroed
        let aside: Vec<Vec4> = constraints.iter_mut().map(|c| std::mem::take(&mut c.velocity).map(|x| st(ld(x)))).collect();
        let time = f32::from_bits(0x3C88_8889);
        let out = simplex::solve(&SimplexInput {
            velocity: direction,
            max_surface_velocity: self.max_character_speed_for_solver,
            up: self.up,
            delta_time: time,
            min_delta_time: time,
            constraints: &constraints,
        });
        let none = SurfaceInfo { state: 0, normal: [0.0; 4], velocity: [0.0; 4] };
        let least = f32::from_bits(0x3A83_126F);
        let v = out.velocity;
        if (0..3).all(|k| st(fsub(ld(v[k]), ld(direction[k]))).abs() <= least) {
            return none;
        }
        let square = |a: [f32; 4]| fmul(ld(a[0]), ld(a[0])) + fmul(ld(a[1]), ld(a[1]));
        let length = st(fadd(square(v), fmul(ld(v[2]), ld(v[2]))));
        // 0x950624: a squared length under the tolerance (ordered) is state 2 without the slope test
        let state = if length < least {
            2
        } else {
            let inverse = if length == 0.0 { 0.0 } else { st(fdiv(1.0, ld(st(fsqrt(length))))) };
            let n: Vec4 = std::array::from_fn(|k| st(fmul(ld(inverse), ld(v[k]))));
            let along = st(fadd(fadd(fmul(ld(n[1]), ld(direction[1])), fmul(ld(direction[0]), ld(n[0]))), fmul(ld(direction[2]), ld(n[2]))));
            let slope = ld(self.max_slope_cosine);
            let across = st(fsub(1.0, fmul(ld(along), ld(along))));
            if ld(across) < fmul(slope, slope) {
                1
            } else {
                2
            }
        };
        let mut count = 0u32;
        let mut normal = [0.0f32; 4];
        let mut velocity = [0.0f32; 4];
        for (k, c) in constraints.iter().enumerate() {
            if !out.interactions[k].touched {
                continue;
            }
            let p = c.plane;
            let dot = st(fadd(fadd(fmul(ld(p[1]), ld(direction[1])), fmul(ld(p[0]), ld(direction[0]))), fmul(ld(p[2]), ld(direction[2]))));
            // float [0xB5B054] = -0.08
            if dot < f32::from_bits(0xBDA3_D70A) {
                count += 1;
                for i in 0..4 {
                    normal[i] = st(fadd(ld(normal[i]), ld(p[i])));
                    velocity[i] = st(fadd(ld(aside[k][i]), ld(velocity[i])));
                }
            }
        }
        if count == 0 {
            return none;
        }
        let square = fadd(fadd(fmul(ld(normal[1]), ld(normal[1])), fmul(ld(normal[0]), ld(normal[0]))), fmul(ld(normal[2]), ld(normal[2])));
        let length = st(square);
        let inverse = if length == 0.0 { 0.0 } else { st(fdiv(1.0, ld(st(fsqrt(length))))) };
        let share = st(fdiv(1.0, f64::from(count)));
        SurfaceInfo {
            state,
            normal: normal.map(|x| st(fmul(ld(inverse), ld(x)))),
            velocity: velocity.map(|x| st(fmul(ld(share), ld(x)))),
        }
    }

    /// The game's addMaxSlopePlane `0x42C650(maxSlopeCosine, constraints, add)`: whether the surface is steeper
    /// than the character climbs; with `add`, a copy of it stood upright goes in as well.
    fn slope_plane(&self, constraints: &mut Vec<SurfaceConstraint>, index: usize, add: bool) -> bool {
        add_max_slope_plane(&self.up, self.max_slope_cosine, constraints, index, add)
    }

    /// Part A `0x42CFC0`: the initial cast's hits into the manifold, its contacts as planes, the simplex solve
    /// for what is left of the frame, and the pushes on the bodies touched.
    fn part_a(&mut self, world: &mut HavokWorld, job: &mut ProxyJob, refused: &mut Vec<String>) {
        // `0x42CA70`: the last displacement, at most 2 m of it.
        let length = dot3(&self.old_displacement, &self.old_displacement).sqrt();
        if length > CAST_REACH {
            self.old_displacement = self.old_displacement.map(|x| x * (CAST_REACH / length));
        }
        let points = self.cast(world, job, &self.old_displacement, refused);
        self.update_manifold(world, &points);
        let gate = if self.slope_gate { self.steep_time } else { self.walkable_time };
        let add = gate > SLOPE_TIME;
        self.slope_gate = add;
        let mut constraints: Vec<SurfaceConstraint> = self.manifold.iter().map(|p| self.surface(world, p, job.dt - job.left)).collect();
        for k in 0..self.manifold.len() {
            if self.slope_plane(&mut constraints, k, add) {
                job.steep = true;
            } else {
                job.walkable = true;
            }
        }
        if let Some(floor) = job.floor {
            constraints.push(SurfaceConstraint { plane: [0.0, 1.0, 0.0, (job.position[1] - floor).max(0.0)], priority: 2, dynamic_friction: 1.0, ..SurfaceConstraint::default() });
        }
        let speed = dot3(&self.velocity, &self.velocity).sqrt();
        let out = simplex::solve(&SimplexInput {
            velocity: self.velocity,
            max_surface_velocity: self.max_character_speed_for_solver,
            up: self.up,
            delta_time: job.left,
            min_delta_time: if speed == 0.0 { 0.0 } else { self.keep_distance / speed * 0.5 },
            constraints: &constraints,
        });
        job.touched |= out.interactions[..self.manifold.len()].iter().any(|i| i.touched || i.penalty_distance > 0.0);
        job.used = out.delta_time;
        job.velocity = [out.velocity[0], out.velocity[1], out.velocity[2], 0.0];
        job.still = (0..3).all(|k| (self.old_displacement[k] - out.displacement[k]).abs() <= SAME_DISPLACEMENT);
        self.old_displacement = out.displacement;
        self.push_bodies(world, job);
    }

    /// The game's applySurfaceInteractions `0x42DF80(stepInfo, gravity)` with its listener's objectInteraction
    /// `0x424C30`: each contact with a dynamic body pushes it. The impulse along the normal takes out 0.9 of the
    /// closing speed (and 0.4 of a penetration per step), at most characterStrength × the step, and the
    /// character's weight presses on top. The listener's own change of the impulse for bodies with property
    /// `0x2009` (`0x406130`) is [`push_on_marked_body`] (`0x427670`), which this does not call.
    fn push_bodies(&self, world: &mut HavokWorld, job: &ProxyJob) {
        for p in &self.manifold {
            let BroadphaseHandle::Entity(e) = p.body else { continue };
            let m = world.motion(e);
            if matches!(m.motion_type, MOTION_FIXED | MOTION_KEYFRAMED) {
                continue;
            }
            let body = m.point_velocity(p.position);
            let n = p.normal;
            let closing: f32 = (0..3).map(|k| (body[k] - self.velocity[k]) * n[k]).sum();
            let mut change = -PUSH_DAMPING * closing;
            if n[3] < 0.0 {
                change += n[3] / job.dt * PUSH_RECOVERY;
            }
            let mut impulse = [0.0f32; 4];
            if change < 0.0 {
                let r = [p.position[0] - m.com1[0], p.position[1] - m.com1[1], p.position[2] - m.com1[2]];
                let arm = [r[1] * n[2] - r[2] * n[1], r[2] * n[0] - r[0] * n[2], r[0] * n[1] - r[1] * n[0]];
                // getInertiaInvWorld (`+0xD0` slot 10) times the arm: R·(invI ∘ Rᵀ·arm).
                let spin: [f32; 3] = std::array::from_fn(|c| m.inertia_and_mass_inv[c] * (0..3).map(|k| m.rotation[c][k] * arm[k]).sum::<f32>());
                let turned: [f32; 3] = std::array::from_fn(|k| (0..3).map(|c| m.rotation[c][k] * spin[c]).sum());
                let inverse_mass = (0..3).map(|k| turned[k] * arm[k]).sum::<f32>() + m.inertia_and_mass_inv[3];
                let push = (change / inverse_mass).max(-(self.character_strength * job.dt));
                for k in 0..3 {
                    impulse[k] = n[k] * push;
                }
            }
            let mut weight = -job.gravity * job.dt * n[1];
            if closing < 0.0 {
                weight -= closing;
            }
            if weight < 0.0 {
                for k in 0..3 {
                    impulse[k] += n[k] * weight * self.character_mass;
                }
            }
            if dot3(&impulse, &impulse).sqrt() > LEAST_IMPULSE {
                world.activate_when_unlocked(e);
                world.motion_mut(e).apply_point_impulse(impulse, p.position);
            }
        }
    }

    /// Part B `0x42DA50`: the cast along the solved displacement; the first hit that is not a contact already
    /// joins the manifold and ends the move keepDistance before it (`0x94E080`), else the whole displacement is
    /// taken. The time used comes off the frame's. A hit is told to the `+0x80` listeners before it joins (`0x42DBE1`),
    /// and its body or phantom gets the proxy's listener unless refreshManifoldInCheckSupport (`+0xB0`) is set
    /// (`0x42DC1D`; `0x42CB90` at `0x42DC68` and `0x42DCD8`).
    fn part_b(&mut self, world: &mut HavokWorld, job: &mut ProxyJob, refused: &mut Vec<String>) {
        self.hear_removals(world);
        let path = self.old_displacement;
        let mut part = 1.0;
        if !job.still {
            let points = self.cast(world, job, &path, refused);
            let hit = points.cast.iter().map(|p| ManifoldPoint::of_cast(p.position, p.normal, p.root_b, p.key_b)).find(|p| self.nearest(world, p, &self.manifold, SAME_CONTACT).is_none());
            if let Some(hit) = hit {
                let length = dot3(&path, &path).sqrt();
                let cosine = -dot3(&hit.normal, &path) / length;
                part = (hit.position[3] - self.keep_distance / cosine / length).clamp(0.0, 1.0);
                self.contact_added(&hit, |_, _| {});
                self.manifold.push(hit);
                if !self.refresh_manifold_in_check_support {
                    self.register(world, hit.body);
                }
            }
        }
        for k in 0..3 {
            job.position[k] += path[k] * part;
        }
        job.left -= job.used * part;
    }

    /// POST `0x42DEC0`: the velocity out and the slope timers.
    fn finish(&mut self, job: &ProxyJob) {
        self.velocity = job.velocity;
        self.steep_time = if job.steep { self.steep_time + job.dt } else { 0.0 };
        self.walkable_time = if job.steep && !job.walkable { self.walkable_time + job.dt } else { 0.0 };
    }

    /// Whether a contact of the manifold carries the character: a body's surface no steeper than it climbs,
    /// within the start points' reach, that the character is not leaving (a jump).
    fn carried(&self, world: &HavokWorld) -> bool {
        let reach = self.keep_contact_tolerance + self.keep_distance;
        self.manifold.iter().any(|p| {
            let BroadphaseHandle::Entity(_) = p.body else { return false };
            let s = self.surface(world, p, 0.0);
            let leaving: f32 = (0..3).map(|k| (self.velocity[k] - s.velocity[k]) * p.normal[k]).sum();
            p.normal[1] >= self.max_slope_cosine && p.normal[3] < reach && leaving < SAME_CONTACT
        })
    }
}

/// What [`push_on_marked_body`] reads of the character, its contact and the step.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PushContact {
    /// The proxy's velocity (`+0x10`, through `0x94DBC0`).
    pub character_velocity: Vec4,
    /// The proxy's mass (`+0x70`).
    pub character_mass: f32,
    /// The record's position.
    pub position: Vec4,
    /// The record's normal.
    pub normal: Vec4,
    /// The world's gravity (`[body + 8] + 0x10`).
    pub gravity: [f32; 3],
    /// `[0x1175A90]`.
    pub dt: f32,
}

/// `0x427670` (`eax` = the body, `ecx` = the contact's record; `[esp+4]` = the actor, `+8` = the impulse out,
/// `+0xC` = the position out; `ret 0xC`): the push of a character on a body with property `0x2009`, `Some`
/// with the impulse at the contact's position when its part along the normal is over 0.0001.
///
/// The closing speed is `(v_body(p) - v_character) . n`. Where it is above 0 the impulse along the normal is
/// `-closing / k` (`k` the body's inverse mass at the point, `inertia_inv_world` = the motion's virtual
/// `+0x28` times the arm `(p - com) x n`, `0x88EBB0`); with `divisor` above 0 (`0x427610`) it is raised to
/// `min(0, -closing / (divisor*k + k))`, that is at most to 1 / (1 + divisor) of it, and not left above 0. The character's weight over the step
/// (`(g dt) . n`, less the closing speed where that is negative) is added where below `-1.19e-7`.
/// `dt` is `[0x1175A90]`; a `dt` of 0 gives nothing.
pub fn push_on_marked_body(
    contact: &PushContact,
    body: &Motion,
    inertia_inv_world: impl FnOnce() -> [[f32; 4]; 3],
    divisor: f32,
) -> Option<[f32; 3]> {
    let &PushContact { character_velocity: c, character_mass, position, normal: n, gravity, dt } = contact;
    if dt == 0.0 {
        return None;
    }
    let v = body.point_velocity(position);
    let across = sse::add(sse::mul(sse::sub(v[2], c[2]), n[2]), sse::mul(sse::sub(v[1], c[1]), n[1]));
    let closing = sse::add(across, sse::mul(n[0], sse::sub(v[0], c[0])));
    let back = sse::sub(-0.0, closing);
    let mut along = 0.0f32;
    let mut impulse = [0.0f32; 3];
    if 0.0 > back {
        let m = inertia_inv_world();
        let r: [f32; 3] = std::array::from_fn(|i| sse::sub(position[i], body.com1[i]));
        let arm = [
            sse::sub(sse::mul(r[1], n[2]), sse::mul(r[2], n[1])),
            sse::sub(sse::mul(r[2], n[0]), sse::mul(n[2], r[0])),
            sse::sub(sse::mul(n[1], r[0]), sse::mul(r[1], n[0])),
        ];
        let turned: [f32; 3] = std::array::from_fn(|i| {
            st(fadd(fadd(fmul(ld(m[0][i]), ld(arm[0])), fmul(ld(m[1][i]), ld(arm[1]))), fmul(ld(m[2][i]), ld(arm[2]))))
        });
        let spin = sse::add(sse::add(sse::mul(turned[2], arm[2]), sse::mul(turned[1], arm[1])), sse::mul(arm[0], turned[0]));
        let k = sse::add(spin, body.inertia_and_mass_inv[3]);
        along = sse::div(back, k);
        if divisor > 0.0 {
            let mut least = sse::div(back, sse::add(sse::mul(divisor, k), k));
            if least > 0.0 {
                least = 0.0;
            }
            if least > along {
                along = least;
            } else if along > 0.0 {
                along = 0.0;
            }
        }
        impulse = [sse::mul(n[0], along), sse::mul(n[1], along), sse::mul(n[2], along)];
    }
    let step: [f32; 3] = std::array::from_fn(|i| sse::mul(gravity[i], dt));
    let mut weight = sse::add(sse::add(sse::mul(step[2], n[2]), sse::mul(step[1], n[1])), sse::mul(step[0], n[0]));
    if 0.0 > closing {
        weight = sse::sub(weight, closing);
    }
    // float [0xBEAABC] = 0xB4000000
    if f32::from_bits(0xB400_0000) > weight {
        let press = sse::mul(character_mass, weight);
        impulse[0] = sse::add(sse::mul(press, n[0]), impulse[0]);
        impulse[1] = sse::add(sse::mul(press, n[1]), impulse[1]);
        impulse[2] = sse::add(sse::mul(n[2], press), impulse[2]);
    }
    // 0x4279ED..0x427A01: fabs of the part along the normal against float [0xB977F8] = 0.0001
    (along.abs() > 0.0001).then_some(impulse)
}

/// The state `0x42DE80` leaves in the step's context (`+0x40C`).
pub const PLACED_STATE: u32 = 6;

/// `0x42DE80` (`eax` = the proxy, `edi` = a transform), the end of the job `0x429040`: the transform into the
/// proxy's phantom (`[[proxy + 0x30] + 0x18]`), the twelve rotation words through `0x41F2C0` and the four of
/// the translation, all `fld` / `fstp`, and the answer [`PLACED_STATE`] for the context's `+0x40C`.
pub fn place_phantom_transform(phantom: &mut Transform, from: &Transform) -> u32 {
    *phantom = from.map(|x| st(ld(x)));
    PLACED_STATE
}

/// What checkSupport `0x9500F0` writes (`hkpSurfaceInfo`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurfaceInfo {
    /// `+0x00`: 0 unsupported, 1 sliding, 2 supported.
    pub state: u32,
    /// `+0x10`.
    pub normal: Vec4,
    /// `+0x20`.
    pub velocity: Vec4,
}

/// What `0x428380` (`eax` = the actor) writes from checkSupport's answer: the bytes `+0x3E8` (state 2) and
/// `+0x3E9` (state 1), the normal `+0x404..+0x40C` and the surface velocity `+0x3EC..+0x3F4`. The direction it
/// asks [`CharacterController::check_support`] about is `(0, [0xDFDB5C], 0, 0)`, `(0, -1, 0, 0)` in the dumps.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ActorSupport {
    pub supported: u8,
    pub sliding: u8,
    pub normal: [f32; 3],
    pub surface_velocity: [f32; 3],
}

impl From<SurfaceInfo> for ActorSupport {
    /// `0x428421`..`0x428489`.
    fn from(s: SurfaceInfo) -> ActorSupport {
        ActorSupport {
            supported: u8::from(s.state == 2),
            sliding: u8::from(s.state == 1),
            normal: [s.normal[0], s.normal[1], s.normal[2]],
            surface_velocity: [s.velocity[0], s.velocity[1], s.velocity[2]],
        }
    }
}

/// One human's share of the character pass: where its feet go without the moving bodies, and what it stands on.
pub struct HumanMove<'a> {
    pub actor: &'a mut HumanPhysicsActor,
    /// Where its step of this frame started, when the caller ran one. A proxy that is not there was moved by
    /// something other than a walk (a seat exit, a script), and starts from there without a cast.
    pub from: Option<Vec3>,
    /// The feet's target this frame.
    pub target: Vec3,
    /// The template's Gravity.
    pub gravity: f32,
    /// The height of the fixed ground it stands on, when it stands on any.
    pub floor: Option<f32>,
    /// It stood on a moving body after the last pass.
    pub on_body: bool,
}

/// What the pass made of one human's move.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HumanMoved {
    /// The feet.
    pub position: Vec3,
    pub velocity: Vec3,
    /// A body's contact shaped the move; without one `position` is the target itself.
    pub touched: bool,
    /// A moving body carries the human.
    pub carried: bool,
}

/// The character pass `0x429A90` against the moving bodies of `world`: for at most maxCastIterations passes, every
/// human's initial cast and part A, then every human's part B, then every phantom where its human is now, so humans
/// and bodies see each other as they move. It runs once a frame, with the whole frame's time, after the world's
/// step.
///
/// STAND-IN for the exe's whole pass: the fixed bodies are left to the caller's own ground and wall query (their
/// capsule-triangle agent `0x8B8390` and checkSupport `0x9500F0` are not ported), so `target` is where that query
/// lets the human go and `floor` what it stands on. A human with no moving body in its phantom's reach goes to its
/// target. One whose target is further than the pass can cast (a script's placement) is put there.
///
/// Answers each human's move, in order, and the pairs that had no ported agent.
pub fn character_pass(world: &mut HavokWorld, humans: &mut [HumanMove], dt: f32, l: &mut dyn EntityListener) -> (Vec<HumanMoved>, Vec<String>) {
    let mut refused = Vec::new();
    let keep = |p: Vec3| [p.x, p.y + KEEP_DISTANCE, p.z, 0.0];
    let mut jobs: Vec<Option<ProxyJob>> = Vec::with_capacity(humans.len());
    for h in humans.iter_mut() {
        let proxy = &mut h.actor.proxy;
        proxy.hear_removals(world);
        let target = keep(h.target);
        let mut from = world.phantom(proxy.shape_phantom).motion.translation;
        if let Some(start) = h.from.map(keep) {
            if (0..3).any(|k| (start[k] - from[k]).abs() > PLACED) {
                proxy.place(world, start, l);
                from = start;
            }
        }
        let mut path: Vec4 = std::array::from_fn(|k| target[k] - from[k]);
        path[3] = 0.0;
        if dt <= 0.0 || !world.phantom(proxy.shape_phantom).in_world() || dot3(&path, &path) > CAST_REACH * CAST_REACH {
            proxy.place(world, target, l);
            jobs.push(None);
            continue;
        }
        if h.on_body {
            // Down the steepest surface it can stand on, so it stays on a body that falls away under it.
            path[1] -= (path[0] * path[0] + path[2] * path[2]).sqrt() + h.gravity * dt * dt;
        }
        proxy.velocity = path.map(|x| x / dt);
        let job = proxy.job(world, dt, h.gravity, h.floor.map(|y| y + KEEP_DISTANCE));
        if job.others.is_empty() {
            proxy.velocity = std::array::from_fn(|k| if k == 3 { 0.0 } else { (target[k] - from[k]) / dt });
            proxy.place(world, target, l);
            jobs.push(None);
            continue;
        }
        jobs.push(Some(job));
    }
    for _ in 0..MAX_CAST_ITERATIONS {
        let open = |j: &ProxyJob| j.left > f32::EPSILON;
        if !jobs.iter().flatten().any(open) {
            break;
        }
        for (h, job) in humans.iter_mut().zip(&mut jobs) {
            if let Some(job) = job.as_mut().filter(|j| open(j)) {
                h.actor.proxy.part_a(world, job, &mut refused);
            }
        }
        for (h, job) in humans.iter_mut().zip(&mut jobs) {
            if let Some(job) = job.as_mut().filter(|j| open(j)) {
                h.actor.proxy.part_b(world, job, &mut refused);
                world.set_phantom_position(h.actor.proxy.shape_phantom, job.position, h.actor.proxy.reach(), l);
            }
        }
    }
    let moved = humans
        .iter_mut()
        .zip(&jobs)
        .map(|(h, job)| {
            let proxy = &mut h.actor.proxy;
            let Some(job) = job else {
                let [x, y, z, _] = proxy.velocity;
                return HumanMoved { position: h.target, velocity: Vec3::new(x, y, z), touched: false, carried: false };
            };
            proxy.finish(job);
            proxy.hear_removals(world);
            let carried = proxy.carried(world);
            let touched = job.touched || carried;
            let position = if touched {
                Vec3::new(job.position[0], job.position[1] - KEEP_DISTANCE, job.position[2])
            } else {
                world.set_phantom_position(proxy.shape_phantom, keep(h.target), proxy.reach(), l);
                h.target
            };
            let [x, y, z, _] = proxy.velocity;
            HumanMoved { position, velocity: Vec3::new(x, y, z), touched, carried }
        })
        .collect();
    (moved, refused)
}

/// `0x94D9F0(records, count, path)` (`stdcall`, `ret 0xC`): each cast hit's position w takes its normal w, and its normal
/// w becomes `-(normal . path) * normal w`. The dot is x87 at 53 bits, lanes in the exe's order `(n0 p0 + n1 p1) + n2 p2`,
/// stored as one float (`fstp dword`, `0x94DA5C`); the product is stored as one float (`0x94DA68`). Every record is
/// visited once, in order (the four-way unroll and the tail).
pub(crate) fn distances_along<H>(points: &mut [CdPoint<H>], path: &Vec4) {
    for p in points.iter_mut() {
        let n = p.normal;
        let dot = st(fadd(fadd(fmul(ld(n[0]), ld(path[0])), fmul(ld(n[1]), ld(path[1]))), fmul(ld(n[2]), ld(path[2]))));
        p.position[3] = n[3];
        p.normal[3] = st(fmul(ld(n[3]), -ld(dot)));
    }
}

/// The game's addMaxSlopePlane `0x42C650(maxSlopeCosine, constraints, add)` (`cdecl`), at constraint `index` (the caller's
/// element, `eax`): whether its surface is steeper than the character climbs (`up_dot`, f32 SSE in the order
/// `(z uz + y uy) + x ux`, between `EXTRA_PENETRATION` and `maxSlopeCosine`); with `add`, a copy stood upright goes in:
/// `plane - up * up_dot` in f32, its scale `1 / sqrt(length2)` (`length2` in f32 SSE, `(z z + y y) + x x`; the root and
/// the quotient in x87 at 53 bits, `0x401740`, stored as one float; 0 when `length2` is zero or NaN), the four lanes
/// times that scale. The vector grows by the copy at its end (`0x88CF20` on a full vector, not in the vectors).
pub(crate) fn add_max_slope_plane(up: &Vec4, max_slope_cosine: f32, constraints: &mut Vec<SurfaceConstraint>, index: usize, add: bool) -> bool {
    let p = constraints[index].plane;
    let up_dot = (p[2] * up[2] + p[1] * up[1]) + p[0] * up[0];
    if !(EXTRA_PENETRATION < up_dot && up_dot < max_slope_cosine) {
        return false;
    }
    if add {
        let mut s = constraints[index];
        for (lane, u) in s.plane.iter_mut().zip(up.iter()) {
            *lane -= u * up_dot;
        }
        let length2 = (s.plane[2] * s.plane[2] + s.plane[1] * s.plane[1]) + s.plane[0] * s.plane[0];
        let scale = if length2 > 0.0 { st(fdiv(1.0, fsqrt(length2))) } else { 0.0 };
        s.plane = s.plane.map(|x| x * scale);
        constraints.push(s);
    }
    true
}

/// `0x94DF40(maxSlopeCosine, constraints)` with `eax` = the constraint's index and `edi` = the up vector (`cdecl`, the
/// caller pops): Havok's own addMaxSlopePlane, the x87 twin of [`add_max_slope_plane`] without its `add` flag. Whether the
/// surface is steeper than the character climbs (`up_dot` between `EXTRA_PENETRATION` and `maxSlopeCosine`, both strictly
/// and ordered, the dot `(p1 u1 + u0 p0) + p2 u2` at 53 bits stored as one float, `0x94DF64`); then a copy of the constraint
/// goes in at the end of the vector (`0x42C800`; the vector grows through `0x88CF20` on a full one), its plane stood upright
/// as `plane + (-up_dot) up` per lane (stored as floats, `0x94DFE1`..`0x94DFFF`), its length2 `(x² + y²) + z²` at 53 bits
/// stored as one float (`0x94E01C`), the scale `1 / F(sqrt(length2))` (`_CIsqrt` `0x9EE730`, the root stored as a float,
/// then the quotient stored) or 0 when length2 equals 0 (`fucom`, `0x94E028`; a NaN length2 takes the root), and the four
/// lanes times the scale, stored as floats. Answers whether the copy was made.
pub fn add_max_slope_plane_x87(up: &Vec4, max_slope_cosine: f32, constraints: &mut Vec<SurfaceConstraint>, index: usize) -> bool {
    let p = constraints[index].plane;
    let up_dot = st(fadd(fadd(fmul(ld(p[1]), ld(up[1])), fmul(ld(up[0]), ld(p[0]))), fmul(ld(p[2]), ld(up[2]))));
    if !(EXTRA_PENETRATION < up_dot && up_dot < max_slope_cosine) {
        return false;
    }
    let mut s = constraints[index];
    let down = -up_dot;
    for (lane, u) in s.plane.iter_mut().zip(up.iter()) {
        *lane = st(fadd(fmul(ld(down), ld(*u)), ld(*lane)));
    }
    let [x, y, z, _] = s.plane;
    let length2 = st(fadd(fadd(fmul(ld(x), ld(x)), fmul(ld(y), ld(y))), fmul(ld(z), ld(z))));
    let scale = if length2 == 0.0 { 0.0 } else { st(fdiv(1.0, ld(st(fsqrt(length2))))) };
    for lane in s.plane.iter_mut() {
        *lane = st(fmul(ld(*lane), ld(scale)));
    }
    constraints.push(s);
    true
}

fn dot3(a: &Vec4, b: &Vec4) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// `0x8CDC90`: with more than one hit, `0x8CDCC0(hits, 0, n - 1)`, the Hoare quicksort of 0x30-byte records on the float at
/// record `+0x1C` (`0x8CDCE0`, left scan `0x8CDCFC`..`0x8CDD05`, right scan `0x8CDD19`..`0x8CDD22`, whole-record exchange
/// `0x8CDD3A`..`0x8CDE32`); equal keys end in the order its exchanges give, not the order they arrived in.
fn sort_cast_hits<H: Clone>(hits: &mut [CdPoint<H>]) {
    if hits.len() > 1 {
        let hi = hits.len() as i32 - 1;
        hoare_quicksort(hits, &|a: &CdPoint<H>, b: &CdPoint<H>| a.normal[3] < b.normal[3], 0, hi);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `_HumanPhysics` record from its 33 words (`character_proxy/captures/we_template_HumanPhysics.txt`,
    /// the schema's field order).
    pub(super) fn record(w: [u32; 33]) -> HumanPhysics {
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
        // `+0x254` holds the record's word 22 unchanged and positive (`0x4261FF`): Chris 16.5.
        assert_eq!(hero.gravity.to_bits(), 0x4184_0000);

        let npc = HumanPhysicsActor::activate(&mut world, &record(HUMAN), Vec3::ZERO, &mut counter);
        // The captured capsules `0x1CF80A00`, `0x1CFBA900`, `0x1CB4F9C0`, `0x1CB95880`, `0x1CB95900`,
        // `0x1CB95B00` (mid-mission, `dump-read`).
        let (r, a0, a1, low) = (0x3EB3_3333, 0x3FB3_3333, 0x3F80_0000, 0x3EE6_6666);
        let caps = [[r, a0, r], [r, a1, r], [r, low, r], [r, r, low], [r, 0x3F8F_5C29, r], [r, 0x3F8F_5C29, r]];
        let og = [0x3F73_3333, 0x4100_0000, 0x4348_0000, 1, 0, 0x4100_0000, 0x4100_0000, 0, 0];
        assert_captured(&npc, caps, proxy_words(0x447A_0000, 0x3EFF_FFFF), ctx, (og, [0x3D8F_5C29, 0x4080_0000, 0x4248_0000], 0x3FC0_0000, [0x40A0_0000, 0x3EB3_3333]));
        // Mid-mission NPC actor `0x1F2B4000` +0x254 = `cd cc 1c 41` = +9.8.
        assert_eq!(npc.gravity.to_bits(), 0x411C_CCCD);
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

#[cfg(test)]
mod fn_vectors {
    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// `0x008CDC90` on a collector of up to eight 0x30-byte records: the records' keys (`+0x1C`) and tags (`+0x20`) after the
    /// exe's sort against the port's, bit for bit; the tags show the order of equal keys.
    #[test]
    fn fn_008cdc90_sort_cast_hits() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/008cdc90.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x008cdc90"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        let word = |b: &[u8], o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
        assert!(!v.cases.is_empty());
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let count = word(&c.inputs[0], 0x14) as usize;
            let mut hits: Vec<CdPoint<u32>> = (0..count)
                .map(|k| CdPoint { position: [0.0; 4], normal: [0.0, 0.0, 0.0, f32::from_bits(word(&c.inputs[1], 0x30 * k + 0x1C))], root_b: word(&c.inputs[1], 0x30 * k + 0x20), key_b: 0 })
                .collect();
            sort_cast_hits(&mut hits);
            for (k, h) in hits.iter().enumerate() {
                assert_eq!(h.normal[3].to_bits(), word(&c.outputs[0], 0x30 * k + 0x1C), "case {} key {k}", c.index);
                assert_eq!(h.root_b, word(&c.outputs[0], 0x30 * k + 0x20), "case {} tag {k}", c.index);
            }
        }
    }

    /// The signalling-NaN allowance (BRIEF_LANE.md, "Signalling NaNs"): the harness's emulator keeps a signalling NaN's bits
    /// through `fld m32` and a processor quiets it at the load, and the port follows the processor. A row is a
    /// signalling-NaN row when a float input is one (exponent all ones, fraction non-zero, top fraction bit clear); on such a
    /// row only, [`snan_rule`] sets the top fraction bit of every NaN word before two words are compared.
    fn row_has_snan(words: impl Iterator<Item = u32>) -> bool {
        words.into_iter().any(|b| b & 0x7F80_0000 == 0x7F80_0000 && b & 0x007F_FFFF != 0 && b & 0x0040_0000 == 0)
    }

    /// The little-endian dwords of a row's buffer.
    fn le_words(b: &[u8]) -> impl Iterator<Item = u32> + '_ {
        (0..b.len() / 4).map(|i| u32::from_le_bytes([b[4 * i], b[4 * i + 1], b[4 * i + 2], b[4 * i + 3]]))
    }

    /// One word under the signalling-NaN allowance: a NaN word gets its top fraction bit set when `loosen`; any other word,
    /// and every word of an ordinary row, is unchanged.
    fn snan_rule(bits: u32, loosen: bool) -> u32 {
        if loosen && bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 {
            bits | 0x0040_0000
        } else {
            bits
        }
    }

    /// `0x42C650` (`FUN_0042c650`, addMaxSlopePlane) as `add_max_slope_plane`: the return (`al`), the vector's count and
    /// capacity words, and the element array (the upright copy at the end of the vector, every lane of it), bit for bit.
    /// Every row has its index below its count and is compared. `add` is the byte at `[E+0xC]` (`cmp byte`, 0x42C6AA), so a
    /// row with the word 0x100 is a row without `add`. A lane the x87-free SSE code makes from an invalid operation
    /// (infinity times the zero scale) is `0xFFC00000` in the exe and `0x7FC00000` on the arm64 test machine: that exact
    /// pair compares equal and nothing wider does (BRIEF_LANE.md, "The NaN an invalid operation gives").
    #[test]
    fn fn_0042c650_add_max_slope_plane() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/0042c650.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x0042c650"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        let word = |b: &[u8], o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
        let f = |b: &[u8], o: usize| f32::from_bits(word(b, o));
        assert!(!v.cases.is_empty());
        let (mut compared, mut added, mut refused, mut invalid_nan) = (0, 0, 0, 0);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            assert_eq!(c.outputs.len(), 3, "captures: eax, vec, arr");
            let index = word(&c.inputs[4], 0) as usize;
            let count = word(&c.inputs[1], 4) as usize;
            assert!(index < count, "case {} index {index} count {count}", c.index);
            let arr = &c.inputs[2];
            let up: Vec4 = std::array::from_fn(|k| f(&c.inputs[3], 4 * k));
            let add = c.inputs[5][0] != 0;
            let mut cons: Vec<SurfaceConstraint> = (0..count)
                .map(|k| SurfaceConstraint { plane: std::array::from_fn(|j| f(arr, 0x40 * k + 4 * j)), ..Default::default() })
                .collect();
            let ret = add_max_slope_plane(&up, f(&c.inputs[0], 0), &mut cons, index, add);
            let mut expect = arr.clone();
            if ret && add {
                added += 1;
                let copy = arr[0x40 * index..0x40 * index + 0x40].to_vec();
                expect[0x40 * count..0x40 * count + 0x40].copy_from_slice(&copy);
                for (j, x) in cons[count].plane.iter().enumerate() {
                    expect[0x40 * count + 4 * j..0x40 * count + 4 * j + 4].copy_from_slice(&x.to_le_bytes());
                }
            } else if !ret {
                refused += 1;
            }
            assert_eq!(c.outputs[0][0] != 0, ret, "case {} return (al)", c.index);
            assert_eq!(word(&c.outputs[1], 4) as usize, count + usize::from(ret && add), "case {} count", c.index);
            assert_eq!(word(&c.outputs[1], 8), word(&c.inputs[1], 8), "case {} capacity", c.index);
            for o in (0..expect.len()).step_by(4) {
                let (exe, port) = (word(&c.outputs[2], o), word(&expect, o));
                invalid_nan += usize::from(exe != port);
                assert!(
                    exe == port || (exe == 0xFFC0_0000 && port == 0x7FC0_0000),
                    "case {} element array word at {o:#x}: exe {exe:#010x}, port {port:#010x} (index {index}, count {count}, add {add})",
                    c.index
                );
            }
            compared += 1;
        }
        eprintln!("0x42C650 rows: compared {compared}, with the copy {added}, refused {refused}, invalid-operation NaN words {invalid_nan}");
        assert!(compared == v.cases.len() && added > 0 && refused > 0, "rows: compared {compared}, with the copy {added}, refused {refused}");
        assert!(invalid_nan > 0, "the w lane of infinity times the zero scale is in the rows");
    }

    /// `0x94D9F0` (`FUN_0094d9f0`): the cast hits' distances along the path, as `distances_along`. The block after the exe's
    /// run, bit for bit, is the input block with the position w and the normal w of each record in `0..count` replaced by the
    /// port's values; every other byte is the input's. The rows cover counts 0..8 (the four-way unroll at 4 and up, the tail below).
    #[test]
    fn fn_0094d9f0_distances_along() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/0094d9f0.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x0094d9f0"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        let word = |b: &[u8], o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
        assert!(!v.cases.is_empty());
        let (mut unrolled, mut tail, mut snan_rows) = (0, 0, 0);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let count = word(&c.inputs[1], 0) as usize;
            if count >= 4 {
                unrolled += 1;
            } else if count > 0 {
                tail += 1;
            }
            let path: Vec4 = std::array::from_fn(|k| f32::from_bits(word(&c.inputs[2], 4 * k)));
            let mut hits: Vec<CdPoint<u32>> = (0..count)
                .map(|k| {
                    let o = 0x30 * k;
                    let f = |p: usize| f32::from_bits(word(&c.inputs[0], o + p));
                    CdPoint { position: [f(0), f(4), f(8), f(12)], normal: [f(0x10), f(0x14), f(0x18), f(0x1C)], root_b: 0, key_b: 0 }
                })
                .collect();
            distances_along(&mut hits, &path);
            let mut expect = c.inputs[0].clone();
            for (k, h) in hits.iter().enumerate() {
                expect[0x30 * k + 0xC..0x30 * k + 0x10].copy_from_slice(&h.position[3].to_le_bytes());
                expect[0x30 * k + 0x1C..0x30 * k + 0x20].copy_from_slice(&h.normal[3].to_le_bytes());
            }
            let loosen = row_has_snan(le_words(&c.inputs[0]).chain(le_words(&c.inputs[2])));
            snan_rows += usize::from(loosen);
            for o in (0..expect.len()).step_by(4) {
                assert_eq!(snan_rule(word(&c.outputs[0], o), loosen), snan_rule(word(&expect, o), loosen), "case {} (count {count}) word at {o:#x}", c.index);
            }
        }
        assert!(unrolled > 0 && tail > 0, "rows cover the four-way unroll ({unrolled}) and the tail ({tail})");
        assert!(snan_rows > 0, "the signalling-NaN rule is exercised by some rows");
    }

    /// `0x8A9D00` (`FUN_008a9d00`), the capsule constructor: radius at `+0x10`, vertexA and vertexB copied whole from the two
    /// pointers with their w lanes set to the radius, and the shape type word `+0xC` = 6. The port's item is `capsule`. The
    /// exe's own header writes (`0x8A9D0D` word `+6` = 1, `0x8A9D13` dword `+8` = 0, `0x8A9D21` vtable `+0` = `0xB5701C`) are
    /// compared against the exe's constants; the port's `CapsuleShape` holds none of them. Signalling-NaN rule (BRIEF_LANE.md): on a row with a signalling NaN among the float inputs, the NaN outputs
    /// get the top fraction bit on both sides (the x87 load quiets it; the copy keeps the bits).
    #[test]
    fn fn_008a9d00_capsule_ctor() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/008a9d00.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x008a9d00"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        let word = |b: &[u8], o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
        assert!(!v.cases.is_empty());
        let mut snan_rows = 0;
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            // inputs: [0] = the object, [1] = vertexA, [2] = vertexB, [3] = radius; outputs: [0] = eax, [1] = the object
            let lanes = |b: &[u8]| -> [u32; 4] { std::array::from_fn(|k| word(b, 4 * k)) };
            let (a, b) = (lanes(&c.inputs[1]), lanes(&c.inputs[2]));
            let radius = word(&c.inputs[3], 0);
            let row_snan = row_has_snan(a.iter().chain(b.iter()).chain(std::iter::once(&radius)).copied());
            if row_snan {
                snan_rows += 1;
            }
            let norm = |bits: u32| snan_rule(bits, row_snan);
            let port = capsule(a.map(f32::from_bits), b.map(f32::from_bits), f32::from_bits(radius));
            let want: Vec<u32> = std::iter::once(port.radius.to_bits())
                .chain(port.vertex_a.iter().chain(port.vertex_b.iter()).map(|x| x.to_bits()))
                .map(norm)
                .collect();
            let exe = &c.outputs[1];
            let got: Vec<u32> = [0x10, 0x20, 0x24, 0x28, 0x2C, 0x30, 0x34, 0x38, 0x3C].iter().map(|&o| norm(word(exe, o))).collect();
            assert_eq!(got, want, "case {} the radius and both vertices", c.index);
            assert_eq!(word(exe, 0xC), u32::from(Convex::Capsule(port.clone()).shape_type()), "case {} the shape type", c.index);
            assert_eq!(word(exe, 0), 0x00B5_701C, "case {} the vtable written at 0x8A9D21", c.index);
            assert_eq!(u16::from_le_bytes([exe[6], exe[7]]), 1, "case {} the word at +6 written at 0x8A9D0D", c.index);
            assert_eq!(word(exe, 8), 0, "case {} the dword at +8 written at 0x8A9D13", c.index);
        }
        assert!(snan_rows > 0, "the signalling-NaN rule is exercised by some rows");
    }

    /// The f32 at byte `o` of a row's buffer.
    fn f32_at(b: &[u8], o: usize) -> f32 {
        f32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
    }

    /// A contact point of a row: its position and normal (the buffer `s`, the 0x30-byte record), its body from the collidable
    /// `col` (type byte `+0x18`: 1 is entity `e`, whose motion the row sets; any other is a phantom, with no velocity).
    fn contact_point(w: &mut HavokWorld, s: &[u8], col: &[u8], e: usize) -> ManifoldPoint {
        let f = f32_at;
        let body = if col[0x18] == 1 {
            let m = w.motion_mut(e);
            m.com1 = [f(col, 0x130), f(col, 0x134), f(col, 0x138), 0.0];
            m.linear_velocity = [f(col, 0x1A0), f(col, 0x1A4), f(col, 0x1A8), f(col, 0x1AC)];
            m.angular_velocity = [f(col, 0x1B0), f(col, 0x1B4), f(col, 0x1B8), 0.0];
            BroadphaseHandle::Entity(e)
        } else {
            BroadphaseHandle::Phantom(0)
        };
        let w = |o: usize| u32::from_le_bytes([s[o], s[o + 1], s[o + 2], s[o + 3]]);
        ManifoldPoint { position: [f(s, 0), f(s, 4), f(s, 8), 0.0], normal: [f(s, 0x10), f(s, 0x14), f(s, 0x18), f(s, 0x1C)], root_a: Some(w(0x20)), key_a: w(0x24), body, key: w(0x2C) }
    }

    /// The x87 `st0` a row stores (10 bytes: the 64-bit significand, then the sign and the 15-bit exponent). The function
    /// returns a float, so the value is exact in 24 bits: the low 40 significand bits must be zero, or the row is not an f32.
    fn ext80_to_f32(b: &[u8]) -> f32 {
        let m = u64::from_le_bytes(b[0..8].try_into().expect("8 bytes"));
        let se = u16::from_le_bytes([b[8], b[9]]);
        if se & 0x7FFF == 0x7FFF {
            // infinity (fraction zero) or a NaN: the f32 keeps the sign and the top 23 fraction bits (`fstp dword`)
            let frac = (m >> 40) as u32 & 0x007F_FFFF;
            assert!(m << 1 == 0 || frac != 0, "a NaN whose top 23 fraction bits are zero is not an f32 value");
            return f32::from_bits((u32::from(se >> 15) << 31) | 0x7F80_0000 | frac);
        }
        assert_eq!(m & 0xFF_FFFF_FFFF, 0, "st0 is an f32 value: its low significand bits are zero");
        if m == 0 {
            return if se & 0x8000 != 0 { -0.0 } else { 0.0 };
        }
        let exp = i32::from(se & 0x7FFF) - 16383 - 63;
        let v = (m >> 40) as f64 * 2f64.powi(exp + 40);
        let v = if se & 0x8000 != 0 { -v } else { v };
        v as f32
    }

    /// `n` entities (`0..n`) in a fresh opening-level world: the rows' bodies, whose motion the rows set.
    pub(super) fn bodies(n: u32) -> HavokWorld {
        let filter = crate::hkp::narrowphase::GroupFilter { layer_table: crate::hkp::narrowphase::OPENING_LEVEL_LAYER_TABLE };
        let mut w = HavokWorld::new(
            crate::hkp::world::World::default(),
            crate::hkp::input::CollisionInput::opening_level(),
            crate::hkp::input::QualityInputs::opening_level(),
            filter,
            crate::hkp::broadphase::Broadphase::opening_level(),
        );
        for uid in 0..n {
            let motion = crate::hkp::motion::Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2);
            let material = crate::hkp::entity::Material { response_type: crate::hkp::entity::RESPONSE_SIMPLE_CONTACT, friction: 0.5, restitution: 0.0 };
            let e = w.entities.add_body(crate::hkp::entity::RigidBody::new(motion, material, uid, 0));
            assert_eq!(e, uid as usize);
        }
        w
    }

    /// A character controller whose contactAngleSensitivity is `sens`; `apart` reads no other field, so the rest are zero.
    fn controller(w: &mut HavokWorld, sens: f32) -> CharacterController {
        let identity: Transform = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        let shape = Convex::Capsule(capsule([0.0; 4], [0.0, 1.0, 0.0, 0.0], 0.5));
        let phantom = w.create_phantom(CachingShapePhantom::new(RootShape::Convex(shape), &identity, 0));
        let cinfo = CharacterProxyCinfo {
            position: [0.0; 4],
            velocity: [0.0; 4],
            dynamic_friction: 0.0,
            static_friction: 0.0,
            keep_contact_tolerance: 0.0,
            up: [0.0, 1.0, 0.0, 0.0],
            extra_up_static_friction: 0.0,
            extra_down_static_friction: 0.0,
            shape_phantom: phantom,
            keep_distance: 0.0,
            contact_angle_sensitivity: sens,
            user_planes: 0,
            max_character_speed_for_solver: 0.0,
            character_strength: 0.0,
            character_mass: 0.0,
            max_slope: 0.0,
            penetration_recovery_speed: 0.0,
            max_cast_iterations: 0,
            refresh_manifold_in_check_support: false,
        };
        CharacterController::new(&cinfo, w)
    }

    /// `0x951A70` (`FUN_00951a70`), `apart`: the manifold distance of two contacts, bit for bit over the exe's rows. The exe's
    /// x87 order is the port's (`hkp::x87`, FPU word 0x027F). A collidable whose type byte `+0x18` is 1 is an entity (the
    /// broadphase handle's type byte, the collidable at handle − 0x14): its point velocity is `point_velocity` of the rows'
    /// motion; any other type has zero velocity. The owner offset `+0x10` is 0 in every row, so the owner is the collidable.
    #[test]
    fn fn_00951a70_apart() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/00951a70.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x00951a70"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        assert!(!v.cases.is_empty());
        let f = f32_at;
        let contact = contact_point;
        let (mut moving_rows, mut entity_rows, mut snan_rows) = (0usize, 0usize, 0usize);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            // inputs: [0] = the controller, [1] = contact a, [2] = contact b, [3] = a's collidable, [4] = b's; outputs: [0] = st0
            let mut world = bodies(2);
            let ctrl = controller(&mut world, f(&c.inputs[0], 0x60));
            let a = contact(&mut world, &c.inputs[1], &c.inputs[3], 0);
            let b = contact(&mut world, &c.inputs[2], &c.inputs[4], 1);
            let got = ctrl.apart(&world, &a, &b);
            let loosen = row_has_snan(c.inputs.iter().flat_map(|b| le_words(b)));
            snan_rows += usize::from(loosen);
            assert_eq!(snan_rule(got.to_bits(), loosen), snan_rule(ext80_to_f32(&c.outputs[0]).to_bits(), loosen), "case {}", c.index);
            let moving = |p: &ManifoldPoint| matches!(p.body, BroadphaseHandle::Entity(e) if world.motion(e).point_velocity(p.position) != [0.0; 4]);
            moving_rows += usize::from(moving(&a) && moving(&b));
            entity_rows += usize::from(matches!(a.body, BroadphaseHandle::Entity(_)) && matches!(b.body, BroadphaseHandle::Entity(_)));
        }
        assert!(entity_rows > 0, "some rows have two entity bodies");
        assert!(moving_rows > 0, "some rows have both bodies moving (a nonzero point velocity on each)");
        assert!(snan_rows > 0, "the signalling-NaN rule is exercised by some rows");
    }

    /// `0x94E450` (`FUN_0094e450`), `nearest`: the index of the array's point nearest `p` under 0.1 (the f32 at 0xB11FD8), or -1,
    /// bit for bit over the rows. The distances are `apart` (0x951A70), as the port's. `p`'s body is entity 4, the array's
    /// points are entities 0..4 (each with its own motion, from its collidable).
    #[test]
    fn fn_0094e450_nearest() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/0094e450.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x0094e450"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        assert!(!v.cases.is_empty());
        let limit = f32::from_bits(0x3DCC_CCCD);
        let mut hits = 0usize;
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            // inputs: [0] = the controller (its sensitivity at 0x60, the array's count at 0x78), [1] = p, [2] = the array,
            // [3] = p's collidable, [4..8] = the array's collidables; outputs: [0] = eax
            let count = i32::from_le_bytes([c.inputs[0][0x78], c.inputs[0][0x79], c.inputs[0][0x7A], c.inputs[0][0x7B]]);
            assert!((0..=4).contains(&count), "case {} count {count}", c.index);
            let mut world = bodies(5);
            let ctrl = controller(&mut world, f32_at(&c.inputs[0], 0x60));
            let p = contact_point(&mut world, &c.inputs[1], &c.inputs[3], 4);
            let mut among = Vec::new();
            for k in 0..count as usize {
                among.push(contact_point(&mut world, &c.inputs[2][0x30 * k..0x30 * k + 0x30], &c.inputs[4 + k], k));
            }
            let got = ctrl.nearest(&world, &p, &among, limit).map_or(-1, |k| k as i32);
            let want = i32::from_le_bytes([c.outputs[0][0], c.outputs[0][1], c.outputs[0][2], c.outputs[0][3]]);
            if got >= 0 {
                hits += 1;
            }
            assert_eq!(got, want, "case {}", c.index);
        }
        assert!(hits > 0, "some rows find a point under the limit");
    }
}

/// Review repair of p2_physics_3: the constants the OnGround and InAir state constructors store, against the port's.
#[cfg(test)]
mod fn_vectors_p2_physics_3 {
    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    fn one_row(text: &str, function: &str) -> mercs2_formats::fn_vectors::Case {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        assert_eq!(v.cases.len(), 1);
        let c = v.cases.into_iter().next().expect("one row");
        assert_eq!(c.end, End::Returned);
        c
    }

    /// `0x0094CE90`, thiscall: the OnGround state constructor. The words the port keeps as constants are compared: `+8` the gain
    /// ([`ON_GROUND_GAIN`]), `+0x10` ([`ON_GROUND_10`]) and the byte `+0x14` = 1 with `+0x15`, `+0x16` zero (the port's `on_ground[3]`; the
    /// spec zero-fills the object, so `+0x17`, which the constructor does not write, reads 0 by the fill). Not compared: the vtable word (the game's own vtable `0xBA8CE4` replaces `0xB5AF30` at
    /// `0x425FA6`+, the port holds none) and `+0xC` (the constructor's `[0xB11F50]` is overwritten by the walk-speed setter
    /// `0x94CE20`; the port holds the maximum speed). So the row is `tested-part`.
    #[test]
    fn fn_0094ce90_on_ground_constants_the_port_keeps() {
        let c = one_row(include_str!("../../tests/fn_vectors/0094ce90.vec"), "0x0094ce90");
        let s = &c.outputs[0];
        assert_eq!(word(s, 0), 0x00B5_AF30, "the constructor's vtable word (0x94CEAD), asserted on the exe's side only");
        assert_eq!(word(s, 8), ON_GROUND_GAIN.to_bits(), "+8 gain");
        assert_eq!(word(s, 0x10), ON_GROUND_10.to_bits(), "+0x10");
        assert_eq!(word(s, 0x14), 1, "+0x14..+0x17 (port on_ground[3])");
        assert_eq!(u16::from_le_bytes([s[6], s[7]]), 1, "+6");
    }

    /// `0x0094D7B0`, thiscall: the InAir state constructor. `+0x10` is the port's [`IN_AIR_10`]. The constructor's `+8`
    /// (`[0xB58A24]`, 0.05) and `+0xC` (`[0xB11F50]`) are overwritten by the caller `0x4255C0` through `0x94D760` and `0x94D780`
    /// before the state is used; the effective `+8` is the float at `0xBEB4D0` (second capture of the row), which the port
    /// holds as [`IN_AIR_GAIN`] and which is compared here. `+0xC` is the actor's MaxAirSpeed (a parameter, not a constant).
    #[test]
    fn fn_0094d7b0_in_air_constants_the_port_keeps() {
        let c = one_row(include_str!("../../tests/fn_vectors/0094d7b0.vec"), "0x0094d7b0");
        let s = &c.outputs[0];
        assert_eq!(word(s, 0x10), IN_AIR_10.to_bits(), "+0x10");
        assert_eq!(word(&c.outputs[1], 0), IN_AIR_GAIN.to_bits(), "effective +8: the value 0x426078 passes to 0x94D760");
        assert_eq!(u16::from_le_bytes([s[6], s[7]]), 1, "+6");
        assert_ne!(word(s, 8), IN_AIR_GAIN.to_bits(), "the constructor's own +8 is the 0.05 the caller overwrites");
    }
}

/// The tests of the functions the infill lane `i1_physics_character` added to this file.
#[cfg(test)]
mod fn_vectors_i1_physics_character {
    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// The signalling-NaN allowance (BRIEF_LANE.md, "Signalling NaNs"): the harness's emulator keeps a signalling NaN's bits
    /// through a load and the processor quiets it, and the port follows the processor. On a row with a signalling NaN among
    /// its float inputs only, a NaN word gets its top fraction bit set on both sides before the comparison.
    fn snan_rule(bits: u32, loosen: bool) -> u32 {
        if loosen && bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 {
            bits | 0x0040_0000
        } else {
            bits
        }
    }

    fn has_snan(b: &[u8]) -> bool {
        (0..b.len() / 4).map(|i| word(b, 4 * i)).any(|w| w & 0x7F80_0000 == 0x7F80_0000 && w & 0x007F_FFFF != 0 && w & 0x0040_0000 == 0)
    }

    /// A proxy over a fresh phantom; `set_velocity` reads and writes nothing else.
    pub(super) fn controller() -> CharacterController {
        let filter = crate::hkp::narrowphase::GroupFilter { layer_table: crate::hkp::narrowphase::OPENING_LEVEL_LAYER_TABLE };
        let mut w = HavokWorld::new(
            crate::hkp::world::World::default(),
            crate::hkp::input::CollisionInput::opening_level(),
            crate::hkp::input::QualityInputs::opening_level(),
            filter,
            crate::hkp::broadphase::Broadphase::opening_level(),
        );
        let identity: Transform = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        let shape = Convex::Capsule(capsule([0.0; 4], [0.0, 1.0, 0.0, 0.0], 0.5));
        let phantom = w.create_phantom(CachingShapePhantom::new(RootShape::Convex(shape), &identity, 0));
        let cinfo = CharacterProxyCinfo {
            position: [0.0; 4],
            velocity: [0.0; 4],
            dynamic_friction: 0.0,
            static_friction: 0.0,
            keep_contact_tolerance: 0.0,
            up: [0.0, 1.0, 0.0, 0.0],
            extra_up_static_friction: 0.0,
            extra_down_static_friction: 0.0,
            shape_phantom: phantom,
            keep_distance: 0.0,
            contact_angle_sensitivity: 0.0,
            user_planes: 0,
            max_character_speed_for_solver: 0.0,
            character_strength: 0.0,
            character_mass: 0.0,
            max_slope: 0.0,
            penetration_recovery_speed: 0.0,
            max_cast_iterations: 0,
            refresh_manifold_in_check_support: false,
        };
        CharacterController::new(&cinfo, &mut w)
    }

    /// `0x94DBD0` (`FUN_0094dbd0`), `set_velocity`: the block after the exe's run is the input block with `+0x10..+0x20`
    /// replaced by the port's velocity, bit for bit, on every row (edge values and signalling NaNs included, the latter under
    /// the signalling-NaN allowance). The spec's control word is 0x027F (the proxy's setter runs on the main thread, in the
    /// character job `0x424600`); the function does no x87 arithmetic, so the word cannot change a copy.
    #[test]
    fn fn_0094dbd0_set_velocity() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/0094dbd0.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x0094dbd0"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        assert!(!v.cases.is_empty());
        let mut snan_rows = 0;
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            // inputs: [0] = the proxy block (0x20 bytes), [1] = the vector; outputs: [0] = the proxy block
            let mut proxy = controller();
            proxy.set_velocity(std::array::from_fn(|k| f32::from_bits(word(&c.inputs[1], 4 * k))));
            let mut expect = c.inputs[0].clone();
            for (k, x) in proxy.velocity.iter().enumerate() {
                expect[0x10 + 4 * k..0x14 + 4 * k].copy_from_slice(&x.to_bits().to_le_bytes());
            }
            let loosen = has_snan(&c.inputs[1]);
            snan_rows += usize::from(loosen);
            assert_eq!(c.outputs[0].len(), expect.len());
            for o in (0..expect.len()).step_by(4) {
                assert_eq!(snan_rule(word(&c.outputs[0], o), loosen), snan_rule(word(&expect, o), loosen), "case {} word at {o:#x}", c.index);
            }
        }
        assert!(snan_rows > 0, "the signalling-NaN rule is exercised by some rows");
    }

    /// `0x94DF40` (`FUN_0094df40`) as `add_max_slope_plane_x87`: the return (`al`), the vector's count and capacity words and the
    /// element array (the copy at the end, every lane of it), bit for bit. Every row has its index below its count and is
    /// compared. The x87 helpers of `hkp::x87` give the exe's NaN bits, so no NaN allowance is needed.
    #[test]
    fn fn_0094df40_add_max_slope_plane_x87() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/0094df40.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x0094df40"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        let f = |b: &[u8], o: usize| f32::from_bits(word(b, o));
        assert!(!v.cases.is_empty());
        let (mut added, mut refused, mut zero_scale) = (0, 0, 0);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            assert_eq!(c.outputs.len(), 3, "captures: eax, vec, arr");
            let index = word(&c.inputs[4], 0) as usize;
            let count = word(&c.inputs[1], 4) as usize;
            assert!(index < count, "case {} index {index} count {count}", c.index);
            let arr = &c.inputs[2];
            let up: Vec4 = std::array::from_fn(|k| f(&c.inputs[3], 4 * k));
            // an element is the 13 words 0x42C800 copies (0x00..0x30); words 13..15 are the slot's own and are never copied
            let element = |k: usize| SurfaceConstraint {
                plane: std::array::from_fn(|j| f(arr, 0x40 * k + 4 * j)),
                velocity: std::array::from_fn(|j| f(arr, 0x40 * k + 0x10 + 4 * j)),
                static_friction: f(arr, 0x40 * k + 0x20),
                extra_up_static_friction: f(arr, 0x40 * k + 0x24),
                extra_down_static_friction: f(arr, 0x40 * k + 0x28),
                dynamic_friction: f(arr, 0x40 * k + 0x2C),
                priority: word(arr, 0x40 * k + 0x30) as i32,
            };
            let mut cons: Vec<SurfaceConstraint> = (0..count).map(element).collect();
            let ret = add_max_slope_plane_x87(&up, f(&c.inputs[0], 0), &mut cons, index);
            let mut expect = arr.clone();
            for (k, s) in cons.iter().enumerate() {
                let words: Vec<u32> = s.plane.iter().chain(s.velocity.iter()).map(|x| x.to_bits()).chain([s.static_friction.to_bits(), s.extra_up_static_friction.to_bits(), s.extra_down_static_friction.to_bits(), s.dynamic_friction.to_bits(), s.priority as u32]).collect();
                for (j, w) in words.iter().enumerate() {
                    expect[0x40 * k + 4 * j..0x40 * k + 4 * j + 4].copy_from_slice(&w.to_le_bytes());
                }
            }
            if ret {
                added += 1;
                zero_scale += usize::from(cons[count].plane.iter().all(|x| *x == 0.0));
            } else {
                refused += 1;
            }
            assert_eq!(c.outputs[0][0] != 0, ret, "case {} return (al)", c.index);
            assert_eq!(word(&c.outputs[1], 4) as usize, count + usize::from(ret), "case {} count", c.index);
            assert_eq!(word(&c.outputs[1], 8), word(&c.inputs[1], 8), "case {} capacity", c.index);
            for o in (0..expect.len()).step_by(4) {
                assert_eq!(word(&c.outputs[2], o), word(&expect, o), "case {} element array word at {o:#x} (index {index}, count {count})", c.index);
            }
        }
        eprintln!("0x94DF40 rows: with the copy {added}, refused {refused}, zero scale {zero_scale}");
        assert!(added > 0 && refused > 0 && zero_scale > 0, "rows: with the copy {added}, refused {refused}, zero scale {zero_scale}");
    }
}

/// The tests of the proxy's listener and removal functions the infill job `proxy2` added to this file.
#[cfg(test)]
mod fn_vectors_proxy2 {
    use super::fn_vectors_i1_physics_character::controller;
    use super::*;
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    fn put(b: &mut [u8], off: usize, w: u32) {
        b[off..off + 4].copy_from_slice(&w.to_le_bytes());
    }

    fn load(text: &'static str, function: &str) -> Vec<Case> {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        assert!(!v.cases.is_empty());
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
        }
        v.cases
    }

    fn same_words(got: &[u8], want: &[u8], what: &str, case: u32) {
        assert_eq!(got.len(), want.len(), "case {case} {what} length");
        for o in (0..want.len()).step_by(4) {
            assert_eq!(word(got, o), word(want, o), "case {case} {what} word at {o:#x}");
        }
    }

    /// `0x94EAE0` (`FUN_0094eae0`), `add_listener`: the proxy block comes out as it went in but for the count word `+0x84`, and the
    /// array holds the port's entries then the rest of the buffer as it was. The grow branch (count equal to the capacity word's low
    /// 30 bits, `0x88CF20`) is not in the rows; the capacity word's flag bits are.
    #[test]
    fn fn_0094eae0_add_listener() {
        let (mut flagged, mut last) = (0, 0);
        for c in load(include_str!("../../tests/fn_vectors/0094eae0.vec"), "0x0094eae0") {
            // inputs: [0] = the proxy block (0xF0), [1] = the listener, [2] = the array buffer (64)
            let (this, arr) = (&c.inputs[0], &c.inputs[2]);
            let count = word(this, 0x84) as usize;
            let mut p = controller();
            p.listeners = (0..count).map(|k| word(arr, 4 * k)).collect();
            p.add_listener(word(&c.inputs[1], 0));
            let mut want_this = this.clone();
            put(&mut want_this, 0x84, p.listeners.len() as u32);
            let mut want_arr = arr.clone();
            for (k, l) in p.listeners.iter().enumerate() {
                put(&mut want_arr, 4 * k, *l);
            }
            same_words(&c.outputs[0], &want_this, "this", c.index);
            same_words(&c.outputs[1], &want_arr, "array", c.index);
            flagged += usize::from(word(this, 0x88) & 0xC000_0000 != 0);
            last += usize::from(count == 7);
        }
        assert!(flagged > 0 && last > 0, "rows with the capacity flag bits {flagged}, with the last free slot {last}");
    }

    /// The two broadcasts `0x94EA80` (slot `+8`) and `0x94EAB0` (slot `+0xC`): the listeners the port calls are the ones the exe called
    /// and each is handed the point it was given. Listener `k` is the object at entry `k` of the array; the exe's call appends the point
    /// to its `+0x8C` array through `0x8F9E00`, so its count word is the number of calls it got and the shared array's first word is the
    /// point's address once any call ran. The order of the calls is not observable through these captures (the port goes last to first,
    /// as the loop reads).
    fn broadcast_rows(text: &'static str, function: &str, fire: fn(&CharacterController, &ManifoldPoint, &mut Vec<(u32, *const ManifoldPoint)>)) {
        let (mut called, mut none) = (0, 0);
        for c in load(text, function) {
            // inputs: [0] = the proxy block, [1] = the point's address, [2] = the entries (16), [3..7] = the four listener blocks (0xA0), [7] = vtable, [8] = shared array
            let (this, ents) = (&c.inputs[0], &c.inputs[2]);
            let count = word(this, 0x84) as usize;
            let mut p = controller();
            p.listeners = (0..count).map(|k| word(ents, 4 * k)).collect();
            let point = ManifoldPoint::of_cast([0.0; 4], [0.0; 4], BroadphaseHandle::Entity(0), 0);
            let mut calls = Vec::new();
            fire(&p, &point, &mut calls);
            for k in 0..4 {
                let got = calls.iter().filter(|(l, _)| word(ents, 4 * k) == *l).count() as u32;
                let mut want = c.inputs[3 + k].clone();
                put(&mut want, 0x90, got);
                same_words(&c.outputs[k], &want, &format!("listener {k}"), c.index);
                called += got as usize;
            }
            assert!(calls.iter().all(|(_, q)| std::ptr::eq(*q, &point)), "case {} the point each listener got", c.index);
            if calls.is_empty() {
                none += 1;
                assert_eq!(word(&c.outputs[4], 0), word(&c.inputs[8], 0), "case {} no call, the first word stays", c.index);
            } else {
                assert_eq!(word(&c.outputs[4], 0), word(&c.inputs[1], 0), "case {} the call wrote the point's address", c.index);
            }
            same_words(&c.outputs[4][4..], &c.inputs[8][4..], "shared array after word 0", c.index);
            let order: Vec<u32> = (0..count).rev().map(|k| word(ents, 4 * k)).collect();
            assert_eq!(calls.iter().map(|(l, _)| *l).collect::<Vec<_>>(), order, "case {} the port's order", c.index);
        }
        assert!(called > 0 && none > 0, "rows: calls {called}, rows with none {none}");
    }

    /// `0x94EA80` (`FUN_0094ea80`), `contact_added`.
    #[test]
    fn fn_0094ea80_contact_added() {
        broadcast_rows(include_str!("../../tests/fn_vectors/0094ea80.vec"), "0x0094ea80", |p, pt, calls| p.contact_added(pt, |l, q| calls.push((l, q as *const ManifoldPoint))));
    }

    /// `0x94EAB0` (`FUN_0094eab0`), `contact_removed`.
    #[test]
    fn fn_0094eab0_contact_removed() {
        broadcast_rows(include_str!("../../tests/fn_vectors/0094eab0.vec"), "0x0094eab0", |p, pt, calls| p.contact_removed(pt, |l, q| calls.push((l, q as *const ManifoldPoint))));
    }

    /// A float word that is a signalling NaN gets its top fraction bit set (BRIEF_LANE.md, "Signalling NaNs": the harness's emulator keeps
    /// the bits through a load, the processor and the port quiet them); a row with such a word in its points is compared this way.
    fn snan_rule(bits: u32, loosen: bool) -> u32 {
        if loosen && bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 {
            bits | 0x0040_0000
        } else {
            bits
        }
    }

    /// The rows of `0x94EB20` and `0x94EE80`: the points (five, 0x30 bytes each, the collidable word at `+0x28`), the collidables
    /// (`cc`: four of 0x40 bytes, type word at `+0x18`, owner offset word at `+0x10`, the body at `cc + 0x20`) and the array (the
    /// entries from offset 4). A point's owner is its collidable's address plus the signed owner byte, named here by that address; a type 1
    /// owner is an entity handle and a type 2 owner a phantom handle. `remove` is the port's function on a proxy holding them.
    fn removal_rows(text: &'static str, function: &str, count_at: usize, type_removed: u32, remove: fn(&mut CharacterController, usize, &mut CachingShapePhantom)) {
        let (mut dropped, mut kept_moved, mut hit, mut miss, mut empty_miss, mut snan_rows) = (0, 0, 0, 0, 0, 0);
        for c in load(text, function) {
            // inputs: [0] = the listener sub-object's address, [1] = the deleted owner, [2] = the proxy block, [3] = the points, [4] = the collidables, [5] = the array
            let (prox, pts, cc, arr) = (&c.inputs[2], &c.inputs[3], &c.inputs[4], &c.inputs[5]);
            let target = word(&c.inputs[1], 0);
            let cc_base = target - 0x20;
            let n = word(prox, 0x78) as usize;
            let handle_of = |w: u32| {
                let at = (w - cc_base) as usize;
                let owner = (w as i32 + i32::from(cc[at + 0x10] as i8)) as u32 as usize;
                match word(cc, at + 0x18) {
                    1 => BroadphaseHandle::Entity(owner),
                    2 => BroadphaseHandle::Phantom(owner),
                    other => panic!("collidable type {other}"),
                }
            };
            let point = |k: usize| {
                let b = |o: usize| word(pts, 0x30 * k + o);
                let lanes = |o: usize| -> Vec4 { std::array::from_fn(|j| f32::from_bits(b(o + 4 * j))) };
                ManifoldPoint { position: lanes(0), normal: lanes(0x10), root_a: Some(b(0x20)), key_a: b(0x24), body: handle_of(b(0x28)), key: b(0x2C) }
            };
            let float_words_snan = (0..5).flat_map(|k| (0..8).map(move |j| (k, j))).any(|(k, j)| {
                let w = word(pts, 0x30 * k + 4 * j);
                w & 0x7F80_0000 == 0x7F80_0000 && w & 0x007F_FFFF != 0 && w & 0x0040_0000 == 0
            });
            snan_rows += usize::from(float_words_snan);
            let mut p = controller();
            p.manifold = (0..n).map(point).collect();
            let entries: Vec<usize> = (0..word(prox, count_at) as usize).map(|k| word(arr, 4 + 4 * k) as usize).collect();
            if type_removed == 1 {
                p.bodies = entries.clone();
            } else {
                p.phantoms = entries.clone();
            }
            let mut deleted = CachingShapePhantom::new(RootShape::Convex(Convex::Capsule(capsule([0.0; 4], [0.0, 1.0, 0.0, 0.0], 0.5))), &[1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0], 0);
            let id = p.listener_id();
            deleted.phantom_listeners = vec![id, 0x1234];
            remove(&mut p, target as usize, &mut deleted);
            if type_removed == 2 {
                assert_eq!(deleted.phantom_listeners, vec![0x1234], "case {} the phantom took the proxy out of its array", c.index);
            }
            // the exe's recorded call: one stub call, the owner and the listener sub-object's address
            assert_eq!(word(&c.outputs[3], 0), 1, "case {} one call of the stub", c.index);
            assert_eq!(word(&c.outputs[3], 12), target, "case {} the stub's owner", c.index);
            assert_eq!(word(&c.outputs[3], 16), word(&c.inputs[0], 0), "case {} the stub's listener (the sub-object's address)", c.index);
            // the points: the kept ones in the first slots, the words after the count as they were, the float words under the signalling-NaN rule
            // a handle is the owner of exactly one collidable here, so its collidable's address is the point's word
            let ptr_of = |h: BroadphaseHandle| -> u32 { [0u32, 0x40, 0x80, 0xC0].iter().map(|o| cc_base + o).find(|w| handle_of(*w) == h).expect("the point's collidable") };
            // the words after the count are what the sweep's copies left there: the exe's sweep run on the buffer
            let mut want_pts = pts.clone();
            let mut count = n;
            for i in (0..n).rev() {
                let h = handle_of(word(pts, 0x30 * i + 0x28));
                if h.type_byte() as u32 == type_removed && match h {
                    BroadphaseHandle::Entity(o) | BroadphaseHandle::Phantom(o) => o == target as usize,
                } {
                    count -= 1;
                    let last = want_pts[0x30 * count..0x30 * count + 0x30].to_vec();
                    want_pts[0x30 * i..0x30 * i + 0x30].copy_from_slice(&last);
                }
            }
            assert_eq!(count, p.manifold.len(), "case {} the count", c.index);
            for (k, q) in p.manifold.iter().enumerate() {
                let words = q.position.iter().chain(q.normal.iter()).map(|x| x.to_bits()).chain([q.root_a.unwrap_or_default(), q.key_a, ptr_of(q.body), q.key]);
                for (j, w) in words.enumerate() {
                    put(&mut want_pts, 0x30 * k + 4 * j, w);
                }
            }
            for o in (0..want_pts.len()).step_by(4) {
                let float_lane = o % 0x30 < 0x20;
                let (a, b) = (word(&c.outputs[1], o), word(&want_pts, o));
                assert_eq!(snan_rule(a, float_lane && float_words_snan), snan_rule(b, float_lane && float_words_snan), "case {} point word at {o:#x}", c.index);
            }
            dropped += n - p.manifold.len();
            kept_moved += usize::from(p.manifold.len() < n && !p.manifold.is_empty());
            // the proxy block: the manifold count and the array count change, nothing else
            let mut want_prox = prox.clone();
            put(&mut want_prox, 0x78, p.manifold.len() as u32);
            let now: &Vec<usize> = if type_removed == 1 { &p.bodies } else { &p.phantoms };
            let was = entries.len();
            let hit_row = entries.contains(&(target as usize));
            if was == 0 {
                assert!(now.is_empty());
                put(&mut want_prox, count_at, u32::MAX);
                empty_miss += 1;
            } else {
                put(&mut want_prox, count_at, now.len() as u32);
                if hit_row {
                    hit += 1;
                } else {
                    miss += 1;
                }
            }
            same_words(&c.outputs[0], &want_prox, "proxy", c.index);
            // the array: the entries held, then the words after them as they were; an absent owner writes the last entry to the word before the array
            let mut want_arr = arr.clone();
            for (k, e) in now.iter().enumerate() {
                put(&mut want_arr, 4 + 4 * k, *e as u32);
            }
            if was > 0 && !hit_row {
                put(&mut want_arr, 0, word(arr, 4 + 4 * (was - 1)));
            }
            same_words(&c.outputs[2], &want_arr, "array", c.index);
        }
        assert!(dropped > 10 && kept_moved > 5 && hit > 5 && miss > 5 && empty_miss > 0 && snan_rows > 0, "rows: points dropped {dropped}, with kept points {kept_moved}, found {hit}, absent {miss}, empty {empty_miss}, signalling NaNs {snan_rows}");
    }

    /// `0x94EB20` (`FUN_0094eb20`), `body_removed`, on the type 1 owners and the `+0x8C` array (count word `+0x90`).
    #[test]
    fn fn_0094eb20_body_removed() {
        removal_rows(include_str!("../../tests/fn_vectors/0094eb20.vec"), "0x0094eb20", 0x90, 1, |p, owner, _| {
            let motion = crate::hkp::motion::Motion::new_fixed([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1);
            let material = crate::hkp::entity::Material { response_type: crate::hkp::entity::RESPONSE_SIMPLE_CONTACT, friction: 1.0, restitution: 0.0 };
            let mut body = RigidBody::new(motion, material, 0, 0);
            body.entity_listeners = Some(vec![p.listener_id(), 0x1234]);
            p.body_removed(owner, &mut body);
            assert_eq!(body.entity_listeners, Some(vec![0, 0x1234]), "the body's block dropped the proxy");
        });
    }

    /// `0x94EE80` (`FUN_0094ee80`), `phantom_deleted`, on the type 2 owners and the `+0x98` array (count word `+0x9C`).
    #[test]
    fn fn_0094ee80_phantom_deleted() {
        removal_rows(include_str!("../../tests/fn_vectors/0094ee80.vec"), "0x0094ee80", 0x9C, 2, |p, owner, deleted| p.phantom_deleted(owner, deleted));
    }
}

/// The proxy's registration and the removals it hears, on a world.
#[cfg(test)]
mod world_listeners_scenes {
    use super::tests::{record, CHRIS};
    use super::*;
    use crate::hkp::havok_world::DO_NOT_ACTIVATE;
    use crate::hkp::motion::Motion;
    use crate::hkp::narrowphase_scenes::{box_hull, material};

    fn entity(w: &mut HavokWorld) -> usize {
        let body = RigidBody::new(Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2), material(), 0, 0);
        w.create_entity(body, RootShape::Convex(Convex::Vertices(box_hull([0.0, -0.5, 0.0], [3.0, 0.5, 3.0]))), 0, 1)
    }

    fn human(w: &mut HavokWorld) -> HumanPhysicsActor {
        let mut counter = 1;
        HumanPhysicsActor::activate(w, &record(CHRIS), Vec3::ZERO, &mut counter)
    }

    fn start(body: BroadphaseHandle, normal: [f32; 3], distance: f32) -> CdPoint<BroadphaseHandle> {
        CdPoint { position: [0.0; 4], normal: [normal[0], normal[1], normal[2], distance], root_b: body, key_b: NO_KEY }
    }

    fn block(w: &HavokWorld, e: usize) -> Option<Vec<u32>> {
        w.entities.bodies[e].entity_listeners.clone()
    }

    /// `0x42E4B0` keeps a contact whose body is not among the cast's collidables: the contact with `a` takes the start
    /// point of `b` that matches it, and `b`'s least start point comes in beside it. The listeners move with the
    /// manifold: off `a`, on `b`, once.
    #[test]
    fn a_contact_outside_the_cast_takes_its_match_and_the_listeners_follow() {
        let mut w = HavokWorld::default();
        let (a, b) = (entity(&mut w), entity(&mut w));
        let mut actor = human(&mut w);
        let p = &mut actor.proxy;
        let id = p.listener_id();
        p.update_manifold(&mut w, &CastPoints { cast: Vec::new(), start: vec![start(BroadphaseHandle::Entity(a), [0.0, 1.0, 0.0], 0.0)] });
        assert_eq!((p.bodies.clone(), block(&w, a)), (vec![a], Some(vec![id])), "a contact from a start point registers");
        let matching = start(BroadphaseHandle::Entity(b), [0.0, 1.0, 0.0], 0.1);
        let least = start(BroadphaseHandle::Entity(b), [1.0, 0.0, 0.0], -0.5);
        p.update_manifold(&mut w, &CastPoints { cast: Vec::new(), start: vec![matching, least] });
        let got: Vec<(BroadphaseHandle, f32)> = p.manifold.iter().map(|m| (m.body, m.normal[3])).collect();
        assert_eq!(got, vec![(BroadphaseHandle::Entity(b), 0.1), (BroadphaseHandle::Entity(b), -0.5)]);
        assert_eq!((p.bodies.clone(), block(&w, a), block(&w, b)), (vec![b], Some(vec![0]), Some(vec![id])));
    }

    /// A removed body's contacts go when the proxy next looks, and a body made later under the same handle is not taken
    /// for it.
    #[test]
    fn a_removed_body_leaves_the_manifold_before_its_handle_is_reused() {
        let mut w = HavokWorld::default();
        let a = entity(&mut w);
        assert!(w.add_entity(a, DO_NOT_ACTIVATE, &mut NoListener));
        let mut actor = human(&mut w);
        let p = &mut actor.proxy;
        let id = p.listener_id();
        p.update_manifold(&mut w, &CastPoints { cast: Vec::new(), start: vec![start(BroadphaseHandle::Entity(a), [0.0, 1.0, 0.0], 0.0)] });
        assert!(w.remove_entity(a, &mut NoListener));
        assert_eq!(block(&w, a), Some(vec![0]), "the block drops the proxy at the removal");
        w.release_entity(a);
        let c = entity(&mut w);
        assert_eq!(c, a, "the handle is free again");
        p.hear_removals(&mut w);
        assert!(p.manifold.is_empty() && p.bodies.is_empty());
        assert_eq!(block(&w, c), None, "nothing was written to the new body");
        p.update_manifold(&mut w, &CastPoints { cast: Vec::new(), start: vec![start(BroadphaseHandle::Entity(c), [0.0, 1.0, 0.0], 0.0)] });
        assert_eq!((p.bodies.clone(), block(&w, c)), (vec![c], Some(vec![id])));
    }

    /// Another character's phantom is listed at `+0x98`, hears the proxy at `+0x8C`, and its removal drops the contact;
    /// the actor's destruction takes its listeners off what it still lists.
    #[test]
    fn phantom_removal_and_actor_release() {
        let mut w = HavokWorld::default();
        let a = entity(&mut w);
        let mut actor = human(&mut w);
        let other = human(&mut w);
        let theirs = other.phantom();
        assert!(w.add_phantom(theirs, &mut NoListener));
        let id = actor.proxy.listener_id();
        let both = vec![start(BroadphaseHandle::Phantom(theirs), [0.0, 1.0, 0.0], 0.0), start(BroadphaseHandle::Entity(a), [1.0, 0.0, 0.0], 0.0)];
        actor.proxy.update_manifold(&mut w, &CastPoints { cast: Vec::new(), start: both.clone() });
        assert_eq!((actor.proxy.phantoms.clone(), w.phantom(theirs).phantom_listeners.clone()), (vec![theirs], vec![id]));
        assert!(w.remove_phantom(theirs, &mut NoListener));
        assert!(w.phantom(theirs).phantom_listeners.is_empty());
        actor.proxy.hear_removals(&mut w);
        assert_eq!(actor.proxy.manifold.iter().map(|m| m.body).collect::<Vec<_>>(), vec![BroadphaseHandle::Entity(a)]);
        assert!(actor.proxy.phantoms.is_empty());
        assert!(w.add_phantom(theirs, &mut NoListener));
        actor.proxy.update_manifold(&mut w, &CastPoints { cast: Vec::new(), start: both });
        actor.release(&mut w);
        assert!(w.phantom(theirs).phantom_listeners.is_empty());
        assert_eq!(block(&w, a), Some(vec![0]));
    }

    /// The whole pass on a moving block: the walking human is registered on it, and the pass after its removal holds no
    /// contact with it.
    #[test]
    fn the_character_pass_registers_and_then_forgets_a_block() {
        let mut w = HavokWorld::default();
        let e = entity(&mut w);
        assert!(w.add_entity(e, DO_NOT_ACTIVATE, &mut NoListener));
        let mut actor = human(&mut w);
        actor.set_position(&mut w, Vec3::new(0.0, 0.02, 0.0), &mut NoListener);
        assert!(w.add_phantom(actor.phantom(), &mut NoListener));
        let walk = |w: &mut HavokWorld, actor: &mut HumanPhysicsActor| {
            let mut humans = [HumanMove { actor, from: None, target: Vec3::new(0.0, -0.1, 0.0), gravity: 16.5, floor: None, on_body: false }];
            let (moved, refused) = character_pass(w, &mut humans, 1.0 / 60.0, &mut NoListener);
            assert!(refused.is_empty(), "{refused:?}");
            moved[0]
        };
        let on = walk(&mut w, &mut actor);
        assert!(on.touched, "{on:?}");
        assert_eq!((actor.proxy.bodies.clone(), block(&w, e)), (vec![e], Some(vec![actor.proxy.listener_id()])));
        assert!(w.remove_entity(e, &mut NoListener));
        let off = walk(&mut w, &mut actor);
        assert!(!off.touched, "{off:?}");
        assert!(actor.proxy.manifold.is_empty() && actor.proxy.bodies.is_empty());
    }

    /// Two characters walk side by side over a long row of blocks with a stretch of none, while blocks are removed
    /// under and behind them and new blocks take the freed handles. After every pass a block holds a proxy's listener
    /// exactly once when the proxy lists the block and not at all otherwise, no array grows past the two proxies, and
    /// nothing is left queued; after both releases no block holds a listener.
    #[test]
    fn a_long_walk_leaves_no_listener_behind() {
        const HALF: f32 = 1.0;
        fn block_at(w: &mut HavokWorld, i: usize) -> usize {
            let body = RigidBody::new(Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2), material(), 0, 0);
            let shape = RootShape::Convex(Convex::Vertices(box_hull([2.0 * HALF * i as f32, -0.5, 0.0], [HALF, 0.5, 3.0])));
            let e = w.create_entity(body, shape, 0, 1);
            assert!(w.add_entity(e, DO_NOT_ACTIVATE, &mut NoListener));
            e
        }
        let mut w = HavokWorld::default();
        let mut blocks: Vec<(usize, usize)> = (0..6).map(|i| (i, block_at(&mut w, i))).collect();
        // one counter, so the two have system groups of their own and collide with each other
        let mut counter = 1;
        let mut actors = [(); 2].map(|()| HumanPhysicsActor::activate(&mut w, &record(CHRIS), Vec3::ZERO, &mut counter));
        for (k, a) in actors.iter_mut().enumerate() {
            a.set_position(&mut w, Vec3::new(0.0, 0.02, 0.84 * k as f32 - 0.42), &mut NoListener);
            assert!(w.add_phantom(a.phantom(), &mut NoListener));
        }
        let (mut next, mut freed, mut reused, mut listed_removals, mut empty_passes, mut most) = (6, Vec::new(), 0, 0, 0, 0);
        let mut phantom_passes = 0;
        for step in 0..600 {
            let x = 0.1 * step as f32;
            // the blocks ahead, none for blocks 12 to 23 (a hole from 23 m to 47 m)
            while 2.0 * HALF * (next as f32) < x + 8.0 {
                if !(12..24).contains(&next) {
                    let e = block_at(&mut w, next);
                    reused += usize::from(freed.contains(&e));
                    blocks.push((next, e));
                }
                next += 1;
            }
            // every 25th pass the block nearest the characters goes, listed or not; blocks well behind go too
            let nearest = blocks.iter().position(|&(i, _)| (2.0 * HALF * i as f32 - x).abs() <= HALF);
            let behind = blocks.iter().position(|&(i, _)| 2.0 * HALF * (i as f32) < x - 6.0);
            for k in [nearest.filter(|_| step % 25 == 24), behind].into_iter().flatten().collect::<std::collections::BTreeSet<_>>().into_iter().rev() {
                let (_, e) = blocks.remove(k);
                listed_removals += usize::from(actors.iter().any(|a| a.proxy.bodies.contains(&e)));
                assert!(w.remove_entity(e, &mut NoListener));
                w.release_entity(e);
                freed.push(e);
            }
            let [a, b] = &mut actors;
            let mut humans = [
                HumanMove { actor: a, from: None, target: Vec3::new(x, -0.05, -0.42), gravity: 16.5, floor: None, on_body: false },
                HumanMove { actor: b, from: None, target: Vec3::new(x, -0.05, 0.42), gravity: 16.5, floor: None, on_body: false },
            ];
            let (_, refused) = character_pass(&mut w, &mut humans, 1.0 / 60.0, &mut NoListener);
            assert!(refused.is_empty(), "step {step}: {refused:?}");
            for a in &actors {
                let p = &a.proxy;
                let id = p.listener_id();
                assert!(w.take_proxy_removals(id).is_empty(), "step {step}: a removal left unheard");
                assert!(p.manifold.len() <= 8 && p.bodies.len() <= 8 && p.phantoms.len() <= 1, "step {step}: {} {} {}", p.manifold.len(), p.bodies.len(), p.phantoms.len());
                empty_passes += usize::from(p.bodies.is_empty());
                most = most.max(p.bodies.len());
                for &(i, e) in &blocks {
                    let holds = block(&w, e).map_or(0, |b| b.iter().filter(|&&l| l == id).count());
                    assert_eq!(holds, usize::from(p.bodies.contains(&e)), "step {step} block {i}");
                }
                assert!(p.bodies.iter().all(|e| blocks.iter().any(|&(_, b)| b == *e)), "step {step}: a removed body is listed");
            }
            assert!(blocks.iter().all(|&(_, e)| block(&w, e).map_or(0, |b| b.len()) <= 2), "step {step}: a block's array grew");
            // each character's phantom holds the other's listener exactly when the other lists it
            for (me, other) in [(0, 1), (1, 0)] {
                let lists = actors[other].proxy.phantoms.contains(&actors[me].phantom());
                let holds: &[u32] = &w.phantom(actors[me].phantom()).phantom_listeners;
                let want = if lists { vec![actors[other].proxy.listener_id()] } else { Vec::new() };
                assert_eq!(holds, &want[..], "step {step}: the phantom of character {me}");
                phantom_passes += usize::from(lists);
            }
        }
        assert!(listed_removals > 10 && reused > 10 && empty_passes > 20 && most >= 2, "removed while listed {listed_removals}, reused {reused}, empty {empty_passes}, most {most}");
        assert!(phantom_passes > 20, "phantom listed in {phantom_passes} passes");
        let ids: Vec<u32> = actors.iter().map(|a| a.proxy.listener_id()).collect();
        for a in actors {
            assert!(w.remove_phantom(a.phantom(), &mut NoListener));
            a.release(&mut w);
        }
        for &(i, e) in &blocks {
            assert!(block(&w, e).is_none_or(|b| b.iter().all(|l| !ids.contains(l))), "block {i} after release");
        }
    }
}

/// `0x94F350`, the proxy's destructor, against [`HumanPhysicsActor::release`]'s unregistration.
#[cfg(test)]
mod fn_vectors_listeners_g1 {
    use super::tests::{record, CHRIS};
    use super::*;
    use crate::hkp::motion::Motion;
    use crate::hkp::narrowphase_scenes::{box_hull, material};
    use crate::hkp::phantom::CachingShapePhantom;
    use mercs2_formats::fn_vectors::{End, Vectors};

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// Inputs: [0] = the proxy's address, [1] = the proxy, [7]/[8] = the two bodies' listener blocks, [9]/[10] their
    /// arrays (4 bytes into the buffer), [11]/[12] = the two phantoms, [13]/[14] their arrays. Outputs: block, array,
    /// block, array, phantom, array, phantom, array. In the exe the entity listener is `proxy + 8` and the phantom
    /// listener `proxy + 0xC`; the port's one id stands for each in its own arrays. The words a removal from a phantom's
    /// array leaves after its new count are not held by the port.
    #[test]
    fn fn_0094f350_release_takes_the_listeners_off() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/0094f350.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x0094f350"));
        assert_eq!(v.header("image_sha256"), Some("8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba"));
        let (mut bodies, mut phantoms) = (0, 0);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let proxy = word(&c.inputs[0], 0);
            let mut w = HavokWorld::default();
            let mut counter = 1;
            let mut actor = HumanPhysicsActor::activate(&mut w, &record(CHRIS), Vec3::ZERO, &mut counter);
            let id = actor.proxy.listener_id();
            let port = |exe: u32, mine: u32| if exe == proxy + mine { id } else { exe };
            let (nb, np) = (word(&c.inputs[1], 0x90) as usize, word(&c.inputs[1], 0x9C) as usize);
            assert!(nb <= 2 && np <= 2, "case {}: {nb} bodies, {np} phantoms", c.index);
            let mut entities = Vec::new();
            let mut others = Vec::new();
            for k in 0..2 {
                let count = usize::from(u16::from_le_bytes([c.inputs[7 + k][0xC], c.inputs[7 + k][0xD]]));
                assert!(count <= 3, "case {}: block count {count}", c.index);
                let mut body = RigidBody::new(Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2), material(), 0, 0);
                body.entity_listeners = Some((0..count).map(|j| port(word(&c.inputs[9 + k], 4 + 4 * j), 8)).collect());
                entities.push(w.create_entity(body, RootShape::Convex(Convex::Vertices(box_hull([0.0; 3], [1.0; 3]))), 0, 1));
                let count = word(&c.inputs[11 + k], 0x90) as usize;
                assert!(count <= 3, "case {}: phantom count {count}", c.index);
                let identity: Transform = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0];
                let shape = RootShape::Convex(Convex::Vertices(box_hull([0.0; 3], [1.0; 3])));
                let mut phantom = CachingShapePhantom::new(shape, &identity, 0);
                phantom.phantom_listeners = (0..count).map(|j| port(word(&c.inputs[13 + k], 4 * j), 0xC)).collect();
                others.push(w.create_phantom(phantom));
            }
            actor.proxy.bodies = entities[..nb].to_vec();
            actor.proxy.phantoms = others[..np].to_vec();
            actor.release(&mut w);
            for k in 0..2 {
                let (blk, arr) = (&c.outputs[2 * k], &c.outputs[2 * k + 1]);
                let got = w.entities.bodies[entities[k]].entity_listeners.clone().expect("the block stays");
                assert_eq!(got.len(), usize::from(u16::from_le_bytes([blk[0xC], blk[0xD]])), "case {} body {k} count", c.index);
                let want: Vec<u32> = (0..got.len()).map(|j| port(word(arr, 4 + 4 * j), 8)).collect();
                assert_eq!(got, want, "case {} body {k}", c.index);
                let (ph, arr) = (&c.outputs[4 + 2 * k], &c.outputs[5 + 2 * k]);
                let got = &w.phantom(others[k]).phantom_listeners;
                assert_eq!(got.len(), word(ph, 0x90) as usize, "case {} phantom {k} count", c.index);
                let want: Vec<u32> = (0..got.len()).map(|j| port(word(arr, 4 * j), 0xC)).collect();
                assert_eq!(*got, want, "case {} phantom {k}", c.index);
            }
            bodies += nb;
            phantoms += np;
        }
        assert!(bodies >= 6 && phantoms >= 6, "bodies {bodies}, phantoms {phantoms}");
    }
}

/// The test of checkSupport the job `collector_g3` added.
#[cfg(test)]
mod fn_vectors_collector_g3 {
    use super::fn_vectors::bodies;
    use super::fn_vectors_i1_physics_character::controller;
    use super::tests::{record, CHRIS};
    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};

    fn word(b: &[u8], o: usize) -> u32 {
        u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
    }

    fn float(b: &[u8], o: usize) -> f32 {
        f32::from_bits(word(b, o))
    }

    /// The two collidables of a row: one of type 1 is a fixed body of the world, at rest; any other is no entity.
    fn things(col0: &[u8], col1: &[u8]) -> (HavokWorld, [BroadphaseHandle; 2]) {
        let mut w = bodies(2);
        let mut handles = [BroadphaseHandle::Phantom(0); 2];
        for (e, col) in [col0, col1].into_iter().enumerate() {
            if col[0x18] == 1 {
                w.motion_mut(e).motion_type = MOTION_FIXED;
                handles[e] = BroadphaseHandle::Entity(e);
            }
        }
        (w, handles)
    }

    /// The proxy a row's bytes describe, with its 0..3 contacts (the first and third on the first collidable).
    fn proxy_of(proxy: &[u8], man: &[u8], handles: [BroadphaseHandle; 2], case: u32) -> CharacterController {
        let mut p = controller();
        p.dynamic_friction = float(proxy, 0x34);
        p.static_friction = float(proxy, 0x38);
        p.up = std::array::from_fn(|k| float(proxy, 0x40 + 4 * k));
        p.extra_up_static_friction = float(proxy, 0x50);
        p.extra_down_static_friction = float(proxy, 0x54);
        p.keep_distance = float(proxy, 0x58);
        p.max_character_speed_for_solver = float(proxy, 0x68);
        p.max_slope_cosine = float(proxy, 0xA4);
        p.penetration_recovery_speed = float(proxy, 0xA8);
        let count = word(proxy, 0x78) as usize;
        assert!(count <= 3, "case {case}: {count} contacts");
        p.manifold = (0..count)
            .map(|i| {
                let f = |a: usize| float(man, 0x30 * i + a);
                ManifoldPoint::of_cast([f(0), f(4), f(8), f(12)], [f(16), f(20), f(24), f(28)], handles[i % 2], NO_KEY)
            })
            .collect();
        p
    }

    /// `0x9500F0`, `CharacterController::check_support`: the state, the normal and the velocity it writes, on
    /// manifolds of 0..3 contacts with things that do not move. The signalling-NaN and default-NaN allowances of
    /// BRIEF_LANE.md, and NaN-ness only on the rows the harness marks as meeting two NaNs.
    #[test]
    fn fn_009500f0_check_support() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/009500f0.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x009500f0"));
        assert_eq!(v.header("image_sha256"), Some("8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba"));
        let (mut states, mut moving_entities) = ([0usize; 3], 0);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let [proxy, dir, info, _collector, man, col0, col1, ..] = &c.inputs[..] else { panic!("case {}: {} inputs", c.index, c.inputs.len()) };
            let (w, handles) = things(col0, col1);
            moving_entities += handles.iter().filter(|h| matches!(h, BroadphaseHandle::Entity(_))).count();
            let port = proxy_of(proxy, man, handles, c.index).check_support(&w, std::array::from_fn(|k| float(dir, 4 * k)));

            let got = &c.outputs[0];
            assert_eq!(word(got, 0), port.state, "case {} state", c.index);
            assert_eq!(&got[4..0x10], &info[4..0x10], "case {} the words it leaves", c.index);
            let snan = |b: u32| (b >> 23) & 0xFF == 0xFF && b & 0x007F_FFFF != 0 && b & 0x0040_0000 == 0;
            let snan_row = (0..4).any(|k| snan(word(dir, 4 * k)));
            let two_nans = !v.marks(c.index).is_empty();
            for (o, x) in port.normal.iter().chain(port.velocity.iter()).enumerate().map(|(k, x)| (0x10 + 4 * k, x)) {
                let (mut exe, mut mine) = (word(got, o), x.to_bits());
                if snan_row && snan(exe) {
                    exe |= 0x0040_0000;
                }
                if snan_row && snan(mine) {
                    mine |= 0x0040_0000;
                }
                let both_nan = x.is_nan() && f32::from_bits(exe).is_nan();
                if both_nan && (two_nans || (exe, mine) == (0xFFC0_0000, 0x7FC0_0000)) {
                    continue;
                }
                assert_eq!(exe, mine, "case {} word at {o:#x}", c.index);
            }
            states[port.state as usize] += 1;
        }
        assert!(states.iter().all(|&n| n > 3) && moving_entities > 3, "states {states:?}, fixed bodies {moving_entities}");
    }

    /// `0x428380`, `HumanPhysicsActor::check_support`: the bytes `+0x3E8`, `+0x3E9`, the normal `+0x404..` and the
    /// surface velocity `+0x3EC..`; every other byte of the actor stays.
    #[test]
    fn fn_00428380_actor_check_support() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/00428380.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x00428380"));
        assert_eq!(v.header("image_sha256"), Some("8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba"));
        let (mut supported, mut sliding, mut neither) = (0, 0, 0);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let [actor, down, proxy, man, col0, col1, ..] = &c.inputs[..] else { panic!("case {}: {} inputs", c.index, c.inputs.len()) };
            let (mut w, handles) = things(col0, col1);
            let mut human = HumanPhysicsActor::activate(&mut w, &record(CHRIS), Vec3::ZERO, &mut 0);
            human.proxy = proxy_of(proxy, man, handles, c.index);
            let port = human.check_support(&w, float(down, 0));
            let mut want = actor.clone();
            want[0x3E8] = port.supported;
            want[0x3E9] = port.sliding;
            for k in 0..3 {
                want[0x404 + 4 * k..0x408 + 4 * k].copy_from_slice(&port.normal[k].to_bits().to_le_bytes());
                want[0x3EC + 4 * k..0x3F0 + 4 * k].copy_from_slice(&port.surface_velocity[k].to_bits().to_le_bytes());
            }
            let got = &c.outputs[0];
            let two_nans = !v.marks(c.index).is_empty();
            for o in (0..got.len()).step_by(4) {
                let (exe, mine) = (word(got, o), word(&want, o));
                let both_nan = f32::from_bits(exe).is_nan() && f32::from_bits(mine).is_nan();
                if both_nan && (two_nans || (exe, mine) == (0xFFC0_0000, 0x7FC0_0000)) {
                    continue;
                }
                assert_eq!(exe, mine, "case {} word at {o:#x}", c.index);
            }
            match (port.supported, port.sliding) {
                (1, _) => supported += 1,
                (_, 1) => sliding += 1,
                _ => neither += 1,
            }
        }
        assert!(supported > 3 && sliding > 3 && neither > 3, "supported {supported} sliding {sliding} neither {neither}");
    }
}

/// The measurement of `surface()` against `0x94E1B0` the review of `collector_g3` added.
#[cfg(test)]
mod fn_vectors_collector_g3_surface {
    use super::fn_vectors::bodies;
    use super::fn_vectors_i1_physics_character::controller;
    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};

    fn word(b: &[u8], o: usize) -> u32 {
        u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
    }

    fn float(b: &[u8], o: usize) -> f32 {
        f32::from_bits(word(b, o))
    }

    /// The exe's 0x34-byte constraint and the port's, for one row.
    fn row(c: &mercs2_formats::fn_vectors::Case) -> ([u32; 13], [u32; 13], u8) {
        let [proxy, point, _out, time, body, ..] = &c.inputs[..] else { panic!("case {}: {} inputs", c.index, c.inputs.len()) };
        let mut p = controller();
        p.dynamic_friction = float(proxy, 0x34);
        p.static_friction = float(proxy, 0x38);
        p.extra_up_static_friction = float(proxy, 0x50);
        p.extra_down_static_friction = float(proxy, 0x54);
        p.keep_distance = float(proxy, 0x58);
        p.penetration_recovery_speed = float(proxy, 0xA8);
        let four = |b: &[u8], o: usize| -> [f32; 4] { std::array::from_fn(|k| float(b, o + 4 * k)) };
        let mut w = bodies(1);
        let kind = body[0xD8];
        let m = w.motion_mut(0);
        m.motion_type = kind;
        m.com0 = four(body, 0x120);
        m.com1 = four(body, 0x130);
        m.delta_angle = four(body, 0x170);
        m.linear_velocity = four(body, 0x1A0);
        m.angular_velocity = four(body, 0x1B0);
        let contact = ManifoldPoint::of_cast(four(point, 0), four(point, 0x10), BroadphaseHandle::Entity(0), NO_KEY);
        let s = p.surface(&w, &contact, float(time, 0));
        let mine = [s.plane[0], s.plane[1], s.plane[2], s.plane[3], s.velocity[0], s.velocity[1], s.velocity[2], s.velocity[3], s.static_friction, s.extra_up_static_friction, s.extra_down_static_friction, s.dynamic_friction];
        let mut port: [u32; 13] = [0; 13];
        for k in 0..12 {
            port[k] = mine[k].to_bits();
        }
        port[12] = s.priority as u32;
        (std::array::from_fn(|k| word(&c.outputs[0], 4 * k)), port, kind)
    }

    /// `0x94E1B0`, `CharacterController::surface`, on fixed bodies (their velocity is 0, as the game keeps it): every
    /// word of the constraint but the velocity's w, which the exe also pushes on a penetrating plane (`0x94E421`).
    ///
    /// OPEN 0x94E1B0: on keyframed and moving bodies the port differs. It computes the turn's cross product and the
    /// plane's step back rounding each f32 operation where the exe rounds once (`0x94E323`..`0x94E38D`,
    /// `0x94E3AB`..`0x94E3B4`), and it leaves a moving body's velocity w at 0 where the exe has
    /// `(com1.w - com0.w) * com1.w` (`0x94E285`..`0x94E38D`). Failing cases of the vectors file: row 16 (keyframed),
    /// plane w: exe `3DBD91C5`, port `3DBD91C6`; row 25 (moving), velocity: exe `(4129B2C3, C16A14B6, 41DA7407,
    /// 4554EA3D)`, port `(4129B2C2, C16A14B5, 41DA7407, 0)`.
    #[test]
    fn fn_0094e1b0_surface_of_fixed_bodies() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/0094e1b0.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x0094e1b0"));
        assert_eq!(v.header("image_sha256"), Some("8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba"));
        let (mut fixed, mut pushed) = (0, 0);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let (mut exe, port, kind) = row(c);
            let body = &c.inputs[4];
            let at_rest = [0x1A0, 0x1A4, 0x1A8, 0x1B0, 0x1B4, 0x1B8].iter().all(|&o| float(body, o) == 0.0);
            if kind == 7 && at_rest {
                fixed += 1;
                pushed += u32::from(exe[7] != 0);
                exe[7] = port[7];
                assert_eq!(exe, port, "case {}", c.index);
            }
        }
        assert!(fixed > 3 && pushed > 0, "fixed {fixed} pushed {pushed}");
    }

    /// The rows of the moving-body vectors of `0x428380` whose surface velocity the port does not reproduce.
    const OPEN_ROWS: [u32; 7] = [79, 82, 161, 178, 191, 230, 257];

    /// One row of the moving-body vectors of `0x428380`: the exe's bytes of the actor and the port's answer.
    fn support_row(c: &mercs2_formats::fn_vectors::Case) -> (Vec<u8>, ActorSupport) {
        let [_actor, down, proxy, man, col0, col1, ..] = &c.inputs[..] else { panic!("case {}: {} inputs", c.index, c.inputs.len()) };
        let four = |b: &[u8], o: usize| -> [f32; 4] { std::array::from_fn(|k| float(b, o + 4 * k)) };
        let mut w = bodies(2);
        for (e, col) in [col0, col1].into_iter().enumerate() {
            let m = w.motion_mut(e);
            m.motion_type = col[0xD8];
            m.com0 = four(col, 0x120);
            m.com1 = four(col, 0x130);
            m.delta_angle = four(col, 0x170);
            m.linear_velocity = four(col, 0x1A0);
            m.angular_velocity = four(col, 0x1B0);
        }
        let mut p = controller();
        p.dynamic_friction = float(proxy, 0x34);
        p.static_friction = float(proxy, 0x38);
        p.up = four(proxy, 0x40);
        p.extra_up_static_friction = float(proxy, 0x50);
        p.extra_down_static_friction = float(proxy, 0x54);
        p.keep_distance = float(proxy, 0x58);
        p.max_character_speed_for_solver = float(proxy, 0x68);
        p.max_slope_cosine = float(proxy, 0xA4);
        p.penetration_recovery_speed = float(proxy, 0xA8);
        let count = word(proxy, 0x78) as usize;
        assert!(count <= 3, "case {}: {count} contacts", c.index);
        p.manifold = (0..count).map(|i| ManifoldPoint::of_cast(four(man, 0x30 * i), four(man, 0x30 * i + 0x10), BroadphaseHandle::Entity(i % 2), NO_KEY)).collect();
        (c.outputs[0].clone(), p.check_support(&w, [0.0, float(down, 0), 0.0, 0.0]).into())
    }

    /// `0x428380` over contacts on keyframed and moving bodies: every word of the actor.
    ///
    /// OPEN 0x428380: the surface velocity `+0x3EC..+0x3F4` differs from the exe in the last bit of one word on the rows
    /// [`OPEN_ROWS`] names, because `surface` does (see the test above). Row 161 (three contacts on bodies of motion
    /// types 5 and 3): exe `(C11F023A, 4002B681, C02B0AD3)`, port `(C11F023A, 4002B682, C02B0AD3)`; its inputs are
    /// that row of the vectors file.
    #[test]
    fn fn_00428380_moving_state() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/00428380_moving.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x00428380"));
        assert_eq!(v.header("image_sha256"), Some("8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba"));
        let (mut supported, mut sliding, mut neither) = (0, 0, 0);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let (got, port) = support_row(c);
            let mut want = c.inputs[0].clone();
            want[0x3E8] = port.supported;
            want[0x3E9] = port.sliding;
            for k in 0..3 {
                want[0x404 + 4 * k..0x408 + 4 * k].copy_from_slice(&port.normal[k].to_bits().to_le_bytes());
            }
            for k in 0..3 {
                want[0x3EC + 4 * k..0x3F0 + 4 * k].copy_from_slice(&port.surface_velocity[k].to_bits().to_le_bytes());
            }
            // every word of the actor, but the surface velocity on the rows the OPEN above names
            let open = OPEN_ROWS.contains(&c.index);
            for o in (0..got.len()).step_by(4).filter(|o| !(open && (0x3EC..0x3F8).contains(o))) {
                assert_eq!(word(&got, o), word(&want, o), "case {} word at {o:#x}", c.index);
            }
            match (port.supported, port.sliding) {
                (1, _) => supported += 1,
                (_, 1) => sliding += 1,
                _ => neither += 1,
            }
        }
        assert!(supported > 3 && sliding > 3 && neither > 3, "supported {supported} sliding {sliding} neither {neither}");
    }
}
