//! The game's world shape cast as the car's sphere cast `0x44CE10` runs it: the core `0x414CD0` (its prologue
//! stolen into the SecuROM VM: slot `0x2450000`, `0x56EC38` in the mid-mission capture: `sub esp, 0x1C4; jmp
//! 0x414CDC`), the cast's set-up `0x415390`, the extents and the clip `0x4150E0`, `hkpWorldLinearCaster`
//! `0x416810` over the broadphase's castAabb, the per-handle cast `0x8BF1B0` with the stack filter's world slot
//! `0x724F10`, the agents' linearCasts the captured worlds reach but the MOPP's (the convex pairs' `0x8CF700`,
//! the list's `0x8ACFB0` / `0x8AC740` with the flip collector `0x8CDF90` and the stack filter's collection slot
//! `0x724FB0`; a list's MOPP child, `0x8AA780` → `0x8C82C0`, is a named error), the game cast collector (vtable `0xBA8B3C`, addCdPoint
//! `0x412EC0`) over `hkpClosestCdPointCollector` `0x8BF4D0`, and the record `0x414610`.
//!
//! Sources: the notes page
//! [`havok_contact/n12_world_raycast/README.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n12_world_raycast/README.md)
//! §16.11 to §16.13, each function read in the listing of the unpacked exe at the addresses given. Gated by
//! `world_cast_gate_n12`'s G10b, which executes `0x414CD0` with `0x44CE10`'s arguments on both captures'
//! worlds. Its own home because the world's getPenetrations ([`super::penetrations`]) and ray cast
//! ([`super::raycast`]) are other routes over other agent slots.

use super::body::{d3dx_matrix_rotation_quaternion, d3dx_quaternion_normalize, matrix_to_transform, IDENTITY_TRANSFORM};
use super::broadphase::Broadphase;
use super::convex_agent::{get_closest_points, linear_cast, CastCollector, CastPoint, LinearCastInput, ShapeB};
use super::dispatch::{agent2_record, agent2_type};
use super::input::AgentConfig;
use super::narrowphase::CdShape;
use super::penetrations::Side;
use super::raycast::{clip_segment, record_point_fraction, Collidable, NO_KEY};
use super::shape::{ChildShape, Convex, ConvexShape, Transform, Vec4};
use super::sphere_agent::sphere_triangle_closest_points;
use super::sse;
use super::x87::{fadd, fmul, fsqrt, fsub, ld, st};
use std::fmt::Debug;
use std::hash::Hash;

/// f32 `[0xBEAAC0]` = FLT_EPSILON: the cast input's maxExtraPenetration and startPointTolerance (`0x4154A3`).
const CAST_EPSILON: f32 = f32::from_bits(0x3400_0000);
/// f32 `[0xBEAB40]` (bits `0x7F7FFFEE`): a fresh collector's earlyOut (`0x416E70`, the flip collectors
/// `0x8ACFFE` / `0x8BEB9E`).
const FRESH_EARLY_OUT: u32 = 0x7F7F_FFEE;
/// f32 `[0xBBB99C]` = 0.5.
const HALF: f32 = 0.5;
/// f32 `[0xB9B664]` = 1.0 with the identity at `0xBF65A0`: the tolerance of the cast shape's own AABB that
/// `0x4150E0` draws the extents in by (`0x415111` `fld1`).
const OWN_AABB_TOLERANCE: f32 = 1.0;
/// The most ignore keys the game cast collector holds: `0x4D6830` (the VM step of `0x416D60`) stores
/// min(count, 0x40) at `+0x140` and copies that many keys.
pub const CAST_IGNORE_KEYS: usize = 64;

/// The agents' linearCast functions the port runs ([`super::dispatch::AGENT2_RECORDS`] `+0x0C`).
const LINEAR_CAST_CONVEX: u32 = 0x8CF700;
const LINEAR_CAST_SHAPE_LIST: u32 = 0x8ACFB0;
const LINEAR_CAST_LIST: u32 = 0x8AC740;
/// Agent #13's flip adapter (a MOPP A against a convex B): the [`Flip`] collector round `0x8C82C0(b, a)`.
const LINEAR_CAST_MOPP_SHAPE_FLIPPED: u32 = 0x8AA780;
/// The getClosestPoints `0x8CF700` asks for each pair ([`super::dispatch::AGENT2_RECORDS`] `+0x08`).
const CLOSEST_CONVEX: u32 = 0x8CEB30;
const CLOSEST_SPHERE_TRIANGLE: u32 = 0x8B4810;

