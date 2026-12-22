//! The shape ray cast (vtable `+0x20`, castRay) of the shapes a terrain cell's collidable holds, as the
//! pc-v10 executable runs it: the game's list shape `0x8C89B0` (vtable `0xBA8C44`),
//! `hkpMoppBvTreeShape` `0xA12640` with the ray VM's entry `0xA4AC90` and the ray VM `0xA49B10`, and
//! `hkpTriangleShape` `0x8ABD80`, which the VM casts against each triangle `WpMeshShape16`'s
//! getChildShape `0x725600` builds for a terminal's key ([`TriangleShape::try_of_key`]).
//!
//! Source: the notes repo's
//! [`havok_contact/n11/raycast_spec.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n11/raycast_spec.md)
//! §2 and its transcription `n11/transcriptions/raycast.py`, each function read again in the listings
//! `n11/disasm/` at the addresses cited. The arithmetic follows [`super::x87`]: an x87 expression in
//! `f64`, rounded to `f32` where the exe stores a float ([`st`]).
//!
//! The key protocol (spec §2.0): a container increments the output's shapeKeyIndex before it casts at
//! a child and decrements it after; on a hit it writes its own key at the index, and a leaf writes
//! `0xFFFFFFFF` there. Every container passes one output to all of its children, so the output's
//! hitFraction is the closest hit so far and the triangle accepts only a hit strictly closer than it.
//!
//! The convex leaves the world ray cast and the followed-object cast `0x41C960` reach are here too:
//! `hkpConvexVerticesShape` `0x8BB7F0`, `hkpBoxShape` `0x8A8740`, `hkpCapsuleShape` `0x8A9FE0` (with
//! `0x8A9BC0`, `0x8A9920` and `0x8A9370`), and the wrappers `hkpConvexTranslateShape` `0x8CBC60` and
//! `hkpConvexTransformShape` `0x8CC670`; their transcriptions are in the notes page
//! [`havok_contact/n12_world_raycast/README.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n12_world_raycast/README.md)
//! §16. The input's rayShapeCollectionFilter (`+0x24`, [`ShapeRayFilter`]) is asked by the list
//! (`0x8C8A50`..`0x8C8AB6`) and by the VM's terminal (`0xA4AADE`..`0xA4AAF6`). `hkpSphereShape`'s castRay
//! `0x8A92E0` is the capsule caps' sphere cast `0x8A9370` with the shape's radius.
//!
//! castRayWithCollector (vtable `+0x10`, [`CastRayWithCollector`]), the world ray cast's per-body entry,
//! is here as well: each leaf through `0x8A8FB0` into a fresh output handed to the collector's addRayHit
//! with its cdBody ([`CdBody`], [`RayHitCollector`]), the translate `0x8CB770`, the transform `0x8CC850`,
//! the game list `0x8CC2B0` (every child, no isChildEnabled) and the MOPP `0xA12740` with the collector
//! VM `0xA4AE10` and the terminal's collector branch `0xA4AB48`.
//!
//! The world ray cast over a broadphase is here too ([`world_cast_ray`]): `hkpWorldRayCaster::castRay`
//! `0x6B2890` with the layer-mask filter of the game's `0x415670` (`0x724ED0`, `0x724E80`), the per-handle
//! cast `0x6B26D0`, and Havok's closest-hit collector `0x8BF450` with its key copy `0x8D1EA0`
//! ([`ClosestRayHit`]).
//!
//! The ray VM's first instructions (`0xA49B1C`) ask the Havok keycode check `FUN_00A3EA60(4)` once,
//! caching its answer in the byte `0xE78B7D`, and return without a hit when it answers 0. The port
//! treats the check as passed (the user's decision; the byte holds 1 in both captures,
//! `20261103_new-game-first-mission-start` and `20261021_chris-jacobs-flying-winch`).

use super::body::{d3dx_vec3_transform_coord, d3dx_vec3_transform_normal, Matrix, IDENTITY_TRANSFORM};
use mercs2_core::d3dx::RCPPS_ONE_CAPTURE_CPU;
use super::broadphase::{AabbCache, Broadphase};
use super::narrowphase::GroupFilter;
use super::sse;
use std::fmt::Debug;
use std::hash::Hash;
use super::shape::{rotate, set_mul, BoxShape, CapsuleShape, ChildShape, Convex, ConvexTransformShape, ConvexTranslateShape, ConvexVerticesShape, ListShape, MoppBvTreeShape, RootShape, SphereShape, Transform, TriangleShape, Vec4};
use super::x87::{fadd, fdiv, fmul, fsqrt, fsub, ld, st};
use mercs2_formats::havok::MeshShape;
use mercs2_formats::mopp::{instruction, Instruction};

/// The key a leaf writes at the output's index (`0x8AC217`), and shapeKeys[0] of a fresh output
/// (`0x4421E8`).
pub const NO_KEY: u32 = 0xFFFF_FFFF;
/// `f64 [0xB570B8]` (`00 00 00 e0 e2 36 1a bf`) = −9.999999747378752e−05: the triangle's edge tolerance
/// per unit |n|² (`0x8ABF71`).
const TRIANGLE_EDGE_TOLERANCE: f64 = f64::from_bits(0xBF1A_36E2_E000_0000);
/// `f32 [0xBEAA2C]` = −0.0: the w lane of a flipped triangle normal (`0x8AC1A3`).
const NEG_ZERO: f32 = -0.0;
/// `f64 [0xB5A728]` = 2⁻¹⁶: the root frame's scale per codeInfo unit (`0xA4ACD8`).
const ROOT_SCALE: f64 = 1.0 / 65536.0;
/// `f64 [0xBEA990]` = 1.0: the one-plane split's offset between its two planes (`0xA49E29`).
const ONE_BEA990: f64 = 1.0;
/// `f64 [0xBEA968]` = 0.0: the product tests of the triangle (`0x8ABEC6`) and the VM's clips.
const ZERO_BEA968: f64 = 0.0;
/// The number of shapeKeys of an output (`+0x20`..`+0x3F`).
const KEY_SLOTS: usize = 8;
/// f32 `[0xB12A50]` = −1.0: the hull castRay's first entry fraction (`0x8BB82D`) and the capsule's
/// fraction of a ray parallel to its axis (`0x8AA2CB`).
const MINUS_ONE_B12A50: f32 = -1.0;
/// f32 `[0xB56EB0]` = +1.0 and `[0xB56EC8]` = −1.0: the box castRay's face signs of its two passes
/// (`0x8A89CD`, `0x8A8AA3`).
const BOX_PASS_SIGNS: [f32; 2] = [1.0, -1.0];
/// f32 `[0xBEAAC0]` = 2⁻²³: the capsule's axis length² at or below which its axis has no direction
/// (`0x8AA176`).
const CAPSULE_AXIS_EPS: f32 = f32::from_bits(0x3400_0000);
/// f64 `[0xB57010]` = 2⁻²⁰: the capsule's line-line parallel test (`0x8A9A14`).
const LINE_PARALLEL_EPS: f64 = f64::from_bits(0x3EB0_0000_0000_0000);
/// f64 `[0xBEABF0]` = 100.0: the sphere cast's test for a start far from the sphere (`0x8A940C`).
const SPHERE_FAR: f64 = f64::from_bits(0x4059_0000_0000_0000);
/// The extraInfo the capsule castRay writes: its cylinder (`0x8AA4AC`) and its caps A and B (`0x8AA6C6`).
const CAPSULE_EXTRA_CYLINDER: u32 = 2;

/// A collection's rayShapeCollectionFilter (`hkpShapeRayCastInput+0x24`), asked through its slot 0
/// `(hkBool*, input, shape, container, key)` for each child before the child is cast at. Both slots the
/// game installs read only the child's collisionFilterInfo (its container's getCollisionFilterInfo of
/// the key) and the input's filterInfo.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ShapeRayFilter<'a> {
    /// The world ray cast's child filter (`0x6B2890` installs `filter+0x10`, vtable `0xBD2278`, slot 0
    /// `0x724E80`): a child passes when its layer (`info & 31`) is 0 or its bit is set in the input's
    /// filterInfo, a layer mask.
    LayerMask,
    /// The world's group filter at `+0x10` (slot 0 `0x6AF200` → `FUN_006AF040(child info, input
    /// filterInfo)`), which the followed-object cast `0x41C960` installs.
    Group(&'a GroupFilter),
}

impl ShapeRayFilter<'_> {
    /// Slot 0 for a child whose collisionFilterInfo is `child_info`.
    pub fn is_child_enabled(&self, input: &RayInput, child_info: u32) -> bool {
        match self {
            // 0x724E90..0x724EA5
            ShapeRayFilter::LayerMask => {
                let layer = child_info & 31;
                layer == 0 || input.filter_info & (1 << layer) != 0
            }
            // 0x6AF207..0x6AF225
            ShapeRayFilter::Group(g) => g.is_collision_enabled(child_info, input.filter_info),
        }
    }
}

/// The world's group filter as a ray collidable filter, slot `0x6AF230(out, input, collidable)` (reached through the
/// filter's second base, `this − 0x14`): a collidable passes the world ray cast when the group filter's pair test
/// (`FUN_006AF040`) takes the collidable's collisionFilterInfo (`collidable + 0x1C`) as `a` and the input's filterInfo
/// (`hkpWorldRayCastInput + 0x24`) as `b`; the answer is the byte at `out`.
pub fn ray_collidable_enabled(filter: &GroupFilter, input_filter_info: u32, collidable_filter_info: u32) -> bool {
    filter.is_collision_enabled(collidable_filter_info, input_filter_info)
}

/// `hkpShapeRayCastInput` (0x30 bytes): `+0x00` from, `+0x10` to, `+0x20` filterInfo, `+0x24` the
/// rayShapeCollectionFilter (`None` = NULL, as the ground query `0x442100` builds it). The w lanes are
/// carried and interpolated by the VM and the wrappers and decide nothing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RayInput<'a> {
    pub from: Vec4,
    pub to: Vec4,
    pub filter_info: u32,
    pub filter: Option<ShapeRayFilter<'a>>,
}

/// `hkpShapeRayCastOutput`: `+0x00` normal, `+0x10` hitFraction, `+0x14` extraInfo (written by the
/// capsule castRay alone on this path), `+0x20` shapeKeys, `+0x40` shapeKeyIndex.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RayOutput {
    pub normal: Vec4,
    pub hit_fraction: f32,
    pub extra_info: u32,
    pub shape_keys: [u32; KEY_SLOTS],
    pub shape_key_index: i32,
}

impl RayOutput {
    /// The output `0x442100` builds (`0x4421D8`..`0x4421F4`): hitFraction f32 `[0xB9B664]` = 1.0,
    /// extraInfo `0xFFFFFFFF`, shapeKeys[0] = `0xFFFFFFFF`, shapeKeyIndex 0. The exe leaves the normal and
    /// shapeKeys[1..8] uninitialised; here they are 0, which a hit overwrites and a miss leaves unread.
    pub fn new() -> RayOutput {
        let mut shape_keys = [0; KEY_SLOTS];
        shape_keys[0] = NO_KEY;
        RayOutput { normal: [0.0; 4], hit_fraction: 1.0, extra_info: NO_KEY, shape_keys, shape_key_index: 0 }
    }

    /// The key slot at the index, which the exe addresses unchecked (`[out + 4·idx + 0x20]`).
    fn key_at_index(&mut self, writer: &str) -> Result<&mut u32, String> {
        let i = self.shape_key_index;
        usize::try_from(i).ok().and_then(|i| self.shape_keys.get_mut(i)).ok_or_else(|| format!("{writer} writes shapeKeys[{i}], outside the output's {KEY_SLOTS} keys"))
    }
}

impl Default for RayOutput {
    fn default() -> Self {
        Self::new()
    }
}

/// What a cast did on its way, in order: the opcode of each VM dispatch (`0xA49B5B`), the key of each
/// getChildShape call (`0xA4AAD3`), the number of triangle castRay calls (`0x8ABD80`), and the number of
/// convex leaf castRay calls (hull `0x8BB7F0`, box `0x8A8740`, capsule `0x8A9FE0`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RayTrace {
    pub ops: Vec<u8>,
    pub keys: Vec<u32>,
    pub triangles: usize,
    pub convex: usize,
}

/// castRay (vtable `+0x20`, thiscall `(hkBool*, input, output)`, `ret 0xC`): whether the ray hit,
/// with the output written on a hit as the module docs say. `trace` records what [`RayTrace`] holds.
pub trait CastRay {
    fn cast_ray_traced(&self, input: &RayInput, output: &mut RayOutput, trace: Option<&mut RayTrace>) -> Result<bool, String>;
}

/// The castRay of `shape`.
pub fn cast_ray<S: CastRay + ?Sized>(shape: &S, input: &RayInput, output: &mut RayOutput) -> Result<bool, String> {
    shape.cast_ray_traced(input, output, None)
}

impl CastRay for RootShape {
    fn cast_ray_traced(&self, input: &RayInput, output: &mut RayOutput, trace: Option<&mut RayTrace>) -> Result<bool, String> {
        match self {
            RootShape::List(l) => l.cast_ray_traced(input, output, trace),
            RootShape::Convex(c) => c.cast_ray_traced(input, output, trace),
        }
    }
}

impl CastRay for ChildShape {
    fn cast_ray_traced(&self, input: &RayInput, output: &mut RayOutput, trace: Option<&mut RayTrace>) -> Result<bool, String> {
        match self {
            ChildShape::Mopp(m) => m.cast_ray_traced(input, output, trace),
            ChildShape::Convex(c) => c.cast_ray_traced(input, output, trace),
        }
    }
}

/// No body of the game holds a cylinder ([`super::cylinder`]), so no ray meets one.
const CYLINDER_CAST_RAY: &str = "hkpCylinderShape castRay 0x8C3410 is not ported: a ray met a cylinder, which no body of the game holds";

impl CastRay for Convex {
    fn cast_ray_traced(&self, input: &RayInput, output: &mut RayOutput, trace: Option<&mut RayTrace>) -> Result<bool, String> {
        match self {
            Convex::Vertices(h) => hull_cast_ray(h, input, output, trace),
            Convex::Box(b) => box_cast_ray(b, input, output, trace),
            Convex::Capsule(c) => capsule_cast_ray(c, input, output, trace),
            Convex::Cylinder(_) => Err(CYLINDER_CAST_RAY.to_string()),
            Convex::Translate(t) => translate_cast_ray(t, input, output, trace),
            Convex::Transform(t) => transform_cast_ray(t, input, output, trace),
            Convex::Sphere(s) => sphere_shape_cast_ray(s, input, output, trace),
        }
    }
}

/// `hkpConvexVerticesShape` castRay `0x8BB7F0`: the segment clipped against the planes from the last to
/// the first, tEnter from −1.0 and tExit from the output's hitFraction. Per plane P: dF =
/// F(((P.y·f.y + f.x·P.x) + f.z·P.z) + P.w), dT = F(((t.x·P.x + P.y·t.y) + t.z·P.z) + P.w), and
/// s = F(dF / (dF − dT)) with the difference unrounded. dF below 0 or unordered: when dT is too the
/// plane is skipped, else tExit = s unless s > tExit. dF at or above 0: when dT is too the ray misses,
/// else tEnter = s and P is the hit plane unless s < tEnter or s is unordered. After each plane that set
/// a fraction the ray misses when tExit < tEnter. It hits when tEnter ≥ 0 or unordered, with the hit
/// plane's four words as the normal and tEnter as the fraction: a hit at the output's own fraction is
/// taken (non-strict, unlike the triangle's). The convex radius is not added.
///
/// A hull with no planes is a hard error here: the exe answers a miss for it (`js` at `0x8BB859`), and
/// every hull the game builds comes from a packfile with its planes.
fn hull_cast_ray(h: &ConvexVerticesShape, input: &RayInput, out: &mut RayOutput, trace: Option<&mut RayTrace>) -> Result<bool, String> {
    if let Some(t) = trace {
        t.convex += 1;
    }
    if h.plane_equations.is_empty() {
        return Err("hkpConvexVerticesShape castRay 0x8BB7F0 on a hull with no plane equations: the exe answers a miss for it (js at 0x8BB859), and no hull the game builds from data has none".into());
    }
    let (f, t) = (input.from, input.to);
    let l = |x: f32| ld(x);
    let mut t_enter = MINUS_ONE_B12A50;
    let mut t_exit = out.hit_fraction;
    let mut plane = [0.0f32; 4];
    for p in h.plane_equations.iter().rev() {
        // 0x8BB872..0x8BB8A5
        let df = st(fadd(fadd(fadd(fmul(l(p[1]), l(f[1])), fmul(l(f[0]), l(p[0]))), fmul(l(f[2]), l(p[2]))), l(p[3])));
        let dt = st(fadd(fadd(fadd(fmul(l(t[0]), l(p[0])), fmul(l(p[1]), l(t[1]))), fmul(l(t[2]), l(p[2]))), l(p[3])));
        let s = || st(fdiv(l(df), fsub(l(df), l(dt))));
        // `fcom` against 0; `test ah, 1`: below or unordered.
        let below = |x: f32| x < 0.0 || x.is_nan();
        if below(df) {
            if below(dt) {
                continue; // 0x8BB90A
            }
            // 0x8BB90C..0x8BB91F: `test ah, 0x41; je` keeps tExit only when s > tExit.
            let s = s();
            if !(s > t_exit) {
                t_exit = s;
            }
        } else {
            if !below(dt) {
                return Ok(false); // 0x8BB8C1
            }
            // 0x8BB8C7..0x8BB8DA: `test ah, 1; jne` keeps tEnter when s < tEnter or unordered.
            let s = s();
            if !(s < t_enter || s.is_nan()) {
                t_enter = s;
                plane = *p;
            }
        }
        // 0x8BB92F: `fcom; test ah, 5; jp` goes on unless tExit < tEnter.
        if t_exit < t_enter {
            return Ok(false);
        }
    }
    // 0x8BB97A: `test ah, 5; jp` hits when tEnter ≥ 0 or unordered.
    if t_enter < 0.0 {
        return Ok(false);
    }
    out.normal = plane;
    out.hit_fraction = t_enter;
    *out.key_at_index("the hull castRay 0x8BB7F0")? = NO_KEY;
    Ok(true)
}

