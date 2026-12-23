//! The agent2 instance a top-level entry of agent3 type #1 (the bridge, create `0x8D20E0`, destroy `0x8D1FC0`, process
//! `0x8D2150`) holds, and the bridge's three functions. The bridge reads the pair's two shape types, picks the agent2 type
//! from the dispatcher's agent2 table (`+0x1A0`, or `+0x5A0` when the collision input's `+0x10` is set), calls that
//! record's create `(cdBodyA, cdBodyB, input, contactManager)` (`dispatcher + 0x9A0 + 0x14·type`), stores the object it
//! answers in the entry's agent data (`+0x20`) and sets the entry's command byte to 6 (`0x8D2142`) and `+2` to 0xFF
//! (`0x8D2145`). The Nn machine's command 6 (`0x909CCC`) then calls the object's slot `+0x18` (process) itself; the
//! record's forwarder to that slot, `0x8D2150`, is not on that path. The entry's removal calls the object's slot `+0x1C`
//! (clean-up) through `0x8D1FC0`.
//!
//! The object's layout (`hkpAgent2` family, one struct per agent type): `+0x00` the vtable, `+0x04` u16 the object's
//! size, `+0x06` u16 flags, `+0x08` the owner (the entry's contact manager, create's fourth argument), the rest per type.
//! The port holds the types it has as the variants of [`Agent2Instance`]; an agent2 type it does not have logs one
//! `[unported]` line at its create and is an instance that makes no contacts ([`Agent2Instance::Unported`]).
//!
//! The profiler records every agent2 function writes at its start and end (`TlsGetValue([0xDFE754])`'s buffer,
//! `RDTSC`) are not ported.

use std::cmp::Ordering;

use super::contact::ContactPoint;
use super::convex_agent::CastPoint;
use super::dispatch::{agent2_record, AGENT2_CAPSULE_CAPSULE, AGENT2_CONTINUOUS_TABLE, AGENT2_NULL, AGENT2_SPHERE_BOX, AGENT2_SPHERE_CAPSULE, AGENT2_SPHERE_SPHERE, AGENT2_TABLE};
use super::gsk::segment_segment;
use super::input::{ContactMgr, OutputPoint, ProcessOutput};
use super::narrowphase::{CdShape, NO_ID};
use super::shape::{transform_position, CapsuleShape, Convex, Transform, Vec4};
use super::sphere_agent::{sphere_box_hit, sphere_capsule_hit, sphere_sphere_hit};
use super::x87::{fadd, fdiv, fmul, fsqrt, fsub, ld, st};

/// The command the bridge's create writes to the entry's first byte (`0x8D2142`): the Nn machine calls the agent's
/// process slot (`0x909CCC`).
pub const BRIDGE_ENTRY_COMMAND: u8 = 6;
/// The byte the bridge's create writes at entry `+2` (`0x8D2145`).
pub const BRIDGE_ENTRY_BYTE_2: u8 = 0xFF;

/// `0x8B2000`'s `+0x04`: the size of an agent2 #31 object.
pub const SPHERE_SPHERE_SIZE: u16 = 0x10;
/// `0x8B6470`'s `+0x04`: the size of an agent2 #38 object.
pub const CAPSULE_CAPSULE_SIZE: u16 = 0x14;
/// `0x8B2000`'s `+0x06` (and `0x8D2260`'s for the null object): the flags word.
pub const AGENT2_FLAGS: u16 = 1;

/// The agent2 objects of 0x10 bytes that hold one contact point, `+0x04` size [`SPHERE_SPHERE_SIZE`], `+0x06` flags
/// [`AGENT2_FLAGS`]: #31 `hkpSphereSphereAgent` (create `0x8B2000`, vtable `0xB574E8`), #33 `hkpSphereCapsuleAgent`
/// (`0x8B2820`, `0xB57544`) and #37 `hkpSphereBoxAgent` (`0x8B5180`, `0xB57684`). Their clean-ups (`0x8B1FC0`,
/// `0x8B2860`, `0x8B5110`) are the same instructions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OnePointAgent {
    /// `+0x08` the owner: the entry's contact manager (a handle of the island's managers).
    pub owner: usize,
    /// `+0x0C` the contact point id its manager gave (0xFFFF = none).
    pub id: u16,
}

/// agent2 #38 `hkpCapsuleCapsuleAgent` (create `0x8B6470`, vtable `0xB57724`, 0x14 bytes): `+0x04` size
/// [`CAPSULE_CAPSULE_SIZE`], `+0x06` flags [`AGENT2_FLAGS`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CapsuleCapsuleAgent {
    /// `+0x08` the owner: the entry's contact manager.
    pub owner: usize,
    /// `+0x0C`, `+0x0E`, `+0x10`: the ids of the three manifold points (0xFFFF = none).
    pub ids: [u16; 3],
}

/// What the dispatcher's `0x9A0 + 0x14·type` create made for a pair.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Agent2Instance {
    /// Agent2 type 0: its create `0x8D2240` answers the one static object `0xE74B10` (flags 1, owner 0, written by
    /// `0x8D2260`; vtable `0xB588F8`, whose process, getClosestPoints and clean-up slots do nothing and whose clean-up
    /// does not delete it).
    Null,
    /// Agent2 #31, sphere against sphere.
    SphereSphere(OnePointAgent),
    /// Agent2 #33, sphere (A) against capsule (B).
    SphereCapsule(OnePointAgent),
    /// Agent2 #37, sphere (A) against box (B).
    SphereBox(OnePointAgent),
    /// Agent2 #38, capsule against capsule.
    CapsuleCapsule(CapsuleCapsuleAgent),
    /// An agent2 type the port does not have ([`unported_agent2`] logged it): the pair makes no contacts.
    Unported { agent2: u8 },
}

/// `f64 [0xBEAA68]` = 2⁻²³: the least range of the first point of [`capsule_capsule_manifold`].
const MANIFOLD_MIN_LIMIT: f64 = f64::from_bits(0x3E80_0000_0000_0000);
/// `f32 [0xBEAAC0]` = 2⁻²³: the squared distance at or below which a manifold point takes no normal of its own.
const MANIFOLD_EPS: f32 = f32::from_bits(0x3400_0000);
/// `f64 [0xB5A418]` = 0.2 as a float widened: two axes are near enough to parallel for a second and third point when
/// not 0.2·|d1|²·|d2|² < |det|.
const MANIFOLD_PARALLEL: f64 = f64::from_bits(0x3FC9_9999_A000_0000);
/// `f64 [0xB57010]` = 2⁻²⁰: the determinant's threshold against b² + |a·c|.
const MANIFOLD_DET_EPS: f64 = f64::from_bits(0x3EB0_0000_0000_0000);

/// f32((y² + x²) + z²).
fn len2_yx(v: &[f32; 4]) -> f32 {
    let v = v.map(ld);
    st(fadd(fadd(fmul(v[1], v[1]), fmul(v[0], v[0])), fmul(v[2], v[2])))
}

/// f32(p − q) in every lane.
fn minus(p: &Vec4, q: &Vec4) -> Vec4 {
    [0, 1, 2, 3].map(|k| st(fsub(ld(p[k]), ld(q[k]))))
}

/// f32(d·s + p) in every lane.
fn along(p: &Vec4, d: &Vec4, s: f32) -> Vec4 {
    [0, 1, 2, 3].map(|k| st(fadd(fmul(ld(d[k]), ld(s)), ld(p[k]))))
}

/// f32((x·x' + y·y') + z·z') as `0x922D23`.. and `0x922E77`.. add it (y first).
fn dot_yx(u: &Vec4, v: &Vec4) -> f32 {
    st(fadd(fadd(fmul(ld(u[1]), ld(v[1])), fmul(ld(u[0]), ld(v[0]))), fmul(ld(u[2]), ld(v[2]))))
}

/// The point of one pair of closest points: position f32(n·f32(rB − dist) + pA) in four lanes and normal (n.xyz,
/// f32(dist − sumR)), n's lane 3 entering the position first.
fn manifold_point(n: Vec4, dist: f32, rb: f32, pa: &Vec4, sum_r: f32) -> ContactPoint {
    let k = st(fsub(ld(rb), ld(dist)));
    ContactPoint { position: along(pa, &n, k), separating_normal: [n[0], n[1], n[2], st(fsub(ld(dist), ld(sum_r)))] }
}