/// The cast as `0x44CE10` gives `0x414CD0`: the shape (the car's sphere `0x8A92B0`), its start position and
/// rotation (the third argument's struct: position `+0x00`, quaternion `+0x10`), the end (`*EDX`) and the layer
/// mask (the fifth argument).
#[derive(Clone, Copy, Debug)]
pub struct WorldShapeCast<'a> {
    pub shape: &'a Convex,
    pub position: [f32; 3],
    pub rotation: [f32; 4],
    pub end: [f32; 3],
    pub layer_mask: u32,
}

/// The record `0x414610` writes for a hit: the normal (`+0x00`), the point (`+0x0C`), the fraction (`+0x1C`)
/// and the root collidable whose owner (`+0x20`) and `0x2001` link (`+0x18`) the record holds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldShapeCastHit<H> {
    pub normal: [f32; 3],
    pub point: [f32; 3],
    pub fraction: f32,
    pub root: H,
}

/// What `0x412EC0` finds on a point's root collidable (`root + (i8)[root + 0x10]`, `0x407BC0`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CastOwner {
    /// The object holds property `0x2005`: the point is refused (`0x412F03`).
    Property2005,
    /// The `0x2001` link, with the guid (`+0x10`) of its owner object (`+0x40`; `None` for 0).
    Link(Option<u32>),
    /// No `0x2001` link: retail reads `[0 + 0x40]` (`0x412F1C`).
    NoLink,
}

/// One point the game cast collector was handed (`0x412EC0`'s event): the point, the root of cdBodyB, cdBodyB's
/// key, and whether cdBodyA's root is the cast's collidable.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CastEvent<H> {
    pub point: CastPoint,
    pub root_b: H,
    pub key_b: u32,
    pub a_is_cast: bool,
}

/// The point `hkpClosestCdPointCollector` holds (`+0x10` position, `+0x20` normal with the distance in w,
/// `+0x30` / `+0x34` cdBodyA's root and key, `+0x38` / `+0x3C` cdBodyB's).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClosestCastPoint<H> {
    pub position: Vec4,
    pub normal: Vec4,
    pub key_a: u32,
    pub root_b: H,
    pub key_b: u32,
}

/// The game cast collector (vtable `0xBA8B3C`) as `0x414CD0` builds it with `0x416E70`: earlyOut `+0x04`, the
/// closest point (`0x8BF4D0`'s fields), the ignore keys (`+0x40`, count `+0x140`) and the any-hit byte
/// (`+0x144`). The flag bits `+0x160` (the `0x2003` and type tests of `0x412F47`, `0x412F7E`) are cleared by the
/// constructor and set by no caller of `0x414CD0`'s route, so they are not here. `events` records each point
/// it is handed when asked (a diagnostic).
pub struct GameCastCollector<'a, H> {
    pub early_out: f32,
    pub closest: Option<ClosestCastPoint<H>>,
    pub events: Option<Vec<CastEvent<H>>>,
    ignore: &'a [u32],
    any_hit: bool,
    owner: &'a dyn Fn(H) -> CastOwner,
}

impl<'a, H> GameCastCollector<'a, H> {
    /// `0x416E70` with `ignore` (the first [`CAST_IGNORE_KEYS`] kept, as `0x4D6830` clamps the count) and the
    /// any-hit byte `0x414CD0` stores (`0x414DB7`).
    pub fn new(ignore: &'a [u32], any_hit: bool, owner: &'a dyn Fn(H) -> CastOwner, record_events: bool) -> GameCastCollector<'a, H> {
        let ignore = &ignore[..ignore.len().min(CAST_IGNORE_KEYS)];
        GameCastCollector { early_out: f32::from_bits(FRESH_EARLY_OUT), closest: None, events: record_events.then(Vec::new), ignore, any_hit, owner }
    }
}