/// `hkpBoxShape` castRay `0x8A8740`, a slab test of the box grown by its convex radius: H = F(r + he)
/// on four lanes. Outcodes of the start and the end (bits 8, 4, 2 for x, y, z; the w lane's bit is
/// masked off, `and eax, 0xE`): hi when the coordinate is at or above H, lo when at or below −H, each
/// false for an unordered coordinate. The ray misses when the start and the end share a hi or a lo
/// bit, or when the start is inside (no bit). Then two passes, the hi faces with sign +1 (`[0xB56EB0]`)
/// and the lo faces with sign −1 (`[0xB56EC8]`), each over the axes z, y, x whose bit the start or the
/// end has: dF = F(f·s + (−H)), dT = F(t·s + (−H)), q = F(dF / (dF − dT)) with the difference
/// unrounded. A face the start is beyond is an entry: tEnter = q (from +0.0) and the normal (0,0,0,0)
/// with s on the axis, unless q < tEnter or unordered; else an exit: tExit = q (from the output's
/// hitFraction) unless q > tExit. After each face the ray misses when tExit < tEnter. A hit writes the
/// normal (the four words of H when no entry set it), tEnter as the fraction, and the leaf key.
fn box_cast_ray(b: &BoxShape, input: &RayInput, out: &mut RayOutput, trace: Option<&mut RayTrace>) -> Result<bool, String> {
    if let Some(t) = trace {
        t.convex += 1;
    }
    let l = |x: f32| ld(x);
    // 0x8A877D..0x8A87A9
    let h = [0, 1, 2, 3].map(|k| st(fadd(l(b.radius), l(b.half_extents[k]))));
    let neg = h.map(|x| -x);
    let (f, t) = (input.from, input.to);
    let code = |p: &Vec4, hi: bool| -> u32 {
        [(0usize, 8u32), (1, 4), (2, 2)].iter().fold(0, |c, &(k, bit)| if (hi && p[k] >= h[k]) || (!hi && p[k] <= neg[k]) { c | bit } else { c })
    };
    // 0x8A87DD..0x8A8982
    let (from_hi, from_lo, to_hi, to_lo) = (code(&f, true), code(&f, false), code(&t, true), code(&t, false));
    // 0x8A8985..0x8A899F
    if from_hi & to_hi != 0 || from_lo & to_lo != 0 || from_hi | from_lo == 0 {
        return Ok(false);
    }
    let mut t_enter = 0.0f32;
    let mut t_exit = out.hit_fraction;
    let mut normal = h;
    for (pass, (start, mask)) in [(from_hi, from_hi | to_hi), (from_lo, from_lo | to_lo)].into_iter().enumerate() {
        let s = BOX_PASS_SIGNS[pass];
        // 0x8A89F3..0x8A8A93: axes z, y, x.
        for (k, bit) in [(2usize, 2u32), (1, 4), (0, 8)] {
            if mask & bit == 0 {
                continue;
            }
            let df = st(fadd(fmul(l(f[k]), l(s)), l(neg[k])));
            let dt = st(fadd(fmul(l(t[k]), l(s)), l(neg[k])));
            let q = st(fdiv(l(df), fsub(l(df), l(dt))));
            if start & bit != 0 {
                // 0x8A8A42: `test ah, 1; jne` keeps tEnter when q < tEnter or unordered.
                if !(q < t_enter || q.is_nan()) {
                    t_enter = q;
                    normal = [0.0; 4];
                    normal[k] = s;
                }
            } else if !(q > t_exit) {
                // 0x8A8B26: `test ah, 0x41; je` keeps tExit only when q > tExit.
                t_exit = q;
            }
            // 0x8A8A7B: `test ah, 5; jnp` misses when tExit < tEnter.
            if t_exit < t_enter {
                return Ok(false);
            }
        }
    }
    out.normal = normal;
    out.hit_fraction = t_enter;
    *out.key_at_index("the box castRay 0x8A8740")? = NO_KEY;
    Ok(true)
}

/// ((x·x + y·y) + z·z) of three lanes, unrounded: the sums of squares of the capsule's functions.
fn len2(v: &[f32]) -> f64 {
    fadd(fadd(fmul(ld(v[0]), ld(v[0])), fmul(ld(v[1]), ld(v[1]))), fmul(ld(v[2]), ld(v[2])))
}

/// `0x8A9BC0(p, A, B, out)`: the point of the segment AB closest to p. w = F(A − p), v = F(B − A) (four
/// lanes), L = F(|v|²), m = −F((v.x·w.x + v.y·w.y) + v.z·w.z): A when m ≤ 0, B when L ≤ m (each
/// comparison going on to the next when unordered), else A + s·v with s = F(m / L), each lane
/// F(v·s + A), four lanes.
fn segment_closest_point(p: &Vec4, a: &Vec4, b: &Vec4) -> Vec4 {
    let l = |x: f32| ld(x);
    let w = [0, 1, 2].map(|k| st(fsub(l(a[k]), l(p[k]))));
    let v = [0, 1, 2, 3].map(|k| st(fsub(l(b[k]), l(a[k]))));
    let len = st(len2(&v));
    let m = -st(fadd(fadd(fmul(l(v[0]), l(w[0])), fmul(l(v[1]), l(w[1]))), fmul(l(v[2]), l(w[2]))));
    // 0x8A9C6E: `test ah, 0x41; jp` goes on when m > 0 or unordered.
    if m <= 0.0 {
        return *a;
    }
    // 0x8A9CA0: when L > m or unordered.
    if len <= m {
        return *b;
    }
    let s = st(fdiv(l(m), l(len)));
    [0, 1, 2, 3].map(|k| st(fadd(fmul(l(v[k]), l(s)), l(a[k]))))
}

/// `0x8A9920(input, &d, A, &e, ...)`: the closest approach of the ray's line f + t·d and the axis
/// line A + s·e, as the capsule castRay reads it: the squared distance between the two closest points
/// and the ray's parameter t (`[ebp+0x18]`, `[ebp+0x1C]`). The lines are parallel when
/// F((de² + |F(ee·dd)|)·2⁻²⁰) ≥ |F(ee·dd − de²)| or unordered (de² and the sum unrounded), and t is
/// then +0; else t = F((F(w·d)·ee − ew·de) / den) with w = F(A − f).
fn line_closest_approach(f: &Vec4, d: &Vec4, a: &Vec4, e: &Vec4) -> (f32, f32) {
    let l = |x: f32| ld(x);
    let w = [0, 1, 2].map(|k| st(fsub(l(a[k]), l(f[k]))));
    // 0x8A9954..0x8A9968, 0x8A996C..0x8A9990
    let de = st(fadd(fadd(fmul(l(e[0]), l(d[0])), fmul(l(d[1]), l(e[1]))), fmul(l(d[2]), l(e[2]))));
    let ew = st(fadd(fadd(fmul(l(e[0]), l(w[0])), fmul(l(w[1]), l(e[1]))), fmul(l(e[2]), l(w[2]))));
    let dd = st(len2(d));
    let ee = st(len2(e));
    // 0x8A99CC..0x8A9A26
    let eedd = fmul(l(ee), l(dd));
    let de2 = fmul(l(de), l(de));
    let den = st(fsub(eedd, de2));
    let threshold = st(fmul(fadd(de2, ld(st(eedd)).abs()), LINE_PARALLEL_EPS));
    let tr = if threshold < den.abs() {
        // 0x8A9A34..0x8A9A5C
        let dw = st(fadd(fadd(fmul(l(w[0]), l(d[0])), fmul(l(w[1]), l(d[1]))), fmul(l(w[2]), l(d[2]))));
        st(fdiv(fsub(fmul(l(dw), l(ee)), fmul(l(ew), l(de))), l(den)))
    } else {
        0.0
    };
    // 0x8A9A6C..0x8A9BB9: the axis parameter, the two points, their squared distance.
    let sa = st(fdiv(fsub(fmul(l(de), l(tr)), l(ew)), l(ee)));
    let r = [st(fadd(fmul(l(tr), l(d[0])), l(f[0]))), st(fadd(fmul(l(tr), l(d[1])), l(f[1]))), st(fadd(fmul(l(d[2]), l(tr)), l(f[2])))];
    let q = [st(fadd(fmul(l(e[0]), l(sa)), l(a[0]))), st(fadd(fmul(l(sa), l(e[1])), l(a[1]))), st(fadd(fmul(l(e[2]), l(sa)), l(a[2])))];
    let diff = [0, 1, 2].map(|k| st(fsub(l(r[k]), l(q[k]))));
    (st(len2(&diff)), tr)
}

/// `hkpSphereShape` castRay `0x8A92E0` (vtable `0xB56F9C` slot `+0x20`): [`sphere_cast_ray`] with the shape's radius (`+0x10`). Its
/// castRayWithCollector is the convex leaves' `0x8A8FB0` (slot `+0x10`).
fn sphere_shape_cast_ray(s: &SphereShape, input: &RayInput, out: &mut RayOutput, trace: Option<&mut RayTrace>) -> Result<bool, String> {
    if let Some(t) = trace {
        t.convex += 1;
    }
    sphere_cast_ray(s.radius, input, out)
}

/// `0x8A9370(hkBool*, r, input, output)`: the ray against the sphere of radius r at the origin. With
/// d = F(t − f) and b = F((f.x·d.x + d.y·f.y) + f.z·d.z), a ray moving away (b ≥ 0) misses. a = F(|d|²).
/// When b² > F(a·r²·100) (a start far away for its length) the ray misses if a < r², and the quadratic
/// is solved from the closest point P = F(f·u + t·t0), t0 = F(−b / a), with c = +0 and an offset −b;
/// else from P = f with c = b and offset +0. D = F(c² − a·F(|P|² − r²)) must be above 0; h =
/// F(F(F(−c) − F(√D)) + offset) must lie in [0, hf·a) (hf·a rounded); the fraction is F(h / a) and the
/// normal the hit point F(t·τ + f·(1 − τ)) on four lanes times F(1 / r).
fn sphere_cast_ray(r: f32, input: &RayInput, out: &mut RayOutput) -> Result<bool, String> {
    let l = |x: f32| ld(x);
    let (f, t) = (input.from, input.to);
    let r2 = st(fmul(l(r), l(r)));
    let d = [0, 1, 2].map(|k| st(fsub(l(t[k]), l(f[k]))));
    let b = st(fadd(fadd(fmul(l(f[0]), l(d[0])), fmul(l(d[1]), l(f[1]))), fmul(l(f[2]), l(d[2]))));
    // 0x8A93D5: `test ah, 1; je` misses unless b < 0 or unordered.
    if !(b < 0.0 || b.is_nan()) {
        return Ok(false);
    }
    let a = st(len2(&d));
    let far = st(fmul(fmul(l(a), l(r2)), SPHERE_FAR));
    // 0x8A9420: `test ah, 5; jp` takes the start itself unless far < b² (b² unrounded).
    let (p, c, offset) = if l(far) < fmul(l(b), l(b)) {
        // 0x8A9425: `test ah, 5; jnp` misses when a < r².
        if a < r2 {
            return Ok(false);
        }
        let nb = -b;
        let t0 = st(fdiv(l(nb), l(a)));
        let u = st(fsub(1.0, l(t0)));
        let p = [st(fadd(fmul(l(f[0]), l(u)), fmul(l(t[0]), l(t0)))), st(fadd(fmul(l(t[1]), l(t0)), fmul(l(u), l(f[1])))), st(fadd(fmul(l(u), l(f[2])), fmul(l(t0), l(t[2]))))];
        (p, 0.0f32, nb)
    } else {
        ([f[0], f[1], f[2]], b, 0.0f32)
    };
    // 0x8A94B1..0x8A94F1
    let e = st(fsub(l(st(len2(&p))), l(r2)));
    let disc = st(fsub(fmul(l(c), l(c)), fmul(l(a), l(e))));
    // 0x8A94FD: `test ah, 0x41; jnp` misses when D < 0 or D == 0.
    if disc <= 0.0 {
        return Ok(false);
    }
    let root = st(fsqrt(disc));
    let h = st(fadd(l(st(fsub(l(-c), l(root)))), l(offset)));
    // 0x8A954F: `test ah, 0x41; jnp` misses unless F(hf·a) > h or unordered; 0x8A955E misses when 0 > h.
    let ha = st(fmul(l(out.hit_fraction), l(a)));
    if ha < h || ha == h || 0.0 > h {
        return Ok(false);
    }
    let tau = st(fdiv(l(h), l(a)));
    out.hit_fraction = tau;
    let u = st(fsub(1.0, l(tau)));
    // Each x87 operation's destination first (an unordered result is the destination's NaN when both
    // operands are NaN): lane 0 adds t·τ into f·u (`faddp st(1)` at 0x8A9593), lanes 1–3 f·u into t·τ.
    let n = [
        st(fadd(fmul(l(f[0]), l(u)), fmul(l(t[0]), l(tau)))),
        st(fadd(fmul(l(t[1]), l(tau)), fmul(l(u), l(f[1])))),
        st(fadd(fmul(l(t[2]), l(tau)), fmul(l(f[2]), l(u)))),
        st(fadd(fmul(l(tau), l(t[3])), fmul(l(u), l(f[3])))),
    ];
    // 0x8A95C7..0x8A95EF: lanes 0 and 1 the normal's word times F(1 / r), lanes 2 and 3 F(1 / r) times
    // the word.
    let inv = st(fdiv(1.0, l(r)));
    out.normal = [st(fmul(l(n[0]), l(inv))), st(fmul(l(n[1]), l(inv))), st(fmul(l(inv), l(n[2]))), st(fmul(l(inv), l(n[3])))];
    *out.key_at_index("the sphere cast 0x8A9370")? = NO_KEY;
    Ok(true)
}

/// `hkpCapsuleShape` castRay `0x8A9FE0` (spec §16): a start within the radius of the segment AB
/// (`0x8A9BC0`) misses; so does a ray whose line passes farther than the radius from the axis line
/// (`0x8A9920`). The axis direction n = e·F(1/F(√|e|²)) with e = F(B − A) (zero when |e|² ≤ 2⁻²³) and
/// length F(√|e|²); the ray direction q = d − (n·d)n with d = F(t − f). The cylinder's entry fraction
/// tc = F(t_line − F(√F((r² − d²)/|q|²))) (−1.0 when |q|² = 0) must be below the output's
/// hitFraction. Its hit point h = F(t·tc + f·(1 − tc)) on four lanes, projected on the axis from A
/// (proj = F(F(h·n) − F(A·n))), takes the cylinder when tc ≥ 0 and 0 < proj < length: the normal is
/// h − the axis point at F(proj / length), normalised on four lanes, extraInfo 2. Otherwise the cap at
/// A (proj ≤ 0) or B (else), a sphere cast of the ray moved by that end point, extraInfo 0 or 1; with
/// tc < 0 that needs the start within the radius of the axis point of the start's projection.
fn capsule_cast_ray(c: &CapsuleShape, input: &RayInput, out: &mut RayOutput, trace: Option<&mut RayTrace>) -> Result<bool, String> {
    if let Some(t) = trace {
        t.convex += 1;
    }
    let l = |x: f32| ld(x);
    let (a, b, r) = (c.vertex_a, c.vertex_b, c.radius);
    let (f, t) = (input.from, input.to);
    // 0x8AA024..0x8AA0A3
    let near = segment_closest_point(&f, &a, &b);
    let w = [0, 1, 2].map(|k| st(fsub(l(f[k]), l(near[k]))));
    if st(fmul(l(r), l(r))) > st(len2(&w)) {
        return Ok(false);
    }
    // 0x8AA0A9..0x8AA150
    let d = [0, 1, 2, 3].map(|k| st(fsub(l(t[k]), l(f[k]))));
    let e = [0, 1, 2, 3].map(|k| st(fsub(l(b[k]), l(a[k]))));
    let (line_d2, t_line) = line_closest_approach(&f, &d, &a, &e);
    // `test ah, 5; jnp` misses when r² < the line distance².
    if st(fmul(l(r), l(r))) < line_d2 {
        return Ok(false);
    }
    // 0x8AA156..0x8AA1E4: the axis direction and length.
    let le2 = st(len2(&e));
    let (n, length) = if le2 > CAPSULE_AXIS_EPS {
        let length = st(fsqrt(le2));
        let inv = st(fdiv(1.0, l(length)));
        ([st(fmul(l(inv), l(e[0]))), st(fmul(l(e[1]), l(inv))), st(fmul(l(inv), l(e[2])))], length)
    } else {
        ([0.0f32; 3], 0.0f32)
    };
    // 0x8AA1E8..0x8AA27F: the ray direction across the axis.
    let pd = st(fadd(fadd(fmul(l(n[0]), l(d[0])), fmul(l(n[1]), l(d[1]))), fmul(l(n[2]), l(d[2]))));
    let npd = -pd;
    let q = [st(fadd(fmul(l(n[0]), l(npd)), l(d[0]))), st(fadd(fmul(l(n[1]), l(npd)), l(d[1]))), st(fadd(fmul(l(npd), l(n[2])), l(d[2])))];
    let lq = st(len2(&q));
    // 0x8AA27C: `fucom; test ah, 0x44; jnp` takes −1.0 when |q|² == 0.
    let tc = if lq == 0.0 {
        MINUS_ONE_B12A50
    } else {
        let half = st(fsqrt(st(fdiv(fsub(fmul(l(r), l(r)), l(line_d2)), l(lq)))));
        st(fsub(l(t_line), l(half)))
    };
    // 0x8AA2E3: `test ah, 0x41; jnp` misses unless hitFraction > tc or unordered.
    if out.hit_fraction < tc || out.hit_fraction == tc {
        return Ok(false);
    }
    // 0x8AA2F0..0x8AA379
    let pa = st(fadd(fadd(fmul(l(a[1]), l(n[1])), fmul(l(a[0]), l(n[0]))), fmul(l(a[2]), l(n[2]))));
    let utc = st(fsub(1.0, l(tc)));
    let h = [
        st(fadd(fmul(l(t[0]), l(tc)), fmul(l(f[0]), l(utc)))),
        st(fadd(fmul(l(t[1]), l(tc)), fmul(l(f[1]), l(utc)))),
        st(fadd(fmul(l(t[2]), l(tc)), fmul(l(f[2]), l(utc)))),
        st(fadd(fmul(l(t[3]), l(tc)), fmul(l(utc), l(f[3])))),
    ];
    let ph = st(fadd(fadd(fmul(l(h[1]), l(n[1])), fmul(l(h[0]), l(n[0]))), fmul(l(h[2]), l(n[2]))));
    let proj = st(fsub(l(ph), l(pa)));
    // 0x8AA37D..0x8AA3A6: the cylinder when tc ≥ 0, proj > 0 and proj < length (each ordered).
    if tc >= 0.0 && proj > 0.0 && proj < length {
        let s = st(fdiv(l(proj), l(length)));
        let us = st(fsub(1.0, l(s)));
        let axis = [
            st(fadd(fmul(l(a[0]), l(us)), fmul(l(b[0]), l(s)))),
            st(fadd(fmul(l(a[1]), l(us)), fmul(l(b[1]), l(s)))),
            st(fadd(fmul(l(a[2]), l(us)), fmul(l(b[2]), l(s)))),
            st(fadd(fmul(l(us), l(a[3])), fmul(l(s), l(b[3])))),
        ];
        let m = [0, 1, 2, 3].map(|k| st(fsub(l(h[k]), l(axis[k]))));
        let m2 = st(len2(&m));
        // 0x8AA46A: `fucom; test ah, 0x44; jnp` takes 0 for |m|² == 0, else 1/F(√|m|²).
        let inv = if m2 == 0.0 { 0.0 } else { st(fdiv(1.0, l(st(fsqrt(m2))))) };
        // 0x8AA4A3..0x8AA4CE: lanes 0 and 3 multiply into the inverse, lanes 1 and 2 the inverse into
        // the word (the destination's NaN first when both are NaN).
        out.normal = [st(fmul(l(inv), l(m[0]))), st(fmul(l(m[1]), l(inv))), st(fmul(l(m[2]), l(inv))), st(fmul(l(inv), l(m[3])))];
        out.extra_info = CAPSULE_EXTRA_CYLINDER;
        out.hit_fraction = tc;
        *out.key_at_index("the capsule castRay 0x8A9FE0")? = NO_KEY;
        return Ok(true);
    }
    // 0x8AA53F..0x8AA5D7: the axis point of the start's projection.
    let pf = st(fadd(fadd(fmul(l(n[0]), l(f[0])), fmul(l(n[1]), l(f[1]))), fmul(l(n[2]), l(f[2]))));
    let s0 = st(fdiv(l(st(fsub(l(pf), l(pa)))), l(length)));
    let u0 = st(fsub(1.0, l(s0)));
    let c0 = [st(fadd(fmul(l(s0), l(b[0])), fmul(l(u0), l(a[0])))), st(fadd(fmul(l(a[1]), l(u0)), fmul(l(b[1]), l(s0)))), st(fadd(fmul(l(u0), l(a[2])), fmul(l(s0), l(b[2]))))];
    let v0 = [0, 1, 2].map(|k| st(fsub(l(f[k]), l(c0[k]))));
    // 0x8AA5DB: with tc < 0 the start must lie within the radius of that point (`test ah, 5; jnp`).
    if tc < 0.0 && st(fmul(l(r), l(r))) < st(len2(&v0)) {
        return Ok(false);
    }
    // 0x8AA62A..0x8AA643: cap A when proj ≤ 0, else B (unordered too).
    let (cap, end) = if proj < 0.0 || proj == 0.0 { (0u32, a) } else { (1u32, b) };
    let moved = RayInput {
        from: [0, 1, 2, 3].map(|k| st(fsub(l(f[k]), l(end[k])))),
        to: [0, 1, 2, 3].map(|k| st(fsub(l(t[k]), l(end[k])))),
        filter_info: 0,
        filter: None,
    };
    if !sphere_cast_ray(r, &moved, out)? {
        return Ok(false);
    }
    out.extra_info = cap;
    Ok(true)
}

