//! The world's penetration query and the game's box query over it: `hkpWorld::getPenetrations`
//! `0x8DBA60` with the all-pairs collector `0x8A90D0`, the agents' getPenetrations dispatch by the
//! dispatcher's agent2 records, and the game's box query `0x404630` (body `0x40463C`) with its core
//! `0x403EC0` (capture slot `0x45FB80`).
//!
//! Sources: the notes page
//! [`havok_contact/n12_world_raycast/README.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n12_world_raycast/README.md)
//! §16.10, each function read in the listings at the addresses given. The world casts' sibling: the
//! world ray cast is [`super::raycast`]'s; the agents' own getPenetrations bodies are beside their
//! ports ([`super::convex_agent::get_penetrations`], [`super::narrowphase::list_penetrations`],
//! [`super::narrowphase::mopp_penetrations`]).
//!
//! The collector `0x8A90D0` never sets its early-out byte (`+4`, 0 from its constructor), and the
//! adapters of the flipped agents copy only that byte back, so the early-out tests after each agent
//! call (`0x8DBBC3`, `0x8ACA4C`, `0x8C7B7A`) never stop a loop; they are not modelled.

use super::body::{matrix_to_transform, Matrix};
use super::broadphase::Broadphase;
use super::convex_agent::{get_penetrations as convex_penetrations, ShapeB};
use super::dispatch::{agent2_record, agent2_type};
use super::narrowphase::{list_penetrations, mopp_penetrations, CdShape, GroupFilter};
use super::raycast::{box_query_filter, Collidable, BOX_QUERY_FILTER_INFO, NO_KEY};
use super::shape::{BoxShape, Convex, ConvexShape, Transform};
use super::sphere_agent::{sphere_capsule_penetrates, sphere_sphere_penetrates};
use super::sse;
use super::x87::{ld, st};
use std::fmt::Debug;
use std::hash::Hash;

/// `f64 [0xBEA940]` = 0.5: the factor `0x8DBA60` takes off the input's tolerance for the query's own
/// AABB (`0x8DBABF`..`0x8DBAD2`).
const HALF: f64 = 0.5;
/// f32 `[0xBBB99C]` = 0.5: the box query's half extents are its size times this (`0x40466A`, `mulss`).
const HALF_SIZE: f32 = 0.5;
/// f32 `[0xCDB0FC]` = 0.05: the box query's convex radius (`0x404685`).
const BOX_RADIUS: f32 = f32::from_bits(0x3D4C_CCCD);

/// The getPenetrations functions of the agent2 records ([`super::dispatch::AGENT2_RECORDS`]) that the
/// port runs.
const GET_PENETRATIONS_CONVEX: u32 = 0x8CE990;
const GET_PENETRATIONS_SHAPE_LIST: u32 = 0x8ACF30;
const GET_PENETRATIONS_LIST: u32 = 0x8AC970;
const GET_PENETRATIONS_MOPP: u32 = 0x8C79E0;
const GET_PENETRATIONS_MOPP_SHAPE: u32 = 0x8BEAD0;
const GET_PENETRATIONS_SPHERE_CAPSULE: u32 = 0x8B28D0;
const GET_PENETRATIONS_SPHERE_SPHERE: u32 = 0x8B2040;

/// Which root collidable a cdBody chain ends at: the query's own collidable, or a handle's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side<H> {
    Query,
    World(H),
}

/// One entry of the collector `0x8A90D0` (0x10 bytes): the root of cdBodyA's chain and cdBodyA's own
/// shape key, then the same of cdBodyB (each root by the walk up `+0xC` until 0; each key the given
/// cdBody's `+4`, not the root's).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PenetrationPair<H> {
    pub a: Side<H>,
    pub key_a: u32,
    pub b: Side<H>,
    pub key_b: u32,
}