/// `FUN_00922CC0(aVerts, rA, bVerts, rB, out)`: the contact points of two capsules given as world segments, up to three.
/// `out` comes in with each point's w set to the range the caller asks about; a point the function does not find is left
/// as it was. (The `jmp [0x0244F87C]` at `0x922CC6` stands for the frame's `sub esp`; the body follows at `0x922CCC`.)
///
/// With d1 = a1 − a0, d2 = b1 − b0 (four lanes) and b = d1·d2: when 0 > b, A is read from its other end (d1 negated, b
/// = −b). With w = b0 − pA, e = w·d1, f = w·d2, a = |d1|², c = |d2|², det = |f32(a·c − b²)|:
/// - s = 1 (code 1) when det² ≤ det·f32(c·e − b·f); else 0 (code 2) when not 0 < f32(c·e − b·f) (ordered); else the
///   quotient by det (code 0) when f32((b² + |a·c|)·2⁻²⁰) < det, else 1 (code 1);
/// - t = f32(s·b − f) over c; when that numerator is ≥ c, t = 1 (code 4), when ≤ 0, t = 0 (code 8), and s is then
///   f32(t·b + e) over a, clamped to 0 (code |= 2) and 1 (code |= 1);
/// - the first point is that of pA + s·d1 and b0 + t·d2, with D their difference and lim = f32(out0.w + f32(rA + rB)),
///   2⁻²³ when below it. When lim² is not above |D|², only its normal is written (D over its length, w = dist − sumR),
///   not its position. When |D|² < 2⁻²³ (ordered) the normal is one perpendicular to d1 and the distance 0.
///
/// When not 0.2·a·c < det the segments are near parallel: two further points, each only when its code bits are clear
/// (code & 0xA for the second, from A's start and b0; code & 5 for the third, from A's end and b1 with d1 and d2
/// negated). With g and h the projections of each start on the other segment (second point: g = e, h = −f; third: g =
/// f32((a − e) − b), h = f32((c + f) − b)), one of the two starts is moved along its segment, and the point is written
/// only when the squared difference is below f32(f32(out.w + sumR)²). Its normal is its own difference's when |D|² is
/// above 2⁻²³, else the first point's.
pub fn capsule_capsule_manifold(a: &[Vec4; 2], ra: f32, b: &[Vec4; 2], rb: f32, out: &mut [ContactPoint; 3]) {
    let mut d1 = minus(&a[1], &a[0]);
    let mut d2 = minus(&b[1], &b[0]);
    let mut bb = st(fadd(fadd(fmul(ld(d2[1]), ld(d1[1])), fmul(ld(d2[0]), ld(d1[0]))), fmul(ld(d2[2]), ld(d1[2]))));
    let (start, end) = if ld(bb) < 0.0 {
        bb = -bb;
        d1 = d1.map(|x| -x);
        (a[1], a[0])
    } else {
        (a[0], a[1])
    };
    let w0 = minus(&b[0], &start);
    let e = dot_yx(&w0, &d1);
    let f = dot_yx(&w0, &d2);
    let aa = len2_yx(&d1);
    let cc = {
        let v = d2.map(ld);
        st(fadd(fmul(v[2], v[2]), fadd(fmul(v[1], v[1]), fmul(v[0], v[0]))))
    };
    let ac = fmul(ld(cc), ld(aa));
    let det = st(fsub(ac, fmul(ld(bb), ld(bb)))).abs();
    let sn = st(fsub(fmul(ld(cc), ld(e)), fmul(ld(bb), ld(f))));
    let (mut s, mut code) = if fmul(ld(det), ld(det)) <= fmul(ld(det), ld(sn)) {
        (1.0f32, 1u32)
    } else if 0.0 >= ld(sn) {
        (0.0, 2)
    } else {
        let thr = st(fmul(fadd(ld(st(ac).abs()), fmul(ld(bb), ld(bb))), MANIFOLD_DET_EPS));
        if ld(thr) < ld(det) {
            (st(fdiv(ld(sn), ld(det))), 0)
        } else {
            (1.0, 1)
        }
    };
    let tn = st(fsub(fmul(ld(s), ld(bb)), ld(f)));
    let clamped = if ld(tn) >= ld(cc) {
        code = 4;
        Some(1.0f32)
    } else if 0.0 >= ld(tn) {
        code = 8;
        Some(0.0)
    } else {
        None
    };
    let t = match clamped {
        Some(t) => {
            let sn = st(fadd(fmul(ld(t), ld(bb)), ld(e)));
            if ld(sn) <= 0.0 {
                code |= 2;
                s = 0.0;
            } else if ld(aa) <= ld(sn) {
                code |= 1;
                s = 1.0;
            } else {
                s = st(fdiv(ld(sn), ld(aa)));
            }
            t
        }
        None => st(fdiv(ld(tn), ld(cc))),
    };

    let pa = along(&start, &d1, s);
    let pb = along(&b[0], &d2, t);
    let diff = minus(&pa, &pb);
    let sum_r = st(fadd(ld(ra), ld(rb)));
    let mut lim = st(fadd(ld(out[0].separating_normal[3]), ld(sum_r)));
    if ld(lim) < MANIFOLD_MIN_LIMIT {
        lim = MANIFOLD_EPS;
    }
    let dist_sq = len2_yx(&diff);
    // 1/|D| scaled into all four lanes, and the distance it gives (`0x92331`.., `0x923911`..)
    let unit = || {
        let inv = st(fdiv(1.0, ld(st(fsqrt(dist_sq)))));
        (diff.map(|x| st(fmul(ld(x), ld(inv)))), st(fmul(ld(inv), ld(dist_sq))))
    };
    let lim_sq = st(fmul(ld(lim), ld(lim)));
    if ld(lim_sq).partial_cmp(&ld(dist_sq)) != Some(Ordering::Greater) {
        let (n, dist) = unit();
        out[0].separating_normal = [n[0], n[1], n[2], st(fsub(ld(dist), ld(sum_r)))];
        return;
    }
    let (n0, dist) = if ld(MANIFOLD_EPS) > ld(dist_sq) {
        let [ax, ay, az, _] = d1.map(f32::abs);
        let (min, i, other) = if ax > ay { (ay, 0usize, 1usize) } else { (ax, 1, 0) };
        let k = if min > az { other } else { 2 };
        let mut n = [0.0f32; 4];
        n[i] = d1[k];
        n[k] = -d1[i];
        let l2 = len2_yx(&n);
        let inv = if ld(l2) == 0.0 { 0.0 } else { st(fdiv(1.0, ld(st(fsqrt(l2))))) };
        (n.map(|x| st(fmul(ld(x), ld(inv)))), 0.0)
    } else {
        unit()
    };
    out[0] = manifold_point(n0, dist, rb, &pa, sum_r);

    if fmul(fmul(MANIFOLD_PARALLEL, ld(aa)), ld(cc)) < ld(det) {
        return;
    }
    let inv_ac = st(fdiv(1.0, ac));
    let inv_a = st(fmul(ld(inv_ac), ld(cc)));
    let inv_c = st(fmul(ld(inv_ac), ld(aa)));
    let normal0 = out[0].separating_normal;
    let mut g = e;
    let mut h = -f;
    for (slot, mask, mut pa, mut pb) in [(1usize, 0xAu32, start, b[0]), (2, 5, end, b[1])] {
        if slot == 2 {
            h = st(fsub(fsub(ld(cc), ld(h)), ld(bb)));
            g = st(fsub(fsub(ld(aa), ld(g)), ld(bb)));
            d1 = d1.map(|x| -x);
            d2 = d2.map(|x| -x);
        }
        if code & mask != 0 {
            continue;
        }
        if 0.0 < ld(h) {
            if ld(h) > ld(cc) {
                continue;
            }
            if 0.0 < ld(g) {
                if ld(aa) < ld(g) {
                    continue;
                }
                if fmul(fmul(ld(g), ld(g)), ld(inv_a)) < fmul(fmul(ld(h), ld(h)), ld(inv_c)) {
                    pa = along(&pa, &d1, st(fmul(ld(g), ld(inv_a))));
                } else {
                    pb = along(&pb, &d2, st(fmul(ld(h), ld(inv_c))));
                }
            } else {
                pb = along(&pb, &d2, st(fmul(ld(h), ld(inv_c))));
            }
        } else if 0.0 < ld(g) {
            if ld(aa) < ld(g) {
                continue;
            }
            pa = along(&pa, &d1, st(fmul(ld(g), ld(inv_a))));
        }
        let diff = minus(&pa, &pb);
        let lim = st(fadd(ld(out[slot].separating_normal[3]), ld(sum_r)));
        let d = diff.map(ld);
        let dist_sq = st(fadd(fadd(fmul(d[0], d[0]), fmul(d[1], d[1])), fmul(d[2], d[2])));
        if ld(st(fmul(ld(lim), ld(lim)))).partial_cmp(&ld(dist_sq)) != Some(Ordering::Greater) {
            continue;
        }
        let dist = st(fsqrt(dist_sq));
        let n = if ld(MANIFOLD_EPS) < ld(dist_sq) {
            let l2 = len2_yx(&diff);
            let inv = if ld(l2) == 0.0 { 0.0 } else { st(fdiv(1.0, ld(st(fsqrt(l2))))) };
            diff.map(|x| st(fmul(ld(inv), ld(x))))
        } else {
            normal0
        };
        out[slot] = manifold_point(n, dist, rb, &pa, sum_r);
    }
}

/// agent2 #38's getPenetrations `0x8B6510(cdBodyA, cdBodyB, input, collector)` (the record's; the instance's slot `+0x0C`
/// `0x8B68C0` forwards to it), whether it hands the pair to the collector's slot 1: each capsule's vertexA and vertexB to
/// the world, [`segment_segment`] on them (`0x9219B0`), and the pair goes to the collector only when the squared distance
/// of the closest points is below f32(rA + rB)² (ordered; the product unrounded). The input's tolerance is not read.
pub fn capsule_capsule_penetrates(a: &CapsuleShape, b: &CapsuleShape, world_from_a: &Transform, world_from_b: &Transform) -> bool {
    let sa = [transform_position(world_from_a, &a.vertex_a), transform_position(world_from_a, &a.vertex_b)];
    let sb = [transform_position(world_from_b, &b.vertex_a), transform_position(world_from_b, &b.vertex_b)];
    let (_, closest) = segment_segment(&sa[0], &minus(&sa[1], &sa[0]), &sb[0], &minus(&sb[1], &sb[0]));
    let sum_r = ld(st(fadd(ld(b.radius), ld(a.radius))));
    ld(closest[8]) < fmul(sum_r, sum_r)
}

/// The word #37's inside path reads at `+0x1C` of the output slot it builds its point in is whatever `FUN_008FDA80`'s
/// stack output buffer holds there. The port's output has no earlier contents; +0 stands for that word. It reaches the
/// contact position's lane 3 only.
const EMPTY_SLOT_W: f32 = 0.0;

/// A cdBody as the agent2 functions read it: its shape (`+0x00`) and the motion's transform (`+0x08`, translation at
/// `+0x30`).
#[derive(Clone, Copy)]
pub(crate) struct Agent2Body<'a> {
    pub(crate) shape: CdShape<'a>,
    pub(crate) transform: &'a Transform,
}

/// The agent2 type `0x8D20E0` reads from the dispatcher's tables: `[table + 32·typeA + typeB]` of `continuous` (the
/// collision input's `+0x10` ≠ 0, `0x8D20EA`, `0x8D2107`) at `+0x5A0`, else of `discrete` at `+0x1A0`
/// (`0x8D2115`..`0x8D211E`).
pub fn bridge_select(discrete: &[[u8; 32]; 32], continuous: &[[u8; 32]; 32], use_continuous: bool, type_a: u8, type_b: u8) -> u8 {
    let table = if use_continuous { continuous } else { discrete };
    table[usize::from(type_a)][usize::from(type_b)]
}