/// `hkpConvexTranslateShape` castRay `0x8CBC60`: the input copied with from and to moved by −t on four
/// lanes (F(p − t)), ++idx, the child's castRay, --idx, and key 0 at the index on a hit.
fn translate_cast_ray(s: &ConvexTranslateShape, input: &RayInput, out: &mut RayOutput, trace: Option<&mut RayTrace>) -> Result<bool, String> {
    let tr = s.translation;
    let moved = RayInput { from: [0, 1, 2, 3].map(|k| st(fsub(ld(input.from[k]), ld(tr[k])))), to: [0, 1, 2, 3].map(|k| st(fsub(ld(input.to[k]), ld(tr[k])))), ..*input };
    out.shape_key_index += 1;
    let hit = s.child.cast_ray_traced(&moved, out, trace)?;
    out.shape_key_index -= 1;
    if hit {
        *out.key_at_index("the convex translate castRay 0x8CBC60")? = 0;
    }
    Ok(hit)
}

/// `hkpConvexTransformShape` castRay `0x8CC670`: the input copied with from and to taken into the
/// child's frame, p' = Lᵀ(p − L.t): d = F(p − t) (three lanes), p' = (F((L0·d.x + L1·d.y) + L2·d.z),
/// F((L4·d.x + L5·d.y) + L6·d.z), F((L8·d.x + L9·d.y) + L10·d.z), +0); ++idx, the child's castRay,
/// --idx; on a hit the normal is turned back by L (`0x88EB30`, [`rotate`], w +0) and key 0 written at
/// the index.
fn transform_cast_ray(s: &ConvexTransformShape, input: &RayInput, out: &mut RayOutput, trace: Option<&mut RayTrace>) -> Result<bool, String> {
    let m = &s.transform;
    let l = |x: f32| ld(x);
    let into = |p: &Vec4| -> Vec4 {
        let d = [0, 1, 2].map(|k| st(fsub(l(p[k]), l(m[12 + k]))));
        let row = |c: usize| st(fadd(fadd(fmul(l(m[c]), l(d[0])), fmul(l(m[c + 1]), l(d[1]))), fmul(l(m[c + 2]), l(d[2]))));
        [row(0), row(4), row(8), 0.0]
    };
    let local = RayInput { from: into(&input.from), to: into(&input.to), ..*input };
    out.shape_key_index += 1;
    let hit = s.child.cast_ray_traced(&local, out, trace)?;
    out.shape_key_index -= 1;
    if hit {
        let n = rotate(m, &[out.normal[0], out.normal[1], out.normal[2]]);
        out.normal = [n[0], n[1], n[2], 0.0];
        *out.key_at_index("the convex transform castRay 0x8CC670")? = 0;
    }
    Ok(hit)
}

impl CastRay for ListShape {
    /// `0x8C89B0`: ++idx; for each child i in order whose container isChildEnabled (`0x417620`,
    /// [`ListShape::is_child_enabled`]) answers yes and, when the input has a collection filter, whose
    /// filter answers yes for its collisionFilterInfo (`0x8C8A50`..`0x8C8A88`, the container's
    /// getCollisionFilterInfo `0x8C8840`), the child's castRay with the same input and output, a hit
    /// making i the best; --idx; a best of not −1 is written at the index.
    fn cast_ray_traced(&self, input: &RayInput, output: &mut RayOutput, mut trace: Option<&mut RayTrace>) -> Result<bool, String> {
        output.shape_key_index += 1;
        let mut best: i32 = -1;
        for (i, child) in self.children.iter().enumerate() {
            if !self.is_child_enabled(i as u32) {
                continue;
            }
            if let Some(filter) = input.filter {
                if !filter.is_child_enabled(input, child.collision_filter_info) {
                    continue;
                }
            }
            if child.shape.cast_ray_traced(input, output, trace.as_deref_mut())? {
                best = i as i32;
            }
        }
        output.shape_key_index -= 1;
        if best != -1 {
            *output.key_at_index("the list castRay 0x8C89B0")? = best as u32;
        }
        Ok(best != -1)
    }
}

impl CastRay for TriangleShape {
    fn cast_ray_traced(&self, input: &RayInput, output: &mut RayOutput, trace: Option<&mut RayTrace>) -> Result<bool, String> {
        triangle_cast_ray(&self.vertices, input, output, trace)
    }
}

/// `hkpTriangleShape` castRay `0x8ABD80` on the vertices A, B, C (`+0x20`, `+0x30`, `+0x40`; the only
/// fields it reads), spec §2.5. Both faces hit and the normal faces the ray's start; an edge test
/// passes down to a negative tolerance proportional to |n|²; a hit must be strictly closer than the
/// output's hitFraction; a ray in the triangle's plane, a degenerate triangle and any NaN miss. A miss
/// leaves the output untouched.
///
/// Every select here chooses between two values that are not the compared operands (the normal or its
/// negation by the sign of the start's distance, 0 or the inverse length by |n|² == 0), so none is a
/// minimum or maximum the compiler can fold; the gate's rows with a start on the plane (a fraction of
/// −0.0) and flipped normals (w = −0.0) hold the signs.
pub fn triangle_cast_ray(v: &[Vec4; 3], input: &RayInput, out: &mut RayOutput, trace: Option<&mut RayTrace>) -> Result<bool, String> {
    if let Some(t) = trace {
        t.triangles += 1;
    }
    let (a, b, c) = (v[0], v[1], v[2]);
    let (f, t) = (input.from, input.to);
    let l = |x: f32| ld(x);
    // 0x8ABDBF..0x8ABDE0: the edges.
    let e1 = [0, 1, 2].map(|k| st(fsub(l(b[k]), l(a[k]))));
    let e2 = [0, 1, 2].map(|k| st(fsub(l(c[k]), l(a[k]))));
    // 0x8ABDFE..0x8ABE42: n = e2 × e1 in the exe's operand order.
    let nx = st(fsub(fmul(l(e2[2]), l(e1[1])), fmul(l(e2[1]), l(e1[2]))));
    let ny = st(fsub(fmul(l(e1[2]), l(e2[0])), fmul(l(e2[2]), l(e1[0]))));
    let nz = st(fsub(fmul(l(e1[0]), l(e2[1])), fmul(l(e2[0]), l(e1[1]))));
    // 0x8ABE46..0x8ABEB2: the plane distances of the start and the end.
    let da = st(fadd(fadd(fmul(l(a[1]), l(ny)), fmul(l(nx), l(a[0]))), fmul(l(nz), l(a[2]))));
    let dot_f = st(fadd(fadd(fmul(l(ny), l(f[1])), fmul(l(f[0]), l(nx))), fmul(l(nz), l(f[2]))));
    let dist_f = st(fsub(l(dot_f), l(da)));
    let dot_t = st(fadd(fadd(fmul(l(t[1]), l(ny)), fmul(l(t[0]), l(nx))), fmul(l(t[2]), l(nz))));
    let dist_t = st(fsub(l(dot_t), l(da)));
    // 0x8ABEC6: the product unrounded against f64 0.0; `test ah, 1` — below 0 or unordered goes on.
    let prod = fmul(l(dist_t), l(dist_f));
    if !(prod < ZERO_BEA968 || prod.is_nan()) {
        // 0x8ABED7: a start off the plane (or NaN) misses; 0x8ABEE0: an end on the plane misses.
        if dist_f != 0.0 {
            return Ok(false);
        }
        if dist_t == 0.0 {
            return Ok(false);
        }
    }
    // 0x8ABF28..0x8ABF39: the difference stored, then the quotient.
    let tt = st(fdiv(l(dist_f), l(st(fsub(l(dist_f), l(dist_t))))));
    // 0x8ABF41: `fcomp; test ah, 0x41; jne` — only a strictly smaller fraction goes on.
    if !(out.hit_fraction > tt) {
        return Ok(false);
    }
    // 0x8ABF51..0x8ABF77: |n|² and the edge tolerance.
    let len2 = st(fadd(fadd(fmul(l(nx), l(nx)), fmul(l(ny), l(ny))), fmul(l(nz), l(nz))));
    let tol = st(fmul(l(len2), TRIANGLE_EDGE_TOLERANCE));
    // 0x8ABF7B..0x8ABFB8: the point on the plane.
    let u = st(fsub(1.0, l(tt)));
    let p = [0, 1, 2].map(|k| st(fadd(fmul(l(f[k]), l(u)), fmul(l(t[k]), l(tt)))));
    let ra = [0, 1, 2].map(|k| st(fsub(l(a[k]), l(p[k]))));
    let rb = [0, 1, 2].map(|k| st(fsub(l(b[k]), l(p[k]))));
    let edge = |cx: f32, cy: f32, cz: f32| st(fadd(fadd(fmul(l(cx), l(nx)), fmul(l(cy), l(ny))), fmul(l(cz), l(nz))));
    // 0x8AC006..0x8AC066: edge AB; `fcompp; test ah, 0x41; jp` — tol ≤ d goes on, NaN misses.
    let d1 = edge(
        st(fsub(fmul(l(rb[2]), l(ra[1])), fmul(l(rb[1]), l(ra[2])))),
        st(fsub(fmul(l(ra[2]), l(rb[0])), fmul(l(rb[2]), l(ra[0])))),
        st(fsub(fmul(l(rb[1]), l(ra[0])), fmul(l(ra[1]), l(rb[0])))),
    );
    if !(tol <= d1) {
        return Ok(false);
    }
    // 0x8AC077..0x8AC0F6: edge BC.
    let rc = [0, 1, 2].map(|k| st(fsub(l(c[k]), l(p[k]))));
    let d2 = edge(
        st(fsub(fmul(l(rc[2]), l(rb[1])), fmul(l(rc[1]), l(rb[2])))),
        st(fsub(fmul(l(rb[2]), l(rc[0])), fmul(l(rc[2]), l(rb[0])))),
        st(fsub(fmul(l(rc[1]), l(rb[0])), fmul(l(rb[1]), l(rc[0])))),
    );
    if !(tol <= d2) {
        return Ok(false);
    }
    // 0x8AC107..0x8AC161: edge CA.
    let d3 = edge(
        st(fsub(fmul(l(rc[1]), l(ra[2])), fmul(l(rc[2]), l(ra[1])))),
        st(fsub(fmul(l(rc[2]), l(ra[0])), fmul(l(ra[2]), l(rc[0])))),
        st(fsub(fmul(l(rc[0]), l(ra[1])), fmul(l(rc[1]), l(ra[0])))),
    );
    if !(tol <= d3) {
        return Ok(false);
    }
    out.hit_fraction = tt; // 0x8AC172
    // 0x8AC175: `fldz; fcom dist_f; test ah, 5; jp` — the normal as it is when 0 < dist_f, else
    // negated (`fchs`) with w = f32 [0xBEAA2C]; an unordered dist_f negates.
    let n = if 0.0 < dist_f { [nx, ny, nz, 0.0] } else { [-nx, -ny, -nz, NEG_ZERO] };
    // 0x8AC1AC..0x8AC1EE: L2 = (n1·n1 + n0·n0) + n2·n2 (`fld [+4]; fld [+0]; fld [+8]`: the first
    // product formed is n0·n0, added to n1·n1, then n2·n2); 0 gives the inverse 0 (`fucom; test ah,
    // 0x44; jnp`), anything else (NaN too) 1/F(_CIsqrt(L2)).
    let l2 = st(fadd(fadd(fmul(l(n[0]), l(n[0])), fmul(l(n[1]), l(n[1]))), fmul(l(n[2]), l(n[2]))));
    let inv = if l2 == 0.0 { 0.0 } else { st(fdiv(1.0, l(st(super::x87::fsqrt(l2))))) };
    // 0x8AC1F7..0x8AC214: the four lanes scaled, the key at the index.
    out.normal = n.map(|x| st(fmul(l(inv), l(x))));
    *out.key_at_index("the triangle castRay 0x8ABD80")? = NO_KEY;
    Ok(true)
}

// ---- castRayWithCollector (vtable +0x10, thiscall (input, cdBody, collector), ret 0xC) ----
//
// The world ray cast's per-body cast (`0x6B26D0`) hands each body's root shape the body's collidable as
// the root cdBody and the cast's collector; each shape passes every hit to the collector instead of
// keeping one in a shared output (the notes page's §5.6 and §16.5; gated by `world_cast_gate_n12`'s G4b).

/// `hkpCdBody` as the ray path passes it down: `+0x04` the shape key, `+0x08` the motion (an
/// hkTransform) and `+0x0C` the parent (none for the root collidable). `+0x00`, the shape, is the one
/// being cast, so it is not held here.
#[derive(Clone, Copy, Debug)]
pub struct CdBody<'a> {
    pub key: u32,
    pub motion: Transform,
    pub parent: Option<&'a CdBody<'a>>,
}

/// `hkpRayHitCollector`: `+0x04` earlyOutHitFraction, read before each leaf and by the ray VM after
/// each terminal; vtable slot 0 `addRayHit(cdBody, output)` (`ret 8`).
pub trait RayHitCollector {
    fn early_out(&self) -> f32;
    fn add_ray_hit(&mut self, body: &CdBody, out: &RayOutput) -> Result<(), String>;
}

/// castRayWithCollector of a shape whose cdBody is `body`. `trace` records what [`RayTrace`] holds.
pub trait CastRayWithCollector {
    fn cast_ray_with_collector(&self, input: &RayInput, body: &CdBody, collector: &mut dyn RayHitCollector, trace: Option<&mut RayTrace>) -> Result<(), String>;
}

/// `0x8A8FB0`, the castRayWithCollector of every convex leaf and of the triangle: a fresh output
/// (hitFraction the collector's earlyOut, extraInfo and shapeKeys[0] `0xFFFFFFFF`, index 0), the
/// shape's castRay `+0x20` (`cast`), and on a hit the normal turned by the cdBody's motion T,
/// x = (T8·z + (x·T0 + T4·y)), y = ((T1·x + y·T5) + T9·z), z = (z·T10 + (x·T2 + T6·y)), each in
/// x87 with one rounding and in the listing's operand order, w +0, then `addRayHit(cdBody, output)`.
fn convex_collect(cast: impl FnOnce(&mut RayOutput) -> Result<bool, String>, body: &CdBody, collector: &mut dyn RayHitCollector) -> Result<(), String> {
    let mut out = RayOutput { hit_fraction: collector.early_out(), ..RayOutput::new() };
    if !cast(&mut out)? {
        return Ok(());
    }
    let t = body.motion.map(ld);
    let (x, y, z) = (ld(out.normal[0]), ld(out.normal[1]), ld(out.normal[2]));
    out.normal = [
        st(fadd(fmul(t[8], z), fadd(fmul(x, t[0]), fmul(t[4], y)))),
        st(fadd(fadd(fmul(t[1], x), fmul(y, t[5])), fmul(t[9], z))),
        st(fadd(fmul(z, t[10]), fadd(fmul(x, t[2]), fmul(t[6], y)))),
        0.0,
    ];
    collector.add_ray_hit(body, &out)
}

impl CastRayWithCollector for RootShape {
    fn cast_ray_with_collector(&self, input: &RayInput, body: &CdBody, collector: &mut dyn RayHitCollector, trace: Option<&mut RayTrace>) -> Result<(), String> {
        match self {
            RootShape::List(l) => l.cast_ray_with_collector(input, body, collector, trace),
            RootShape::Convex(c) => c.cast_ray_with_collector(input, body, collector, trace),
        }
    }
}

impl CastRayWithCollector for ChildShape {
    fn cast_ray_with_collector(&self, input: &RayInput, body: &CdBody, collector: &mut dyn RayHitCollector, trace: Option<&mut RayTrace>) -> Result<(), String> {
        match self {
            ChildShape::Mopp(m) => m.cast_ray_with_collector(input, body, collector, trace),
            ChildShape::Convex(c) => c.cast_ray_with_collector(input, body, collector, trace),
        }
    }
}

impl CastRayWithCollector for Convex {
    fn cast_ray_with_collector(&self, input: &RayInput, body: &CdBody, collector: &mut dyn RayHitCollector, trace: Option<&mut RayTrace>) -> Result<(), String> {
        match self {
            Convex::Vertices(h) => convex_collect(|out| hull_cast_ray(h, input, out, trace), body, collector),
            Convex::Box(b) => convex_collect(|out| box_cast_ray(b, input, out, trace), body, collector),
            Convex::Capsule(c) => convex_collect(|out| capsule_cast_ray(c, input, out, trace), body, collector),
            Convex::Cylinder(_) => Err(CYLINDER_CAST_RAY.to_string()),
            Convex::Translate(t) => translate_collect(t, input, body, collector, trace),
            Convex::Transform(t) => transform_collect(t, input, body, collector, trace),
            Convex::Sphere(s) => convex_collect(|out| sphere_shape_cast_ray(s, input, out, trace), body, collector),
        }
    }
}

impl CastRayWithCollector for TriangleShape {
    fn cast_ray_with_collector(&self, input: &RayInput, body: &CdBody, collector: &mut dyn RayHitCollector, trace: Option<&mut RayTrace>) -> Result<(), String> {
        convex_collect(|out| triangle_cast_ray(&self.vertices, input, out, trace), body, collector)
    }
}