/// One `hkpCdBody` of a penetration query: the shape (`+0x00`), its key (`+0x04`), its transform
/// (`+0x08`, the root's for every child), its parent (`+0x0C`), and for a root collidable which one it
/// is and its collisionFilterInfo (`+0x1C`).
pub(crate) struct PenBody<'a, H> {
    pub(super) shape: CdShape<'a>,
    pub(super) key: u32,
    pub(super) transform: Transform,
    pub(super) parent: Option<&'a PenBody<'a, H>>,
    pub(super) root: Option<(Side<H>, u32)>,
}

impl<H: Copy> PenBody<'_, H> {
    /// The root collidable at the top of the chain.
    fn root_side(&self) -> Side<H> {
        let mut b = self;
        while let Some(p) = b.parent {
            b = p;
        }
        b.root.map(|(s, _)| s).unwrap_or_else(|| panic!("a cdBody chain whose top has no root collidable"))
    }

    /// The info the collection filter `0x6AF110` takes for the queried cdBody (its third argument):
    /// `[body + 0x1C]` when it has no parent (`0x6AF12C`..`0x6AF135`). With a parent it walks the
    /// ancestors by the dispatcher's alternate-type words (`0x6AF14E`..`0x6AF195`), which no box query
    /// reaches (the queried cdBody is the query's own collidable at every level): an error here.
    pub(super) fn query_filter_info(&self) -> Result<u32, String> {
        match (self.parent, self.root) {
            (None, Some((_, info))) => Ok(info),
            _ => Err("0x6AF110: the queried cdBody has a parent, which takes the ancestor walk 0x6AF14E..0x6AF195 (not ported)".to_string()),
        }
    }
}

/// What the agents read of the query's collision input (`[world + 0x6C]`) and the world's filter.
pub(crate) struct PenInput<'a> {
    /// `+0x04` tolerance.
    pub(crate) tolerance: f32,
    /// The group filter: the world's `+0x70` and the input's collection filter `+0x08` (`F + 0xC`).
    pub(crate) filter: &'a GroupFilter,
}

/// The collector `0x8A90D0` (vtable `0xBA8940`) the query gathers its pairs in, unbounded (the array
/// doubles, `0x88CF20`).
pub(crate) struct Collector<H> {
    pub(crate) pairs: Vec<PenetrationPair<H>>,
}

impl<H: Copy> Collector<H> {
    /// addCdBodyPair(a, b) `0x8A90D0`, through `flip` adapters: each adapter (vtable `0xB5709C`, slot 1
    /// `0x8CE030`) hands its inner collector (b, a), so an odd count of them swaps the pair.
    pub(super) fn add(&mut self, a: &PenBody<H>, b: &PenBody<H>, flip: bool) {
        let (a, b) = if flip { (b, a) } else { (a, b) };
        self.pairs.push(PenetrationPair { a: a.root_side(), key_a: a.key, b: b.root_side(), key_b: b.key });
    }
}

/// A cdBody's shape as the convex agent's A: a convex shape or a triangle.
fn convex_a<'s>(s: &CdShape<'s>) -> Result<&'s dyn ConvexShape, String> {
    match *s {
        CdShape::Convex(c) => Ok(c),
        CdShape::Triangle(t) => Ok(t),
        CdShape::List(_) | CdShape::Mopp(_) => Err(format!("0x8CE990 on a cdBodyA of shape type {}, which has no convex virtuals", s.shape_type())),
    }
}

/// A cdBody's shape as the convex agent's B.
fn convex_b<'s>(s: &CdShape<'s>) -> Result<ShapeB<'s>, String> {
    match *s {
        CdShape::Convex(c) => Ok(ShapeB::Convex(c)),
        CdShape::Triangle(t) => Ok(ShapeB::Triangle(t)),
        CdShape::List(_) | CdShape::Mopp(_) => Err(format!("0x8CE990 on a cdBodyB of shape type {}, which has no convex virtuals", s.shape_type())),
    }
}