/// Which root collidable a cast body's chain ends at, with its collisionFilterInfo (`+0x1C`).
type Root<H> = (Side<H>, u32);

/// One `hkpCdBody` of the cast: shape, key (`+0x04`), transform (`+0x08`, the root's for each child), parent
/// (`+0x0C`), and for a root collidable which one it is.
struct Body<'a, H> {
    shape: CdShape<'a>,
    key: u32,
    transform: Transform,
    parent: Option<&'a Body<'a, H>>,
    root: Option<Root<H>>,
}

impl<H: Copy> Body<'_, H> {
    fn top(&self) -> Root<H> {
        let mut b = self;
        while let Some(p) = b.parent {
            b = p;
        }
        b.root.unwrap_or_else(|| panic!("a cdBody chain whose top has no root collidable"))
    }
}

/// A collector of the cast's points with the two cdBodies of each (`hkpCdPointCollector`, addCdPoint).
trait PointSink<H> {
    fn early_out(&self) -> f32;
    fn add(&mut self, p: &CastPoint, a: &Body<H>, b: &Body<H>) -> Result<(), String>;
}

impl<H: Copy> PointSink<H> for GameCastCollector<'_, H> {
    fn early_out(&self) -> f32 {
        self.early_out
    }

    /// `0x412EC0(event)`, `ret 4`:
    /// - the root of cdBodyB (`+0x24` up `+0xC`); its object holding `0x2005` refuses the point (`0x412F03`);
    ///   an owner of the `0x2001` link (`[link + 0x40]`) whose guid (`+0x10`) is an ignore key refuses it
    ///   (`0x412F36`..`0x412F45`); no link is an error (retail reads `[0 + 0x40]`, `0x412F1C`);
    /// - `0x8BF4D0`: the point replaces the held one when there is none (`+0x30` = 0) or when the held distance
    ///   is above its distance (`fcompp; test ah, 0x41`: not on equal or unordered), copying position, normal,
    ///   both roots and keys, and earlyOut = its distance;
    /// - then, whether `0x8BF4D0` took it or not, earlyOut = 0.0 with the any-hit byte set (`0x413006`), else
    ///   the point's distance (`0x413017`).
    fn add(&mut self, p: &CastPoint, a: &Body<H>, b: &Body<H>) -> Result<(), String> {
        let (Side::World(root_b), _) = b.top() else {
            return Err("0x412EC9: cdBodyB's root is the cast's own collidable".into());
        };
        let a_is_cast = matches!(a.top().0, Side::Query);
        if let Some(ev) = &mut self.events {
            ev.push(CastEvent { point: *p, root_b, key_b: b.key, a_is_cast });
        }
        if !a_is_cast {
            return Err("0x8BF519: cdBodyA's root is not the cast's collidable".into());
        }
        match (self.owner)(root_b) {
            CastOwner::Property2005 => return Ok(()),
            CastOwner::NoLink => return Err("0x412F1C: a root collidable without a 0x2001 link: retail reads [0 + 0x40]".into()),
            CastOwner::Link(Some(g)) if self.ignore.contains(&g) => return Ok(()),
            CastOwner::Link(_) => {}
        }
        let take = match &self.closest {
            None => true,
            Some(c) => c.normal[3] > p.normal[3],
        };
        if take {
            self.closest = Some(ClosestCastPoint { position: p.position, normal: p.normal, key_a: a.key, root_b, key_b: b.key });
        }
        self.early_out = if self.any_hit { 0.0 } else { p.normal[3] };
        Ok(())
    }
}

/// The flip collector (vtable `0xB57090`) of the swapping adapters `0x8ACFB0` / `0x8BEB50`: earlyOut `+0x04`
/// (fresh, `[0xBEAB40]`), the path of the input the adapter was given (`+0x10`) and the inner collector
/// (`+0x20`).
struct Flip<'c, H> {
    early_out: f32,
    path: Vec4,
    parent: &'c mut dyn PointSink<H>,
}