/// `hkpConvexTranslateShape` castRayWithCollector `0x8CB770`: the input copied with from and to moved
/// by −t on four lanes (F(p − t)), and the child's castRayWithCollector with the cdBody {child, key 0,
/// the parent's motion, the parent}.
fn translate_collect(s: &ConvexTranslateShape, input: &RayInput, body: &CdBody, collector: &mut dyn RayHitCollector, trace: Option<&mut RayTrace>) -> Result<(), String> {
    let tr = s.translation;
    let moved = RayInput { from: [0, 1, 2, 3].map(|k| st(fsub(ld(input.from[k]), ld(tr[k])))), to: [0, 1, 2, 3].map(|k| st(fsub(ld(input.to[k]), ld(tr[k])))), ..*input };
    let child = CdBody { key: 0, motion: body.motion, parent: Some(body) };
    s.child.cast_ray_with_collector(&moved, &child, collector, trace)
}

/// `hkpConvexTransformShape` castRayWithCollector `0x8CC850`: the input copied with from and to taken
/// into the child's frame by Lᵀ(p − L.t) as `0x8CC670` does, each operation in this listing's order
/// (which differs between from and to: d = F(from − t), e = F(to − t)):
/// from' = (L2·d.z + (L0·d.x + L1·d.y), (L5·d.y + L4·d.x) + L6·d.z, (d.x·L8 + d.y·L9) + d.z·L10, +0),
/// to' = (L2·e.z + (L0·e.x + L1·e.y), (L4·e.x + L5·e.y) + L6·e.z, e.z·L10 + (e.y·L9 + e.x·L8), +0);
/// the child's motion is the parent's times L (`0x893280`, [`set_mul`]), and the child's
/// castRayWithCollector runs with the cdBody {child, key 0, that motion, the parent}.
fn transform_collect(s: &ConvexTransformShape, input: &RayInput, body: &CdBody, collector: &mut dyn RayHitCollector, trace: Option<&mut RayTrace>) -> Result<(), String> {
    let m = s.transform.map(ld);
    let d = [0, 1, 2].map(|k| ld(st(fsub(ld(input.from[k]), m[12 + k]))));
    let e = [0, 1, 2].map(|k| ld(st(fsub(ld(input.to[k]), m[12 + k]))));
    let from = [
        st(fadd(fmul(m[2], d[2]), fadd(fmul(m[0], d[0]), fmul(m[1], d[1])))),
        st(fadd(fadd(fmul(m[5], d[1]), fmul(m[4], d[0])), fmul(m[6], d[2]))),
        st(fadd(fadd(fmul(d[0], m[8]), fmul(d[1], m[9])), fmul(d[2], m[10]))),
        0.0,
    ];
    let to = [
        st(fadd(fmul(m[2], e[2]), fadd(fmul(m[0], e[0]), fmul(m[1], e[1])))),
        st(fadd(fadd(fmul(m[4], e[0]), fmul(m[5], e[1])), fmul(m[6], e[2]))),
        st(fadd(fmul(e[2], m[10]), fadd(fmul(e[1], m[9]), fmul(e[0], m[8])))),
        0.0,
    ];
    let local = RayInput { from, to, ..*input };
    let child = CdBody { key: 0, motion: set_mul(&body.motion, &s.transform), parent: Some(body) };
    s.child.cast_ray_with_collector(&local, &child, collector, trace)
}

impl CastRayWithCollector for ListShape {
    /// `0x8CC2B0` (the collection base, the game list's slot): every key from the container's
    /// getFirstKey (slot 2, `0x6D5640`: 0) through getNextKey (slot 3, `0x417600`: key + 1 below the
    /// count, else −1), with no isChildEnabled, unlike castRay `0x8C89B0`; when the input has a
    /// collection filter it is asked first (`0x8CC370`..`0x8CC389`, the child's collisionFilterInfo),
    /// then the child's castRayWithCollector with the cdBody {child, key, the parent's motion, the
    /// parent}.
    ///
    /// An empty list is an error: getFirstKey answers 0 whatever the count, so the exe would cast a
    /// child the list does not have.
    fn cast_ray_with_collector(&self, input: &RayInput, body: &CdBody, collector: &mut dyn RayHitCollector, mut trace: Option<&mut RayTrace>) -> Result<(), String> {
        if self.children.is_empty() {
            return Err("the game list's castRayWithCollector 0x8CC2B0 on a list with no children: its getFirstKey 0x6D5640 answers key 0 whatever the count".into());
        }
        for (i, child) in self.children.iter().enumerate() {
            if let Some(filter) = input.filter {
                if !filter.is_child_enabled(input, child.collision_filter_info) {
                    continue;
                }
            }
            let b = CdBody { key: i as u32, motion: body.motion, parent: Some(body) };
            child.shape.cast_ray_with_collector(input, &b, collector, trace.as_deref_mut())?;
        }
        Ok(())
    }
}

impl CastRayWithCollector for MoppBvTreeShape {
    /// `0xA12740`: the mesh's cdBody {the mesh (`+0x34`), key 0, the parent's motion, the parent}, then
    /// the collector VM `0xA4AE10` over the code with the mesh's container ([`RayVm::collect`]).
    fn cast_ray_with_collector(&self, input: &RayInput, body: &CdBody, collector: &mut dyn RayHitCollector, mut trace: Option<&mut RayTrace>) -> Result<(), String> {
        let mesh = CdBody { key: 0, motion: body.motion, parent: Some(body) };
        RayVm::collect(self, input, &mesh, collector, &mut trace)
    }
}

// ---- the world ray cast: hkpWorldRayCaster::castRay 0x6B2890 and its per-handle cast 0x6B26D0 ----
//
// The notes page's §4 and §16.6; gated by `world_cast_gate_n12`'s G5.

/// `hkpWorldRayCastInput` (0x30 bytes): `+0x00` from, `+0x10` to, `+0x20` enableShapeCollectionFilter
/// (a byte; the game's `0x4157C0` sets it to mask ≠ 0), `+0x24` filterInfo, the layer mask.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldRayCastInput {
    pub from: Vec4,
    pub to: Vec4,
    pub enable_shape_collection_filter: bool,
    pub filter_info: u32,
}

/// What the per-handle cast `0x6B26D0` reads of a broadphase handle's collidable (`handle +
/// (i8)handle[+5]`): `+0x00` the shape (`None` = NULL), `+0x04` the shape key, `+0x08` the motion's
/// hkTransform and `+0x1C` the collisionFilterInfo.
#[derive(Clone, Copy, Debug)]
pub struct Collidable<'a> {
    pub shape: Option<&'a RootShape>,
    pub key: u32,
    pub motion: Transform,
    pub filter_info: u32,
}

/// `0x724ED0`, slot 1 of the filter's `+0x14` (vtable `0xBD2280`), `(hkBool*, input, collidable)`: a
/// collidable passes when its layer (`collisionFilterInfo & 31`) is 0 or its bit is set in the input's
/// filterInfo.
pub fn layer_mask_collidable(input: &WorldRayCastInput, collidable_info: u32) -> bool {
    let layer = collidable_info & 31;
    layer == 0 || input.filter_info & (1 << layer) != 0
}

/// A collector of the world ray cast (`hkpRayHitCollector` as `0x6B26D0` hands it to each body's
/// castRayWithCollector): `+0x04` earlyOutHitFraction and addRayHit, with the root collidable the hit's
/// cdBody chain ends at, which is the handle the cast was made for (`0x6B26D0` passes the collidable as
/// the root cdBody).
pub trait WorldRayHitCollector<H> {
    fn early_out(&self) -> f32;
    fn add_ray_hit(&mut self, root: H, body: &CdBody, out: &RayOutput) -> Result<(), String>;
}

/// `hkpWorldRayCastOutput` as a collector holds it (`collector + 0x10`): `+0x00` normal, `+0x10`
/// hitFraction, `+0x14` extraInfo, `+0x20` shapeKeys, `+0x50` the root collidable (`None` = NULL).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldRayCastOutput<H> {
    pub normal: Vec4,
    pub hit_fraction: f32,
    pub extra_info: u32,
    pub shape_keys: [u32; KEY_SLOTS],
    pub root: Option<H>,
}

/// `hkpClosestRayHitCollector` (vtable `0xBA8B2C`, slot 0 `0x8BF450`): `+0x04` earlyOut and the
/// closest hit so far.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClosestRayHit<H> {
    pub early_out: f32,
    pub hit: WorldRayCastOutput<H>,
}

impl<H> ClosestRayHit<H> {
    /// The words the game collector's constructor `0x416F10` writes in its Havok part: earlyOut and
    /// hitFraction f32 `[0xB9B664]` = 1.0, extraInfo and shapeKeys[0] `0xFFFFFFFF`, the root NULL. The
    /// exe leaves the normal and shapeKeys[1..8] unwritten; here they are 0, which an accepted hit
    /// overwrites (the keys up to their terminator) and which no reader takes without a hit.
    pub fn new() -> ClosestRayHit<H> {
        let mut shape_keys = [0; KEY_SLOTS];
        shape_keys[0] = NO_KEY;
        ClosestRayHit { early_out: 1.0, hit: WorldRayCastOutput { normal: [0.0; 4], hit_fraction: 1.0, extra_info: NO_KEY, shape_keys, root: None } }
    }
}

impl<H> Default for ClosestRayHit<H> {
    fn default() -> Self {
        Self::new()
    }
}

/// `0x8D1EA0(keys, capacity 8, cdBody)` (`0x8BF4A2`): the keys of the cdBody chain from the level below
/// the root down to the leaf, the root's own key not included, at most capacity − 1 of them (the levels
/// nearest the root kept), then `0xFFFFFFFF`; slots after the terminator keep what they held. The chain
/// is gathered into 8 stack slots unchecked (`0x8D1EB0`), so a chain of more than 8 levels below the root
/// overwrites the function's return address: an error here.
fn chain_keys(keys: &mut [u32; KEY_SLOTS], body: &CdBody) -> Result<(), String> {
    let mut chain: Vec<u32> = Vec::new();
    let mut b = body;
    while let Some(p) = b.parent {
        chain.push(b.key);
        b = p;
    }
    if chain.len() > KEY_SLOTS {
        return Err(format!("0x8D1EA0: a cdBody chain of {} levels below its root, more than the {KEY_SLOTS} stack slots it gathers them in", chain.len()));
    }
    let mut count = 0;
    for &k in chain.iter().rev().take(KEY_SLOTS - 1) {
        keys[count] = k;
        count += 1;
    }
    keys[count] = NO_KEY;
    Ok(())
}

impl<H: Copy> WorldRayHitCollector<H> for ClosestRayHit<H> {
    fn early_out(&self) -> f32 {
        self.early_out
    }

    /// `0x8BF450` addRayHit(cdBody, output), `ret 8`: a hit strictly closer than the one held
    /// (`fld [out+0x10]; fld [this+0x20]; fcompp; test ah, 0x41; jne`, so an equal or unordered fraction
    /// is refused) replaces it: the normal and the fraction (each word through `fld`/`fstp`), extraInfo,
    /// the keys of the hit's cdBody chain ([`chain_keys`]), the root collidable, and earlyOut = the
    /// fraction.
    fn add_ray_hit(&mut self, root: H, body: &CdBody, out: &RayOutput) -> Result<(), String> {
        if !(self.hit.hit_fraction > out.hit_fraction) {
            return Ok(());
        }
        self.hit.normal = out.normal.map(|x| st(ld(x)));
        self.hit.hit_fraction = st(ld(out.hit_fraction));
        self.hit.extra_info = out.extra_info;
        chain_keys(&mut self.hit.shape_keys, body)?;
        self.hit.root = Some(root);
        self.early_out = st(ld(out.hit_fraction));
        Ok(())
    }
}

/// The collector `0x6B26D0` hands a body's castRayWithCollector: the world collector, with the handle
/// the cast is made for as the root of every hit's chain.
struct RootedCollector<'c, H> {
    root: H,
    inner: &'c mut dyn WorldRayHitCollector<H>,
}

impl<H: Copy> RayHitCollector for RootedCollector<'_, H> {
    fn early_out(&self) -> f32 {
        self.inner.early_out()
    }

    fn add_ray_hit(&mut self, body: &CdBody, out: &RayOutput) -> Result<(), String> {
        self.inner.add_ray_hit(self.root, body, out)
    }
}

/// `p − T.t` turned into the body's frame as `0x6B26D0` does (`0x6B2726`..`0x6B27BD` for from,
/// `0x6B27C2`..`0x6B2855` for to), in SSE f32 with the listing's operands: d = (p.x − T12, p.y − T13,
/// p.z − T14); x = (T0·d.x + d.z·T2) + d.y·T1, y = (T4·d.x + T6·d.z) + T5·d.y,
/// z = (T8·d.x + T10·d.z) + T9·d.y, w = +0 (`xorps`).
fn into_body_frame(t: &Transform, p: &Vec4) -> Vec4 {
    let d = [sse::sub(p[0], t[12]), sse::sub(p[1], t[13]), sse::sub(p[2], t[14])];
    [
        sse::add(sse::add(sse::mul(t[0], d[0]), sse::mul(d[2], t[2])), sse::mul(d[1], t[1])),
        sse::add(sse::add(sse::mul(t[4], d[0]), sse::mul(t[6], d[2])), sse::mul(t[5], d[1])),
        sse::add(sse::add(sse::mul(t[8], d[0]), sse::mul(t[10], d[2])), sse::mul(t[9], d[1])),
        0.0,
    ]
}

/// `hkpWorldRayCaster::castRay` `0x6B2890(broadphase, input, filter, cache, collector)` with the filter
/// the game's `0x415670` builds (its `+0x14` the collidable test [`layer_mask_collidable`], its `+0x10`
/// the child filter [`ShapeRayFilter::LayerMask`]; the image's two other callers of `0x6B2890`,
/// `0x6B29B0` and `0x8D6330`, have no caller), over the broadphase `bp`.
///
/// `0x6B2890` installs the child filter when the input's enable byte is set (`0x6B28F0`), makes one
/// cast from the input's from to its to through the broadphase's castRay `0x933130`
/// ([`Broadphase::cast_ray`], `cache` its castInput `+0x1C`) and the per-handle cast `0x6B26D0` for each
/// handle the walk hands over, which the walk is given the collector's earlyOut back from:
/// - the handle's collidable (`collidable`; an error ends the cast with that error); a NULL shape
///   returns at once (`0x6B26F6`);
/// - [`layer_mask_collidable`] on its collisionFilterInfo, a refusal returning at once (`0x6B271A`);
/// - from and to into the collidable's frame ([`into_body_frame`]), the shape input's filterInfo the
///   input's mask (`0x6B285D`), and the shape's castRayWithCollector (vtable `+0x10`) with the
///   collidable as the root cdBody {its key, its motion, no parent} and the collector.
pub fn world_cast_ray<'s, H: Copy + Eq + Hash + Ord + Debug>(
    bp: &Broadphase<H>,
    input: &WorldRayCastInput,
    cache: Option<&AabbCache>,
    collector: &mut dyn WorldRayHitCollector<H>,
    collidable: &mut dyn FnMut(H) -> Result<Collidable<'s>, String>,
) -> Result<(), String> {
    let child_filter = input.enable_shape_collection_filter.then_some(ShapeRayFilter::LayerMask);
    let mut failed: Option<String> = None;
    bp.cast_ray(input.from, &[input.to], cache, &mut |h, _cast| {
        if failed.is_some() {
            return 0.0;
        }
        let c = match collidable(h) {
            Ok(c) => c,
            Err(e) => {
                failed = Some(e);
                return 0.0;
            }
        };
        let Some(shape) = c.shape else {
            return collector.early_out();
        };
        if !layer_mask_collidable(input, c.filter_info) {
            return collector.early_out();
        }
        let shape_input = RayInput { from: into_body_frame(&c.motion, &input.from), to: into_body_frame(&c.motion, &input.to), filter_info: input.filter_info, filter: child_filter };
        let root = CdBody { key: c.key, motion: c.motion, parent: None };
        let mut rooted = RootedCollector { root: h, inner: &mut *collector };
        if let Err(e) = shape.cast_ray_with_collector(&shape_input, &root, &mut rooted, None) {
            failed = Some(e);
            return 0.0;
        }
        collector.early_out()
    });
    failed.map_or(Ok(()), Err)
}

/// f32 `[0xB977F8]` = 1e−4: the clip's per-axis length at or below which the segment is parallel to the
/// slab (`0x414144`).
const CLIP_PARALLEL_EPS: f32 = f32::from_bits(0x38D1_B717);

/// `0x414090` (ECX = &min, ESI = &from, cdecl `(&to, &max)`; AL): the segment from → to clipped in place
/// to the box min..max, as the game's `0x415670` clips a world ray to the broadphase extents before the
/// caster (the notes page's §2 and §16.7). In SSE f32 with the listing's operands; a comparison that
/// is unordered takes the branch `comiss` gives it.
/// - d = to − from (four lanes); entry t = 0.0, exit t = 1.0.
/// - Per axis x, y, z: when |d_k| (x87 `fabs`, `0x401750`) is not above 1e−4 (or is NaN) the start
///   and the end must both lie in [min_k, max_k] (`0x414232`..`0x414263`). Otherwise inv = 1/d_k and, for
///   each slab plane p (min_k, then max_k), t = inv·(p − from_k): a t in [0, 1] is an entry when the
///   start is outside that plane and an exit when the end is (entry = t unless entry > t, exit = t unless
///   t > exit); a t outside [0, 1] or NaN misses when the start is outside that plane (min_k − from_k > 0,
///   or 0 > max_k − from_k). After each axis an entry above the exit misses.
/// - Then exit < 1 sets to = from + d·exit, and entry > 0 sets from = from + d·entry (from the original
///   from; x, y, z as from_k + d_k·t, w as d_w·t + from_w).
pub fn clip_segment(min: &Vec4, max: &Vec4, from: &mut Vec4, to: &mut Vec4) -> bool {
    let d = [0, 1, 2, 3].map(|k| sse::sub(to[k], from[k]));
    let (mut enter, mut exit) = (0.0f32, 1.0f32);
    for k in 0..3 {
        // 0x414134..0x414153: fld d_k; fabs; fcompi with the f32 eps; jbe = not above, or unordered.
        if d[k].abs() > CLIP_PARALLEL_EPS {
            let inv = sse::div(1.0, d[k]);
            let in_range = |t: f32| !(t < 0.0 || t.is_nan()) && !(1.0 < t || t.is_nan());
            // 0x41417A..0x4141CD: the min plane.
            let below = sse::sub(min[k], from[k]);
            let t1 = sse::mul(inv, below);
            if in_range(t1) {
                if min[k] > from[k] && !(enter > t1) {
                    enter = t1;
                }
                if min[k] > to[k] && !(t1 > exit) {
                    exit = t1;
                }
            } else if below > 0.0 {
                return false;
            }
            // 0x4141D3..0x414228: the max plane.
            let above = sse::sub(max[k], from[k]);
            let t2 = sse::mul(inv, above);
            if in_range(t2) {
                if from[k] > max[k] && !(enter > t2) {
                    enter = t2;
                }
                if to[k] > max[k] && !(t2 > exit) {
                    exit = t2;
                }
            } else if 0.0 > above {
                return false;
            }
        } else if min[k] > from[k] || from[k] > max[k] || min[k] > to[k] || to[k] > max[k] {
            return false;
        }
        // 0x414276..0x41427F
        if enter > exit {
            return false;
        }
    }
    let f = *from;
    // 0x4142A4..0x414300
    if 1.0 > exit {
        for k in 0..3 {
            to[k] = sse::add(f[k], sse::mul(d[k], exit));
        }
        to[3] = sse::add(sse::mul(d[3], exit), f[3]);
    }
    // 0x414305..0x414353
    if enter > 0.0 {
        for k in 0..3 {
            from[k] = sse::add(f[k], sse::mul(d[k], enter));
        }
        from[3] = sse::add(sse::mul(d[3], enter), f[3]);
    }
    true
}