/// The getPenetrations of (a, b): `[dispatcher + 0x9A4 + 0x14·t]` with t = the agent2 table's
/// `[dispatcher + 0x1A0 + 32·a.type + b.type]` (`0x8DBB78`..`0x8DBBA4`; the workers' `0x8ACA2F`..,
/// `0x8C7B5C`..), called `fn(a, b, input, collector)`:
/// - `0x8CE990` (#29): [`convex_penetrations`], a penetrating pair handed to the collector as (a, b);
/// - `0x8ACF30` (#16, #19) and `0x8BEAD0` (#5, #8, #11, #13, #45): an adapter round the collector and
///   the worker with the arguments swapped, `0x8AC970(b, a)` ([`list_penetrations`]) and
///   `0x8C79E0(b, a)` ([`mopp_penetrations`]);
/// - `0x8AC970` (#17, #18) and `0x8C79E0` (#6, #7, #9, #10, #12, #14, #15, #46): the workers as given;
/// - `0x8B28D0` (#33, sphere against capsule): [`sphere_capsule_penetrates`], the pair handed on as (a, b);
/// - `0x8B2040` (#31, sphere against sphere): [`sphere_sphere_penetrates`], the pair handed on as (a, b).
///
/// Every other record's function is not ported: box vs box `0x8B1BA0` (#30), the transform shape's
/// `0x8ADF00` / `0x8ADB10` (#25, #26), the sphere's other pairs (#32, #34..#40) and the rest are an
/// error naming it. The captures' world census (`20261021_chris-jacobs-mid-mission`,
/// `20261103_new-game-first-mission-start`: the notes page §16.10) holds no bare box, no transform shape and
/// no sphere, so a box query on captured state does not reach them. The melee queries in the original
/// (`runs/melee/hero_bash_agents/1219_214752`, every getPenetrations hooked) run only #33 (the target sphere
/// on the two men's capsules) and #29 (the bash boxes on the same).
pub(super) fn dispatch<H: Copy>(a: &PenBody<H>, b: &PenBody<H>, input: &PenInput, out: &mut Collector<H>, flip: bool) -> Result<(), String> {
    let (ta, tb) = (a.shape.shape_type(), b.shape.shape_type());
    let t = agent2_type(ta, tb);
    match agent2_record(t).get_penetrations {
        GET_PENETRATIONS_CONVEX => {
            if convex_penetrations(convex_a(&a.shape)?, convex_b(&b.shape)?, &a.transform, &b.transform) {
                out.add(a, b, flip);
            }
            Ok(())
        }
        GET_PENETRATIONS_SPHERE_CAPSULE => {
            let (CdShape::Convex(Convex::Sphere(s)), CdShape::Convex(Convex::Capsule(c))) = (&a.shape, &b.shape) else {
                return Err(format!("0x8B28D0 on shape types ({ta}, {tb}), not a sphere and a capsule"));
            };
            if sphere_capsule_penetrates(s, c, &a.transform, &b.transform) {
                out.add(a, b, flip);
            }
            Ok(())
        }
        GET_PENETRATIONS_SPHERE_SPHERE => {
            let (CdShape::Convex(Convex::Sphere(sa)), CdShape::Convex(Convex::Sphere(sb))) = (&a.shape, &b.shape) else {
                return Err(format!("0x8B2040 on shape types ({ta}, {tb}), not two spheres"));
            };
            if sphere_sphere_penetrates(sa, sb, &a.transform, &b.transform) {
                out.add(a, b, flip);
            }
            Ok(())
        }
        GET_PENETRATIONS_SHAPE_LIST => list_penetrations(b, a, input, out, !flip),
        GET_PENETRATIONS_LIST => list_penetrations(a, b, input, out, flip),
        GET_PENETRATIONS_MOPP => mopp_penetrations(a, b, input, out, flip),
        GET_PENETRATIONS_MOPP_SHAPE => mopp_penetrations(b, a, input, out, !flip),
        va => Err(format!("agent2 #{t} getPenetrations 0x{va:06X} for shape types ({ta}, {tb}) is not ported")),
    }
}