/// The `[unported]` line for an agent2 type whose create the port does not run: its create's address, the bridge, the
/// shape types and the agent2 type.
pub fn unported_line(t: u8, type_a: u8, type_b: u8) -> String {
    let create = agent2_record(t).create;
    format!("[unported] 0x{create:08X} FUN_008D20E0: shape types ({type_a}, {type_b}) dispatch to agent2 #{t} (create 0x{create:08X}), which is not ported; the pair makes no contacts")
}

/// Prints [`unported_line`] once per agent2 type and shape pair.
fn unported_agent2(t: u8, type_a: u8, type_b: u8) {
    static SEEN: std::sync::Mutex<Vec<(u8, u8, u8)>> = std::sync::Mutex::new(Vec::new());
    let mut seen = SEEN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if seen.contains(&(t, type_a, type_b)) {
        return;
    }
    seen.push((t, type_a, type_b));
    println!("{}", unported_line(t, type_a, type_b));
}

impl Agent2Instance {
    /// The bridge's create `0x8D20E0(in3, entry, data)` for a pair whose cdBodies have the shape types (`type_a`,
    /// `type_b`) (`[[cdA] + 0xC]`, `[[cdB] + 0xC]`, `0x8D20F5`, `0x8D20FD`): the agent2 type [`bridge_select`] names
    /// (`continuous` the collision input's `+0x10` ≠ 0), then that record's create with the entry's contact manager
    /// `manager` (`in3 + 0xC`, `0x8D20EF`). The entry's bytes (`+0` = [`BRIDGE_ENTRY_COMMAND`], `+2` =
    /// [`BRIDGE_ENTRY_BYTE_2`]) are the caller's.
    pub fn create(continuous: bool, type_a: u8, type_b: u8, manager: usize) -> Agent2Instance {
        let t = bridge_select(&AGENT2_TABLE, &AGENT2_CONTINUOUS_TABLE, continuous, type_a, type_b);
        match t {
            AGENT2_NULL => Agent2Instance::Null,
            AGENT2_SPHERE_SPHERE => Agent2Instance::SphereSphere(OnePointAgent { owner: manager, id: NO_ID }),
            // `0x8B2820` and `0x8B5180`: 0x10 bytes, `+4` = 0x10, `+6` = 1, `+8` = the manager, `+0xC` = 0xFFFF
            AGENT2_SPHERE_CAPSULE => Agent2Instance::SphereCapsule(OnePointAgent { owner: manager, id: NO_ID }),
            AGENT2_SPHERE_BOX => Agent2Instance::SphereBox(OnePointAgent { owner: manager, id: NO_ID }),
            // `0x8B6470`: 0x14 bytes, `+4` = 0x14, `+6` = 1, `+8` = the manager, the three ids 0xFFFF
            AGENT2_CAPSULE_CAPSULE => Agent2Instance::CapsuleCapsule(CapsuleCapsuleAgent { owner: manager, ids: [NO_ID; 3] }),
            _ => {
                unported_agent2(t, type_a, type_b);
                Agent2Instance::Unported { agent2: t }
            }
        }
    }

    /// The owner (`+0x08`): the contact manager an instance made by [`Agent2Instance::create`] holds; the null object
    /// holds 0 (`0x8D2268`), an instance of a type the port does not have none.
    pub fn owner(&self) -> Option<usize> {
        match self {
            Agent2Instance::SphereSphere(s) | Agent2Instance::SphereCapsule(s) | Agent2Instance::SphereBox(s) => Some(s.owner),
            Agent2Instance::CapsuleCapsule(c) => Some(c.owner),
            Agent2Instance::Null | Agent2Instance::Unported { .. } => None,
        }
    }

    /// The contact point id a one-point instance holds (`+0x0C`), 0xFFFF for none; the other instances hold no id here.
    pub fn contact_point_id(&self) -> Option<u16> {
        match self {
            Agent2Instance::SphereSphere(s) | Agent2Instance::SphereCapsule(s) | Agent2Instance::SphereBox(s) => Some(s.id),
            Agent2Instance::Null | Agent2Instance::Unported { .. } | Agent2Instance::CapsuleCapsule(_) => None,
        }
    }

    /// The three contact point ids a #38 instance holds (`+0x0C`..`+0x10`).
    pub fn manifold_point_ids(&self) -> Option<[u16; 3]> {
        match self {
            Agent2Instance::CapsuleCapsule(c) => Some(c.ids),
            _ => None,
        }
    }

    /// The instance's slot `+0x18` (process) with (cdBodyA, cdBodyB, input, output), which the Nn machine calls itself
    /// (`0x909CCC`): #31's is `0x8B2130`, #33's `0x8B3910`, #37's `0x8B5400`, #38's `0x8B74A0`; the null object's is
    /// `0x8C1FA0` (`ret 0x10`). An instance that meets a pair of shapes its agent type does not take logs and does nothing.
    pub(crate) fn process(&mut self, a: &Agent2Body, b: &Agent2Body, tolerance: f32, output: &mut ProcessOutput, mgr: &mut dyn ContactMgr) {
        self.process_over(a, b, tolerance, EMPTY_SLOT_W, output, mgr)
    }

    /// [`Agent2Instance::process`] with the word at `+0x1C` of the output slot the point is built in, which #37's
    /// inside path reads ([`sphere_box_hit`]).
    fn process_over(&mut self, a: &Agent2Body, b: &Agent2Body, tolerance: f32, stale_w: f32, output: &mut ProcessOutput, mgr: &mut dyn ContactMgr) {
        let (ta, tb) = (a.transform, b.transform);
        let (state, hit) = match (self, a.shape, b.shape) {
            (Agent2Instance::Null | Agent2Instance::Unported { .. }, _, _) => return,
            (Agent2Instance::SphereSphere(s), CdShape::Convex(Convex::Sphere(sa)), CdShape::Convex(Convex::Sphere(sb))) => {
                let hit = sphere_sphere_hit(sa, sb, ta, tb, tolerance).map(|h| ContactPoint { position: h.position, separating_normal: [h.normal[0], h.normal[1], h.normal[2], h.process_w] });
                (s, hit)
            }
            (Agent2Instance::SphereCapsule(s), CdShape::Convex(Convex::Sphere(sa)), CdShape::Convex(Convex::Capsule(sb))) => (s, sphere_capsule_hit(sa, sb, ta, tb, tolerance).map(contact_point)),
            (Agent2Instance::SphereBox(s), CdShape::Convex(Convex::Sphere(sa)), CdShape::Convex(Convex::Box(sb))) => (s, sphere_box_hit(sa, sb, ta, tb, tolerance, stale_w).map(contact_point)),
            (Agent2Instance::CapsuleCapsule(c), CdShape::Convex(Convex::Capsule(sa)), CdShape::Convex(Convex::Capsule(sb))) => return c.process((sa, ta), (sb, tb), tolerance, output, mgr),
            (Agent2Instance::SphereSphere(_), _, _) => return unported_agent2(AGENT2_SPHERE_SPHERE, a.shape.shape_type(), b.shape.shape_type()),
            (Agent2Instance::SphereCapsule(_), _, _) => return unported_agent2(AGENT2_SPHERE_CAPSULE, a.shape.shape_type(), b.shape.shape_type()),
            (Agent2Instance::SphereBox(_), _, _) => return unported_agent2(AGENT2_SPHERE_BOX, a.shape.shape_type(), b.shape.shape_type()),
            (Agent2Instance::CapsuleCapsule(_), _, _) => return unported_agent2(AGENT2_CAPSULE_CAPSULE, a.shape.shape_type(), b.shape.shape_type()),
        };
        state.take(hit, output, mgr);
    }

    /// The bridge's destroy `0x8D1FC0` → the instance's slot `+0x1C` (clean-up): #31's `0x8B1FC0` (#33's `0x8B2860`,
    /// #37's `0x8B5110`) removes its contact point when it has one (owner slot `+0x14`; only #31 also sets the id to
    /// 0xFFFF), then deletes the object (the destructor, slot 0, with flag 1: here the entry's removal from the track); the null
    /// object's `0x848E30` (`ret 4`) does nothing and does not delete the static object.
    pub fn cleanup(&mut self, mgr: &mut dyn ContactMgr) {
        match self {
            Agent2Instance::Null | Agent2Instance::Unported { .. } => {}
            Agent2Instance::SphereSphere(s) => s.cleanup(mgr),
            Agent2Instance::SphereCapsule(s) | Agent2Instance::SphereBox(s) => s.remove_held(mgr),
            Agent2Instance::CapsuleCapsule(c) => c.cleanup(mgr),
        }
    }
}

impl CapsuleCapsuleAgent {
    /// `0x8B74A0` after its profiler record: each capsule's vertexA and vertexB to the world by its body's transform
    /// ([`transform_position`]'s grouping), three points with the input's tolerance as their w, then
    /// [`capsule_capsule_manifold`]. For each point in turn (`0x8B7780`..`0x8B782F`): when tolerance > w (ordered), with
    /// no id addContactPoint gives one (a refused point is skipped), and the point goes to the output with it; else a
    /// held id is removed and becomes 0xFFFF. The exe's three points start as stack garbage but for w; here they start as
    /// zeros.
    fn process(&mut self, (sa, ta): (&CapsuleShape, &Transform), (sb, tb): (&CapsuleShape, &Transform), tolerance: f32, output: &mut ProcessOutput, mgr: &mut dyn ContactMgr) {
        let a = [transform_position(ta, &sa.vertex_a), transform_position(ta, &sa.vertex_b)];
        let b = [transform_position(tb, &sb.vertex_a), transform_position(tb, &sb.vertex_b)];
        let mut points = [ContactPoint { position: [0.0; 4], separating_normal: [0.0, 0.0, 0.0, tolerance] }; 3];
        capsule_capsule_manifold(&a, sa.radius, &b, sb.radius, &mut points);
        self.take(&points, tolerance, output, mgr);
    }

