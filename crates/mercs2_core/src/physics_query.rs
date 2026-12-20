//! `PhysicsQuery` — the collision-query seam between the sim systems and the physics impl.
//!
//! This trait is the **interface** that `mercs2_vehicle`, `mercs2_combat`, and `mercs2_anim`
//! (ragdoll) depend on, so those leaf crates compile against the *contract*, never against
//! `mercs2_physics` directly (no leaf→leaf edge; the carve rule in
//! `reimplementation_parallelization_plan.md` §4). The physics system (row 22,
//! [`docs/reverse_engineer/physics_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/physics_code_map.md)) implements it; an early impl can be backed by the
//! existing terrain-heightmap + `collision_tris` raycast we already have and later swapped for the
//! full Havok `hkpCharacterProxy` path.
//!
//! The three methods are grounded 1:1 in the shared query layer the engine exposes
//! (`physics_code_map.md` §3/§4):
//!   * [`PhysicsQuery::raycast`]        ← `hkpWorldRayCaster` / the Pangea `CastRay` API.
//!   * [`PhysicsQuery::closest_point`]  ← `LthkpWorld::getClosestPoints` (`FUN_008db880`) +
//!                                        `hkpClosestCdPointCollector`.
//!   * [`PhysicsQuery::move_character`] ← the `hkpCharacterProxy` swept-capsule controller
//!                                        (`HumanPhysics::Activate` builder `FUN_004255c0`).

use glam::Vec3;
use hecs::Entity;

/// A single ray/query hit against the physics world.
///
/// Mirrors what an `hkpRayHitCollector` / `hkpClosestCdPointCollector` yields: the world-space
/// contact point, the surface normal there, the hit distance along the ray, and — for gameplay
/// queries (AI LOS, weapon hit-tests) — the ECS entity the shape belongs to, when one is known.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RayHit {
    /// World-space hit point.
    pub point: Vec3,
    /// Unit surface normal at the hit.
    pub normal: Vec3,
    /// Distance from the ray origin to `point` (in the ray's units).
    pub distance: f32,
    /// The entity owning the struck collider, if the query resolved one. Static world geometry
    /// (MOPP / heightfield) may report `None`.
    pub entity: Option<Entity>,
}

/// The closest surface point returned by a proximity query.
///
/// Mirrors `LthkpWorld::getClosestPoints`: the nearest point on world geometry to the query point,
/// its normal, the separating distance (negative ⇒ penetrating), and the owning entity if known.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClosestPoint {
    /// Nearest world-space point on the queried geometry.
    pub point: Vec3,
    /// Unit surface normal at `point`.
    pub normal: Vec3,
    /// Separating distance; negative means the query point is inside the geometry (penetration).
    pub distance: f32,
    /// The entity owning the nearest collider, if the query resolved one.
    pub entity: Option<Entity>,
}

/// The read-only collision-query surface shared by AI, camera, weapons, vehicles, and character
/// movement. The physics system owns the implementation; sim systems take `&dyn PhysicsQuery`.
pub trait PhysicsQuery {
    /// Cast a ray from `origin` along unit `dir` for up to `max` units. Returns the nearest hit,
    /// or `None` if the ray reaches `max` unobstructed.
    ///
    /// A stand-in: its runtime implementor is a triangle soup, not the exe's world. A consumer whose exe
    /// route is the game's world ray `0x4157C0` asks [`WorldRayQuery::cast_ray`] instead; the others
    /// (wheels, foot IK, ragdoll ground) keep this until their own routes are ported.
    fn raycast(&self, origin: Vec3, dir: Vec3, max: f32) -> Option<RayHit>;

    /// Find the closest point on world geometry within `max` units of `point`. Returns `None` if
    /// nothing is within range. (`LthkpWorld::getClosestPoints` + closest-point collector.)
    fn closest_point(&self, point: Vec3, max: f32) -> Option<ClosestPoint>;

    /// Sweep a character capsule (`radius` × `height`) from `pos` by desired `delta`, resolving
    /// collisions and climbing steps up to `step` height, and return the resolved end position.
    /// This is the `hkpCharacterProxy` swept-capsule move (slope/step limits + ground/air/jump
    /// state machine); the returned `Vec3` is the post-collision position for `pos`.
    fn move_character(&self, pos: Vec3, delta: Vec3, radius: f32, height: f32, step: f32) -> Vec3;
}

/// The game's world ray as its callers ask it (`0x4157C0`; the notes page
/// [`havok_contact/n12_world_raycast/README.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n12_world_raycast/README.md)
/// §1 and §16.9): the segment from → to, the layer mask (a body passes when its layer is 0 or its bit is
/// set), the owners to ignore (their guids; at most 64) and the any-hit byte (stop at the first hit the
/// collector is handed).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldRay<'a> {
    pub from: Vec3,
    pub to: Vec3,
    pub layer_mask: u32,
    pub ignore: &'a [u32],
    pub any_hit: bool,
}