/// `hkpWorld::getPenetrations` `0x8DBA60(world, query, input, collector)` for a query collidable
/// `query` (not in the broadphase) over `bp`, each handle's collidable as `collidable` gives it:
/// - the query's AABB: its shape's getAabb at its transform with tolerance f32(t − t·0.5), t the input's
///   tolerance (`fld [input + 4]; fld [world input + 4]; fmul 0.5; fsubp`, both the world's input here);
/// - the broadphase's querySingleAabb ([`Broadphase::query_aabb`], vtable `+0x40` `0x930780`), its
///   handles in its order (`0x8DBB4C`..`0x8DBBD3`: the counter only counts down);
/// - per handle: its collidable (handle + (i8)`[handle + 5]`); the query itself is skipped (it is in no
///   broadphase here); the world filter `0x6AF0B0` (the filter's `+8` slot 1: the bit of the handle's
///   layer in the word of the query's) refusing skips it; so does a NULL shape; else [`dispatch`] of
///   (query, the handle's root cdBody {its key, its transform, no parent}).
pub(crate) fn world_get_penetrations<'s, H: Copy + Eq + Hash + Ord + Debug>(
    bp: &Broadphase<H>,
    query: &PenBody<H>,
    input: &PenInput,
    collidable: &mut dyn FnMut(H) -> Result<Collidable<'s>, String>,
) -> Result<Vec<PenetrationPair<H>>, String> {
    let query_info = query.query_filter_info()?;
    let tol = st(ld(input.tolerance) - ld(input.tolerance) * HALF);
    let aabb = query.shape.get_aabb(&query.transform, tol);
    let mut out = Collector { pairs: Vec::new() };
    for h in bp.query_aabb(aabb.min, aabb.max)? {
        let c = collidable(h)?;
        if !input.filter.is_collision_enabled(c.filter_info, query_info) {
            continue;
        }
        let Some(shape) = c.shape else { continue };
        let other = PenBody { shape: CdShape::of_root(shape), key: c.key, transform: c.motion, parent: None, root: Some((Side::World(h), c.filter_info)) };
        dispatch(query, &other, input, &mut out, false)?;
    }
    Ok(out.pairs)
}

/// The box query of a caller of `0x404630` (`ECX` = &size, `EAX` = &matrix, the mask the third
/// argument's dword): the box's full extents, the D3DX world matrix it sits at (row-major, the
/// translation row 3) and the layer mask.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BoxQuery {
    pub size: [f32; 3],
    pub matrix: Matrix,
    pub layer_mask: u32,
}

/// The capsule query of the one caller of `0x4047E0` (`0x533EC0`): the capsule `0x8A9D00(radius, vertexA, vertexB)` at the
/// identity-rotation transform (`0x88D070` of the quaternion `[0xBF6360]` = (0, 0, 0, 1)) whose translation is `position`
/// (`0x4047FA..0x404818`, w 0), and the layer mask `0x403EC0` takes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CapsuleQuery {
    pub vertex_a: [f32; 3],
    pub vertex_b: [f32; 3],
    pub radius: f32,
    pub position: [f32; 3],
    pub layer_mask: u32,
}