impl<H: Copy> PointSink<H> for Flip<'_, H> {
    fn early_out(&self) -> f32 {
        self.early_out
    }

    /// `0x8CDF90(event)`: with f the point's distance (`+0x1C`), the position moved along the path,
    /// f32(path·f + position) per lane on the x87 stack (w: f·path.w + position.w), the normal negated
    /// (`fchs`) with w = f, and the two cdBodies swapped; the inner collector's addCdPoint, then earlyOut =
    /// the inner collector's (`0x8CE01C`).
    fn add(&mut self, p: &CastPoint, a: &Body<H>, b: &Body<H>) -> Result<(), String> {
        let f = ld(p.normal[3]);
        let mut q = *p;
        for k in 0..3 {
            q.position[k] = st(fadd(fmul(ld(self.path[k]), f), ld(p.position[k])));
            q.normal[k] = -p.normal[k];
        }
        q.position[3] = st(fadd(fmul(f, ld(self.path[3])), ld(p.position[3])));
        self.parent.add(&q, b, a)?;
        self.early_out = self.parent.early_out();
        Ok(())
    }
}

/// A [`PointSink`] with the two cdBodies of one convex pair, as `0x8CF700`'s cast collector.
struct Bound<'c, 'b, H> {
    sink: &'c mut dyn PointSink<H>,
    a: &'c Body<'b, H>,
    b: &'c Body<'b, H>,
}

impl<H: Copy> CastCollector for Bound<'_, '_, H> {
    fn early_out(&self) -> f32 {
        self.sink.early_out()
    }

    fn add_cd_point(&mut self, point: &CastPoint) -> Result<(), String> {
        self.sink.add(point, self.a, self.b)
    }
}

/// The input an adapter hands its worker: a copy (`rep movsd`, 0x70 bytes) with the path negated (`fchs`).
fn negated(input: &LinearCastInput) -> LinearCastInput {
    let mut i = *input;
    i.path = input.path.map(|x| -x);
    i
}