    /// The loop of `0x8B74A0` over the manifold's three points.
    fn take(&mut self, points: &[ContactPoint; 3], tolerance: f32, output: &mut ProcessOutput, mgr: &mut dyn ContactMgr) {
        for (id, point) in self.ids.iter_mut().zip(points) {
            if ld(tolerance) > ld(point.distance()) {
                if *id == NO_ID {
                    *id = mgr.add_contact_point(point);
                }
                if *id != NO_ID {
                    output.push(OutputPoint { point: *point, id: u32::from(*id) });
                }
            } else if *id != NO_ID {
                mgr.remove_contact_point(*id);
                *id = NO_ID;
            }
        }
    }

    /// `0x8B64C0`: each held id is removed (`0x8B64D2`..`0x8B64ED`); the object is then deleted with the ids still in it.
    fn cleanup(&mut self, mgr: &mut dyn ContactMgr) {
        for &id in &self.ids {
            if id != NO_ID {
                mgr.remove_contact_point(id);
            }
        }
    }
}

/// A kernel's point as the contact point an instance's process builds.
fn contact_point(p: CastPoint) -> ContactPoint {
    ContactPoint { position: p.position, separating_normal: p.normal }
}

impl OnePointAgent {
    /// The tail `0x8B2130`, `0x8B3910` and `0x8B5400` share. Nothing found, with a contact point id: the owner's slot
    /// `+0x14` removes it (`0x8B2320`..`0x8B2330`) and the id becomes 0xFFFF. A point found: with no id the owner's
    /// slot `+0x0C` addContactPoint gives one (`0x8B22D5`..`0x8B22F8`, its AX); with an id (given now or before) the
    /// point goes to the output with it (`0x8B22FC`..`0x8B230F`: `+0x20` = id, the cursor `+0x30`), without one it does
    /// not.
    fn take(&mut self, hit: Option<ContactPoint>, output: &mut ProcessOutput, mgr: &mut dyn ContactMgr) {
        match hit {
            Some(point) => {
                if self.id == NO_ID {
                    self.id = mgr.add_contact_point(&point);
                }
                if self.id != NO_ID {
                    output.push(OutputPoint { point, id: u32::from(self.id) });
                }
            }
            None => {
                if self.id != NO_ID {
                    mgr.remove_contact_point(self.id);
                    self.id = NO_ID;
                }
            }
        }
    }

    /// `0x8B1FC0`: [`OnePointAgent::remove_held`], then the id becomes 0xFFFF (`0x8B1FDE`); the object is then deleted
    /// (`0x8B1FE5`..`0x8B1FED`).
    fn cleanup(&mut self, mgr: &mut dyn ContactMgr) {
        self.remove_held(mgr);
        self.id = NO_ID;
    }

    /// `0x8B2860` and `0x8B5110`: with a contact point id, the owner's slot `+0x14` removes it (`0x8B286D`..`0x8B287C`);
    /// the object is then deleted with the id still in it.
    fn remove_held(&mut self, mgr: &mut dyn ContactMgr) {
        if self.id != NO_ID {
            mgr.remove_contact_point(self.id);
        }
    }
}

/// Lane agent2: the exe's own bytes (`tests/fn_vectors/<va>.vec`) against the port's agent2 instance and the bridge's create.
#[cfg(test)]
mod fn_vectors_agent2 {
    use super::*;
    use crate::hkp::dispatch::{agent3_type, AGENT_BRIDGE};
    use crate::hkp::shape::{BoxShape, CapsuleShape, SphereShape};
    use mercs2_formats::fn_vectors::{End, Vectors};

    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    fn half(b: &[u8], off: usize) -> u16 {
        u16::from_le_bytes([b[off], b[off + 1]])
    }

    /// The case indices a `# nan: a,b | why` header line marks (the emulator's known NaN differences).
    fn nan_rows(v: &Vectors) -> Vec<u32> {
        v.header.iter().filter(|(k, _)| k == "nan").flat_map(|(_, s)| s.split(" | ").next().unwrap_or("").split(',').filter_map(|i| i.trim().parse().ok()).collect::<Vec<u32>>()).collect()
    }

    fn transform(b: &[u8]) -> Transform {
        let mut t = [0.0f32; 16];
        for (i, x) in t.iter_mut().enumerate() {
            *x = f32::from_bits(word(b, 4 * i));
        }
        t
    }

    fn sphere(b: &[u8]) -> Convex {
        Convex::Sphere(SphereShape { radius: f32::from_bits(word(b, 0x10)) })
    }

    /// The one allowance of BRIEF_LANE.md "The NaN an invalid operation gives": the exe's `0xFFC00000` against the port's
    /// `0x7FC00000` compare equal. Every other pair is a difference.
    fn same_bits(exe: u32, port: u32) -> bool {
        exe == port || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }

    /// BRIEF_LANE.md "Signalling NaNs": the harness keeps a signalling NaN's bits through `fld m32`, a real x87 quiets it at
    /// the load and the port follows the processor. On a row the vectors file marks `# nan:` (a signalling NaN was loaded)
    /// the top mantissa bit of every NaN output is set on both sides before they are compared; every other row compares
    /// bit for bit.
    fn same_bits_on_row(exe: u32, port: u32, snan_row: bool) -> bool {
        let quiet = |x: u32| if snan_row && x & 0x7F80_0000 == 0x7F80_0000 && x & 0x007F_FFFF != 0 { x | 0x0040_0000 } else { x };
        same_bits(quiet(exe), quiet(port))
    }

    fn same_but_nan_sign(exe: u32, port: u32) -> bool {
        same_bits(exe, port) || (f32::from_bits(exe).is_nan() && exe ^ port == 0x8000_0000)
    }

    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// The contact manager the owner's slots `+0x0C` and `+0x14` stand for: it answers the id the case gave and records
    /// what it was asked.
    struct Recorder {
        answer: u16,
        added: Vec<ContactPoint>,
        removed: Vec<u16>,
    }

    impl ContactMgr for Recorder {
        fn add_contact_point(&mut self, point: &ContactPoint) -> u16 {
            self.added.push(*point);
            self.answer
        }

        fn remove_contact_point(&mut self, id: u16) {
            self.removed.push(id);
        }
    }

    /// `0x8B2130`, agent2 #31's process: the stubs count the owner's addContactPoint (sink `+8`, the point's 0x20 bytes at
    /// `+0x10`, its fifth argument at `+0xC`) and removeContactPoint (`+0x3C`, the id at `+0x34`) calls; the output's cursor
    /// (output `+0`) and the point written at it (`+0x00..+0x1C`, the id at `+0x20`), and the id (self `+0xC`) are the rest
    /// of the exe's answer. The port's [`Agent2Instance::process`] with a [`Recorder`] must make the same calls, the same
    /// bits and the same id.
    #[test]
    fn fn_008b2130_sphere_sphere_process() {
        let v = load(include_str!("../../tests/fn_vectors/008b2130.vec"), "0x008b2130");
        process_agrees(&v, Agent2Instance::SphereSphere, sphere, &[]);
    }

    fn lanes(b: &[u8], off: usize) -> [f32; 4] {
        [0, 4, 8, 12].map(|k| f32::from_bits(word(b, off + k)))
    }

    fn capsule(b: &[u8]) -> Convex {
        Convex::Capsule(CapsuleShape { radius: f32::from_bits(word(b, 0x10)), vertex_a: lanes(b, 0x20), vertex_b: lanes(b, 0x30) })
    }

    fn cuboid(b: &[u8]) -> Convex {
        Convex::Box(BoxShape { radius: f32::from_bits(word(b, 0x10)), half_extents: lanes(b, 0x20) })
    }

    /// `0x8B3910`, agent2 #33's process, against [`Agent2Instance::process`] as in `fn_008b2130_sphere_sphere_process`.
    #[test]
    fn fn_008b3910_sphere_capsule_process() {
        let v = load(include_str!("../../tests/fn_vectors/008b3910.vec"), "0x008b3910");
        process_agrees(&v, Agent2Instance::SphereCapsule, capsule, &[]);
    }

    /// `0x8B5400`, agent2 #37's process, the same way; the word at `+0x1C` of the case's output slot is the one its
    /// inside path reads.
    ///
    /// Not equal on [`SPHERE_BOX_SIGN_ROWS`]: each has a signalling NaN that an arithmetic instruction takes straight
    /// from memory while the register holds a quiet NaN of the same payload and the other sign (`fsub` at `0x8B57C4`,
    /// `fadd` at `0x8B57D4`..). The x87 keeps the register's; [`super::x87`] quiets the memory operand first and then
    /// takes the positive one. Those rows are compared with NaN signs cleared, and the test fails if the set of rows
    /// that differ changes.
    #[test]
    fn fn_008b5400_sphere_box_process_all_but_nan_signs_on_eight_rows() {
        let v = load(include_str!("../../tests/fn_vectors/008b5400.vec"), "0x008b5400");
        process_agrees(&v, Agent2Instance::SphereBox, cuboid, &SPHERE_BOX_SIGN_ROWS);
    }

    const SPHERE_BOX_SIGN_ROWS: [u32; 8] = [30, 108, 122, 136, 236, 248, 260, 373];

    fn signalling(w: u32) -> bool {
        w & 0x7FC0_0000 == 0x7F80_0000 && w & 0x003F_FFFF != 0
    }