// ---- the game's world ray: 0x4157C0 with 0x415670, its collector 0x412D70 and its record 0x414530 ----
//
// The notes page's §1, §2, §5.7, §5.8 and §16.9 (`havok_contact/n12_world_raycast/README.md`); gated by
// `world_cast_gate_n12`'s G6.

/// f32 `[0xB9B664]` = 1.0: how far `0x415670` draws the broadphase's extents in on each side before it
/// clips the ray to them.
const EXTENTS_INSET: f32 = 1.0;
/// f32 `[0xB929D8]` = 0.001: the per-lane distance within which `0x417030` calls two points the same
/// (`0x41436D`, `0x414406`).
const SAME_POINT_EPS: f32 = f32::from_bits(0x3A83_126F);
/// The most ignore keys the game collector holds (`+0x70`, u32 × 64; `0x416C90` copies at most this many).
pub const GAME_RAY_IGNORE_KEYS: usize = 64;
/// `hkpCollisionDispatcher::m_hasAlternateType` of the world's dispatcher (`[[[0x117504C] + 0x23C] + 0x74]
/// + 0x110`, one word per shape type, bit t set for each type t the shape also is): the words of the
/// captures `20261103_new-game-first-mission-start`, `20261021_chris-jacobs-mid-mission` and
/// `20261021_clean-load-chris-jacobs-7-percent`, equal in all three.
const ALTERNATE_TYPES: [u32; 32] = [
    0x0000_0001, 0x0200_0002, 0x0200_0006, 0x0200_000A, 0x0200_0012, 0x0200_0022, 0x0200_0042, 0x0200_0082,
    0x0000_0100, 0x0000_0200, 0x0000_0500, 0x0000_0A00, 0x0200_1002, 0x0200_2002, 0x0100_4000, 0x0000_8100,
    0x0001_0000, 0x0002_0000, 0x0004_0000, 0x0208_0000, 0x0010_0000, 0x0020_0000, 0x0040_0100, 0x0080_0000,
    0x0100_0000, 0x0200_0000, 0x0400_0000, 0x0900_0000, 0x1000_0000, 0x2000_0000, 0x4000_0000, 0x8000_0000,
];
/// The alternate type the surface's root test asks (`0x536C9E`): a shape collection (type 8).
const SHAPE_COLLECTION: u8 = 8;
/// `[0x245FDB0]`, a SecuROM data word the surface subtracts the leaf level's key width from
/// (`0x536C77`): 0x20 in the captures `20261103_new-game-first-mission-start` and
/// `20261021_chris-jacobs-mid-mission` (0 in the unpacked file, before SecuROM fills it).
const SURFACE_KEY_BITS: u32 = 0x20;
/// The width `0x40E0B0` answers for every shape but a single-child bv tree over a triangle collection
/// (`0x40E0DD`, `mov ebx, 8`).
const SURFACE_LEAF_WIDTH: u32 = 8;

/// Whether shape type `t` also is type `alt` in the world's dispatcher ([`ALTERNATE_TYPES`]).
fn has_alternate_type(t: u8, alt: u8) -> bool {
    ALTERNATE_TYPES[usize::from(t & 31)] >> alt & 1 != 0
}

/// The game's world ray, as a caller of `0x4157C0` gives it: from and to (`*ECX`, `*EAX`), the layer
/// mask (the third argument's u32), the game collector's ignore keys (`0x416C90`'s keys; owner guids,
/// `[link + 0x40] + 0x10`), its any-hit byte (`+0x174`) and the broadphase's AABB cache (the fourth
/// argument).
#[derive(Clone, Copy, Debug)]
pub struct GameRay<'a> {
    pub from: [f32; 3],
    pub to: [f32; 3],
    pub layer_mask: u32,
    pub ignore: &'a [u32],
    pub any_hit: bool,
    pub cache: Option<&'a AabbCache>,
}

/// The game's ray result record (`0x2C` bytes, `0x414530`) as far as it is the cast's: the hit normal
/// (`+0x00`), point (`+0x0C`), the fraction along the caller's own segment (`+0x1C`), the root collidable
/// (whose owner is `+0x20` and whose `0x2001` link is `+0x18`), the surface (`+0x24`: two u16) and the
/// surface's byte 4 (`+0x28`). The record's `+0x29` is the surface's byte 5, which neither `0x536BE0` nor
/// `0x414530` writes (a byte of `0x414530`'s stack); it is not kept. Also the hit's raw shape keys and its
/// fraction on the clipped segment, which the game collector holds (`+0x30`, `+0x20`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GameRayHit<H> {
    pub normal: [f32; 3],
    pub point: [f32; 3],
    pub fraction: f32,
    pub root: H,
    pub surface: [u16; 2],
    /// `+0x28`: the surface's byte 4, the DL argument of `0x40E240` (`0x536C05` on a keyed hit,
    /// `0x536CDA` writes 0 on a hit without keys); `0x414530` passes 0 (`0x4145DD`).
    pub surface_flag: u8,
    pub shape_keys: [u32; KEY_SLOTS],
    pub hit_fraction: f32,
}

/// The DL argument `0x414530` gives the surface `0x40E240` (`xor dl, dl` at `0x4145DD`): the record's
/// byte `+0x28` on a keyed hit.
const RECORD_SURFACE_FLAG: u8 = 0;

/// The game's ray collector (vtable `0xBA8B34`) as `0x4157C0`'s callers build it, `addRayHit`
/// `0x412D70`: Havok's closest hit ([`ClosestRayHit`], `0x8BF450`) behind the game's tests.
/// `owner_of` answers the guid of the owner (`[link + 0x40] + 0x10`) of a root collidable's `0x2001` link,
/// `None` for a collidable without one.
///
/// The collector's `+0x190` bits 0 and 1 (the `0x2003` test `0x412DE1` and the type and mass test
/// `0x412E18`) are clear on every call of `0x4157C0`: its constructors clear them and no caller sets them
/// (the notes page's §16.9), so they are not here.
pub struct GameRayCollector<'a, H> {
    pub closest: ClosestRayHit<H>,
    ignore: &'a [u32],
    any_hit: bool,
    owner_of: &'a dyn Fn(H) -> Option<u32>,
}

impl<'a, H> GameRayCollector<'a, H> {
    /// The collector `0x416F10` / `0x416C90` construct, with `ignore` (at most
    /// [`GAME_RAY_IGNORE_KEYS`]) and the any-hit byte its caller stores.
    pub fn new(ignore: &'a [u32], any_hit: bool, owner_of: &'a dyn Fn(H) -> Option<u32>) -> Result<GameRayCollector<'a, H>, String> {
        if ignore.len() > GAME_RAY_IGNORE_KEYS {
            return Err(format!("the game ray collector holds at most {GAME_RAY_IGNORE_KEYS} ignore keys (0x416C90), not {}", ignore.len()));
        }
        Ok(GameRayCollector { closest: ClosestRayHit::new(), ignore, any_hit, owner_of })
    }
}

impl<H: Copy> WorldRayHitCollector<H> for GameRayCollector<'_, H> {
    fn early_out(&self) -> f32 {
        self.closest.early_out
    }

    /// `0x412D70(cdBody, output)`, `ret 8`: a root collidable without a `0x2001` link is refused
    /// (`0x412DB0`), so is one whose link's owner is an ignore key (`0x412DD0`..`0x412DDF`); otherwise
    /// `0x8BF450` decides. With the any-hit byte set, earlyOut is then +0.0 (`0x412E9B`..`0x412EA7`),
    /// whether `0x8BF450` took the hit or not.
    fn add_ray_hit(&mut self, root: H, body: &CdBody, out: &RayOutput) -> Result<(), String> {
        let Some(owner) = (self.owner_of)(root) else { return Ok(()) };
        if self.ignore.contains(&owner) {
            return Ok(());
        }
        self.closest.add_ray_hit(root, body, out)?;
        if self.any_hit {
            self.closest.early_out = 0.0;
        }
        Ok(())
    }
}

/// `0x417030(a = ECX, b, eps)`: whether `a` and `b` are within `eps` of each other on x, y and z, each
/// lane's difference rounded to f32 (`fsub`, `fstp dword`), its x87 `fabs` (`0x401750`) not above `eps`
/// (`jb` refuses a larger or unordered one); the w lane is computed and masked off (`and eax, 0xE`).
fn same_point(a: &Vec4, b: &Vec4, eps: f32) -> bool {
    (0..3).all(|k| {
        let d = st(fsub(ld(a[k]), ld(b[k]))).abs();
        eps >= d
    })
}

/// `0x414360(hf, from_user, to_user)` with ECX = the clipped from, EDI = the clipped to and ESI = the
/// point buffer: the point P = from + (to − from)·hf on four lanes (SSE), and the fraction on the
/// caller's own segment:
/// - hf when both ends are the caller's ([`same_point`] with [`SAME_POINT_EPS`]: the clip moved neither);
/// - else 0.0 when the caller's segment is not longer than 1e−4 (`0x41449D`, x87 `fsqrt` `0x401740` of
///   the SSE sum (dz² + dy²) + dx², unordered included; `0x414521` returns the zero stored at `0x4143F7`);
/// - else r = |P − from_user| / f32(|to_user − from_user|) (x87), +0.0 when r is below 0, 1.0 when its
///   f32 is above 1.0, else its f32.
pub(crate) fn record_point_fraction(from: &Vec4, to: &Vec4, hf: f32, from_user: &Vec4, to_user: &Vec4) -> (Vec4, f32) {
    let d = [0, 1, 2, 3].map(|k| sse::mul(sse::sub(to[k], from[k]), hf));
    let p = [sse::add(from[0], d[0]), sse::add(from[1], d[1]), sse::add(d[2], from[2]), sse::add(d[3], from[3])];
    if same_point(from, from_user, SAME_POINT_EPS) && same_point(to, to_user, SAME_POINT_EPS) {
        return (p, hf);
    }
    let length_sq = |a: &Vec4, b: &Vec4| {
        let e = [0, 1, 2].map(|k| sse::sub(a[k], b[k]));
        sse::add(sse::add(sse::mul(e[2], e[2]), sse::mul(e[1], e[1])), sse::mul(e[0], e[0]))
    };
    let length = fsqrt(length_sq(to_user, from_user));
    if !(length > ld(CLIP_PARALLEL_EPS)) {
        return (p, 0.0);
    }
    let r = fdiv(fsqrt(length_sq(&p, from_user)), ld(st(length)));
    if 0.0 > r {
        return (p, 0.0);
    }
    let rf = st(r);
    (p, if rf > 1.0 { 1.0 } else { rf })
}

/// One level of the shape chain the surface walks: the root shape or a list's child.
#[derive(Clone, Copy)]
enum SurfaceLevel<'a> {
    Root(&'a RootShape),
    Child(&'a ChildShape),
}

impl SurfaceLevel<'_> {
    fn shape_type(&self) -> u8 {
        match self {
            SurfaceLevel::Root(s) => s.shape_type(),
            SurfaceLevel::Child(s) => s.shape_type(),
        }
    }
}

/// `0x40E0B0` (ECX = a shape): the key width of the leaf level under it, 8 for every shape the port holds.
/// Only a bv tree (type 11 alternate, `0x40E0D6`) whose container (`0xA0CC90` → the mesh's `0x8CBDC0`,
/// mesh `+0x10`) holds exactly one child (`0x725590`: the subparts' triangle counts summed) asks that
/// child, and answers its `+0x30` when it is a triangle collection (type 22 alternate, `0x40E12A`). The
/// mesh's child is the triangle `getChildShape` `0x725600` builds (vtable `0xB57B34`, type 4: G6b), which
/// is not, so a MOPP over a one-triangle mesh answers 8 as well.
fn surface_leaf_width() -> u32 {
    SURFACE_LEAF_WIDTH
}

/// The surface `0x40E240` (moved body `0x536BE0`; EDI = the hit's shape keys, ECX = the root collidable's
/// shape, DL = 0) of a hit on `root` with the collector's `keys`, its two u16:
/// - no key (`keys[0]` = `0xFFFFFFFF`): `0xFFFF`, `0xFFFF` (`0x536CC7`);
/// - else, with n the keys after the first before the terminator, the chain walked n levels down from
///   the root, a list (type 10 alternate, `0x536C3A`) going to its child `keys[i]` (`[+0x18] + 16·key`)
///   and any other level staying; then u16 1 = `keys[n] >> (0x20 − width)` ([`SURFACE_KEY_BITS`],
///   [`surface_leaf_width`]; `shr` by cl, so the count is taken mod 32); u16 0 = `keys[0]`'s low half when
///   the root is a shape collection (type 8 alternate, `0x536CA1`), else 0.
pub fn ray_surface(root: &RootShape, keys: &[u32; KEY_SLOTS]) -> Result<[u16; 2], String> {
    if keys[0] == NO_KEY {
        return Ok([0xFFFF, 0xFFFF]);
    }
    let n = keys[1..].iter().position(|&k| k == NO_KEY).ok_or("0x536C10: the shape keys hold no terminator")?;
    let mut level = SurfaceLevel::Root(root);
    for &key in &keys[..n] {
        if has_alternate_type(level.shape_type(), super::shape::SHAPE_LIST) {
            let SurfaceLevel::Root(RootShape::List(l)) = level else {
                return Err(format!("0x536C42: shape type {} is a list the port does not hold", level.shape_type()));
            };
            let child = usize::try_from(key).ok().and_then(|i| l.children.get(i)).ok_or_else(|| format!("0x536C4B: key {key} is past the list's {} children", l.children.len()))?;
            level = SurfaceLevel::Child(&child.shape);
        }
    }
    let shift = SURFACE_KEY_BITS.wrapping_sub(surface_leaf_width()) & 31;
    let leaf = (keys[n] >> shift) as u16;
    let first = if has_alternate_type(root.shape_type(), SHAPE_COLLECTION) { keys[0] as u16 } else { 0 };
    Ok([first, leaf])
}

/// The game's world ray `0x4157C0` over the broadphase `bp`, with each handle's collidable as
/// `collidable` gives it and each link's owner as `owner_of` does ([`GameRayCollector`]):
/// - the input {from, w +0; to, w +0; enable = mask ≠ 0; filterInfo = mask} (`0x415855`..`0x41587F`);
/// - `0x415670`: the broadphase's extents ([`Broadphase::extents`], `0x92F690`) drawn in by 1.0 on x, y
///   and z (SSE), the segment clipped to them ([`clip_segment`]); a segment outside them is not cast;
/// - the world ray cast ([`world_cast_ray`]) with the game collector and `ray.cache`;
/// - `0x414530`: no root collidable in the collector is no hit (`0x414547`; the exe resets the record
///   with `0x416FB0` and answers 0); else the record's normal, point and fraction
///   ([`record_point_fraction`] on the clipped input) and surface ([`ray_surface`] on the root's shape).
pub fn game_ray<'s, H: Copy + Eq + Hash + Ord + Debug>(
    bp: &Broadphase<H>,
    ray: &GameRay,
    collidable: &mut dyn FnMut(H) -> Result<Collidable<'s>, String>,
    owner_of: &dyn Fn(H) -> Option<u32>,
) -> Result<Option<GameRayHit<H>>, String> {
    let mut collector = GameRayCollector::new(ray.ignore, ray.any_hit, owner_of)?;
    game_ray_with(bp, ray.from, ray.to, ray.layer_mask, ray.cache, &mut collector, collidable)
}

/// [`game_ray`] with the caller's own collector (`0x4157C0` with EDI ≠ 0), which is left as the cast
/// left it: from, to, the layer mask and the AABB cache as [`GameRay`] holds them.
pub fn game_ray_with<'s, H: Copy + Eq + Hash + Ord + Debug>(
    bp: &Broadphase<H>,
    from: [f32; 3],
    to: [f32; 3],
    layer_mask: u32,
    cache: Option<&AabbCache>,
    collector: &mut GameRayCollector<'_, H>,
    collidable: &mut dyn FnMut(H) -> Result<Collidable<'s>, String>,
) -> Result<Option<GameRayHit<H>>, String> {
    let from_user = [from[0], from[1], from[2], 0.0];
    let to_user = [to[0], to[1], to[2], 0.0];
    let mut input = WorldRayCastInput { from: from_user, to: to_user, enable_shape_collection_filter: layer_mask != 0, filter_info: layer_mask };
    let (mut min, mut max) = bp.extents();
    for k in 0..3 {
        min[k] = sse::add(min[k], EXTENTS_INSET);
        max[k] = sse::sub(max[k], EXTENTS_INSET);
    }
    if clip_segment(&min, &max, &mut input.from, &mut input.to) {
        world_cast_ray(bp, &input, cache, collector, collidable)?;
    }
    game_ray_record(&input, &from_user, &to_user, &collector.closest.hit, &mut |root| {
        collidable(root)?.shape.ok_or_else(|| format!("0x4145D7: the hit's root collidable {root:?} has no shape"))
    })
}

/// `0x414530`'s record of the collector's hit `hit` on the input `input` as the cast left it (the clipped
/// from and to), for the caller's own segment `from_user` → `to_user`, with the root's shape as `shape`
/// gives it: no root collidable is no hit (`0x414547`; the exe resets the record with `0x416FB0`);
/// else the hit's normal, the point and fraction of [`record_point_fraction`] and the surface
/// ([`ray_surface`] on the root's shape).
fn game_ray_record<'s, H: Copy + Debug>(
    input: &WorldRayCastInput,
    from_user: &Vec4,
    to_user: &Vec4,
    hit: &WorldRayCastOutput<H>,
    shape: &mut dyn FnMut(H) -> Result<&'s RootShape, String>,
) -> Result<Option<GameRayHit<H>>, String> {
    let Some(root) = hit.root else { return Ok(None) };
    let (point, fraction) = record_point_fraction(&input.from, &input.to, hit.hit_fraction, from_user, to_user);
    let shape = shape(root)?;
    Ok(Some(GameRayHit {
        normal: [hit.normal[0], hit.normal[1], hit.normal[2]],
        point: [point[0], point[1], point[2]],
        fraction,
        root,
        surface: ray_surface(shape, &hit.shape_keys)?,
        surface_flag: RECORD_SURFACE_FLAG,
        shape_keys: hit.shape_keys,
        hit_fraction: hit.hit_fraction,
    }))
}