/// The game's capsule query `0x4047E0` over `bp`: the same core as [`box_query`] (`0x403EC0`, called at `0x4048B4` as
/// `0x4046C4` calls it) with a capsule for the box. The capsule's vertices have w 0 (`xorps` at `0x404862`, `0x404875`,
/// `0x404881`), its collidable `0x4076D0` {the capsule, key `0xFFFFFFFF`, the transform, no parent, filterInfo 0}. A pair
/// whose agent the port does not hold is an error naming it ([`dispatch`]), never a miss.
pub fn capsule_query<'s, H: Copy + Eq + Hash + Ord + Debug, O: PartialEq>(
    bp: &Broadphase<H>,
    filter: &mut GroupFilter,
    tolerance: f32,
    q: &CapsuleQuery,
    collidable: &mut dyn FnMut(H) -> Result<Collidable<'s>, String>,
    owner_of: &dyn Fn(H) -> Option<O>,
) -> Result<BoxQueryAnswer<H, O>, String> {
    let identity: Matrix = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, q.position[0], q.position[1], q.position[2], 1.0];
    let transform = matrix_to_transform(&identity);
    let convex = super::shape::Convex::Capsule(super::shape::CapsuleShape {
        radius: q.radius,
        vertex_a: [q.vertex_a[0], q.vertex_a[1], q.vertex_a[2], 0.0],
        vertex_b: [q.vertex_b[0], q.vertex_b[1], q.vertex_b[2], 0.0],
    });
    let mut info = 0;
    if q.layer_mask != 0 {
        info = BOX_QUERY_FILTER_INFO;
        box_query_filter(filter, q.layer_mask);
    }
    let query = PenBody { shape: CdShape::Convex(&convex), key: NO_KEY, transform, parent: None, root: Some((Side::Query, info)) };
    let pairs = world_get_penetrations(bp, &query, &PenInput { tolerance, filter }, collidable)?;
    let mut owners: Vec<O> = Vec::new();
    for p in &pairs {
        let Side::World(h) = p.b else {
            return Err("0x45FCB0: a pair whose cdBodyB is the query's own collidable".to_string());
        };
        let Some(owner) = owner_of(h) else { continue };
        if !owners.contains(&owner) {
            owners.push(owner);
        }
    }
    Ok(BoxQueryAnswer { owners, pairs })
}

/// The sphere query of `0x4046E0`: the sphere's centre, its radius and the layer mask.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SphereQuery {
    pub position: [f32; 3],
    pub radius: f32,
    pub layer_mask: u32,
}

/// The game's sphere query `0x4046E0` (the melee target search `0x4CDA66`): the sphere `0x8A92B0(radius)` at the
/// identity-rotation transform (`0x88D070` of `[0xBF6360]`) whose translation is `position` (`0x4046EC`..`0x404718`, w 0), its
/// collidable `0x4076D0` and the core `0x403EC0`, as [`capsule_query`] asks it.
pub fn sphere_query<'s, H: Copy + Eq + Hash + Ord + Debug, O: PartialEq>(
    bp: &Broadphase<H>,
    filter: &mut GroupFilter,
    tolerance: f32,
    q: &SphereQuery,
    collidable: &mut dyn FnMut(H) -> Result<Collidable<'s>, String>,
    owner_of: &dyn Fn(H) -> Option<O>,
) -> Result<BoxQueryAnswer<H, O>, String> {
    let SphereQuery { position, radius, layer_mask } = *q;
    let identity: Matrix = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, position[0], position[1], position[2], 1.0];
    let transform = matrix_to_transform(&identity);
    let convex = super::shape::Convex::Sphere(super::shape::SphereShape { radius });
    let mut info = 0;
    if layer_mask != 0 {
        info = BOX_QUERY_FILTER_INFO;
        box_query_filter(filter, layer_mask);
    }
    let query = PenBody { shape: CdShape::Convex(&convex), key: NO_KEY, transform, parent: None, root: Some((Side::Query, info)) };
    let pairs = world_get_penetrations(bp, &query, &PenInput { tolerance, filter }, collidable)?;
    let mut owners: Vec<O> = Vec::new();
    for p in &pairs {
        let Side::World(h) = p.b else {
            return Err("0x45FCB0: a pair whose cdBodyB is the query's own collidable".to_string());
        };
        let Some(owner) = owner_of(h) else { continue };
        if !owners.contains(&owner) {
            owners.push(owner);
        }
    }
    Ok(BoxQueryAnswer { owners, pairs })
}

