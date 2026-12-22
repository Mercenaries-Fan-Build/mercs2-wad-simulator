//! The game's world shape cast as the car's sphere cast `0x44CE10` runs it: the core `0x414CD0` (its prologue
//! stolen into the SecuROM VM: slot `0x2450000`, `0x56EC38` in the mid-mission capture: `sub esp, 0x1C4; jmp
//! 0x414CDC`), the cast's set-up `0x415390`, the extents and the clip `0x4150E0`, `hkpWorldLinearCaster`
//! `0x416810` over the broadphase's castAabb, the per-handle cast `0x8BF1B0` with the stack filter's world slot
//! `0x724F10`, the agents' linearCasts the captured worlds reach (the convex pairs' `0x8CF700`, the list's
//! `0x8ACFB0` / `0x8AC740` with the flip collector `0x8CDF90` and the stack filter's collection slot `0x724FB0`,
//! and a list's MOPP child: `0x8AA780` → `0x8C82C0` → the AABB-cast VM `0x92A0C0` / `0x928E00`), the game cast
//! collector (vtable `0xBA8B3C`, addCdPoint `0x412EC0`) over `hkpClosestCdPointCollector` `0x8BF4D0`, and the
//! record `0x414610`.
//!
//! Sources: the notes page
//! [`havok_contact/n12_world_raycast/README.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n12_world_raycast/README.md)
//! §16.11 to §16.13, each function read in the listing of the unpacked exe at the addresses given. Gated by
//! `world_cast_gate_n12`'s G10b, which executes `0x414CD0` with `0x44CE10`'s arguments on both captures'
//! worlds. Its own home because the world's getPenetrations ([`super::penetrations`]) and ray cast
//! ([`super::raycast`]) are other routes over other agent slots.

use super::body::{d3dx_matrix_rotation_quaternion, d3dx_quaternion_normalize, matrix_to_transform, IDENTITY_TRANSFORM};
use super::broadphase::Broadphase;
use super::capsule_agent::capsule_capsule_closest_points;
use super::convex_agent::{get_closest_points, linear_cast, CastCollector, CastPoint, LinearCastInput, ShapeB};
use super::dispatch::{agent2_record, agent2_type};
use super::input::AgentConfig;
use super::narrowphase::{CdShape, GroupFilter};
use super::penetrations::Side;
use super::raycast::{clip_segment, cut_segment, record_point_fraction, Collidable, NO_KEY};
use super::shape::{a_inverse_times_b, ChildShape, Convex, ConvexShape, MoppBvTreeShape, Transform, TriangleShape, Vec4};
use super::sphere_agent::{sphere_sphere_closest_points, sphere_triangle_closest_points};
use super::sse;
use super::x87::{fadd, fdiv, fmul, fsqrt, fsub, ld, st};
use mercs2_formats::havok::MeshShape;
use mercs2_formats::mopp::{instruction, Instruction};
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
/// The symmetric convex adapter: the [`Flip`] collectors round the swapped pair's linearCast.
const LINEAR_CAST_SYMMETRIC: u32 = 0x8BCDD0;
const LINEAR_CAST_SHAPE_LIST: u32 = 0x8ACFB0;
const LINEAR_CAST_LIST: u32 = 0x8AC740;
/// Agent #13's flip adapter (a MOPP A against a convex B): the [`Flip`] collector round `0x8C82C0(b, a)`.
const LINEAR_CAST_MOPP_SHAPE_FLIPPED: u32 = 0x8AA780;
/// f64 `[0xBEA940]` = 0.5: the AABB-cast input's centre and half extents (`0x8C8353`).
const HALF_BEA940: f64 = 0.5;
/// f64 `[0xB5A728]` = 2⁻¹⁶: the AABB-cast VM's root scale per codeInfo unit (`0x92A141`).
const MOPP_ROOT_SCALE: f64 = 1.0 / 65536.0;
/// f64 `[0xBEA9F8]` = 3.0: the root frame's diagonal extent factor (`0x92A188`).
const DIAGONAL_EXTENT_FACTOR: f64 = 3.0;
/// f64 `[0xBEA990]` = 1.0: the one-plane split's gap between its two planes (`0x9291C6`).
const ONE_PLANE_GAP: f64 = 1.0;
/// f64 `[0xBEA968]` = 0.0: the split clips' product tests (`0x92937D`, `0x929420`, `0x9295D3`, `0x929672`).
const ZERO_BEA968: f64 = 0.0;
/// The collisionFilterInfo `WpMeshShape16`'s container (vtable `0xBD2404`) answers for every key: slot `+0x10` is
/// `0x811D30`, `xor eax, eax; ret 4`.
const MESH_CHILD_FILTER_INFO: u32 = 0;
/// The getClosestPoints `0x8CF700` asks for each pair ([`super::dispatch::AGENT2_RECORDS`] `+0x08`).
const CLOSEST_CONVEX: u32 = 0x8CEB30;
const CLOSEST_SPHERE_TRIANGLE: u32 = 0x8B4810;
const CLOSEST_CAPSULE_CAPSULE: u32 = 0x8B7130;
const CLOSEST_SPHERE_SPHERE: u32 = 0x8B2580;
/// The box pair's and the sphere and box's own getClosestPoints. STAND-IN: both are asked of the convex pair's
/// `0x8CEB30`, which finds the same nearest points of the same two bodies, but not bit for bit.
const CLOSEST_BOX_BOX: u32 = 0x8B1860;
const CLOSEST_SPHERE_BOX: u32 = 0x8B5D10;
/// The convex against a MOPP (#14): the worker itself, nothing flipped.
const LINEAR_CAST_MOPP: u32 = 0x8C82C0;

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

    /// The start collector's addCdPoint; nothing here is a NULL startCollector.
    fn add_start(&mut self, _p: &CastPoint, _a: &Body<H>, _b: &Body<H>) -> Result<(), String> {
        Ok(())
    }

    /// The collision input's shape-collection filter for `x`'s child of info `child_info` against `y`: the
    /// world cast's stack filter ([`collection_filter`]) unless the cast runs with another.
    fn child_passes(&self, y: &Body<H>, x: &Body<H>, child_info: u32) -> Result<bool, String>
    where
        H: Copy,
    {
        collection_filter(y, x, child_info)
    }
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