// ---- the owner raycast 0x432A30: a game ray against the collidables an owner's phantom overlaps ----
//
// The notes repo's `vehicle_bodies/README.md` §2.10.2; gated by mercs2_engine's
// `the_mid_mission_cars_wheel_casts_are_the_exes`.

/// f32 `[0xB977F8]` = 1e−4 (the clip's [`CLIP_PARALLEL_EPS`] word): how far the owner raycast draws the
/// phantom's AABB in on x, y and z before it clips the ray to it (`0x432B03`; min + 1e−4, max − 1e−4,
/// SSE, the w lanes as the phantom holds them).
const PHANTOM_INSET: f32 = CLIP_PARALLEL_EPS;

/// `hkpAabbPhantom::castRay` `0x8DE750(input, collector)` (ECX = the phantom, `ret 8`) as the owner
/// raycast reaches it: [`aabb_phantom_cast_ray`] over the phantom's overlapping collidables. The world's
/// AABB phantoms implement it ([`super::havok_world::WorldAabbPhantomCast`]); a gate may replay the
/// exe's own calls through it.
pub trait PhantomRayCast<H> {
    fn cast_ray(&mut self, input: &WorldRayCastInput, collector: &mut dyn WorldRayHitCollector<H>) -> Result<(), String>;
}

/// `p − T.t` turned into a collidable's motion frame as the AABB phantom's casts do it, in x87 at the
/// main thread's precision ([`super::x87`]): d = (f32(p.x − T12), f32(p.y − T13), f32(p.z − T14))
/// (`fsub`, `fstp dword`), then x = f32((T0·d.x + T1·d.y) + T2·d.z), y = f32((T4·d.x + T5·d.y) + T6·d.z),
/// z = f32((T8·d.x + T9·d.y) + T10·d.z) on the stack, w = +0 (the loop's `fldz`, stored by `fst` /
/// `fstp`). `0x8DE7DF`–`0x8DE858` for from and `0x8DE85C`–`0x8DE8DA` for to in `0x8DE750`;
/// `0x8DE9D6`–`0x8DEA47` and `0x8DEA4B`–`0x8DEAC8` in `0x8DE940` (its stack order differs, its sums
/// are these).
fn into_motion_frame_x87(t: &Transform, p: &Vec4) -> Vec4 {
    let d = [0, 1, 2].map(|k| ld(st(fsub(ld(p[k]), ld(t[12 + k])))));
    let (dx, dy, dz) = (d[0], d[1], d[2]);
    // x: fmulp st(2) (T1·dy), fmulp st(2) (T0·dx), faddp (T0·dx + T1·dy), then T2·dz + that.
    let x = fadd(fmul(ld(t[2]), dz), fadd(fmul(ld(t[0]), dx), fmul(ld(t[1]), dy)));
    // y: T4·dx, + dy·T5, + T6·dz.
    let y = fadd(fadd(fmul(ld(t[4]), dx), fmul(dy, ld(t[5]))), fmul(ld(t[6]), dz));
    // z: dx·T8 (fmulp st(3)), dy·T9 (fmulp st(2)), faddp after fxch st(2): dy·T9 + dx·T8; then
    // dz·T10 (fmulp st(2)) + that.
    let z = fadd(fmul(dz, ld(t[10])), fadd(fmul(dy, ld(t[9])), fmul(dx, ld(t[8]))));
    [st(x), st(y), st(z), 0.0]
}

/// The AABB phantom's castRay `0x8DE750(input, collector)` over its overlap array `members` (`+0xC0`,
/// count `+0xC4`), each member's collidable as `collidable` gives it:
/// - the shape input's filterInfo is the input's (`+0x24`, `0x8DE790`); its rayShapeCollectionFilter is
///   the world group filter's `+0x10` ([`ShapeRayFilter::Group`]) when the input's enable byte is set and
///   the world `[phantom + 8]` holds a filter `+0x70`, else NULL (`0x8DE795`–`0x8DE7B5`). The world's
///   filter is `world_filter` (`None`: the phantom is in no world, where the exe reads `+0x70` through a
///   null world, a crash: an error naming `0x8DE7A2` when the enable byte asks for it, catalog #71);
/// - the members from the first up (`0x8DE7B9`–`0x8DE8F5`): one without a shape is passed by
///   (`0x8DE7D4`); for the others from and to go into the member's motion frame
///   ([`into_motion_frame_x87`]) and its shape's castRayWithCollector (vtable `+0x10`) runs with the
///   member as the root cdBody {its key, its motion, no parent} and the caller's collector.
///
/// No collidable filter is asked (unlike the world caster's `0x6B26D0`), and the collector's earlyOut is
/// not read between members.
pub fn aabb_phantom_cast_ray<'s, H: Copy>(
    members: &[H],
    input: &WorldRayCastInput,
    world_filter: Option<&GroupFilter>,
    collector: &mut dyn WorldRayHitCollector<H>,
    collidable: &mut dyn FnMut(H) -> Result<Collidable<'s>, String>,
) -> Result<(), String> {
    aabb_phantom_members(members, input, world_filter, collidable, &mut |h, shape, shape_input, root| {
        let mut rooted = RootedCollector { root: h, inner: &mut *collector };
        shape.cast_ray_with_collector(shape_input, root, &mut rooted, None)
    })
}

/// What [`aabb_phantom_members`] hands each member with a shape to: the member, its shape, its shape
/// input and its root cdBody.
pub(crate) type MemberVisit<'a, 's, H> = dyn FnMut(H, &'s RootShape, &RayInput, &CdBody) -> Result<(), String> + 'a;

/// The member walk both AABB phantom casts share (`0x8DE750`, `0x8DE940`): the shape input's filter
/// (`0x8DE790`–`0x8DE7B5`, `0x8DE980`–`0x8DE9A5`), then from the first member up each member with a shape
/// handed to `visit` with its shape, its shape input (from and to in its motion frame,
/// [`into_motion_frame_x87`]; the input's filterInfo; the filter) and its root cdBody.
pub(crate) fn aabb_phantom_members<'s, H: Copy>(
    members: &[H],
    input: &WorldRayCastInput,
    world_filter: Option<&GroupFilter>,
    collidable: &mut dyn FnMut(H) -> Result<Collidable<'s>, String>,
    visit: &mut MemberVisit<'_, 's, H>,
) -> Result<(), String> {
    let filter = if input.enable_shape_collection_filter {
        Some(ShapeRayFilter::Group(world_filter.ok_or("0x8DE7A2: an AABB phantom's cast with the enable byte set reads the world of a phantom that is in none")?))
    } else {
        None
    };
    for &h in members {
        let c = collidable(h)?;
        let Some(shape) = c.shape else {
            continue;
        };
        let shape_input = RayInput { from: into_motion_frame_x87(&c.motion, &input.from), to: into_motion_frame_x87(&c.motion, &input.to), filter_info: input.filter_info, filter };
        let root = CdBody { key: c.key, motion: c.motion, parent: None };
        visit(h, shape, &shape_input, &root)?;
    }
    Ok(())
}

/// The AABB phantom's closest cast `0x8DE940(input, output)` (ECX = the phantom, `ret 8`) over its
/// overlap array `members`, into the caller's `hkpWorldRayCastOutput` (`out`, its root `+0x50` `root`):
/// the member walk of [`aabb_phantom_cast_ray`], each member's shape castRay (vtable `+0x20`) into `out`
/// (the output's hitFraction is the closest so far, as every castRay keeps it); a castRay that answers a
/// hit sets the root to that member (`0x8DEAD3`–`0x8DEADC`). After the walk, with a root (the one the
/// walk set, or the one `out` held before), the normal is turned by the root's motion (`0x8DEAF1`–
/// `0x8DEAFF`, `0x88EB30`, [`rotate`]; w +0).
pub fn aabb_phantom_cast_ray_closest<'s, H: Copy>(
    members: &[H],
    input: &WorldRayCastInput,
    world_filter: Option<&GroupFilter>,
    out: &mut RayOutput,
    root: &mut Option<H>,
    collidable: &mut dyn FnMut(H) -> Result<Collidable<'s>, String>,
) -> Result<(), String> {
    aabb_phantom_members(members, input, world_filter, collidable, &mut |h, shape, shape_input, _| {
        if shape.cast_ray_traced(shape_input, out, None)? {
            *root = Some(h);
        }
        Ok(())
    })?;
    if let Some(r) = *root {
        let m = collidable(r)?.motion;
        let n = rotate(&m, &[out.normal[0], out.normal[1], out.normal[2]]);
        out.normal = [n[0], n[1], n[2], 0.0];
    }
    Ok(())
}

/// The owner raycast `0x432A30(owner; from, out, guid)` (EAX = &to) past its phantom toggle `0x4327D0`,
/// on a phantom whose AABB (`+0xA0`..`+0xBC`) is `aabb` and whose cast is `phantom`, with the root
/// collidables' link owners as `owner_of` gives them ([`GameRayCollector`]) and their shapes as `shape`
/// does:
/// - the input {from, w +0; to, w +0; enable 0; filterInfo 0} (`0x432A7B`–`0x432AAE`, `0x432BD3`,
///   `0x432BDB`);
/// - the segment clipped ([`clip_segment`], `0x414090`) to the AABB drawn in by [`PHANTOM_INSET`]; a
///   segment outside it is no hit (`0x416FB0`, AL 0);
/// - with `ignore` (the last argument; the cars pass their guid) not 0: the game collector `0x435190`
///   with that one ignore key and the any-hit byte clear ([`GameRayCollector`]), cast by the phantom's
///   `0x8DE750` ([`PhantomRayCast`]) and copied out (`0x415940`, its root `+0x50` with it); with 0 the
///   phantom's closest cast `0x8DE940` ([`aabb_phantom_cast_ray_closest`]) on the output this arm sets
///   up at `0x432BE0`, which is not read (no car passes a guid of 0): an error;
/// - `0x414530`'s record ([`game_ray_record`]) on the clipped input for the caller's segment.
pub fn phantom_game_ray<'s, H: Copy + Debug>(
    phantom: &mut dyn PhantomRayCast<H>,
    aabb: &[Vec4; 2],
    from: [f32; 3],
    to: [f32; 3],
    ignore: u32,
    owner_of: &dyn Fn(H) -> Option<u32>,
    shape: &mut dyn FnMut(H) -> Result<&'s RootShape, String>,
) -> Result<Option<GameRayHit<H>>, String> {
    let from_user = [from[0], from[1], from[2], 0.0];
    let to_user = [to[0], to[1], to[2], 0.0];
    let mut input = WorldRayCastInput { from: from_user, to: to_user, enable_shape_collection_filter: false, filter_info: 0 };
    let (mut min, mut max) = (aabb[0], aabb[1]);
    for k in 0..3 {
        min[k] = sse::add(min[k], PHANTOM_INSET);
        max[k] = sse::sub(max[k], PHANTOM_INSET);
    }
    if !clip_segment(&min, &max, &mut input.from, &mut input.to) {
        return Ok(None);
    }
    if ignore == 0 {
        return Err("the owner raycast 0x432A30 with no guid (0x432BE0): its output for the phantom's closest-hit cast 0x8DE940 and that output's copy-out are not ported".into());
    }
    let keys = [ignore];
    let mut collector = GameRayCollector::new(&keys, false, owner_of)?;
    phantom.cast_ray(&input, &mut collector)?;
    game_ray_record(&input, &from_user, &to_user, &collector.closest.hit, shape)
}

// ---- the game's casts against one body: the followed-object cast 0x41C960 and the body box cast 0x41CCF0 ----
//
// The notes page's §16.4 (`havok_contact/n12_world_raycast/README.md`); gated by `world_cast_gate_n12`'s G7.

/// The filterInfo the followed-object cast puts on its input (`0x41CA74`): layer 23.
pub const OBJECT_CAST_FILTER_INFO: u32 = 0x17;
/// f32 `[0xCDB0FC]` = 0.05: the convex radius of the body box cast's box (`0x41CE11`).
const BODY_BOX_RADIUS: f32 = f32::from_bits(0x3D4C_CCCD);

/// `0x6AF250` with ESI = −1 (`0x41CA01`) on the world's group filter, then the clears at
/// `0x41CA52`/`0x41CA5C`: bit 23 ORed into every layer word, word 23 all ones, then word 23's bit 24 and
/// word 24's bit 23 cleared. The followed-object cast does this to the world's filter before each cast.
pub fn object_cast_filter(filter: &GroupFilter) -> GroupFilter {
    let mut t = filter.layer_table;
    enable_layer_23(&mut t, u32::MAX);
    t[23] &= 0xFEFF_FFFF;
    t[24] &= 0xFF7F_FFFF;
    GroupFilter { layer_table: t }
}

/// Layer 23's bit (`0x800000`), the layer of the casts' and the box query's own collidables.
const LAYER_23: u32 = 1 << 23;

/// `0x6AF250` (ESI = `layers`, EDX = the filter; the layer table `+0x34`): for each word i from 0 to 31,
/// `layers` ORed into it when bit i is layer 23's, then bit 23 ORed in when bit i of `layers` is set.
fn enable_layer_23(t: &mut [u32; 32], layers: u32) {
    for (i, word) in t.iter_mut().enumerate() {
        let bit = 1u32 << i;
        if bit & LAYER_23 != 0 {
            *word |= layers;
        }
        if layers & bit != 0 {
            *word |= LAYER_23;
        }
    }
}

/// `0x6AF290` (ESI = `a`, EDI = `b`, EDX = the filter): for each word i from 0 to 31, ~`b` ANDed into it
/// when bit i of `a` is set, then ~`a` when bit i of `b` is.
fn disable_layers(t: &mut [u32; 32], a: u32, b: u32) {
    for (i, word) in t.iter_mut().enumerate() {
        let bit = 1u32 << i;
        if a & bit != 0 {
            *word &= !b;
        }
        if b & bit != 0 {
            *word &= !a;
        }
    }
}

/// `[0x245FAE8]`: the word the box query ORs into its mask for `0x6AF290`'s clears (`0x45FBFE`..); 1 in
/// the captures `20261021_chris-jacobs-mid-mission`, `-floor` and `-mattias`, where `0x403EC0`'s slot is
/// resolved (0 in the clean-load and new-game captures, which still enter the slot's VM stub), and the
/// x360 twin `FUN_82153540` passes ~(mask | 1).
const BOX_QUERY_KEPT_LAYERS: u32 = 1;

/// The filterInfo the box query's collidable takes when its mask is nonzero: layer 23. INFERRED: the PC
/// store is the SecuROM VM step `0x45FBAC` (EBX = the collidable, token slot `0x2455E97`, which no
/// capture resolves); the x360 twin `FUN_82153540` stores 0x17 to `+0x1C` at that point.
pub const BOX_QUERY_FILTER_INFO: u32 = 0x17;

/// The box query `0x403EC0`'s rewrite of the world's group filter for a nonzero `mask`
/// (`0x45FB93`..`0x45FC1F`): `0x6AF250` with ESI = mask ([`enable_layer_23`]), then `0x6AF290` with
/// ESI = layer 23 and EDI = ~(mask | `[0x245FAE8]`) ([`disable_layers`]). It stays in the filter: the exe
/// restores nothing after the query (the epilogue `0x45FD95` only pops; the x360 twin neither), so each
/// query leaves the table as its own mask made it, word 23 = (old & 1) | mask. A zero mask leaves the
/// filter alone.
pub fn box_query_filter(filter: &mut GroupFilter, mask: u32) {
    if mask == 0 {
        return;
    }
    enable_layer_23(&mut filter.layer_table, mask);
    disable_layers(&mut filter.layer_table, LAYER_23, !(mask | BOX_QUERY_KEPT_LAYERS));
}

/// `0x892FA0`: an hkTransform as the D3DX matrix the game casts with: rows c0, c1, c2 with w +0, and the
/// translation with w 1.0 (every word copied by `fld`/`fstp`).
pub fn transform_matrix(t: &Transform) -> Matrix {
    let mut m = *t;
    m[3] = 0.0;
    m[7] = 0.0;
    m[11] = 0.0;
    m[15] = 1.0;
    m
}

/// `0x4017A0`: the rigid inverse of a D3DX matrix: the 3×3 transposed (the swaps 1↔4, 2↔8, 6↔9), the
/// translation t' = −0.0 − D3DXVec3TransformNormal(t, the transposed matrix) per lane (SSE), and
/// `[15]` = 1.0.
pub fn matrix_rigid_inverse(m: &Matrix) -> Matrix {
    let mut r = *m;
    for (a, b) in [(1, 4), (2, 8), (6, 9)] {
        r.swap(a, b);
    }
    let t = d3dx_vec3_transform_normal([m[12], m[13], m[14]], &r);
    for k in 0..3 {
        r[12 + k] = -0.0 - t[k];
    }
    r[15] = 1.0;
    r
}

/// What the followed-object cast writes for a hit (`buf`): the fraction along from → to (`+0x1C`), the
/// point (`+0x0C`) and the normal in the world (`+0x00`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ObjectRayHit {
    pub fraction: f32,
    pub point: [f32; 3],
    pub normal: [f32; 3],
}

/// `0x41C960` with flag 1 (the camera's) on one body: `shape` is the collidable's root shape and `t` its
/// motion state's transform. The segment goes into the body's frame through D3DXVec3TransformCoord of the
/// rigid inverse of the body's matrix; the root shape's castRay runs with filterInfo 0x17 and the group
/// filter `filter` as the collection filter (the world's after [`object_cast_filter`]), from a fresh
/// output (hitFraction 1.0). A hit's normal is turned back by D3DXVec3TransformNormal of the body's
/// matrix, and the point is from·(1 − hf) + to·hf in f32.
pub fn object_cast(shape: &RootShape, t: &Transform, filter: &GroupFilter, from: [f32; 3], to: [f32; 3]) -> Result<Option<ObjectRayHit>, String> {
    let m = transform_matrix(t);
    let inv = matrix_rigid_inverse(&m);
    let f = d3dx_vec3_transform_coord(from, &inv, RCPPS_ONE_CAPTURE_CPU)?;
    let e = d3dx_vec3_transform_coord(to, &inv, RCPPS_ONE_CAPTURE_CPU)?;
    let input = RayInput { from: [f[0], f[1], f[2], 0.0], to: [e[0], e[1], e[2], 0.0], filter_info: OBJECT_CAST_FILTER_INFO, filter: Some(ShapeRayFilter::Group(filter)) };
    let mut out = RayOutput::new();
    if !shape.cast_ray_traced(&input, &mut out, None)? {
        return Ok(None);
    }
    let hf = out.hit_fraction;
    let normal = d3dx_vec3_transform_normal([out.normal[0], out.normal[1], out.normal[2]], &m);
    // 0x41CC8C..0x41CCD3: xmm6 = 1.0 − hf; from·xmm6 + to·hf.
    let u = 1.0f32 - hf;
    let point = [0, 1, 2].map(|k| from[k] * u + to[k] * hf);
    Ok(Some(ObjectRayHit { fraction: hf, point, normal }))
}