    /// Every row of a one-point instance's process: the owner's add and remove calls, the point added and the point
    /// written, the cursor and the id.
    fn process_agrees(v: &Vectors, variant: fn(OnePointAgent) -> Agent2Instance, shape_b: fn(&[u8]) -> Convex, sign_rows: &[u32]) {
        let mut signs_differed: Vec<u32> = Vec::new();
        let snan_rows = nan_rows(v);
        let (mut added, mut removed, mut pushed, mut held, mut refused) = (0, 0, 0, 0, 0);
        let mut bad: Vec<String> = Vec::new();
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let snan_row = snan_rows.contains(&c.index);
            let (sink_in, sink_out) = (&c.inputs[8], &c.outputs[0]);
            let add_calls = word(sink_out, 8).wrapping_sub(word(sink_in, 8));
            let remove_calls = word(sink_out, 0x3C).wrapping_sub(word(sink_in, 0x3C));
            let advance = word(&c.outputs[3], 0).wrapping_sub(word(&c.inputs[13], 0));
            let id_in = half(&c.inputs[9], 0xC);
            let id_out = half(&c.outputs[2], 0xC);
            let (ca, cb) = (sphere(&c.inputs[1]), shape_b(&c.inputs[2]));
            let (ta, tb) = (transform(&c.inputs[3]), transform(&c.inputs[4]));
            let (a, b) = (Agent2Body { shape: CdShape::Convex(&ca), transform: &ta }, Agent2Body { shape: CdShape::Convex(&cb), transform: &tb });
            let mut instance = variant(OnePointAgent { owner: 0, id: id_in });
            let mut mgr = Recorder { answer: half(sink_in, 0x30), added: Vec::new(), removed: Vec::new() };
            let mut output = ProcessOutput::default();
            instance.process_over(&a, &b, f32::from_bits(word(&c.inputs[12], 4)), f32::from_bits(word(&c.inputs[7], 0x1C)), &mut output, &mut mgr);
            let mut fail = |what: String| bad.push(format!("case {}: {what}", c.index));
            if mgr.added.len() != add_calls as usize {
                fail(format!("exe add calls {add_calls}, port {}", mgr.added.len()));
            }
            if mgr.removed.len() != remove_calls as usize || (remove_calls == 1 && u32::from(mgr.removed[0]) != word(sink_out, 0x34)) {
                fail(format!("exe remove calls {remove_calls} (id {:#x}), port {:?}", word(sink_out, 0x34), mgr.removed));
            }
            if instance.contact_point_id() != Some(id_out) {
                fail(format!("exe id after {id_out:#06x}, port {:?}", instance.contact_point_id()));
            }
            if (advance == 0x30) != (output.points.len() == 1) || (advance != 0 && advance != 0x30) || output.points.len() > 1 {
                fail(format!("exe cursor advance {advance:#x}, port {} points", output.points.len()));
            }
            if add_calls == 1 && word(sink_out, 0xC) != 0 {
                fail("the add stub's fifth argument is not 0".to_string());
            }
            if let (1, Some(p)) = (add_calls, mgr.added.first()) {
                let want: [u32; 8] = [0, 1, 2, 3, 4, 5, 6, 7].map(|i| word(sink_out, 0x10 + 4 * i));
                let have = [p.position, p.separating_normal].concat().into_iter().map(f32::to_bits).collect::<Vec<_>>();
                if !want.iter().zip(&have).all(|(&e, &g)| same_bits_on_row(e, g, snan_row)) {
                    if sign_rows.contains(&c.index) && want.iter().zip(&have).all(|(&e, &g)| same_but_nan_sign(e, g)) {
                        signs_differed.push(c.index);
                    } else {
                        fail(format!("add point: exe {want:08x?}, port {have:08x?}"));
                    }
                }
            }
            if let (0x30, Some(p)) = (advance, output.points.first()) {
                let pts = &c.outputs[1];
                let want: [u32; 9] = [0, 1, 2, 3, 4, 5, 6, 7, 8].map(|i| word(pts, 4 * i));
                let have = [p.point.position, p.point.separating_normal].concat().into_iter().map(f32::to_bits).chain([p.id]).collect::<Vec<_>>();
                if !want.iter().zip(&have).all(|(&e, &g)| same_bits_on_row(e, g, snan_row)) {
                    if sign_rows.contains(&c.index) && want.iter().zip(&have).all(|(&e, &g)| same_but_nan_sign(e, g)) {
                        signs_differed.push(c.index);
                    } else {
                        fail(format!("output point: exe {want:08x?}, port {have:08x?}"));
                    }
                }
            }
            if sign_rows.contains(&c.index) {
                assert!([1, 2, 3, 4].iter().any(|&k| c.inputs[k].as_chunks::<4>().0.iter().any(|w| signalling(u32::from_le_bytes(*w)))), "case {} has no signalling NaN", c.index);
            }
            added += usize::from(add_calls == 1);
            removed += usize::from(remove_calls == 1);
            pushed += usize::from(advance == 0x30);
            held += usize::from(add_calls == 0 && advance == 0x30);
            refused += usize::from(add_calls == 1 && advance == 0);
        }
        assert!(bad.is_empty(), "{} cases differ: {bad:#?}", bad.len());
        signs_differed.dedup();
        assert_eq!(signs_differed, sign_rows, "the rows whose NaN signs differ");
        assert!(added > 0 && removed > 0 && pushed > 0 && held > 0 && refused > 0, "all branches reached: {added} added, {removed} removed, {pushed} pushed, {held} held, {refused} refused");
    }

    /// `0x8B1FC0`, agent2 #31's clean-up: the owner's remove (sink `+0x3C` counts, `+0x34` the id) when the id is not 0xFFFF,
    /// the id 0xFFFF after, and the destructor (slot 0, argument 1, sink `+0x44`/`+0x40`) in every case: the port's
    /// delete is the entry's removal from the track.
    #[test]
    fn fn_008b1fc0_sphere_sphere_cleanup() {
        let v = load(include_str!("../../tests/fn_vectors/008b1fc0.vec"), "0x008b1fc0");
        let (mut with_id, mut without) = (0, 0);
        let mut bad: Vec<String> = Vec::new();
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let (sink_in, sink_out) = (&c.inputs[3], &c.outputs[0]);
            let remove_calls = word(sink_out, 0x3C).wrapping_sub(word(sink_in, 0x3C));
            let dtor_calls = word(sink_out, 0x44).wrapping_sub(word(sink_in, 0x44));
            let id_in = half(&c.inputs[4], 0xC);
            let mut instance = Agent2Instance::SphereSphere(OnePointAgent { owner: 0, id: id_in });
            let mut mgr = Recorder { answer: 0, added: Vec::new(), removed: Vec::new() };
            instance.cleanup(&mut mgr);
            let mut fail = |what: String| bad.push(format!("case {}: {what}", c.index));
            // the clean-up writes only the id (`+0xC`) and calls the stubs: the first words of the sink (`+0`..`+8`) and of the
            // object (`+0`, the vtable pointer and `+4`) are as they were
            if sink_out[..8] != sink_in[..8] || c.outputs[1][..8] != c.inputs[4][..8] {
                fail("the exe changed the sink's or the object's first two words".to_string());
            }
            if dtor_calls != 1 || word(sink_out, 0x40) != 1 {
                fail(format!("exe destructor calls {dtor_calls} with {:#x}, not one with 1", word(sink_out, 0x40)));
            }
            if mgr.removed.len() != remove_calls as usize || (remove_calls == 1 && u32::from(mgr.removed[0]) != word(sink_out, 0x34)) {
                fail(format!("exe remove calls {remove_calls} (id {:#x}), port {:?}", word(sink_out, 0x34), mgr.removed));
            }
            if instance.contact_point_id() != Some(half(&c.outputs[1], 0xC)) || !mgr.added.is_empty() {
                fail(format!("exe id after {:#06x}, port {:?}", half(&c.outputs[1], 0xC), instance.contact_point_id()));
            }
            if id_in == NO_ID {
                without += 1;
            } else {
                with_id += 1;
            }
        }
        assert!(bad.is_empty(), "{} cases differ: {bad:#?}", bad.len());
        assert!(with_id > 0 && without > 0, "both branches reached: {with_id} with an id, {without} without");
    }

    /// A create's vectors (#33's `0x8B2820`, #37's `0x8B5180`): the 0x10-byte block it answers is the port's instance
    /// for that shape pair, `+4` size, `+6` flags, `+8` the manager, `+0xC` no id.
    fn create_agrees(v: &Vectors, type_b: u8, state: fn(Agent2Instance) -> Option<OnePointAgent>) {
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let manager = word(&c.inputs[3], 0);
            let s = state(Agent2Instance::create(false, 2, type_b, manager as usize)).expect("the bridge makes this type");
            let block = &c.outputs[1];
            assert_eq!(word(&c.outputs[0], 0), 0x0C00_0000, "case {}: eax is the allocated block", c.index);
            assert_eq!((half(block, 4), half(block, 6), word(block, 8), half(block, 0xC)), (SPHERE_SPHERE_SIZE, AGENT2_FLAGS, s.owner as u32, s.id), "case {}", c.index);
            assert_eq!(s.owner as u32, manager, "case {}", c.index);
        }
        assert!(!v.cases.is_empty());
    }

    /// A one-point instance's clean-up vectors, as `fn_008b1fc0_sphere_sphere_cleanup`.
    fn cleanup_agrees(v: &Vectors, variant: fn(OnePointAgent) -> Agent2Instance) {
        let (mut with_id, mut without) = (0, 0);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let (sink_in, sink_out) = (&c.inputs[3], &c.outputs[0]);
            let remove_calls = word(sink_out, 0x3C).wrapping_sub(word(sink_in, 0x3C));
            let dtor_calls = word(sink_out, 0x44).wrapping_sub(word(sink_in, 0x44));
            let id_in = half(&c.inputs[4], 0xC);
            let mut instance = variant(OnePointAgent { owner: 0, id: id_in });
            let mut mgr = Recorder { answer: 0, added: Vec::new(), removed: Vec::new() };
            instance.cleanup(&mut mgr);
            // bounded before anything is built from the count
            assert!(remove_calls <= 1, "case {}: {remove_calls} removes", c.index);
            let want_removed: Vec<u16> = (0..remove_calls).map(|_| word(sink_out, 0x34) as u16).collect();
            assert_eq!((&sink_out[..8], &c.outputs[1][..8]), (&sink_in[..8], &c.inputs[4][..8]), "case {}: the clean-up writes neither", c.index);
            assert_eq!(mgr.removed, want_removed, "case {}: removes", c.index);
            assert_eq!(instance.contact_point_id(), Some(half(&c.outputs[1], 0xC)), "case {}: id after", c.index);
            assert_eq!((dtor_calls, word(sink_out, 0x40)), (1, 1), "case {}: the delete", c.index);
            assert!(mgr.added.is_empty());
            if id_in == NO_ID {
                without += 1;
            } else {
                with_id += 1;
            }
        }
        assert!(with_id > 0 && without > 0, "both branches reached: {with_id} with an id, {without} without");
    }

    #[test]
    fn fn_008b2820_sphere_capsule_create() {
        let v = load(include_str!("../../tests/fn_vectors/008b2820.vec"), "0x008b2820");
        create_agrees(&v, 6, |i| match i {
            Agent2Instance::SphereCapsule(s) => Some(s),
            _ => None,
        });
    }

    #[test]
    fn fn_008b5180_sphere_box_create() {
        let v = load(include_str!("../../tests/fn_vectors/008b5180.vec"), "0x008b5180");
        create_agrees(&v, 5, |i| match i {
            Agent2Instance::SphereBox(s) => Some(s),
            _ => None,
        });
    }

    #[test]
    fn fn_008b2860_sphere_capsule_cleanup() {
        cleanup_agrees(&load(include_str!("../../tests/fn_vectors/008b2860.vec"), "0x008b2860"), Agent2Instance::SphereCapsule);
    }

    #[test]
    fn fn_008b5110_sphere_box_cleanup() {
        cleanup_agrees(&load(include_str!("../../tests/fn_vectors/008b5110.vec"), "0x008b5110"), Agent2Instance::SphereBox);
    }

    /// `0x922CC0`, the capsule pair's manifold: the 0x60 bytes of the three points after the call, from the same bytes
    /// before it.
    #[test]
    fn fn_00922cc0_capsule_capsule_manifold() {
        let v = load(include_str!("../../tests/fn_vectors/00922cc0.vec"), "0x00922cc0");
        let snan_rows = nan_rows(&v);
        let points = |b: &[u8]| [0, 0x20, 0x40].map(|at| ContactPoint { position: lanes(b, at), separating_normal: lanes(b, at + 0x10) });
        let mut written = [0usize; 3];
        let mut bad: Vec<String> = Vec::new();
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let snan_row = snan_rows.contains(&c.index);
            let seg = |b: &[u8]| [lanes(b, 0), lanes(b, 0x10)];
            let mut out = points(&c.inputs[4]);
            capsule_capsule_manifold(&seg(&c.inputs[0]), c.input_f32(1), &seg(&c.inputs[2]), c.input_f32(3), &mut out);
            let have: Vec<u32> = out.iter().flat_map(|p| p.position.into_iter().chain(p.separating_normal)).map(f32::to_bits).collect();
            for (i, g) in have.into_iter().enumerate() {
                let e = word(&c.outputs[0], 4 * i);
                if !same_bits_on_row(e, g, snan_row) {
                    bad.push(format!("case {} point {} word {}: exe {e:#010x}, port {g:#010x}", c.index, i / 8, i % 8));
                }
            }
            for (k, n) in written.iter_mut().enumerate() {
                *n += usize::from(c.outputs[0][0x20 * k..0x20 * k + 0x20] != c.inputs[4][0x20 * k..0x20 * k + 0x20]);
            }
        }
        assert!(bad.is_empty(), "{} words differ: {:#?}", bad.len(), &bad[..bad.len().min(60)]);
        assert!(written.iter().all(|&n| n > 0), "every point written by some row: {written:?}");
    }

    /// A manager that logs every call in order and answers addContactPoint from a list, as the stubs of `008b74a0.yaml`.
    struct Log {
        answers: std::vec::IntoIter<u16>,
        calls: Vec<(bool, Vec<u32>)>,
    }

    impl ContactMgr for Log {
        fn add_contact_point(&mut self, point: &ContactPoint) -> u16 {
            self.calls.push((true, point.position.into_iter().chain(point.separating_normal).map(f32::to_bits).collect()));
            self.answers.next().expect("an answer for this add")
        }

        fn remove_contact_point(&mut self, id: u16) {
            self.calls.push((false, vec![u32::from(id)]));
        }
    }

    /// `0x8B74A0`, agent2 #38's process: the owner's add and remove calls in the exe's order with their arguments, the
    /// points written at the cursor with their ids, and the three ids after.
    #[test]
    fn fn_008b74a0_capsule_capsule_process() {
        let v = load(include_str!("../../tests/fn_vectors/008b74a0.vec"), "0x008b74a0");
        let snan_rows = nan_rows(&v);
        let (mut added, mut removed, mut refused, mut most) = (0, 0, 0, 0);
        let mut bad: Vec<String> = Vec::new();
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let snan_row = snan_rows.contains(&c.index);
            let (ca, cb) = (capsule(&c.inputs[1]), capsule(&c.inputs[2]));
            let (ta, tb) = (transform(&c.inputs[3]), transform(&c.inputs[4]));
            let (a, b) = (Agent2Body { shape: CdShape::Convex(&ca), transform: &ta }, Agent2Body { shape: CdShape::Convex(&cb), transform: &tb });
            let ids = |b: &[u8]| [0xC, 0xE, 0x10].map(|at| half(b, at));
            let mut instance = Agent2Instance::CapsuleCapsule(CapsuleCapsuleAgent { owner: 0, ids: ids(&c.inputs[8]) });
            let mut mgr = Log { answers: vec![7, 0xFFFF, 9].into_iter(), calls: Vec::new() };
            let mut output = ProcessOutput::default();
            instance.process(&a, &b, f32::from_bits(word(&c.inputs[11], 4)), &mut output, &mut mgr);
            let mut fail = |what: String| bad.push(format!("case {}: {what}", c.index));
            let exe = v.calls(c.index as usize, 0).expect("the recorded calls");
            let same = |e: &[u32], g: &[u32]| e.len() == g.len() && e.iter().zip(g).all(|(&e, &g)| same_bits_on_row(e, g, snan_row));
            let exe_calls: Vec<(bool, Vec<u32>)> = exe
                .iter()
                .map(|call| match call.stub.as_str() {
                    "add" => (true, call.args[6].bytes.as_chunks::<4>().0.iter().map(|w| u32::from_le_bytes(*w)).collect()),
                    _ => (false, vec![call.args[1].word]),
                })
                .collect();
            if exe_calls.len() != mgr.calls.len() || !exe_calls.iter().zip(&mgr.calls).all(|(e, g)| e.0 == g.0 && same(&e.1, &g.1)) {
                fail(format!("calls: exe {exe_calls:08x?}, port {:08x?}", mgr.calls));
            }
            let advance = word(&c.outputs[3], 0).wrapping_sub(word(&c.inputs[12], 0)) as usize;
            if advance != 0x30 * output.points.len() {
                fail(format!("exe cursor advance {advance:#x}, port {} points", output.points.len()));
            } else {
                for (k, p) in output.points.iter().enumerate() {
                    let want: Vec<u32> = (0..9).map(|i| word(&c.outputs[1], 0x30 * k + 4 * i)).collect();
                    let have: Vec<u32> = p.point.position.into_iter().chain(p.point.separating_normal).map(f32::to_bits).chain([p.id]).collect();
                    if !same(&want, &have) {
                        fail(format!("output point {k}: exe {want:08x?}, port {have:08x?}"));
                    }
                }
            }
            if instance.manifold_point_ids() != Some(ids(&c.outputs[2])) {
                fail(format!("ids after: exe {:04x?}, port {:04x?}", ids(&c.outputs[2]), instance.manifold_point_ids()));
            }
            added += exe_calls.iter().filter(|c| c.0).count();
            removed += exe_calls.iter().filter(|c| !c.0).count();
            refused += usize::from(exe_calls.iter().filter(|c| c.0).count() >= 2);
            most = most.max(output.points.len());
        }
        assert!(bad.is_empty(), "{} differences: {:#?}", bad.len(), &bad[..bad.len().min(20)]);
        assert!(added > 0 && removed > 0 && refused > 0 && most >= 2, "branches reached: {added} adds, {removed} removes, {refused} refused, {most} points");
    }

    #[test]
    fn fn_008b6470_capsule_capsule_create() {
        let v = load(include_str!("../../tests/fn_vectors/008b6470.vec"), "0x008b6470");
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let manager = word(&c.inputs[3], 0);
            let Agent2Instance::CapsuleCapsule(s) = Agent2Instance::create(false, 6, 6, manager as usize) else { panic!("case {}: not a #38 instance", c.index) };
            let block = &c.outputs[1];
            assert_eq!(word(&c.outputs[0], 0), 0x0C00_0000, "case {}: eax is the allocated block", c.index);
            assert_eq!((half(block, 4), half(block, 6), word(block, 8)), (CAPSULE_CAPSULE_SIZE, AGENT2_FLAGS, s.owner as u32), "case {}", c.index);
            assert_eq!([0xC, 0xE, 0x10].map(|at| half(block, at)), s.ids, "case {}: ids", c.index);
            assert_eq!(s.owner as u32, manager, "case {}", c.index);
        }
        assert!(!v.cases.is_empty());
    }

    /// `0x8B64C0`: the removes of the held ids in order, then the delete.
    #[test]
    fn fn_008b64c0_capsule_capsule_cleanup() {
        let v = load(include_str!("../../tests/fn_vectors/008b64c0.vec"), "0x008b64c0");
        let mut most = 0;
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let ids = [0xC, 0xE, 0x10].map(|at| half(&c.inputs[3], at));
            let mut instance = Agent2Instance::CapsuleCapsule(CapsuleCapsuleAgent { owner: 0, ids });
            let mut mgr = Log { answers: Vec::new().into_iter(), calls: Vec::new() };
            instance.cleanup(&mut mgr);
            let exe = v.calls(c.index as usize, 0).expect("the recorded calls");
            let removes: Vec<(bool, Vec<u32>)> = exe.iter().filter(|call| call.stub == "remove").map(|call| (false, vec![call.args[1].word])).collect();
            assert_eq!(mgr.calls, removes, "case {}: removes", c.index);
            let last = exe.last().expect("the delete");
            assert_eq!((last.stub.as_str(), last.args[1].word, exe.len()), ("dtor", 1, removes.len() + 1), "case {}: the delete", c.index);
            assert_eq!(c.outputs[1], c.inputs[3], "case {}: the object is not written", c.index);
            most = most.max(removes.len());
        }
        assert_eq!(most, 3, "a row with all three ids");
    }

    /// `0x8D20E0`, the bridge's create: the agent2 type is the byte of the table the input's `+0x10` picks (`+0x5A0` when set,
    /// else `+0x1A0`) at `32·typeA + typeB`: the record the stubs say was called is [`bridge_select`]'s answer on the case's
    /// own tables; the record got (cdA, cdB, input, manager) in that order; the entry's bytes are
    /// [`BRIDGE_ENTRY_COMMAND`] at `+0` and [`BRIDGE_ENTRY_BYTE_2`] at `+2`; the record's answer is `*data`.
    #[test]
    fn fn_008d20e0_bridge_create() {
        let v = load(include_str!("../../tests/fn_vectors/008d20e0.vec"), "0x008d20e0");
        let table = |disp: &[u8], at: usize| -> [[u8; 32]; 32] {
            let mut t = [[0u8; 32]; 32];
            for (a, row) in t.iter_mut().enumerate() {
                for (b, cell) in row.iter_mut().enumerate() {
                    if at + 32 * a + b < disp.len() {
                        *cell = disp[at + 32 * a + b];
                    }
                }
            }
            t
        };
        let (mut discrete_rows, mut continuous_rows) = (0, 0);
        let mut picked = [0usize; 4];
        let mut bad: Vec<String> = Vec::new();
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let disp = &c.inputs[0];
            let (ta, tb) = (word(&c.inputs[1], 0xC) as u8, word(&c.inputs[2], 0xC) as u8);
            let continuous = word(&c.inputs[5], 0x10) != 0;
            let (sink, entry, data) = (&c.outputs[1], &c.outputs[2], &c.outputs[3]);
            let t = bridge_select(&table(disp, 0x1A0), &table(disp, 0x5A0), continuous, ta, tb);
            let k = word(sink, 0x10);
            let mut fail = |what: String| bad.push(format!("case {}: {what}", c.index));
            if u32::from(t) != k {
                fail(format!("exe called record {k}, port selects {t} (types ({ta}, {tb}), continuous {continuous})"));
            }
            if [word(sink, 0), word(sink, 4), word(sink, 8), word(sink, 0xC)] != [word(&c.inputs[7], 0), word(&c.inputs[7], 4), word(&c.inputs[7], 8), word(&c.inputs[7], 0xC)] {
                fail("the record did not get (cdBodyA, cdBodyB, input, manager) of in3 in that order".to_string());
            }
            if entry[0] != BRIDGE_ENTRY_COMMAND || entry[2] != BRIDGE_ENTRY_BYTE_2 {
                fail(format!("exe entry bytes {:#04x}, {:#04x}", entry[0], entry[2]));
            }
            if word(data, 0) != 0xAA00 + k {
                fail(format!("*data {:#x}, the record's answer {:#x}", word(data, 0), 0xAA00 + k));
            }
            if continuous {
                continuous_rows += 1;
            } else {
                discrete_rows += 1;
            }
            picked[usize::from(t.min(3))] += 1;
        }
        assert!(bad.is_empty(), "{} cases differ: {bad:#?}", bad.len());
        assert!(discrete_rows > 0 && continuous_rows > 0 && picked.iter().all(|&n| n > 0), "both tables and every record reached: {discrete_rows} discrete, {continuous_rows} continuous, {picked:?}");
    }

    /// Every pair of shape types, on both tables: the bridge's create answers an instance (an agent2 type the port does not
    /// have logs and makes no contacts) and no cell of either table names an agent2 type past the dispatcher's records.
    #[test]
    fn every_shape_type_pair_gets_an_instance() {
        let mut bridged = 0;
        for continuous in [false, true] {
            for ta in 0..32u8 {
                for tb in 0..32u8 {
                    let i = Agent2Instance::create(continuous, ta, tb, 7);
                    bridged += usize::from(agent3_type(continuous, ta, tb) == AGENT_BRIDGE);
                    match i {
                        Agent2Instance::Null => assert_eq!(bridge_select(&AGENT2_TABLE, &AGENT2_CONTINUOUS_TABLE, continuous, ta, tb), AGENT2_NULL),
                        Agent2Instance::SphereSphere(s) => assert_eq!((s.owner, s.id, bridge_select(&AGENT2_TABLE, &AGENT2_CONTINUOUS_TABLE, continuous, ta, tb)), (7, NO_ID, AGENT2_SPHERE_SPHERE)),
                        Agent2Instance::SphereCapsule(s) => assert_eq!((s.id, bridge_select(&AGENT2_TABLE, &AGENT2_CONTINUOUS_TABLE, continuous, ta, tb)), (NO_ID, AGENT2_SPHERE_CAPSULE)),
                        Agent2Instance::SphereBox(s) => assert_eq!((s.id, bridge_select(&AGENT2_TABLE, &AGENT2_CONTINUOUS_TABLE, continuous, ta, tb)), (NO_ID, AGENT2_SPHERE_BOX)),
                        Agent2Instance::CapsuleCapsule(c) => assert_eq!((c.ids, bridge_select(&AGENT2_TABLE, &AGENT2_CONTINUOUS_TABLE, continuous, ta, tb)), ([NO_ID; 3], AGENT2_CAPSULE_CAPSULE)),
                        Agent2Instance::Unported { agent2 } => assert_eq!(agent2, bridge_select(&AGENT2_TABLE, &AGENT2_CONTINUOUS_TABLE, continuous, ta, tb)),
                    }
                }
            }
        }
        assert!(bridged > 0, "no pair reaches the bridge");
    }
}