/// The linearCast of (a, b): `[dispatcher + 0x9AC + 0x14·t]` with t = the agent2 table's
/// `[dispatcher + 0x1A0 + 32·a.type + b.type]` (`0x8BF1E4`..`0x8BF212`; the workers' `0x8AC7EE`..,
/// `0x8C7718`..), called `fn(a, b, input, castCollector, startCollector = 0)`:
/// - `0x8CF700` ([`linear_cast`]) with the pair's getClosestPoints: #29's `0x8CEB30` ([`get_closest_points`])
///   or #35's `0x8B4810` ([`sphere_triangle_closest_points`]);
/// - `0x8ACFB0`: a [`Flip`] round the collector and `0x8AC740(b, a)` ([`list_linear_cast`]) with the path
///   negated; `0x8AC740`: the worker as given.
///
/// Every other linearCast is an error naming it. A list's MOPP child against the sphere is agent #13, whose
/// `0x8AA780` (the same flip adapter) calls `0x8C82C0(sphere, MOPP)`, the MOPP linear-cast machine `0x92A0C0`
/// / `0x928E00`, which is not ported: the captures' lists hold MOPP children (`work/census_*.tsv`), so the
/// car's cast reaches it, and G10b marks the rows that do. The captures reach no other unported linearCast:
/// #14's `0x8C82C0` directly needs a MOPP root, which neither capture holds, and the symmetric convex adapter
/// `0x8BCDD0` is the linearCast of no (child, sphere) or (sphere, leaf) pair of the shape types they hold.
fn linear_cast_pair<H: Copy>(a: &Body<H>, b: &Body<H>, input: &LinearCastInput, sink: &mut dyn PointSink<H>) -> Result<(), String> {
    let (ta, tb) = (a.shape.shape_type(), b.shape.shape_type());
    let t = agent2_type(ta, tb);
    let record = agent2_record(t);
    match record.linear_cast {
        LINEAR_CAST_CONVEX => {
            let closest_va = record.get_closest_points;
            let mut closest = |world_from_a: &Transform, tolerance: f32| -> Result<Option<CastPoint>, String> {
                match closest_va {
                    CLOSEST_CONVEX => {
                        let shape_a: &dyn ConvexShape = match a.shape {
                            CdShape::Convex(c) => c,
                            CdShape::Triangle(tri) => tri,
                            _ => return Err(format!("0x8CEB30 on a cdBodyA of shape type {ta}")),
                        };
                        let shape_b = match b.shape {
                            CdShape::Convex(c) => ShapeB::Convex(c),
                            CdShape::Triangle(tri) => ShapeB::Triangle(tri),
                            _ => return Err(format!("0x8CEB30 on a cdBodyB of shape type {tb}")),
                        };
                        Ok(get_closest_points(shape_a, shape_b, world_from_a, &b.transform, tolerance))
                    }
                    CLOSEST_SPHERE_TRIANGLE => match (a.shape, b.shape) {
                        (CdShape::Convex(Convex::Sphere(s)), CdShape::Triangle(tri)) => Ok(sphere_triangle_closest_points(s, tri, world_from_a, &b.transform, tolerance)),
                        _ => Err(format!("0x8B4810 on shape types ({ta}, {tb})")),
                    },
                    va => Err(format!("agent2 #{t} getClosestPoints 0x{va:06X} for shape types ({ta}, {tb}) is not ported")),
                }
            };
            linear_cast(input, &a.transform, &mut closest, &mut Bound { sink, a, b })
        }
        LINEAR_CAST_SHAPE_LIST => list_linear_cast(b, a, &negated(input), &mut Flip { early_out: f32::from_bits(FRESH_EARLY_OUT), path: input.path, parent: sink }),
        LINEAR_CAST_LIST => list_linear_cast(a, b, input, sink),
        LINEAR_CAST_MOPP_SHAPE_FLIPPED => Err(format!(
            "agent2 #{t} linearCast 0x8AA780 for shape types ({ta}, {tb}): its worker 0x8C82C0 runs the MOPP linear-cast machine 0x92A0C0 / 0x928E00, which is not ported"
        )),
        va => Err(format!("agent2 #{t} linearCast 0x{va:06X} for shape types ({ta}, {tb}) is not ported")),
    }
}

/// The stack filter's collection slot `0x724FB0(out, input, y, x, container, key)` (slot 1 of its `+0xC`,
/// vtable `0xBD2268`), with the child's info `child_info` (the container's getCollisionFilterInfo of the key):
/// - y's info: with y's key `0xFFFFFFFF`, the info (`+0x1C`) of its chain's root (`0x724FD9`..`0x724FEB`); any
///   other key walks y's ancestors by the dispatcher's alternate types (`0x724FF0`..`0x72503B`), which the cast
///   never asks (y is the cast's own collidable on every call): an error;
/// - its VM step (`0x725053`, slot `0x2455824` → `0x587B96`): ESI = `[this + 0xF4]` = the stack filter's
///   `+0x100`, the cast collidable, then `0x725059`;
/// - y's root the cast: the child passes when its layer (`& 31`) is 0 or its bit is set in y's info; else x's
///   root the cast: y's layer 0 or its bit set in the child's info (`0x725120`..); else refused.
fn collection_filter<H: Copy>(y: &Body<H>, x: &Body<H>, child_info: u32) -> Result<bool, String> {
    if y.key != NO_KEY {
        return Err(format!("0x724FF0: the collection filter's queried cdBody has key {:#X}, which takes the alternate-type walk (not ported)", y.key));
    }
    let (y_root, y_info) = y.top();
    let layer_pass = |layer: u32, word: u32| layer == 0 || word >> layer & 1 != 0;
    Ok(if matches!(y_root, Side::Query) {
        layer_pass(child_info & 31, y_info)
    } else if matches!(x.top().0, Side::Query) {
        layer_pass(y_info & 31, child_info)
    } else {
        false
    })
}