/// The flip collector (vtable `0xB57090`) of the swapping adapters `0x8ACFB0` / `0x8BEB50` / `0x8AA780`: earlyOut `+0x04`
/// (fresh, `[0xBEAB40]`), the path of the input the adapter was given (`+0x10`) and the inner collector
/// (`+0x20`).
struct Flip<'c, H> {
    early_out: f32,
    path: Vec4,
    parent: &'c mut dyn PointSink<H>,
}

impl<H> Flip<'_, H> {
    /// `0x8CDF90`'s flipped point.
    fn flipped(&self, p: &CastPoint) -> CastPoint {
        let f = ld(p.normal[3]);
        let mut q = *p;
        for k in 0..3 {
            q.position[k] = st(fadd(fmul(ld(self.path[k]), f), ld(p.position[k])));
            q.normal[k] = -p.normal[k];
        }
        q.position[3] = st(fadd(fmul(f, ld(self.path[3])), ld(p.position[3])));
        q
    }
}

impl<H: Copy> PointSink<H> for Flip<'_, H> {
    fn early_out(&self) -> f32 {
        self.early_out
    }

    /// The adapters put the same collector, with the same path, round the start collector
    /// (`0x8ACFB0`'s second, `0xB57090` at its frame `-0xB0`).
    fn add_start(&mut self, p: &CastPoint, a: &Body<H>, b: &Body<H>) -> Result<(), String> {
        let q = self.flipped(p);
        self.parent.add_start(&q, b, a)
    }

    fn child_passes(&self, y: &Body<H>, x: &Body<H>, child_info: u32) -> Result<bool, String> {
        self.parent.child_passes(y, x, child_info)
    }

    /// `0x8CDF90(event)`: with f the point's distance (`+0x1C`), the position moved along the path,
    /// f32(path·f + position) per lane on the x87 stack (w: f·path.w + position.w), the normal negated
    /// (`fchs`) with w = f, and the two cdBodies swapped; the inner collector's addCdPoint, then earlyOut =
    /// the inner collector's (`0x8CE01C`).
    fn add(&mut self, p: &CastPoint, a: &Body<H>, b: &Body<H>) -> Result<(), String> {
        let q = self.flipped(p);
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

    fn add_start_point(&mut self, point: &CastPoint) -> Result<(), String> {
        self.sink.add_start(point, self.a, self.b)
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
/// - `0x8CF700` ([`linear_cast`]) with the pair's getClosestPoints: #29's `0x8CEB30` ([`get_closest_points`]),
///   #31's `0x8B2580` ([`sphere_sphere_closest_points`]) or #35's `0x8B4810` ([`sphere_triangle_closest_points`]);
/// - `0x8ACFB0`: a [`Flip`] round the collector and `0x8AC740(b, a)` ([`list_linear_cast`]) with the path
///   negated; `0x8AC740`: the worker as given;
/// - `0x8AA780` (agent #13, a list's MOPP child against the sphere): with startCollector NULL (`0x8AA809`), the
///   arm at `0x8AA858`: the same [`Flip`] round the collector and `0x8C82C0(b, a)` ([`mopp_linear_cast`]) with
///   the path negated (`rep movsd` of 0x70 bytes, then `fchs` on the four lanes of `+0x50`).
///
/// - `0x8BCDD0`: the same [`Flip`] round the swapped convex pair's linearCast.
///
/// - `0x8C82C0` (#14): [`mopp_linear_cast`] as given, for a MOPP root.
///
/// Every other linearCast is an error naming it. The car's captures reach neither of the last two: they hold no MOPP
/// root, and `0x8BCDD0` is the linearCast of no (child, sphere) or
/// (sphere, leaf) pair of the shape types they hold; the character's capsule reaches it.
fn linear_cast_pair<H: Copy>(a: &Body<H>, b: &Body<H>, input: &LinearCastInput, sink: &mut dyn PointSink<H>) -> Result<(), String> {
    let (ta, tb) = (a.shape.shape_type(), b.shape.shape_type());
    let t = agent2_type(ta, tb);
    let record = agent2_record(t);
    match record.linear_cast {
        LINEAR_CAST_CONVEX => {
            let closest_va = record.get_closest_points;
            let mut closest = |world_from_a: &Transform, tolerance: f32| -> Result<Option<CastPoint>, String> {
                match closest_va {
                    CLOSEST_CONVEX | CLOSEST_BOX_BOX | CLOSEST_SPHERE_BOX => {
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
                    CLOSEST_SPHERE_SPHERE => match (a.shape, b.shape) {
                        (CdShape::Convex(Convex::Sphere(s)), CdShape::Convex(Convex::Sphere(r))) => Ok(sphere_sphere_closest_points(s, r, world_from_a, &b.transform, tolerance)),
                        _ => Err(format!("0x8B2580 on shape types ({ta}, {tb})")),
                    },
                    CLOSEST_CAPSULE_CAPSULE => match (a.shape, b.shape) {
                        (CdShape::Convex(Convex::Capsule(c)), CdShape::Convex(Convex::Capsule(d))) => Ok(capsule_capsule_closest_points(c, d, world_from_a, &b.transform, tolerance)),
                        _ => Err(format!("0x8B7130 on shape types ({ta}, {tb})")),
                    },
                    va => Err(format!("agent2 #{t} getClosestPoints 0x{va:06X} for shape types ({ta}, {tb}) is not ported")),
                }
            };
            linear_cast(input, &a.transform, &mut closest, &mut Bound { sink, a, b })
        }
        LINEAR_CAST_SYMMETRIC => linear_cast_pair(b, a, &negated(input), &mut Flip { early_out: f32::from_bits(FRESH_EARLY_OUT), path: input.path, parent: sink }),
        LINEAR_CAST_SHAPE_LIST => list_linear_cast(b, a, &negated(input), &mut Flip { early_out: f32::from_bits(FRESH_EARLY_OUT), path: input.path, parent: sink }),
        LINEAR_CAST_LIST => list_linear_cast(a, b, input, sink),
        LINEAR_CAST_MOPP => mopp_linear_cast(a, b, input, sink),
        LINEAR_CAST_MOPP_SHAPE_FLIPPED => mopp_linear_cast(b, a, &negated(input), &mut Flip { early_out: f32::from_bits(FRESH_EARLY_OUT), path: input.path, parent: sink }),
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
        if !sink.child_passes(y, x, child.collision_filter_info)? {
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

/// `0x41BC80(ECX = out, transform, v)`: v turned into the transform's frame (the transpose of its rotation), SSE
/// scalar: out_i = f32(f32(f32(T[4i+2]·v.z) + f32(T[4i+1]·v.y)) + f32(T[4i]·v.x)), w = 0.
fn into_frame(t: &Transform, v: &Vec4) -> Vec4 {
    let lane = |i: usize| sse::add(sse::add(sse::mul(t[4 * i + 2], v[2]), sse::mul(t[4 * i + 1], v[1])), sse::mul(t[4 * i], v[0]));
    [lane(0), lane(1), lane(2), 0.0]
}

/// `hkpMoppAgent::staticLinearCast` `0x8C82C0(a, b, input, castCollector, startCollector)`, a convex A against a
/// MOPP B (its timer marks at `0x8C82D5` and `0x8C847E` left out):
/// - T = `FUN_008933D0`(B's transform, A's) = B⁻¹·A ([`a_inverse_times_b`], `0x8C8301`..`0x8C8313`); A's AABB
///   at T with the input's tolerance (vtable `+0x1C`, `0x8C831D`..`0x8C8336`); the path into B's frame
///   ([`into_frame`], `0x8C8338`..`0x8C8344`);
/// - the AABB-cast input on the x87 stack (`0x8C8349`..`0x8C846E`), four lanes each: from = f32(min·0.5 +
///   max·0.5) (f64 [`HALF_BEA940`]), to = f32(path + from), half = f32(tolerance + f32(f32(max − min)·0.5));
/// - `0x92A0C0` ([`AabbCastVm::cast`]) with the input as given, the collectors and both bodies.
fn mopp_linear_cast<H: Copy>(a: &Body<H>, b: &Body<H>, input: &LinearCastInput, sink: &mut dyn PointSink<H>) -> Result<(), String> {
    let CdShape::Mopp(mopp) = b.shape else {
        return Err(format!("0x8C82C0 on a cdBodyB of shape type {}, which is not a MOPP", b.shape.shape_type()));
    };
    let a_in_b = a_inverse_times_b(&b.transform, &a.transform);
    let aabb = a.shape.get_aabb(&a_in_b, input.tolerance);
    let path = into_frame(&b.transform, &input.path);
    let from: Vec4 = std::array::from_fn(|k| st(fadd(fmul(ld(aabb.min[k]), HALF_BEA940), fmul(ld(aabb.max[k]), HALF_BEA940))));
    let to: Vec4 = std::array::from_fn(|k| st(fadd(ld(path[k]), ld(from[k]))));
    let half: Vec4 = std::array::from_fn(|k| st(fadd(ld(input.tolerance), ld(st(fmul(ld(st(fsub(ld(aabb.max[k]), ld(aabb.min[k])))), HALF_BEA940))))));
    AabbCastVm::cast(mopp, a, b, input, [from, to, half], sink)
}

/// The AABB-cast VM object `0x8C82C0` builds (`ecx` of `0x92A0C0` and `0x928E00`): `+0x10` the hkpMoppCode
/// (codeInfo `+0x10`, data `+0x20`), `+0x14` 1/codeInfo.w, `+0x18` A's shape type, `+0x1C` the cast collector's
/// earlyOut as the last terminal left it, `+0x20` the VM's fraction, `+0x24` / `+0x28` the collectors, `+0x2C`
/// the AABB-cast input (from `+0x00`, to `+0x10`, half `+0x20`, the linear-cast input `+0x30`, A `+0x34`, B
/// `+0x38`), `+0x30` the chunk mask.
struct AabbCastVm<'v, 'b, H> {
    info: [f32; 4],
    code: &'v [u8],
    mesh: &'v MeshShape,
    inv_w: f32,
    mask: u32,
    early_out: f32,
    fraction: f32,
    from: Vec4,
    to: Vec4,
    a: &'v Body<'b, H>,
    b: &'v Body<'b, H>,
    input: &'v LinearCastInput,
}

/// One invocation's frame (0x34 bytes, copied by `0x928DA0` before an invocation first changes it): `+0x00` the
/// offset, `+0x10` the half extents, `+0x20` the diagonal extent, `+0x28` the scale, `+0x2C` the primitive offset.
/// Its `+0x24` shift and `+0x30` property are written and never read by this VM.
#[derive(Clone, Copy)]
struct CastFrame {
    off: [f32; 4],
    ext: [f32; 4],
    diag: f32,
    scale: f32,
    prim: u32,
}

impl<'v, 'b, H: Copy> AabbCastVm<'v, 'b, H> {
    /// `0x92A0C0(input, castCollector, startCollector)`, `ret 0xC`, with the AABB-cast input's from, to and half
    /// extents in `aabb`:
    /// - the Havok keycode check: with the byte `0xE74B61` 0, `FUN_00A3EA60(4)` caches its answer there and 0
    ///   returns without a cast (`0x92A0C9`..`0x92A0E6`). Treated as passed: the byte holds 1 in both captures
    ///   (`20261021_chris-jacobs-mid-mission`, `20261103_new-game-first-mission-start`), as the ray VM's
    ///   `0xE78B7D` ([`super::raycast`]);
    /// - `+0x1C` = `+0x20` = 1.0, 1/w (`fld1; fdivrp`), the chunk mask (`data[0] == 0x0D`);
    /// - the root frame: offset 0, scale F(w·2⁻¹⁶) (f64 [`MOPP_ROOT_SCALE`]), extents F(half·scale) on four lanes,
    ///   the diagonal extent F(F((half.y + half.x) + half.z)·3.0) of the unscaled half extents (f64
    ///   [`DIAGONAL_EXTENT_FACTOR`], `0x92A177`..`0x92A18E`), primitive offset 0;
    /// - the root segment r[k] = F(F(from[k] − info[k])·scale), r[4+k] the same of `to`;
    /// - `0x928E00(frame, data, segment, chunk 0)` ([`Self::run`]).
    fn cast(mopp: &'v MoppBvTreeShape, a: &'v Body<'b, H>, b: &'v Body<'b, H>, input: &'v LinearCastInput, aabb: [Vec4; 3], sink: &mut dyn PointSink<H>) -> Result<(), String> {
        let [from, to, half] = aabb;
        let info = [mopp.info.offset[0], mopp.info.offset[1], mopp.info.offset[2], mopp.info.ints_per_unit];
        let mask = match mopp.code.first() {
            Some(0x0D) => u32::MAX,
            Some(_) => 0,
            None => return Err("0x92A213: the AABB-cast VM on an empty hkpMoppCode".into()),
        };
        let scale = st(fmul(ld(info[3]), MOPP_ROOT_SCALE));
        let frame = CastFrame {
            off: [0.0; 4],
            ext: half.map(|h| st(fmul(ld(h), ld(scale)))),
            diag: st(fmul(ld(st(fadd(fadd(ld(half[1]), ld(half[0])), ld(half[2])))), DIAGONAL_EXTENT_FACTOR)),
            scale,
            prim: 0,
        };
        let mut seg = [0.0f32; 8];
        for k in 0..4 {
            seg[k] = st(fmul(ld(st(fsub(ld(from[k]), ld(info[k])))), ld(scale)));
            seg[4 + k] = st(fmul(ld(st(fsub(ld(to[k]), ld(info[k])))), ld(scale)));
        }
        let mut vm = AabbCastVm { info, code: &mopp.code, mesh: &mopp.mesh, inv_w: st(fdiv(1.0, ld(info[3]))), mask, early_out: 1.0, fraction: 1.0, from, to, a, b, input };
        vm.run(sink, frame, 0, seg, 0)
    }

    /// `0x929487`..`0x92959B` / `0x9296DB`..`0x9297EB`: the segment's end moved back to the fraction f just taken
    /// from the earlyOut, from the AABB-cast input, in frame `q`: p = F(f·to + F(1 − f)·from), then
    /// F(F(F(p − info)·scale) − offset), four lanes.
    fn reclip(&self, seg: &mut [f32; 8], q: &CastFrame) {
        let f = ld(self.fraction);
        let u = ld(st(fsub(1.0, f)));
        for k in 0..4 {
            let p = st(fadd(fmul(f, ld(self.to[k])), fmul(u, ld(self.from[k]))));
            let v = st(fmul(ld(q.scale), ld(st(fsub(ld(p), ld(self.info[k]))))));
            seg[4 + k] = st(fsub(ld(v), ld(q.off[k])));
        }
    }

    /// One invocation of `0x928E00(frame, pc, segment, chunk)`, `ret 0x10`: runs until a RETURN, a terminal, a cut
    /// that leaves nothing or a pulled-back end that no longer reaches a split's second child. The split planes are
    /// the ray VM's widened by the frame's extents; a child visited first is a recursion with the same frame, the
    /// other the continuation of this invocation.
    fn run(&mut self, sink: &mut dyn PointSink<H>, mut q: CastFrame, mut pc: usize, mut seg: [f32; 8], mut chunk: u32) -> Result<(), String> {
        loop {
            let (ins, next) = instruction(self.code, pc)?;
            // A split's planes (H the inline child's upper, L the offset child's lower), the segment's coordinate
            // along its direction at the start and the end, its axis (none for a diagonal: `+0x34` = 999) and its
            // two children.
            let (h, l, vf, vt, axis, lo_pc, hi_pc) = match ins {
                Instruction::Return => return Ok(()),
                // 0x929B67: the segment moved by the byte offsets (w by 0) and scaled by m = 1 << shift; the new
                // frame's offset F(F(b + offset)·m), extents, diagonal extent and scale times m.
                Instruction::Rescale { shift, offset } => {
                    let b = [f64::from(offset[0]), f64::from(offset[1]), f64::from(offset[2]), 0.0];
                    let m = f64::from(1u32 << shift);
                    for k in 0..4 {
                        seg[k] = st(fsub(ld(seg[k]), b[k]));
                        seg[4 + k] = st(fsub(ld(seg[4 + k]), b[k]));
                    }
                    for s in &mut seg {
                        *s = st(fmul(m, ld(*s)));
                    }
                    q = CastFrame {
                        off: std::array::from_fn(|k| st(fmul(ld(st(fadd(b[k], ld(q.off[k])))), m))),
                        ext: q.ext.map(|e| st(fmul(ld(e), m))),
                        diag: st(fmul(m, ld(q.diag))),
                        scale: st(fmul(ld(q.scale), m)),
                        prim: q.prim,
                    };
                    pc = next;
                    continue;
                }
                // 0x929B06, 0x929B13, 0x929B29
                Instruction::Jump { target } => {
                    pc = target;
                    continue;
                }
                // 0x929CF7, 0x929D24, 0x929D5C
                Instruction::AddPrimitive(v) => {
                    q.prim = q.prim.wrapping_add(v);
                    pc = next;
                    continue;
                }
                Instruction::SetPrimitive(v) => {
                    q.prim = v;
                    pc = next;
                    continue;
                }
                // 0x929B48: the chunk argument rewritten.
                Instruction::JumpChunk { chunk: c } => {
                    chunk = c;
                    pc = (c as usize) << 9;
                    continue;
                }
                // 0x929D9E; 0x929DA6..0x929E20
                Instruction::ChunkHeader | Instruction::Property { .. } => {
                    pc = next;
                    continue;
                }
                // 0x929259 (0x10..0x12), 0x9291FC (0x23..0x25): L = F(hi − e), H = F(lo + e), e the axis' extent.
                Instruction::Split { axis, lo, hi, inline, offset } => {
                    let e = ld(q.ext[axis]);
                    (st(fadd(f64::from(lo), e)), st(fsub(f64::from(hi), e)), seg[axis], seg[4 + axis], Some(axis), inline, offset)
                }
                // 0x9291A0: L = F(v − e), H = F(e + F(1.0 + v)).
                Instruction::SplitOne { axis, value, inline, offset } => {
                    let v = f64::from(value);
                    let e = ld(q.ext[axis]);
                    (st(fadd(e, ld(st(fadd(ONE_PLANE_GAP, v))))), st(fsub(v, e)), seg[axis], seg[4 + axis], Some(axis), inline, offset)
                }
                // 0x928E52..0x9291A0: E = F(2·(e_a + e_b)) of the two axes the direction mixes, or the frame's
                // diagonal extent for the three-axis directions; L = F(plane(hi) − E), H = F(E + plane(lo)); the
                // direction's coordinate of the start and the end, each rounded.
                Instruction::Diagonal { op, lo, hi, inline, offset } => {
                    let [ex, ey, ez] = [0, 1, 2].map(|k| ld(q.ext[k]));
                    let twice = |s: f64| st(fadd(s, s));
                    let e = ld(match op {
                        0x13 | 0x14 => twice(fadd(ez, ey)),
                        0x15 | 0x16 => twice(fadd(ez, ex)),
                        0x17 | 0x18 => twice(fadd(ey, ex)),
                        _ => q.diag,
                    });
                    let along = |p: &[f32]| -> f32 {
                        let (x, y, z) = (ld(p[0]), ld(p[1]), ld(p[2]));
                        st(match op {
                            0x13 => fadd(z, y),
                            0x14 => fsub(y, z),
                            0x15 => fadd(z, x),
                            0x16 => fsub(x, z),
                            0x17 => fadd(y, x),
                            0x18 => fsub(x, y),
                            0x19 => fadd(fadd(y, x), z),
                            0x1A => fsub(fadd(y, x), z),
                            0x1B => fadd(fsub(x, y), z),
                            _ => fsub(fsub(x, y), z),
                        })
                    };
                    let plane = |b: u8| -> f64 {
                        let b = i32::from(b);
                        f64::from(match op {
                            0x13 | 0x15 | 0x17 => 2 * b,
                            0x14 | 0x16 | 0x18 => 2 * b - 255,
                            0x19 => 3 * b,
                            0x1A | 0x1B => 3 * (b - 0x55),
                            _ => 3 * (b - 0xAA),
                        })
                    };
                    (st(fadd(e, plane(lo))), st(fsub(plane(hi), e)), along(&seg[0..3]), along(&seg[4..7]), None, inline, offset)
                }
                // 0x9298AE (0x26..0x28) and 0x929811 (0x29..0x2B): the ray VM's cut on the bounds widened by the
                // axis' extent, lo F(b_lo − e) and hi F(b_hi + e).
                Instruction::Cut { axis, lo, hi } => {
                    let e = ld(q.ext[axis]);
                    if !cut_segment(&mut seg, axis, st(fsub(f64::from(lo), e)), st(fadd(f64::from(hi), e))) {
                        return Ok(());
                    }
                    pc = next;
                    continue;
                }
                Instruction::Cut24 { axis, lo, hi } => {
                    let bound = |v: u32| ld(st(fsub(ld(st(fmul(ld(st(fmul(f64::from(v), ld(self.inv_w)))), ld(q.scale)))), ld(q.off[axis]))));
                    let e = ld(q.ext[axis]);
                    if !cut_segment(&mut seg, axis, st(fsub(bound(lo), e)), st(fadd(bound(hi), e))) {
                        return Ok(());
                    }
                    pc = next;
                    continue;
                }
                // 0x929E86..0x929FAE: the key (mask & chunk << 8) | (prim + value); the triangle the MOPP's container
                // builds for it (getChildShape `0x725600`); the linear-cast input's collection filter `0x724FB0`
                // (input, A, B, container, key) with the container's info for the key ([`MESH_CHILD_FILTER_INFO`]),
                // whose refusal ends the invocation; the triangle's cdBody {the triangle, the key, B's transform,
                // parent B} and the linearCast of (A, triangle) with the same input and collectors; `+0x1C` = the
                // cast collector's earlyOut.
                Instruction::Terminal(v) => {
                    let key = (self.mask & (chunk << 8)) | q.prim.wrapping_add(v);
                    let triangle = TriangleShape::try_of_key(self.mesh, key)?;
                    if !collection_filter(self.a, self.b, MESH_CHILD_FILTER_INFO)? {
                        return Ok(());
                    }
                    let child = Body { shape: CdShape::Triangle(&triangle), key, transform: self.b.transform, parent: Some(self.b), root: None };
                    linear_cast_pair(self.a, &child, self.input, sink)?;
                    self.early_out = sink.early_out();
                    return Ok(());
                }
                Instruction::Invalid(op) => {
                    return Err(format!("MOPP opcode 0x{op:02x} at pc {pc}: the AABB-cast VM 0x928E00 sends it to its error handler 0x929E25, which reports it and re-dispatches the same byte"));
                }
            };
            // 0x9292AA..0x9292F1: a segment wholly below L takes the inline child only, one wholly above H the
            // offset child only.
            if vt < l && vf < l {
                pc = lo_pc;
                continue;
            }
            if h < vf && h < vt {
                pc = hi_pc;
                continue;
            }
            let (df1, df2, dt1, dt2) = (st(fsub(ld(vf), ld(h))), st(fsub(ld(vf), ld(l))), st(fsub(ld(vt), ld(h))), st(fsub(ld(vt), ld(l))));
            // A clip where the product of the two distances is below 0: t = F(d_from / (d_from − d_to)), the
            // difference unrounded, and u = F(1 − t).
            let fraction = |d_from: f32, d_to: f32| {
                let t = st(fdiv(ld(d_from), fsub(ld(d_from), ld(d_to))));
                (ld(t), ld(st(fsub(1.0, ld(t)))))
            };
            let mut first = seg;
            if dt1 > df1 {
                // 0x929379: rising along the split, the inline child first.
                if fmul(ld(dt1), ld(df1)) < ZERO_BEA968 {
                    let (t, u) = fraction(df1, dt1);
                    for k in 0..4 {
                        first[4 + k] = st(fadd(fmul(t, ld(seg[4 + k])), fmul(u, ld(seg[k]))));
                    }
                }
                self.run(sink, q, lo_pc, first, chunk)?;
                if fmul(ld(dt2), ld(df2)) < ZERO_BEA968 {
                    let (t, u) = fraction(df2, dt2);
                    for k in 0..4 {
                        seg[k] = st(fadd(fmul(u, ld(seg[k])), fmul(t, ld(seg[4 + k]))));
                    }
                }
                // 0x929487: an earlyOut below the VM's fraction becomes it and pulls the end back; an axis split
                // skips its second child when the end no longer reaches L (0x9295A1).
                if self.fraction > self.early_out {
                    self.fraction = self.early_out;
                    self.reclip(&mut seg, &q);
                    if axis.is_some_and(|a| l > seg[4 + a]) {
                        return Ok(());
                    }
                }
                pc = hi_pc;
            } else {
                // 0x9295BF: falling or level, the offset child first.
                if fmul(ld(dt2), ld(df2)) < ZERO_BEA968 {
                    let (t, u) = fraction(df2, dt2);
                    for k in 0..4 {
                        first[4 + k] = st(fadd(fmul(u, ld(seg[k])), fmul(t, ld(seg[4 + k]))));
                    }
                }
                self.run(sink, q, hi_pc, first, chunk)?;
                if fmul(ld(dt1), ld(df1)) < ZERO_BEA968 {
                    let (t, u) = fraction(df1, dt1);
                    for k in 0..4 {
                        seg[k] = st(fadd(fmul(t, ld(seg[4 + k])), fmul(u, ld(seg[k]))));
                    }
                }
                // 0x9296DB, 0x9297ED: the second child is skipped when the end lies above H.
                if self.fraction > self.early_out {
                    self.fraction = self.early_out;
                    self.reclip(&mut seg, &q);
                    if axis.is_some_and(|a| h < seg[4 + a]) {
                        return Ok(());
                    }
                }
                pc = lo_pc;
            }
        }
    }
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

/// One point of an `hkpAllCdPointCollector` (vtable `0xB5B030`, 0x30 bytes a point): the contact with its
/// distance or cast fraction in the normal's w lane, and the other body's root and key.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CdPoint<H> {
    pub position: Vec4,
    pub normal: Vec4,
    pub root_b: H,
    pub key_b: u32,
}

/// The two collectors of one character cast job (`+0x230` cast hits, `+0x90` start points). Their earlyOut
/// stays the fresh one, so every point is kept, in the order the agents gave them.
#[derive(Clone, Debug, PartialEq)]
pub struct CastPoints<H> {
    pub cast: Vec<CdPoint<H>>,
    pub start: Vec<CdPoint<H>>,
}

struct AllPoints<'f, H> {
    filter: &'f GroupFilter,
    points: CastPoints<H>,
}

impl<H: Copy> AllPoints<'_, H> {
    fn point(p: &CastPoint, b: &Body<H>) -> Result<CdPoint<H>, String> {
        let (Side::World(root_b), _) = b.top() else {
            return Err("a character cast's point with the phantom as its cdBodyB".into());
        };
        Ok(CdPoint { position: p.position, normal: p.normal, root_b, key_b: b.key })
    }
}

impl<H: Copy> PointSink<H> for AllPoints<'_, H> {
    fn early_out(&self) -> f32 {
        f32::from_bits(FRESH_EARLY_OUT)
    }

    fn add(&mut self, p: &CastPoint, _a: &Body<H>, b: &Body<H>) -> Result<(), String> {
        self.points.cast.push(Self::point(p, b)?);
        Ok(())
    }

    fn add_start(&mut self, p: &CastPoint, _a: &Body<H>, b: &Body<H>) -> Result<(), String> {
        self.points.start.push(Self::point(p, b)?);
        Ok(())
    }

    /// The phantom's agents hold the world's own collision input, so a collection's child is tested by the
    /// group filter ([`GroupFilter::is_collision_enabled`]) against the other body's root.
    fn child_passes(&self, y: &Body<H>, _x: &Body<H>, child_info: u32) -> Result<bool, String> {
        Ok(self.filter.is_collision_enabled(child_info, y.top().1))
    }
}

/// The cast of a character's phantom, as the batch runs each job (x360 `0x8217AF78`, the loop PC `0x24F2FC0`
/// runs in the VM): the linearCast of `shape` at `transform` along `path` against each of `others` in turn, both
/// collectors filled. `tolerance` is the start points' (keepDistance + keepContactTolerance), `extra` the
/// maxExtraPenetration. A pair whose agent is not ported gives no point and its reason in the second list.
pub fn phantom_linear_cast<H: Copy>(
    shape: &Convex,
    filter_info: u32,
    transform: &Transform,
    path: &Vec4,
    (tolerance, extra): (f32, f32),
    config: &AgentConfig,
    filter: &GroupFilter,
    others: &[(H, Collidable<'_>)],
) -> (CastPoints<H>, Vec<String>) {
    let length = (path[0] * path[0] + path[1] * path[1] + path[2] * path[2]).sqrt();
    let input = LinearCastInput { tolerance, path: *path, max_extra_penetration: extra, cached_path_length: length, config: *config };
    let a = Body { shape: CdShape::Convex(shape), key: NO_KEY, transform: *transform, parent: None, root: Some((Side::Query, filter_info)) };
    let mut sink = AllPoints { filter, points: CastPoints { cast: Vec::new(), start: Vec::new() } };
    let mut refused = Vec::new();
    for (h, c) in others {
        let Some(root) = c.shape else { continue };
        let b = Body { shape: CdShape::of_root(root), key: c.key, transform: c.motion, parent: None, root: Some((Side::World(*h), c.filter_info)) };
        if let Err(e) = linear_cast_pair(&a, &b, &input, &mut sink) {
            refused.push(e);
        }
    }
    (sink.points, refused)
}