/// Scenes of the bridge's pairs through the world's jobs ([`super::havok_world::HavokWorld::step_without_broadphase`]):
/// two spheres on the discrete path make an agent3 #1 entry whose agent2 #31 instance makes the contact point the exe's
/// `0x8B2130` does; a pair of an agent2 type the port does not run keeps its entry and makes no contacts.
#[cfg(test)]
mod scenes_agent2 {
    use super::super::broadphase::Broadphase;
    use super::super::dispatch::AGENT_BRIDGE;
    use super::super::havok_world::{HavokWorld, NoListener, ACTIVATE};
    use super::super::input::{CollisionInput, QualityInputs};
    use super::super::motion::Motion;
    use super::super::narrowphase::{bridge_entry, NO_ID};
    use super::super::narrowphase_scenes::{material, OPEN};
    use super::super::shape::{motion_transform, transform_position, BoxShape, CapsuleShape, Convex, RootShape, SphereShape};
    use super::super::sphere_agent::{sphere_box_hit, sphere_capsule_hit, sphere_sphere_hit};
    use super::super::world::World;
    use super::super::RigidBody;
    use super::*;

    const STEP: f32 = 1.0 / 60.0;
    const RADIUS: f32 = 0.5;

    fn dynamic(y: f32) -> RigidBody {
        let mut m = Motion::new([0.0, y, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2);
        m.set_mass(1000.0);
        m.set_inertia_local([100.0, 100.0, 100.0]);
        RigidBody::new(m, material(), 0x55, 0)
    }

    fn fixed() -> RigidBody {
        RigidBody::new(Motion::new_fixed([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1), material(), 9, 0xFFFF)
    }

    fn sphere() -> RootShape {
        RootShape::Convex(Convex::Sphere(SphereShape { radius: RADIUS }))
    }

    fn capsule() -> RootShape {
        RootShape::Convex(Convex::Capsule(CapsuleShape { radius: 0.3, vertex_a: [-1.0, 0.0, 0.0, 0.0], vertex_b: [1.0, 0.0, 0.0, 0.0] }))
    }

    /// (world, moving body, fixed body): the moving one in an active island, the fixed one in the fixed island, neither in the
    /// broadphase.
    fn scene(moving: RootShape, y: f32, ground: RootShape) -> (HavokWorld, usize, usize) {
        let mut w = HavokWorld::new(World::default(), CollisionInput::opening_level(), QualityInputs::opening_level(), OPEN, Broadphase::opening_level());
        let d = w.create_entity(dynamic(y), moving, 0, 3);
        let g = w.create_entity(fixed(), ground, 0, 1);
        w.add_entity_to_island(d, ACTIVATE);
        w.add_entity_to_island(g, ACTIVATE);
        (w, d, g)
    }

    fn instance(w: &HavokWorld, entity: usize, a: usize, b: usize) -> Option<Agent2Instance> {
        let island = w.island(w.entities.bodies[entity].island().expect("the body is in an island"));
        bridge_entry(&island.track, a, b)
    }

    /// Two discrete spheres 0.9 apart (radii 0.5, the input's tolerance 0.1): the entry is command 6 under agent3 #1 and
    /// holds a #31 instance; after a step the manager's point is the one [`sphere_sphere_hit`] (the port of `0x8B2130`, bit
    /// for bit against the exe in `fn_008b2130_sphere_sphere_process`) gives at the bodies' positions of that step, and the
    /// instance holds its id; moved out of range the next step removes it and the id is 0xFFFF.
    #[test]
    fn two_discrete_spheres_make_the_exes_contact_point_and_remove_it_out_of_range() {
        let (mut w, d, g) = scene(sphere(), 0.9, sphere());
        w.pair_added(d, g, &mut NoListener);
        assert_eq!(w.entry_kind(d, g), (BRIDGE_ENTRY_COMMAND, AGENT_BRIDGE));
        assert!(matches!(instance(&w, d, d, g), Some(Agent2Instance::SphereSphere(s)) if s.id == NO_ID));
        w.step_without_broadphase(STEP);
        let (ta, tb) = (motion_transform(&w.entities.bodies[d].motion), motion_transform(&w.entities.bodies[g].motion));
        let tolerance = CollisionInput::opening_level().tolerance;
        let hit = sphere_sphere_hit(&SphereShape { radius: RADIUS }, &SphereShape { radius: RADIUS }, &ta, &tb, tolerance).expect("in range");
        let atom = &w.entities.managers[w.entry_manager(d, g)].atom;
        assert_eq!(atom.points.len(), 1);
        let have = [atom.points[0].position, atom.points[0].separating_normal].concat().iter().map(|x| x.to_bits()).collect::<Vec<_>>();
        let want = [hit.position, [hit.normal[0], hit.normal[1], hit.normal[2], hit.process_w]].concat().iter().map(|x| x.to_bits()).collect::<Vec<_>>();
        assert_eq!(have, want);
        let Some(Agent2Instance::SphereSphere(s)) = instance(&w, d, d, g) else { panic!("not a #31 instance") };
        assert_ne!(s.id, NO_ID);

        w.entities.bodies[d].motion.set_position([0.0, 5.0, 0.0, 0.0]);
        w.step_without_broadphase(STEP);
        assert_eq!(w.entities.managers[w.entry_manager(d, g)].atom.points.len(), 0);
        let Some(Agent2Instance::SphereSphere(s)) = instance(&w, d, d, g) else { panic!("not a #31 instance") };
        assert_eq!(s.id, NO_ID);
    }

    /// The points of the pair's manager, as words: position then separating normal of each.
    fn points(w: &HavokWorld, a: usize, b: usize) -> Vec<[u32; 8]> {
        let atom = &w.entities.managers[w.entry_manager(a, b)].atom;
        atom.points.iter().map(|p| [p.position, p.separating_normal].concat().iter().map(|x| x.to_bits()).collect::<Vec<_>>().try_into().expect("eight lanes")).collect()
    }

    fn words(p: &CastPoint) -> [u32; 8] {
        [p.position, p.normal].concat().iter().map(|x| x.to_bits()).collect::<Vec<_>>().try_into().expect("eight lanes")
    }

    /// A sphere (the pair's A) and another shape (its B), the moving body at three heights over the fixed one: two in range
    /// and one out. Each step the manager holds exactly the point `kernel` (the port of the instance's process, bit for
    /// bit against the exe) gives at the bodies' positions of that step, under one id; out of range the point is removed
    /// and the instance holds no id. `flipped` puts the sphere on the fixed body, so that the dispatcher's isFlipped byte
    /// (`0x90904F`) has to turn the pair.
    fn one_point_scene(other: fn() -> RootShape, flipped: bool, agent2: fn(Agent2Instance) -> Option<OnePointAgent>, heights: [f32; 2], kernel: fn(&Transform, &Transform, f32) -> Option<CastPoint>) {
        let (moving, fixed_shape) = if flipped { (other(), sphere()) } else { (sphere(), other()) };
        let (mut w, d, g) = scene(moving, heights[0], fixed_shape);
        w.pair_added(d, g, &mut NoListener);
        assert_eq!(w.entry_kind(d, g), (BRIDGE_ENTRY_COMMAND, AGENT_BRIDGE));
        let (a, b) = if flipped { (g, d) } else { (d, g) };
        assert_eq!(agent2(instance(&w, d, a, b).expect("a bridge entry")).expect("the pair's agent2 type").id, NO_ID);
        let tolerance = CollisionInput::opening_level().tolerance;
        let mut held = None;
        for y in heights {
            w.entities.bodies[d].motion.set_position([0.0, y, 0.0, 0.0]);
            w.entities.bodies[d].motion.linear_velocity = [0.0; 4];
            w.step_without_broadphase(STEP);
            let (ta, tb) = (motion_transform(&w.entities.bodies[a].motion), motion_transform(&w.entities.bodies[b].motion));
            let want = kernel(&ta, &tb, tolerance).expect("in range");
            assert_eq!(points(&w, d, g), [words(&want)], "at height {y}");
            assert!(w.entities.managers[w.entry_manager(d, g)].in_island(), "the first point adds the constraint");
            let id = agent2(instance(&w, d, a, b).expect("a bridge entry")).expect("the type").id;
            assert_ne!(id, NO_ID);
            assert_eq!(*held.get_or_insert(id), id, "the id is kept between steps");
        }
        w.entities.bodies[d].motion.set_position([0.0, 6.0, 0.0, 0.0]);
        w.step_without_broadphase(STEP);
        assert_eq!(points(&w, d, g).len(), 0);
        assert!(!w.entities.managers[w.entry_manager(d, g)].in_island(), "with no point left the owner removes it (0x8D4246)");
        assert_eq!(agent2(instance(&w, d, a, b).expect("a bridge entry")).expect("the type").id, NO_ID);
    }

    fn box_shape() -> RootShape {
        RootShape::Convex(Convex::Box(BoxShape::new([1.0, 0.25, 1.0, 0.0], 0.05)))
    }

    fn sphere_shape() -> SphereShape {
        SphereShape { radius: RADIUS }
    }

    fn capsule_kernel(ta: &Transform, tb: &Transform, tolerance: f32) -> Option<CastPoint> {
        let RootShape::Convex(Convex::Capsule(c)) = capsule() else { return None };
        sphere_capsule_hit(&sphere_shape(), &c, ta, tb, tolerance)
    }

    fn box_kernel(ta: &Transform, tb: &Transform, tolerance: f32) -> Option<CastPoint> {
        sphere_box_hit(&sphere_shape(), &BoxShape::new([1.0, 0.25, 1.0, 0.0], 0.05), ta, tb, tolerance, 0.0)
    }

    /// Agent2 #33 in the world (`0x8B2820` create, `0x8B3910` process), and #32's pair flipped onto it.
    #[test]
    fn a_sphere_and_a_capsule_make_the_exes_contact_point_over_steps() {
        let one = |i| match i {
            Agent2Instance::SphereCapsule(s) => Some(s),
            _ => None,
        };
        one_point_scene(capsule, false, one, [0.82, 0.78], capsule_kernel);
        one_point_scene(capsule, true, one, [0.82, 0.78], capsule_kernel);
    }

    /// Agent2 #37 in the world (`0x8B5180` create, `0x8B5400` process), and #36's pair flipped onto it.
    #[test]
    fn a_sphere_and_a_box_make_the_exes_contact_point_over_steps() {
        let one = |i| match i {
            Agent2Instance::SphereBox(s) => Some(s),
            _ => None,
        };
        one_point_scene(box_shape, false, one, [0.8, 0.76], box_kernel);
        one_point_scene(box_shape, true, one, [0.8, 0.76], box_kernel);
    }

    /// Agent2 #38 in the world (`0x8B6470` create, `0x8B74A0` process): two parallel capsules in range for two steps hold
    /// more than one point, each the manifold's at the bodies' positions of that step under its own id, and lose them all
    /// out of range.
    #[test]
    fn two_capsules_make_the_exes_manifold_over_steps() {
        let (mut w, d, g) = scene(capsule(), 0.62, capsule());
        w.pair_added(d, g, &mut NoListener);
        assert_eq!(w.entry_kind(d, g), (BRIDGE_ENTRY_COMMAND, AGENT_BRIDGE));
        let ids = |w: &HavokWorld| instance(w, d, d, g).expect("a bridge entry").manifold_point_ids().expect("a #38 instance");
        assert_eq!(ids(&w), [NO_ID; 3]);
        let tolerance = CollisionInput::opening_level().tolerance;
        let RootShape::Convex(Convex::Capsule(shape)) = capsule() else { panic!("a capsule") };
        let mut held = None;
        for y in [0.62, 0.58] {
            w.entities.bodies[d].motion.set_position([0.0, y, 0.0, 0.0]);
            w.entities.bodies[d].motion.linear_velocity = [0.0; 4];
            w.step_without_broadphase(STEP);
            let world = |body: usize| {
                let t = motion_transform(&w.entities.bodies[body].motion);
                [transform_position(&t, &shape.vertex_a), transform_position(&t, &shape.vertex_b)]
            };
            let mut want = [ContactPoint { position: [0.0; 4], separating_normal: [0.0, 0.0, 0.0, tolerance] }; 3];
            capsule_capsule_manifold(&world(d), shape.radius, &world(g), shape.radius, &mut want);
            let want: Vec<[u32; 8]> = want.iter().filter(|p| tolerance > p.distance()).map(|p| words(&CastPoint { position: p.position, normal: p.separating_normal })).collect();
            assert!(want.len() >= 2, "parallel capsules make two points or more: {}", want.len());
            assert_eq!(points(&w, d, g), want, "at height {y}");
            assert!(w.entities.managers[w.entry_manager(d, g)].in_island());
            let now = ids(&w);
            assert_eq!(now.iter().filter(|&&id| id != NO_ID).count(), want.len());
            assert_eq!(*held.get_or_insert(now), now, "the ids are kept between steps");
        }
        w.entities.bodies[d].motion.set_position([0.0, 6.0, 0.0, 0.0]);
        w.step_without_broadphase(STEP);
        assert_eq!(points(&w, d, g).len(), 0);
        assert_eq!(ids(&w), [NO_ID; 3]);
        assert!(!w.entities.managers[w.entry_manager(d, g)].in_island());
    }

    /// The direction of the response: an overlapping moving body over the fixed one is pushed up, away from it, in both
    /// body orders. The contact is made in the first step and solved in the second. Without the pair the same body gains
    /// no upward velocity.
    #[test]
    fn overlapping_bodies_of_the_three_pairs_are_pushed_apart() {
        for (name, upper, lower, height) in [
            ("sphere over capsule", sphere as fn() -> RootShape, capsule as fn() -> RootShape, 0.7),
            ("capsule over sphere", capsule, sphere, 0.7),
            ("sphere over box", sphere, box_shape, 0.7),
            ("box over sphere", box_shape, sphere, 0.7),
            ("capsule over capsule", capsule, capsule, 0.5),
        ] {
            for paired in [true, false] {
                let (mut w, d, g) = scene(upper(), height, lower());
                if paired {
                    w.pair_added(d, g, &mut NoListener);
                }
                w.step_without_broadphase(STEP);
                w.step_without_broadphase(STEP);
                let up = w.entities.bodies[d].motion.linear_velocity[1];
                if paired {
                    assert!(up > 0.0, "{name}: upward velocity {up}");
                } else {
                    assert!(up <= 0.0, "{name} with no pair: upward velocity {up}");
                }
            }
        }
    }

    /// An agent2 type the port does not run logs its create's address and the pair makes no contacts.
    #[test]
    fn an_unported_agent2_types_line_names_its_create() {
        assert!(unported_line(35, 2, 4).starts_with(&format!("[unported] 0x{:08X}", agent2_record(35).create)));
    }
}