/// The list's linearCast `0x8AC740(x = the list's cdBody, y, input, castCollector, startCollector)`: the
/// container (x's shape vtable `+0x14`); keys from getFirstKey `0x6D5640` (0) by getNextKey `0x417600` until
/// −1, so 0..n−1; per key the collection filter `0x724FB0(input, y, x, container, key)` ([`collection_filter`]
/// with the child's info, the list container's `+0x10`); an accepted key's child cdBody {getChildShape, the key,
/// x's transform, parent x} and the linearCast of (child, y) with the same collectors (`0x8AC7DF`..`0x8AC829`).
/// isChildEnabled is not called. The earlyOut is not tested between children.
fn list_linear_cast<H: Copy>(x: &Body<H>, y: &Body<H>, input: &LinearCastInput, sink: &mut dyn PointSink<H>) -> Result<(), String> {
    let CdShape::List(list) = x.shape else {
        return Err(format!("0x8AC740 on a cdBodyA of shape type {}, which is not the game's list", x.shape.shape_type()));
    };
    if list.children.is_empty() {
        return Err("0x8AC7C0: a list without children (getFirstKey answers key 0)".into());
    }
    for (key, child) in list.children.iter().enumerate() {
        if !collection_filter(y, x, child.collision_filter_info)? {
            continue;
        }
        let shape = match &child.shape {
            ChildShape::Convex(c) => CdShape::Convex(c),
            ChildShape::Mopp(m) => CdShape::Mopp(m),
        };
        let body = Body { shape, key: key as u32, transform: x.transform, parent: Some(x), root: None };
        linear_cast_pair(&body, y, input, sink)?;
    }
    Ok(())
}