/// The game's ray record (`0x414530`, `0x2C` bytes) of a hit: the point, the normal, the fraction along the
/// caller's own segment, the struck body's owner (its link's `+0x40`: guid, owner kind and merge flag), the
/// struck link's place in its owner's list (link `+0x54`), the surface (`+0x24`: two u16) with its byte 4
/// (`+0x28`), and the raw shape keys the collector holds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldRayHit {
    pub point: Vec3,
    pub normal: Vec3,
    pub fraction: f32,
    pub owner_guid: u32,
    pub owner_kind: i32,
    pub owner_flag_15: bool,
    /// Link `+0x54` of the struck body's `0x2001` link (record `+0x18`): its index in its owner's list
    /// (`owner + 0x4C`), which `0x430D00` writes after every insert and removal. The bullet consumer
    /// `0x5305E0` reads it at `0x530A97`.
    pub link_index: u32,
    pub surface: [u16; 2],
    /// Record `+0x28`: the surface's byte 4 (`0x40E240`'s DL argument; `0x414530` passes 0). The record's
    /// `+0x29` is a byte nobody writes and is not carried.
    pub surface_flag: u8,
    pub shape_keys: [u32; 8],
}

/// The game's world ray over the world the exe casts it in. An unported shape or a body without its link
/// is an error, never a miss.
pub trait WorldRayQuery {
    fn cast_ray(&self, ray: &WorldRay) -> Result<Option<WorldRayHit>, String>;
}

/// The game's box query as its callers ask it (`0x404630`; the notes page's §16.10): the box's full extents
/// (`*ECX`), the D3DX world matrix it sits at (`*EAX`: row-major, rotation rows 0..2, translation row 3) and
/// the layer mask (the third argument's u32; 0 leaves the world's filter alone and queries as layer 0).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldBox {
    pub size: Vec3,
    pub matrix: [[f32; 4]; 4],
    pub layer_mask: u32,
}

/// An owner the box query appended to its caller's list: the struck object's userData, the game object
/// (its guid `+0x10` and the kind its vtable `+0xE0` answers; the link's `+0x40` owner).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BoxOwner {
    pub guid: u32,
    pub kind: i32,
}

/// What the box query leaves: its list's owners in first-seen order (no duplicates, none for an object
/// without an owner), and its return, the raw count of the collector's pairs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoxPenetrations {
    pub owners: Vec<BoxOwner>,
    pub pairs: u32,
}

/// The game's box query over the world the exe queries. `&mut` because the query's rewrite of the world's
/// group filter for a nonzero mask stays in the filter, as the exe leaves it (`0x403EC0` restores nothing):
/// word 23 becomes (old & 1) | mask after each such query. An unported agent a query reaches is an error,
/// never a miss.
pub trait WorldBoxQuery {
    fn box_penetrations(&mut self, q: &WorldBox) -> Result<BoxPenetrations, String>;
}

/// The shape a world shape cast sweeps, as the callers of the cast core `0x414CD0` build it: the car's sphere
/// (`0x8A92B0` in `0x44CE10`), the box of `0x414E80`, the capsule of `0x6373E0` and the drop-zone probe's cylinder
/// (`0x8C2F20` in `0x415020`: its two ends, its own radius and the convex radius). The capsule is not ported.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CastShape {
    Box { half_extents: Vec3 },
    Capsule { a: Vec3, b: Vec3, radius: f32 },
    Cylinder { a: Vec3, b: Vec3, cylinder_radius: f32, radius: f32 },
    Sphere { radius: f32 },
}

/// The game's world shape cast as `0x44CE10` asks `0x414CD0` (the notes page's §16.13): the shape, its start
/// position and rotation (quaternion x, y, z, w; normalized by D3DX as the exe does), the end, the layer mask
/// (a body passes when its layer is 0 or its bit is set), the owners to ignore (their guids; the first 64 kept,
/// as `0x4D6830` clamps) and the any-hit byte (keep the first accepted point instead of the closest).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldShapeCast<'a> {
    pub shape: CastShape,
    pub position: Vec3,
    pub rotation: [f32; 4],
    pub end: Vec3,
    pub layer_mask: u32,
    pub ignore: &'a [u32],
    pub any_hit: bool,
}

/// The record `0x414610` writes for a hit: the normal, the point, the fraction (the held point's distance: a
/// fraction along the path clipped to the broadphase's extents), the struck object's owner guid (its `0x2001`
/// link's `+0x40`, 0 when the link has none), and the struck rigid body's Havok handle (`None` for a phantom),
/// whose properties the caller may read.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShapeCastHit {
    pub normal: Vec3,
    pub point: Vec3,
    pub fraction: f32,
    pub owner_guid: u32,
    pub body: Option<usize>,
}

/// The game's world shape cast over the world the exe casts in. An unported shape or agent, or a struck body
/// without its link, is an error, never a miss.
pub trait WorldShapeCastQuery {
    fn shape_cast(&self, cast: &WorldShapeCast) -> Result<Option<ShapeCastHit>, String>;
}