/// `0x41DE00`: the hkTransform `0x41DC50` takes from a phantom's link (no body at `link + 0x38`, a
/// phantom at `+0x34`): the phantom's motion state transform at `+0xA0`, copied by `fld dword` /
/// `fstp dword` word by word (`0x41F2C0`, then `0x41DE0E`..`0x41DE26`), so a signalling NaN comes out
/// quiet (bit 22 set), its sign and payload kept; every other word is unchanged.
pub fn phantom_link_transform(t: &Transform) -> Transform {
    t.map(|x| if x.is_nan() { f32::from_bits(x.to_bits() | 0x0040_0000) } else { x })
}

/// `0x4B9ED0` with flag 1 (the camera's `0x432C70`): [`object_cast`] on each body in the object's list
/// order (`+0x4C`; each its root shape and transform), the first that hits answering (`0x4B9F23`:
/// `test al, al; jne`), not the closest. The body's index in the list and the hit; none for an empty
/// list (`0x4B9EE2`).
pub fn object_ray<'a>(bodies: impl IntoIterator<Item = (&'a RootShape, Transform)>, filter: &GroupFilter, from: [f32; 3], to: [f32; 3]) -> Result<Option<(usize, ObjectRayHit)>, String> {
    for (i, (shape, t)) in bodies.into_iter().enumerate() {
        if let Some(hit) = object_cast(shape, &t, filter, from, to)? {
            return Ok(Some((i, hit)));
        }
    }
    Ok(None)
}

/// `0x41CCF0` on one body: the root shape's AABB in the body's frame (`0x41E6A0` with key `0xEEEEFFFF`
/// and flag 0: getAabb under the identity `[0xBF65A0]`, tolerance 0) becomes an `hkpBoxShape` of half
/// extents F(F(max − min)·0.5) (w 0) and radius 0.05 (`0x8A86C0`), centred by moving the body matrix's
/// translation by D3DXVec3TransformNormal(F(F(max + min)·0.5)); the segment goes into its frame through
/// the rigid inverse, and the box's castRay (filterInfo 0, no filter, hitFraction 1.0) answers the
/// fraction, 1.0 on a miss.
pub fn body_box_cast(shape: &RootShape, t: &Transform, from: [f32; 3], to: [f32; 3]) -> Result<f32, String> {
    let aabb = shape.get_aabb(&IDENTITY_TRANSFORM, 0.0);
    let mut m = transform_matrix(t);
    let c = [0, 1, 2].map(|k| (aabb.max[k] + aabb.min[k]) * 0.5);
    let rc = d3dx_vec3_transform_normal(c, &m);
    for k in 0..3 {
        m[12 + k] += rc[k];
    }
    let inv = matrix_rigid_inverse(&m);
    let f = d3dx_vec3_transform_coord(from, &inv, RCPPS_ONE_CAPTURE_CPU)?;
    let e = d3dx_vec3_transform_coord(to, &inv, RCPPS_ONE_CAPTURE_CPU)?;
    let he = [0, 1, 2].map(|k| (aabb.max[k] - aabb.min[k]) * 0.5);
    let b = BoxShape::new([he[0], he[1], he[2], 0.0], BODY_BOX_RADIUS);
    let input = RayInput { from: [f[0], f[1], f[2], 0.0], to: [e[0], e[1], e[2], 0.0], filter_info: 0, filter: None };
    let mut out = RayOutput::new();
    Ok(if box_cast_ray(&b, &input, &mut out, None)? { out.hit_fraction } else { 1.0 })
}

impl CastRay for MoppBvTreeShape {
    /// `0xA12640`: ++idx; the ray VM over the code with the shape's codeInfoCopy (`+0x20`, which the
    /// constructors `FUN_00A0CC30` / `FUN_00A125A0` copy from `hkpMoppCode+0x10`, [`MoppBvTreeShape::info`])
    /// and the child collection; --idx; a hit writes key 0 at the index.
    fn cast_ray_traced(&self, input: &RayInput, output: &mut RayOutput, mut trace: Option<&mut RayTrace>) -> Result<bool, String> {
        output.shape_key_index += 1;
        let hit = RayVm::cast(self, input, output, &mut trace)?;
        output.shape_key_index -= 1;
        if hit {
            *output.key_at_index("the MOPP castRay 0xA12640")? = 0;
        }
        Ok(hit)
    }
}

/// The ray VM object `0xA4AC90` builds (`ecx` of `0xA49B10`): `+0x10` the code and its codeInfo,
/// `+0x14` 1/codeInfo.w, `+0x20` the input, `+0x50` the hit byte, `+0x54` the VM's own hitFraction,
/// `+0x64` the container, `+0x68` the chunk mask.
struct RayVm<'a> {
    info: [f32; 4],
    code: &'a [u8],
    mesh: &'a MeshShape,
    input: &'a RayInput<'a>,
    inv_w: f32,
    hf: f32,
    hit: bool,
    mask: u32,
}

/// Where a terminal's triangle goes: the castRay's shared output (`0xA4AC90`, VM `+0x58` the output) or
/// the castRayWithCollector's collector (`0xA4AE10`, VM `+0x58` NULL, `+0x5C` the collector, `+0x60` the
/// mesh's cdBody).
enum Sink<'s, 'b> {
    Output(&'s mut RayOutput),
    Collector { mesh: &'s CdBody<'b>, collector: &'s mut dyn RayHitCollector },
}

/// One invocation's frame (0x20 bytes): `+0x00` offset, `+0x14` scale, `+0x18` primitive offset. Its
/// `+0x10` shift and `+0x1C` property are written and never read by a ray.
#[derive(Clone, Copy)]
struct Frame {
    off: [f32; 4],
    scale: f32,
    prim: u32,
}

impl<'a> RayVm<'a> {
    /// `0xA4AC90`: the VM's hitFraction 1.0 (`0xA4ACA1`, not the output's), then [`Self::start`] and
    /// `0xA49B10` with the output.
    fn cast(shape: &'a MoppBvTreeShape, input: &'a RayInput<'a>, out: &mut RayOutput, trace: &mut Option<&mut RayTrace>) -> Result<bool, String> {
        let (mut vm, q, seg) = Self::start(shape, input, 1.0, "castRay 0xA12640")?;
        vm.run(&mut Sink::Output(out), trace, q, 0, seg, 0)?;
        Ok(vm.hit)
    }

    /// `0xA4AE10`: the VM's hitFraction the collector's earlyOut (`[collector+4]`, `0xA4AE34`), then
    /// [`Self::start`] and `0xA49B10` with no output (`+0x58` = 0), the collector and `mesh`, the mesh's
    /// cdBody.
    fn collect(shape: &'a MoppBvTreeShape, input: &'a RayInput<'a>, mesh: &CdBody, collector: &mut dyn RayHitCollector, trace: &mut Option<&mut RayTrace>) -> Result<(), String> {
        let (mut vm, q, seg) = Self::start(shape, input, collector.early_out(), "castRayWithCollector 0xA12740")?;
        vm.run(&mut Sink::Collector { mesh, collector }, trace, q, 0, seg, 0)
    }

    /// The set-up both entries share (`0xA4AC90`, `0xA4AE10`): 1/w (`fld1; fdivrp`), the root frame
    /// (offset 0, scale F(w·2⁻¹⁶), f64 `[0xB5A728]`), the chunk mask (`data[0] == 0x0D`), and the root
    /// segment r[k] = F(F(from[k] − info[k])·scale), r[4+k] the same of `to`, unclamped.
    fn start(shape: &'a MoppBvTreeShape, input: &'a RayInput<'a>, hf: f32, entry: &str) -> Result<(RayVm<'a>, Frame, [f32; 8]), String> {
        let info = [shape.info.offset[0], shape.info.offset[1], shape.info.offset[2], shape.info.ints_per_unit];
        let mask = match shape.code.first() {
            Some(0x0D) => u32::MAX,
            Some(_) => 0,
            None => return Err(format!("hkpMoppBvTreeShape {entry} on an empty hkpMoppCode")),
        };
        let vm = RayVm { info, code: &shape.code, mesh: &shape.mesh, input, inv_w: st(fdiv(1.0, ld(info[3]))), hf, hit: false, mask };
        let scale = st(fmul(ld(info[3]), ROOT_SCALE));
        let mut seg = [0.0f32; 8];
        for k in 0..4 {
            seg[k] = st(fmul(ld(st(fsub(ld(input.from[k]), ld(info[k])))), ld(scale)));
            seg[4 + k] = st(fmul(ld(st(fsub(ld(input.to[k]), ld(info[k])))), ld(scale)));
        }
        Ok((vm, Frame { off: [0.0; 4], scale, prim: 0 }, seg))
    }

    /// `0xA4A0DD` / `0xA4A326`: the segment's end pulled back to the VM's hitFraction, from the
    /// original input, in frame `q`.
    fn reclip(&self, seg: &mut [f32; 8], q: &Frame) {
        let hf = self.hf;
        let u = st(fsub(1.0, ld(hf)));
        for k in 0..4 {
            let p = st(fadd(fmul(ld(hf), ld(self.input.to[k])), fmul(ld(u), ld(self.input.from[k]))));
            let v = st(fmul(ld(st(fsub(ld(p), ld(self.info[k])))), ld(q.scale)));
            seg[4 + k] = st(fsub(ld(v), ld(q.off[k])));
        }
    }

    /// One invocation of `0xA49B10(frame, pc, segment, chunk)` (spec §2.3): runs until a RETURN, a
    /// terminal or a test that leaves nothing; a child visited first is a recursion, the other the
    /// continuation of this invocation.
    fn run(&mut self, sink: &mut Sink, trace: &mut Option<&mut RayTrace>, mut q: Frame, mut pc: usize, mut seg: [f32; 8], mut chunk: u32) -> Result<(), String> {
        loop {
            let (ins, next) = instruction(self.code, pc)?;
            if let Some(t) = trace.as_deref_mut() {
                t.ops.push(self.code[pc]);
            }
            // A split's planes, the segment's coordinate along its direction at the start and the end,
            // its axis (none for a diagonal) and its two children.
            let (b1, b2, vf, vt, axis, lo_pc, hi_pc) = match ins {
                Instruction::Return => return Ok(()),
                // 0xA4A765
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
                    let off = [0, 1, 2, 3].map(|k| st(fmul(ld(st(fadd(b[k], ld(q.off[k])))), m)));
                    q = Frame { off, scale: st(fmul(m, ld(q.scale))), prim: q.prim };
                    pc = next;
                    continue;
                }
                // 0xA4A708, 0xA4A715, 0xA4A72B
                Instruction::Jump { target } => {
                    pc = target;
                    continue;
                }
                // 0xA4A8BF, 0xA4A8F1, 0xA4A92C (the frame copied first, 0xA49AD0)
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
                // 0xA4A74A: the chunk argument rewritten.
                Instruction::JumpChunk { chunk: c } => {
                    chunk = c;
                    pc = (c as usize) << 9;
                    continue;
                }
                // 0xA4A971
                Instruction::ChunkHeader | Instruction::Property { .. } => {
                    pc = next;
                    continue;
                }
                // 0xA49EA4 (0x10..0x12) and 0xA49E4F (0x23..0x25)
                Instruction::Split { axis, lo, hi, inline, offset } => (f32::from(lo), f32::from(hi), seg[axis], seg[4 + axis], Some(axis), inline, offset),
                // 0xA49E03: B2 the byte, B1 = F(1.0 + B2).
                Instruction::SplitOne { axis, value, inline, offset } => {
                    let b2 = f32::from(value);
                    (st(fadd(ONE_BEA990, ld(b2))), b2, seg[axis], seg[4 + axis], Some(axis), inline, offset)
                }
                // 0xA49B7D..0xA49DB9: the direction's coordinate of the start and the end.
                Instruction::Diagonal { op, lo, hi, inline, offset } => {
                    let along = |p: &[f32]| -> f32 {
                        let (x, y, z) = (ld(p[0]), ld(p[1]), ld(p[2]));
                        match op {
                            0x13 => st(fadd(z, y)),
                            0x14 => st(fsub(y, z)),
                            0x15 => st(fadd(z, x)),
                            0x16 => st(fsub(x, z)),
                            0x17 => st(fadd(y, x)),
                            0x18 => st(fsub(x, y)),
                            0x19 => st(fadd(fadd(y, x), z)),
                            0x1A => st(fsub(fadd(y, x), z)),
                            0x1B => st(fadd(fsub(x, y), z)),
                            _ => st(fsub(fsub(x, y), z)),
                        }
                    };
                    let plane = |b: u8| -> f32 {
                        let b = i32::from(b);
                        (match op {
                            0x13 | 0x15 | 0x17 => 2 * b,
                            0x14 | 0x16 | 0x18 => 2 * b - 255,
                            0x19 => 3 * b,
                            0x1A | 0x1B => 3 * (b - 0x55),
                            _ => 3 * (b - 0xAA),
                        }) as f32
                    };
                    (plane(lo), plane(hi), along(&seg[0..3]), along(&seg[4..7]), None, inline, offset)
                }
                // 0xA4A4BE (0x26..0x28) and 0xA4A43E (0x29..0x2B): the cut.
                Instruction::Cut { axis, lo, hi } => {
                    if !cut_segment(&mut seg, axis, f32::from(lo), f32::from(hi)) {
                        return Ok(());
                    }
                    pc = next;
                    continue;
                }
                Instruction::Cut24 { axis, lo, hi } => {
                    let bound = |v: u32| st(fsub(ld(st(fmul(ld(st(fmul(f64::from(v), ld(self.inv_w)))), ld(q.scale)))), ld(q.off[axis])));
                    if !cut_segment(&mut seg, axis, bound(lo), bound(hi)) {
                        return Ok(());
                    }
                    pc = next;
                    continue;
                }
                // 0xA4AAAD..0xA4AB97: the terminal's key, its triangle cast with the original input
                // and the shared output, or handed to the collector.
                Instruction::Terminal(v) => {
                    let key = (self.mask & (chunk << 8)) | q.prim.wrapping_add(v);
                    if let Some(t) = trace.as_deref_mut() {
                        t.keys.push(key);
                    }
                    let triangle = TriangleShape::try_of_key(self.mesh, key)?;
                    // 0xA4AAD5..0xA4AAF6: the input's collection filter asked for the triangle with
                    // the collisionFilterInfo of WpMeshShape16's container (`0x811D30`: `xor eax,
                    // eax; ret 4`, 0 for every key); a refusal ends the invocation.
                    if let Some(filter) = self.input.filter {
                        if !filter.is_child_enabled(self.input, 0) {
                            return Ok(());
                        }
                    }
                    match sink {
                        Sink::Output(out) => {
                            out.shape_key_index += 1;
                            let r = triangle_cast_ray(&triangle.vertices, self.input, out, trace.as_deref_mut())?;
                            out.shape_key_index -= 1;
                            if r {
                                self.hit = true;
                                self.hf = out.hit_fraction;
                                *out.key_at_index("the ray VM 0xA49B10")? = key;
                            }
                        }
                        // 0xA4AB48..0xA4AB86: the triangle's castRayWithCollector (0x8A8FB0) with the
                        // cdBody {triangle, key, the mesh's motion, the mesh's cdBody}; the VM's
                        // hitFraction then becomes the collector's earlyOut, hit or not.
                        Sink::Collector { mesh, collector } => {
                            let body = CdBody { key, motion: mesh.motion, parent: Some(mesh) };
                            triangle.cast_ray_with_collector(self.input, &body, &mut **collector, trace.as_deref_mut())?;
                            self.hf = collector.early_out();
                        }
                    }
                    return Ok(());
                }
                Instruction::Invalid(op) => {
                    return Err(format!("MOPP opcode 0x{op:02x} at pc {pc}: the ray VM 0xA49B10 sends it to its error handler 0xA4A9FA, which reports it and re-dispatches the same byte"));
                }
            };
            // 0xA49EF5..0xA4A43C: a segment wholly below the offset child's plane takes the inline
            // child only, one wholly above the inline child's plane the offset child only.
            if vt < b2 && vf < b2 {
                pc = lo_pc;
                continue;
            }
            if b1 < vf && b1 < vt {
                pc = hi_pc;
                continue;
            }
            let (df1, df2, dt1, dt2) = (st(fsub(ld(vf), ld(b1))), st(fsub(ld(vf), ld(b2))), st(fsub(ld(vt), ld(b1))), st(fsub(ld(vt), ld(b2))));
            // A clip of `seg`'s end (into `l`) or start where the product of the distances is below 0:
            // t = F(d_from / (d_from − d_to)) with the difference unrounded (0xA49FCD..0xA49FD1).
            let fraction = |d_from: f32, d_to: f32| st(fdiv(ld(d_from), fsub(ld(d_from), ld(d_to))));
            let mut l = seg;
            if dt1 > df1 {
                // Rising along the split: the inline child first.
                if fmul(ld(dt1), ld(df1)) < ZERO_BEA968 {
                    let t = fraction(df1, dt1);
                    let u = st(fsub(1.0, ld(t)));
                    for k in 0..4 {
                        l[4 + k] = st(fadd(fmul(ld(t), ld(seg[4 + k])), fmul(ld(u), ld(seg[k]))));
                    }
                }
                self.run(sink, trace, q, lo_pc, l, chunk)?;
                if fmul(ld(dt2), ld(df2)) < ZERO_BEA968 {
                    let t = fraction(df2, dt2);
                    let u = st(fsub(1.0, ld(t)));
                    for k in 0..4 {
                        seg[k] = st(fadd(fmul(ld(seg[4 + k]), ld(t)), fmul(ld(u), ld(seg[k]))));
                    }
                }
                // 0xA4A0CD, 0xA4A1DB: after any hit the end is pulled back, and an axis split skips
                // its second child when the shortened segment no longer reaches its plane.
                if 1.0 > self.hf {
                    self.reclip(&mut seg, &q);
                    if axis.is_some_and(|a| b2 > seg[4 + a]) {
                        return Ok(());
                    }
                }
                pc = hi_pc;
            } else {
                // Falling or level: the offset child first.
                if fmul(ld(dt2), ld(df2)) < ZERO_BEA968 {
                    let t = fraction(df2, dt2);
                    let u = st(fsub(1.0, ld(t)));
                    for k in 0..4 {
                        l[4 + k] = st(fadd(fmul(ld(t), ld(seg[4 + k])), fmul(ld(u), ld(seg[k]))));
                    }
                }
                self.run(sink, trace, q, hi_pc, l, chunk)?;
                if fmul(ld(dt1), ld(df1)) < ZERO_BEA968 {
                    let t = fraction(df1, dt1);
                    let u = st(fsub(1.0, ld(t)));
                    for k in 0..4 {
                        seg[k] = st(fadd(fmul(ld(u), ld(seg[k])), fmul(ld(t), ld(seg[4 + k]))));
                    }
                }
                // 0xA4A316, 0xA4A41A
                if 1.0 > self.hf {
                    self.reclip(&mut seg, &q);
                    if axis.is_some_and(|a| b1 < seg[4 + a]) {
                        return Ok(());
                    }
                }
                pc = lo_pc;
            }
        }
    }
}

/// The cut `0xA4A4E0`..`0xA4A700` on `axis` between `lo` and `hi`: false when the segment lies
/// wholly outside (the invocation returns); else the segment clipped to the slab, each clip
/// interpolating the segment as it was before either (`0xA4A5D4`, `0xA4A695`). The AABB-cast VM's
/// cuts run the same tests and clips on their widened bounds (`0x9298EF`..`0x929AF8`,
/// [`super::shape_cast`]).
pub(super) fn cut_segment(seg: &mut [f32; 8], axis: usize, lo: f32, hi: f32) -> bool {
    let (vf, vt) = (seg[axis], seg[4 + axis]);
    let ascending = if vt > vf {
        if lo > vt || hi < vf {
            return false;
        }
        true
    } else {
        if lo > vf || hi < vt {
            return false;
        }
        false
    };
    let s = *seg;
    let clip = |seg: &mut [f32; 8], d_from: f32, d_to: f32, base: usize| {
        if fmul(ld(d_to), ld(d_from)) < ZERO_BEA968 {
            let t = st(fdiv(ld(d_from), fsub(ld(d_from), ld(d_to))));
            let u = st(fsub(1.0, ld(t)));
            for k in 0..4 {
                seg[base + k] = st(fadd(fmul(ld(t), ld(s[4 + k])), fmul(ld(u), ld(s[k]))));
            }
        }
    };
    clip(seg, st(fsub(ld(vf), ld(hi))), st(fsub(ld(vt), ld(hi))), if ascending { 4 } else { 0 });
    clip(seg, st(fsub(ld(vf), ld(lo))), st(fsub(ld(vt), ld(lo))), if ascending { 0 } else { 4 });
    true
}

/// The exe's functions of this file against the exe's own bytes (`tests/fn_vectors/<va>.yaml` makes `<va>.vec`
/// with `mercs2_probe fn-vectors`). The items are private, so the tests are here: an integration test cannot reach them.
#[cfg(test)]
mod fn_vectors {
    use super::*;
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file and check it is for `function` and for the image above.
    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// The cases that returned, and how many did not.
    fn returned(v: &Vectors) -> (Vec<&Case>, usize) {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        let other = v.cases.len() - ok.len();
        (ok, other)
    }