/// The car's world shape cast, `0x414CD0` as `0x44CE10` calls it, over the broadphase `bp`, each handle's
/// collidable as `collidable` gives it, with the world's agent config `config` and the game cast collector
/// `collector` (its ignore keys and any-hit byte the call's sixth to eighth arguments):
/// - `0x415390`: the rotation `0x8231D0` → `0x88D070` of D3DXMatrixRotationQuaternion(D3DXQuaternionNormalize(q))
///   with row 3 the position ([`matrix_to_transform`]), the translation the position with w 0; the cast
///   collidable `0x4076D0` {the shape, key `0xFFFFFFFF`, that transform, filterInfo = the mask}; the cast input
///   {to = (end, 0), maxExtraPenetration = startPointTolerance = [`CAST_EPSILON`]};
/// - `0x4150E0`: the broadphase's extents ([`Broadphase::extents`], `0x92F690`) drawn in on x, y and z by s =
///   |c| + f32(|max − min|·0.5) (x87, the roots `0x401740` of SSE sums), c the centre of the shape's own AABB at
///   the identity with tolerance 1.0; the reversed segment, end → translation, clipped to them in place
///   ([`clip_segment`]); a segment outside them is not cast. The start stays the transform's: the clipped
///   start goes only to `0x417030`, which at most points the collidable at `0x4174F0`'s verbatim copy of the
///   same transform (`0x4152EC`);
/// - `0x416810`: path = to − translation (SSE, four lanes), its length f32 of the root of the SSE sum
///   (z² + y²) + x² (`+0x64`); the shape's AABB at its transform with tolerance startPointTolerance, the castAabb
///   input {from = its centre, to = centre + path, half = its half extents} ([`Broadphase::cast_aabb`]);
/// - per handle `0x8BF1B0`: a NULL shape is skipped; the stack filter's world slot `0x724F10` (the filter's
///   `+0xF8` from its `+8` part is its `+0x100`, the cast collidable, so a handle passes when its layer is 0 or
///   its bit is set in the mask); the linearCast of (cast, handle) ([`linear_cast_pair`]); the collector's
///   earlyOut back to the walk;
/// - `0x414610`: no held point is no hit (AL 0; the exe resets the record with `0x416FB0`); else the held normal
///   and position, and the fraction `0x414360` ([`record_point_fraction`]) of the held distance on the unclipped
///   copies (from = the translation, to = the end, both ends the caller's), so the distance itself, a fraction
///   along the clipped path.
pub fn world_shape_cast<'s, H: Copy + Eq + Hash + Ord + Debug>(
    bp: &Broadphase<H>,
    config: &AgentConfig,
    cast: &WorldShapeCast,
    collidable: &mut dyn FnMut(H) -> Result<Collidable<'s>, String>,
    collector: &mut GameCastCollector<'_, H>,
) -> Result<Option<WorldShapeCastHit<H>>, String> {
    let mut m = d3dx_matrix_rotation_quaternion(d3dx_quaternion_normalize(cast.rotation));
    m[12..15].copy_from_slice(&cast.position);
    m[15] = 1.0;
    let transform = matrix_to_transform(&m);
    let from_user: Vec4 = [cast.position[0], cast.position[1], cast.position[2], 0.0];
    let to_user: Vec4 = [cast.end[0], cast.end[1], cast.end[2], 0.0];
    let translation: Vec4 = [transform[12], transform[13], transform[14], transform[15]];
    let cast_body = Body { shape: CdShape::Convex(cast.shape), key: NO_KEY, transform, parent: None, root: Some((Side::Query, cast.layer_mask)) };

    let (mut min, mut max) = bp.extents();
    let own = cast.shape.get_aabb(&IDENTITY_TRANSFORM, OWN_AABB_TOLERANCE);
    let c = [0, 1, 2].map(|k| sse::mul(sse::add(own.max[k], own.min[k]), HALF));
    let d = [0, 1, 2].map(|k| sse::sub(own.max[k], own.min[k]));
    let sum_sq = |v: &[f32; 3]| sse::add(sse::add(sse::mul(v[2], v[2]), sse::mul(v[1], v[1])), sse::mul(v[0], v[0]));
    let r = st(fmul(fsqrt(sum_sq(&d)), ld(HALF)));
    let s = fadd(fsqrt(sum_sq(&c)), ld(r));
    for k in 0..3 {
        min[k] = st(fadd(ld(min[k]), s));
        max[k] = st(fsub(ld(max[k]), s));
    }
    let mut to = to_user;
    let mut start = translation;
    if clip_segment(&min, &max, &mut to, &mut start) {
        let path = [0, 1, 2, 3].map(|k| sse::sub(to[k], translation[k]));
        let path_length = st(fsqrt(sse::add(sse::add(sse::mul(path[2], path[2]), sse::mul(path[1], path[1])), sse::mul(path[0], path[0]))));
        let input = LinearCastInput { tolerance: CAST_EPSILON, path, max_extra_penetration: CAST_EPSILON, cached_path_length: path_length, config: *config };
        let aabb = cast.shape.get_aabb(&transform, CAST_EPSILON);
        let centre = [0, 1, 2, 3].map(|k| sse::mul(sse::add(aabb.min[k], aabb.max[k]), HALF));
        let half = [0, 1, 2, 3].map(|k| sse::mul(sse::sub(aabb.max[k], aabb.min[k]), HALF));
        let end = [0, 1, 2, 3].map(|k| sse::add(centre[k], path[k]));
        let mut failure: Option<String> = None;
        bp.cast_aabb(centre, end, half, &mut |h| {
            if failure.is_some() {
                return 0.0;
            }
            let step = (|| -> Result<(), String> {
                let c = collidable(h)?;
                let Some(shape) = c.shape else { return Ok(()) };
                let layer = c.filter_info & 31;
                if layer != 0 && cast.layer_mask >> layer & 1 == 0 {
                    return Ok(());
                }
                let body = Body { shape: CdShape::of_root(shape), key: c.key, transform: c.motion, parent: None, root: Some((Side::World(h), c.filter_info)) };
                linear_cast_pair(&cast_body, &body, &input, collector)
            })();
            match step {
                Ok(()) => collector.early_out,
                Err(e) => {
                    failure = Some(e);
                    0.0
                }
            }
        })?;
        if let Some(e) = failure {
            return Err(e);
        }
    }
    let Some(held) = collector.closest else { return Ok(None) };
    let (_, fraction) = record_point_fraction(&translation, &to_user, held.normal[3], &from_user, &to_user);
    Ok(Some(WorldShapeCastHit { normal: [held.normal[0], held.normal[1], held.normal[2]], point: [held.position[0], held.position[1], held.position[2]], fraction, root: held.root_b }))
}