/// What `0x403EC0` leaves: the owners it appended to the caller's list (`0x4077F0`), and the collector's
/// pairs, whose count is its return (`mov eax, edi`, `0x45FD95`).
#[derive(Clone, Debug, PartialEq)]
pub struct BoxQueryAnswer<H, O> {
    pub owners: Vec<O>,
    pub pairs: Vec<PenetrationPair<H>>,
}

/// The game's box query `0x40463C` with `0x403EC0`, over `bp` and the world's group filter `filter`,
/// the input's tolerance `tolerance`, each handle's collidable as `collidable` gives it and the owner
/// (`hkpWorldObject::userData`) of a handle's object as `owner_of` does (`None` for userData 0):
/// - the transform `0x407730` of the matrix ([`matrix_to_transform`]); the box `0x8A86C0` with half
///   extents size·0.5 (`mulss`, w 0 before the constructor's min) and radius 0.05; its collidable
///   `0x4076D0` {the box, key `0xFFFFFFFF`, the transform, no parent, filterInfo 0};
/// - a nonzero mask: filterInfo = [`BOX_QUERY_FILTER_INFO`] (INFERRED: SecuROM VM step `0x45FBAC`, the
///   x360 twin's store) and the filter rewritten in place ([`box_query_filter`]), which persists;
/// - [`world_get_penetrations`] with the collector `0x8A90D0`;
/// - per pair in order (`0x45FC9E`..`0x45FD34`): the owner of cdBodyB's root (`[root + (i8)[root + 0x10]
///   + 0xC]`); a NULL owner is skipped, so is one the list holds already (a linear walk of its nodes);
///   else appended at the list's tail (`0x4077F0` → `0x567BF0`). The caller's list starts empty here (the
///   callee writes it only through the append; its zeroing is the caller's). cdBodyA's root is never
///   read; a pair whose B is the query's own collidable is an error.
pub fn box_query<'s, H: Copy + Eq + Hash + Ord + Debug, O: PartialEq>(
    bp: &Broadphase<H>,
    filter: &mut GroupFilter,
    tolerance: f32,
    q: &BoxQuery,
    collidable: &mut dyn FnMut(H) -> Result<Collidable<'s>, String>,
    owner_of: &dyn Fn(H) -> Option<O>,
) -> Result<BoxQueryAnswer<H, O>, String> {
    let transform = matrix_to_transform(&q.matrix);
    let half = [sse::mul(q.size[0], HALF_SIZE), sse::mul(q.size[1], HALF_SIZE), sse::mul(q.size[2], HALF_SIZE), 0.0];
    let shape = BoxShape::new(half, BOX_RADIUS);
    let convex = super::shape::Convex::Box(shape);
    let mut info = 0;
    if q.layer_mask != 0 {
        info = BOX_QUERY_FILTER_INFO;
        box_query_filter(filter, q.layer_mask);
    }
    let query = PenBody { shape: CdShape::Convex(&convex), key: NO_KEY, transform, parent: None, root: Some((Side::Query, info)) };
    let pairs = world_get_penetrations(bp, &query, &PenInput { tolerance, filter }, collidable)?;
    let mut owners: Vec<O> = Vec::new();
    for p in &pairs {
        let Side::World(h) = p.b else {
            return Err("0x45FCB0: a pair whose cdBodyB is the query's own collidable".to_string());
        };
        let Some(owner) = owner_of(h) else { continue };
        if !owners.contains(&owner) {
            owners.push(owner);
        }
    }
    Ok(BoxQueryAnswer { owners, pairs })
}

