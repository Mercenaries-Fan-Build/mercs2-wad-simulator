//! The getClosestPoints of the two capsule agents of pc-v10's agent2 table (`dispatch.rs`): agent2 #38
//! `hkpCapsuleCapsuleAgent` (timer label `"TtCapsCaps"` at `0xB5775C`, `0x8B7130`) and agent2 #40
//! `hkpCapsuleTriangleAgent` (`"TtCapsTriangle"` at `0xB57808`, `0x8B8390`). Both take the two bodies'
//! vertices to the world and hand the one point they find to the caller's collector, the point
//! [`super::convex_agent::linear_cast`] (`0x8CF700`) reads through the dispatcher's getClosestPoints slot.
//!
//! Gated bit for bit against the exe's bytes run on the mid-mission capture
//! (`world_cast_gate_n12.rs`, G10c).

use super::convex_agent::CastPoint;
use super::gsk::segment_segment;
use super::shape::{transform_position, CapsuleShape, Transform, Vec4};
use super::x87::{fsqrt, ld, st};

/// `f32 [0xBEAAC0]` = 2⁻²³: the squared length of the two axes' cross product at or below which
/// `0x923C70` takes no normal from it (`0x923DEB`).
const CROSS_EPS: f32 = f32::from_bits(0x3400_0000);
/// `f32 [0xBEAA2C]` = bits `0x80000000`: the w lane of the flipped cross product (`0x923E4F`).
const MINUS_ZERO: f32 = f32::from_bits(0x8000_0000);

/// f32(p − q) in every lane (`fld; fsub; fstp` each).
fn sub4(p: &Vec4, q: &Vec4) -> Vec4 {
    [0, 1, 2, 3].map(|k| st(ld(p[k]) - ld(q[k])))
}

/// `FUN_00923C70` (cdecl segA, radiusA, segB, radiusB, tolerance, out): the closest point of two capsules
/// given as world segments `a` and `b`. With d1 = f32(a1 − a0) and d2 = f32(b1 − b0) in four lanes, the
/// segment/segment `FUN_009219B0` ([`segment_segment`]) gives the point pA on `a`, D = pA − pB and |D|²;
/// sumR = f32(rA + rB) and lim = f32(sumR + tolerance):
/// - no point (EAX 1) when |D|² > lim·lim (`fcom; test ah, 0x41; jne`, so only on ordered greater, the
///   product unrounded);
/// - dist = f32(√|D|²);
/// - the normal: D when the closest points include an end of a segment (code ≠ 0) and 0 < |D|²
///   (`0x923D46`, `test ah, 5; jp`); when both are interior (code 0) the cross product c = d1 × d2
///   (cx = f32(d2.z·d1.y − d2.y·d1.z), cy = f32(d1.z·d2.x − d2.z·d1.x), cz = f32(d2.y·d1.x − d2.x·d1.y),
///   w +0) when f32((cy² + cx²) + cz²) > 2⁻²³, turned to −c with w −0 when 0 > f32((cy·D.y + cx·D.x) +
///   cz·D.z); otherwise (`0x923E91`) a vector perpendicular to d1 from its two largest lanes;
/// - the normal scaled by inv = 0 when its f32((n.y² + n.x²) + n.z²) is 0 (`fucom; test ah, 0x44; jnp`),
///   else f32(1 / f32(√·)), each of the four lanes;
/// - k = f32(rB − dist), position = f32(n·k + pA) (four lanes), and normal.w = f32(dist − sumR) (EAX 0).
fn capsule_capsule(a: &[Vec4; 2], ra: f32, b: &[Vec4; 2], rb: f32, tolerance: f32) -> Option<CastPoint> {
    let d1 = sub4(&a[1], &a[0]);
    let d2 = sub4(&b[1], &b[0]);
    let (code, out) = segment_segment(&a[0], &d1, &b[0], &d2);
    let sum_r = st(ld(ra) + ld(rb));
    let lim = st(ld(sum_r) + ld(tolerance));
    let dist_sq = ld(out[8]);
    if dist_sq > ld(lim) * ld(lim) {
        return None;
    }
    let dist = st(fsqrt(out[8]));
    let diff = [out[4], out[5], out[6], out[7]];
    let d = d1.map(ld);
    let from_cross = if code != 0 {
        if 0.0 < dist_sq {
            Some(diff)
        } else {
            None
        }
    } else {
        let e = d2.map(ld);
        let c = [st(e[2] * d[1] - e[1] * d[2]), st(d[2] * e[0] - e[2] * d[0]), st(e[1] * d[0] - e[0] * d[1])];
        let cc = c.map(ld);
        let len2 = st((cc[1] * cc[1] + cc[0] * cc[0]) + cc[2] * cc[2]);
        if len2 > CROSS_EPS {
            let dot = st((cc[1] * ld(diff[1]) + cc[0] * ld(diff[0])) + cc[2] * ld(diff[2]));
            if 0.0 > dot {
                Some([st(-cc[0]), st(-cc[1]), st(-cc[2]), MINUS_ZERO])
            } else {
                Some([c[0], c[1], c[2], 0.0])
            }
        } else {
            None
        }
    };
    // 0x923E91..0x923F22: |d1.x| against |d1.y| (`fcomp; test ah, 0x41; jne`: the y lane is the smaller
    // only on ordered x > y), then the z lane when it is below that (ordered); n[i] = d1[k], n[k] = −d1[i]
    // for i the smaller of x and y and k the smallest lane, the other lanes +0.
    let n = from_cross.unwrap_or_else(|| {
        let ax = st(d[0].abs());
        let ay = st(d[1].abs());
        let az = st(d[2].abs());
        let (min, i, other) = if ax > ay { (ay, 0usize, 1usize) } else { (ax, 1, 0) };
        let k = if min > az { other } else { 2 };
        let mut n = [0.0f32; 4];
        n[i] = d1[k];
        n[k] = st(-d[i]);
        n
    });
    let nn = n.map(ld);
    let l2 = st((nn[1] * nn[1] + nn[0] * nn[0]) + nn[2] * nn[2]);
    let inv = if l2 == 0.0 { 0.0 } else { ld(st(1.0 / ld(st(fsqrt(l2))))) };
    let n = nn.map(|x| st(x * inv));
    let k = ld(st(ld(rb) - ld(dist)));
    let position = [0, 1, 2, 3].map(|j| st(ld(n[j]) * k + ld(out[j])));
    Some(CastPoint { position, normal: [n[0], n[1], n[2], st(ld(dist) - ld(sum_r))] })
}

/// agent2 #38's getClosestPoints `0x8B7130(cdBodyA, cdBodyB, input, collector)`: each capsule's vertexA
/// and vertexB taken to the world by its body's transform (x87, [`transform_position`]'s grouping, w +0;
/// `0x8B7211`..`0x8B7297`, `0x8B7328`..`0x8B73AE`), then [`capsule_capsule`] with the shapes' radii and
/// the input's tolerance (`+0x04`); its point goes to the collector's addCdPoint (`0x8B7418`) when it
/// answers 0. The cdPoint's bodies (`+0x20`, `+0x24`) are the call's own.
pub fn capsule_capsule_closest_points(a: &CapsuleShape, b: &CapsuleShape, world_from_a: &Transform, world_from_b: &Transform, tolerance: f32) -> Option<CastPoint> {
    let sa = [transform_position(world_from_a, &a.vertex_a), transform_position(world_from_a, &a.vertex_b)];
    let sb = [transform_position(world_from_b, &b.vertex_a), transform_position(world_from_b, &b.vertex_b)];
    capsule_capsule(&sa, a.radius, &sb, b.radius, tolerance)
}