    /// A captured 16-byte buffer as the port's `Vec4` (four little-endian f32 lanes).
    fn vec4(b: &[u8]) -> Vec4 {
        core::array::from_fn(|k| f32::from_bits(u32::from_le_bytes([b[4 * k], b[4 * k + 1], b[4 * k + 2], b[4 * k + 3]])))
    }

    /// `0x00417030`, thiscall, `RET 8`: `same_point(a = ECX, b, eps)`. The exe's result is 1 iff x, y and z of `a - b` are
    /// each within `eps` (`fabs` by `0x401750`, compared by `fcomip` and `comiss`, which are false when unordered); the w
    /// lane is computed and masked off. The spec's cases reach the all-within answer, each axis out alone, the w lane out
    /// alone, `|d| == eps`, the next f32 above it, a negative `eps`, and NaN in `eps` and in a difference.
    #[test]
    fn fn_00417030_same_point_compares_x_y_z_against_eps() {
        let v = load(include_str!("../../tests/fn_vectors/00417030.vec"), "0x00417030");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (196, 0));
        let (mut yes, mut no) = (0usize, 0usize);
        for c in ok {
            let a = vec4(&c.inputs[0]);
            let b = vec4(&c.inputs[1]);
            let eps = c.input_f32(2);
            let got = same_point(&a, &b, eps);
            assert_eq!(u32::from(got), c.output_u32(0), "a = {a:?}, b = {b:?}, eps = {eps}: exe and port differ");
            if got {
                yes += 1;
            } else {
                no += 1;
            }
        }
        assert!(yes > 0 && no > 0, "both answers occur (within {yes}, not within {no})");
    }

    /// `0x008A9BC0`, cdecl, `RET 0`: `segment_closest_point(p, A, B, out)`, the point of segment AB closest to `p`: `A` when
    /// `m <= 0`, `B` when `len <= m`, else `A + s * (B - A)`, with `m`, `len` and `s` as the exe computes them in x87
    /// (the spec's comment has the listing). Each lane is compared bit for bit, and each of the three answers must occur.
    #[test]
    fn fn_008a9bc0_segment_closest_point_picks_a_b_or_between() {
        let v = load(include_str!("../../tests/fn_vectors/008a9bc0.vec"), "0x008a9bc0");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (210, 0));
        let (mut at_a, mut at_b, mut between) = (0usize, 0usize, 0usize);
        for c in ok {
            let p = vec4(&c.inputs[0]);
            let a = vec4(&c.inputs[1]);
            let b = vec4(&c.inputs[2]);
            let got = segment_closest_point(&p, &a, &b);
            let want = vec4(&c.outputs[0]);
            for k in 0..4 {
                assert_eq!(got[k].to_bits(), want[k].to_bits(), "lane {k} of p = {p:?}, A = {a:?}, B = {b:?}: exe and port differ");
            }
            if got == a {
                at_a += 1;
            } else if got == b {
                at_b += 1;
            } else {
                between += 1;
            }
        }
        assert!(at_a > 0 && at_b > 0 && between > 0, "A ({at_a}), B ({at_b}) and between ({between}) all occur");
    }

    /// `0x00414360`, thiscall, `RET 0`: `record_point_fraction(from, to, hf, from_user, to_user)`. The exe returns the
    /// fraction in XMM0 and writes the point `P` to `out`; both are compared bit for bit. The spec's cases reach the
    /// two same-point answers (`hf`), the clamp to 1.0, the zero for a segment of length 1e-4 or less, and the
    /// generated edge values. The branch that returns +0.0 for a negative fraction cannot be reached (the fraction is
    /// a quotient of square roots: the spec's comment has the argument), so it is not compared.
    #[test]
    fn fn_00414360_record_point_fraction_point_and_fraction() {
        let v = load(include_str!("../../tests/fn_vectors/00414360.vec"), "0x00414360");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (284, 0));
        let (mut zero, mut one, mut between) = (0usize, 0usize, 0usize);
        for c in ok {
            // The vectors file's inputs in the argument order: from, out (no input), to, hf, from_user, to_user.
            let from = vec4(&c.inputs[0]);
            let to = vec4(&c.inputs[2]);
            let hf = c.input_f32(3);
            let from_user = vec4(&c.inputs[4]);
            let to_user = vec4(&c.inputs[5]);
            let (p, frac) = record_point_fraction(&from, &to, hf, &from_user, &to_user);
            assert_eq!(frac.to_bits(), c.output_u32(0), "fraction: from = {from:?}, to = {to:?}, hf = {hf}: exe and port differ");
            let want = vec4(&c.outputs[1]);
            for k in 0..4 {
                assert_eq!(p[k].to_bits(), want[k].to_bits(), "point lane {k}: from = {from:?}, to = {to:?}, hf = {hf}");
            }
            if frac == 0.0 {
                zero += 1;
            } else if frac == 1.0 {
                one += 1;
            } else {
                between += 1;
            }
        }
        assert!(zero > 0 && one > 0 && between > 0, "zero ({zero}), one ({one}) and between ({between}) all occur");
    }
}

/// Review repair of p2_physics_3: the sphere shape's castRay wrapper `0x8A92E0` with its cast body `0x8A9370`.
#[cfg(test)]
mod fn_vectors_p2_physics_3 {
    use super::*;
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    fn vec4_at(b: &[u8], off: usize) -> Vec4 {
        core::array::from_fn(|k| f32::from_bits(word(b, off + 4 * k)))
    }

    fn is_nan_bits(w: u32) -> bool {
        (w >> 23) & 0xFF == 0xFF && w & 0x007F_FFFF != 0
    }

    /// A signalling NaN: exponent all ones, mantissa not zero, top mantissa bit clear.
    fn is_snan_bits(w: u32) -> bool {
        is_nan_bits(w) && w & 0x0040_0000 == 0
    }

    /// The two NaN allowances of BRIEF_LANE, in one place. (1) The harness's emulator keeps a signalling NaN's bits through
    /// `fld m32`, a real x87 quiets it (Intel manual, INFERRED) and the port follows the processor: on a row whose float
    /// input holds a signalling NaN, the top mantissa bit of every NaN on both sides is set before comparing. (2) An invalid
    /// operation gives 0xFFC00000 on x86 and 0x7FC00000 on the arm64 test machine for the same Rust: exactly that pair
    /// (exe, port) compares equal. Nothing else is loosened.
    fn same_bits(exe: u32, port: u32, snan_row: bool) -> bool {
        let q = |w: u32| if snan_row && is_nan_bits(w) { w | 0x0040_0000 } else { w };
        let (e, p) = (q(exe), q(port));
        e == p || (e == 0xFFC0_0000 && p == 0x7FC0_0000)
    }

    /// The float words of a row's inputs that the exe reads: the sphere radius, the ray's two points (w lanes included, they
    /// are interpolated on a hit) and the output's normal lanes and hit fraction.
    fn snan_row(c: &Case) -> bool {
        let (this, input, output) = (&c.inputs[2], &c.inputs[4], &c.inputs[5]);
        is_snan_bits(word(this, 0x10)) || (0..8).any(|k| is_snan_bits(word(input, 4 * k))) || (0..5).any(|k| is_snan_bits(word(output, 4 * k)))
    }

    /// `0x008A92E0`, thiscall, `RET 0xC`: `castRay(this = sphere, hkBool* hit, input, output)`. The exe records two trace entries
    /// in the TLS trace object (the vectors give the object at TLS slot 0x16, with room for both records or with `end` null) and
    /// calls the cast body `0x8A9370` through `_CIsqrt` of the C runtime; the port's [`sphere_shape_cast_ray`] must give the same
    /// answer byte, the same output normal, hit fraction, extraInfo, shapeKeys and shapeKeyIndex, and count the call in its trace.
    /// The records themselves are compared on the exe's side only (the port keeps the call count, not the entries): the cursor
    /// moves by 0x18 exactly when `end` leaves room, and the returned `eax` is the caller's hkBool pointer on every row.
    #[test]
    fn fn_008a92e0_sphere_cast_ray_answer_and_output() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/008a92e0.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x008a92e0"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        let (mut hits, mut misses, mut snan, mut full, mut room) = (0usize, 0usize, 0usize, 0usize, 0usize);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let (this, input, output_in) = (&c.inputs[2], &c.inputs[4], &c.inputs[5]);
            let sn = snan_row(c);
            snan += usize::from(sn);
            let sphere = SphereShape { radius: f32::from_bits(word(this, 0x10)) };
            let ray = RayInput { from: vec4_at(input, 0), to: vec4_at(input, 0x10), filter_info: 0, filter: None };
            let mut out = RayOutput {
                normal: vec4_at(output_in, 0),
                hit_fraction: f32::from_bits(word(output_in, 0x10)),
                extra_info: word(output_in, 0x14),
                shape_keys: core::array::from_fn(|k| word(output_in, 0x20 + 4 * k)),
                shape_key_index: word(output_in, 0x40) as i32,
            };
            let mut trace = RayTrace::default();
            let hit = sphere_shape_cast_ray(&sphere, &ray, &mut out, Some(&mut trace)).expect("the index is within the output's keys");
            assert_eq!(trace.convex, 1, "case {}: the call is counted", c.index);
            // The hkBool: its first byte is the answer, the other three keep the fill.
            let exe_hit = &c.outputs[1];
            assert_eq!(exe_hit[0], u8::from(hit), "case {}: answer; from {:?} to {:?} r {}", c.index, ray.from, ray.to, sphere.radius);
            assert_eq!(&exe_hit[1..], &[0xCD, 0xCD, 0xCD], "case {}: the exe writes one byte", c.index);
            if hit {
                hits += 1;
            } else {
                misses += 1;
            }
            // The output block.
            let exe_out = &c.outputs[2];
            for k in 0..4 {
                assert!(same_bits(word(exe_out, 4 * k), out.normal[k].to_bits(), sn), "case {}: normal lane {k}: exe {:#010x} port {:#010x}", c.index, word(exe_out, 4 * k), out.normal[k].to_bits());
            }
            assert!(same_bits(word(exe_out, 0x10), out.hit_fraction.to_bits(), sn), "case {}: hit fraction: exe {:#010x} port {:#010x}", c.index, word(exe_out, 0x10), out.hit_fraction.to_bits());
            assert_eq!(word(exe_out, 0x14), out.extra_info, "case {}: extraInfo", c.index);
            for k in 0..KEY_SLOTS {
                assert_eq!(word(exe_out, 0x20 + 4 * k), out.shape_keys[k], "case {}: shapeKeys[{k}]", c.index);
            }
            assert_eq!(word(exe_out, 0x40) as i32, out.shape_key_index, "case {}: shapeKeyIndex", c.index);
            // The exe's records: exactly when the cursor is below the end.
            let (trace_in, trace_out) = (&c.inputs[0], &c.outputs[3]);
            let (cur_in, end_in, cur_out) = (word(trace_in, 4), word(trace_in, 0xC), word(trace_out, 4));
            // Each record is written when the cursor is below the end (unsigned), and moves it by 0xC.
            let first = cur_in < end_in;
            let second = first && cur_in + 0xC < end_in;
            let expected = cur_in + 0xC * (u32::from(first) + u32::from(second));
            assert_eq!(cur_out, expected, "case {}: records written", c.index);
            if first {
                room += 1;
            } else {
                full += 1;
            }
            assert_ne!(c.output_u32(0), 0, "case {}: eax is the hkBool pointer", c.index);
        }
        assert!(hits > 20 && misses > 20 && snan > 0 && full > 0 && room > 0, "hits {hits}, misses {misses}, signalling-NaN rows {snan}, trace full {full}, with room {room}");
    }
}

/// The exe's own bytes for `enable_layer_23` (`0x6AF250`) and `disable_layers` (`0x6AF290`). Each test reads the vectors
/// file that `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml`), feeds the same table
/// and words to the port item above, and compares the whole filter buffer bit for bit.
#[cfg(test)]
mod fn_vectors_p2_physics_2 {
    use super::{
        disable_layers, enable_layer_23, game_ray_record, RootShape, WorldRayCastInput, WorldRayCastOutput, KEY_SLOTS, LAYER_23,
    };
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file and check it is for `function` and for the image above.
    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// The little-endian dword at `off` of a captured buffer.
    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// The layer table: the 32 dwords at `+0x34` of the filter.
    fn table(filter: &[u8]) -> [u32; 32] {
        core::array::from_fn(|i| word(filter, 0x34 + 4 * i))
    }

    /// The filter as the exe leaves it: the input bytes with the table replaced by `t`.
    fn with_table(filter: &[u8], t: &[u32; 32]) -> Vec<u8> {
        let mut out = filter.to_vec();
        for (i, w) in t.iter().enumerate() {
            out[0x34 + 4 * i..0x38 + 4 * i].copy_from_slice(&w.to_le_bytes());
        }
        out
    }

    /// `0x6AF250`, cdecl: ESI = `layers`, EDX = the filter. Vector inputs: `[0]` the 0xC0-byte filter, `[1]` ESI.
    /// Its captured output `[0]` is the filter after the call. The port's item is `enable_layer_23` on the table.
    /// Branches covered: bit 23 of `layers` set and clear (the `i == 23` store), and bit `i` of `layers` set and clear.
    #[test]
    fn fn_006af250_enable_layer_23() {
        let v = load(include_str!("../../tests/fn_vectors/006af250.vec"), "0x006af250");
        let ok: Vec<_> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!((ok.len(), v.cases.len() - ok.len()), (198, 0), "every row of the vectors file returned");
        assert!(ok.iter().any(|c| c.input_u32(1) & LAYER_23 != 0), "some case sets layer 23 in layers");
        assert!(ok.iter().any(|c| c.input_u32(1) & LAYER_23 == 0), "some case leaves layer 23 out of layers");
        for c in &ok {
            let mut t = table(&c.inputs[0]);
            enable_layer_23(&mut t, c.input_u32(1));
            assert_eq!(with_table(&c.inputs[0], &t), c.outputs[0], "case {}: exe and port differ", c.index);
        }
    }

    /// `0x6AF290`, cdecl: ESI = `a`, EDI = `b`, EDX = the filter. Vector inputs: `[0]` the filter, `[1]` ESI, `[2]` EDI.
    /// Its captured output `[0]` is the filter after the call. The port's item is `disable_layers` on the table.
    /// Branches covered: bit `i` of `a` set and clear, and bit `i` of `b` set and clear.
    #[test]
    fn fn_006af290_disable_layers() {
        let v = load(include_str!("../../tests/fn_vectors/006af290.vec"), "0x006af290");
        let ok: Vec<_> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!((ok.len(), v.cases.len() - ok.len()), (206, 0), "every row of the vectors file returned");
        assert!(ok.iter().any(|c| c.input_u32(1) != 0), "some case has a nonzero a");
        assert!(ok.iter().any(|c| c.input_u32(2) != 0), "some case has a nonzero b");
        for c in &ok {
            let mut t = table(&c.inputs[0]);
            disable_layers(&mut t, c.input_u32(1), c.input_u32(2));
            assert_eq!(with_table(&c.inputs[0], &t), c.outputs[0], "case {}: exe and port differ", c.index);
        }
    }

    /// `0x414530`, cdecl: arg0 is the record `s0` (EBX), arg4 the hit `s4` (ESI; its root is the dword at `+0x50`).
    /// Vector inputs: `[0]` the record (out), `[4]` the hit. Captured: `[0]` EAX (AL = 0 is no hit), `[1]` the record.
    /// Every row has a root of 0, the no-hit arm (`0x414547`): the exe resets the record through `0x416FB0` and answers 0.
    /// The port's `game_ray_record` answers `None` there. DIFFERENCE, not fixed: the exe writes the reset record and the
    /// port writes none (its answer is the `Option`). The root-present arm (tail call `0x4B6C17`) is not covered.
    #[test]
    fn fn_00414530_no_hit_arm() {
        let v = load(include_str!("../../tests/fn_vectors/00414530.vec"), "0x00414530");
        let ok: Vec<_> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!((ok.len(), v.cases.len() - ok.len()), (1, 0), "every row of the vectors file returned");
        for c in &ok {
            assert_eq!(word(&c.inputs[4], 0x50), 0, "case {}: the hit has no root", c.index);
            assert_eq!(c.output_u32(0) & 0xFF, 0, "case {}: the exe answers no hit (AL = 0)", c.index);
            let input = WorldRayCastInput { from: [0.0; 4], to: [0.0; 4], enable_shape_collection_filter: false, filter_info: 0 };
            let hit = WorldRayCastOutput::<u32> { normal: [0.0; 4], hit_fraction: 1.0, extra_info: 0, shape_keys: [0; KEY_SLOTS], root: None };
            let mut shape = |_: u32| -> Result<&'static RootShape, String> { Err("the no-hit arm reads no shape".to_string()) };
            let got = game_ray_record(&input, &[0.0; 4], &[0.0; 4], &hit, &mut shape);
            assert!(matches!(got, Ok(None)), "case {}: the port answers no hit", c.index);
        }
    }
}