#[cfg(test)]
mod fn_vectors {
    use super::*;
    use crate::hkp::shape::SphereShape;
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe` (PC v1.0), the image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// The little-endian word at `off` of a captured buffer.
    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// A cdBody of the test: a sphere of radius 1 at the identity, with the given key, parent and root.
    fn body<'a>(sphere: &'a Convex, key: u32, parent: Option<&'a PenBody<'a, u32>>, root: Option<(Side<u32>, u32)>) -> PenBody<'a, u32> {
        PenBody { shape: CdShape::Convex(sphere), key, transform: [0.0f32; 16], parent, root }
    }

    /// The root handle of a pair side: the rows' roots are all `World` (the exe stores the root cdBody's address).
    fn handle(s: Side<u32>) -> u32 {
        match s {
            Side::World(h) => h,
            Side::Query => panic!("a row's root is a world collidable, not the query's own"),
        }
    }

    /// `0x8A90D0(&collector, a, b)`, thiscall: addCdBodyPair without the grow (`0x88CF20` is not reached: count < 8).
    /// Spec `tests/fn_vectors/008a90d0.yaml`: inputs `[0]` the collector {pairs, count +0xC, capacity +0x10}, `[1]` cdBody
    /// A {key +4, parent +0xC}, `[2]` cdBody B, `[3]` A's parent, `[4]` its root, `[5]` B's parent, `[6]` its root, `[7]` the
    /// pairs array. Outputs `[0]` the collector after the call (count + 1), `[1]` the pairs array after it. The rows' chains
    /// are two deep, so A's root is `[4]` (its address is `[3]`'s parent word) and B's is `[6]`. Each pair is {root of A,
    /// key of A, root of B, key of B} (the keys are the given cdBodies' `+4`, not the roots'). The port holds each root as
    /// `Side::World(address)` and must store the same pairs: the earlier ones (unchanged) and the new one.
    #[test]
    fn fn_008a90d0_add_pair() {
        const VEC: &str = include_str!("../../tests/fn_vectors/008a90d0.vec");
        let v = Vectors::parse(VEC).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x008a90d0"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        let sphere = Convex::Sphere(SphereShape { radius: 1.0 });
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let count = word(&c.inputs[0], 12) as usize;
            assert_eq!(word(&c.inputs[0], 16) & 0x3FFF_FFFF, 8, "case {}: the capacity is 8", c.index);
            assert_eq!(word(&c.outputs[0], 12), count as u32 + 1, "case {}: the count grows by one", c.index);
            // the chain tops' addresses: the parents' +0xC words (A's parent `[3]` points at its root `[4]`, B's `[5]` at `[6]`)
            let (root_a, root_b) = (word(&c.inputs[3], 12), word(&c.inputs[5], 12));
            let top_a = body(&sphere, 0, None, Some((Side::World(root_a), 0)));
            let mid_a = body(&sphere, word(&c.inputs[3], 4), Some(&top_a), None);
            let a = body(&sphere, word(&c.inputs[1], 4), Some(&mid_a), None);
            let top_b = body(&sphere, 0, None, Some((Side::World(root_b), 0)));
            let mid_b = body(&sphere, word(&c.inputs[5], 4), Some(&top_b), None);
            let b = body(&sphere, word(&c.inputs[2], 4), Some(&mid_b), None);
            let mut col: Collector<u32> = Collector { pairs: Vec::new() };
            for k in 0..count {
                let (e, p) = (16 * k, &c.inputs[7]);
                col.pairs.push(PenetrationPair {
                    a: Side::World(word(p, e)),
                    key_a: word(p, e + 4),
                    b: Side::World(word(p, e + 8)),
                    key_b: word(p, e + 12),
                });
            }
            col.add(&a, &b, false);
            assert_eq!(col.pairs.len(), count + 1, "case {}", c.index);
            for (k, p) in col.pairs.iter().enumerate() {
                let e = 16 * k;
                let got = [handle(p.a), p.key_a, handle(p.b), p.key_b];
                let exe = [word(&c.outputs[1], e), word(&c.outputs[1], e + 4), word(&c.outputs[1], e + 8), word(&c.outputs[1], e + 12)];
                assert_eq!(got, exe, "case {} pair {k}: exe and port differ", c.index);
            }
        }
    }
}
