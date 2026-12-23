//! The getClosestPoints of agent2 #35 `hkpSphereTriangleAgent` (`0x8B4810`), the one sphere pair the game's
//! sphere cast reaches on the captured worlds besides the convex agent #29: the dispatcher's agent2 row of a
//! sphere (type 2, `0x8A92C6`) names #35 for a triangle (type 4, [`super::dispatch::AGENT2_TABLE`]`[2][4]`), the
//! leaves under the terrain and static MOPPs. Like the capsule pairs ([`super::capsule_agent`]) it hands the one
//! point it finds to the collector [`super::convex_agent::linear_cast`] (`0x8CF700`) reads. Beside it, agent2 #33's
//! getPenetrations `0x8B28D0` (sphere against capsule), which the melee target search's sphere `0x4046E0` reaches.
//!
//! Gated bit for bit against the exe's bytes run on the mid-mission capture (`world_cast_gate_n12.rs`, G10d and G10f).

use super::convex_agent::CastPoint;
use super::shape::{transform_position, BoxShape, CapsuleShape, SphereShape, Transform, TriangleShape, Vec4};
use super::x87::{fadd, fdiv, fmul, fsqrt, fsub, ld, st};

/// `f64 [0xB12A58]` (bits `0x3F50624DE0000000`, the float 0.001 widened): the margin `0x9227B0` adds to the two
/// outer barycentric terms.
const BARY_MARGIN: f64 = f64::from_bits(0x3F50_624D_E000_0000);
/// `f64 [0xB5A578]` (bits `0x3FF0041893780000`, 1 + the margin): the start of the middle barycentric term.
const BARY_ONE: f64 = f64::from_bits(0x3FF0_0418_9378_0000);
/// `f32 [0xB132F0]`, `[0xB132F4]`, `[0xB132F8]`: the three thresholds the terms must be above, all +0.
const BARY_THRESHOLD: [f32; 3] = [0.0, 0.0, 0.0];
/// `f64 [0xBEA968]` = +0: the factor of the cache's `+0x0C` that gives the face normal's w lane.
const FACE_W_FACTOR: f64 = 0.0;
/// `0x922925`..`0x92293D`: bit 1 of the region code, `f32 [0xB126E0]` (0.001) above `f32 [0xB132FC]` (+0), a
/// constant 1 that the `& 0xE` drops.
const REGION_BIT1: u32 = 1;
/// `i8 [0xB5A560 + code]` for the codes 0..15: ≥ 0 a vertex (the two edges at it), < 0 an edge (`0x922A55`).
const REGION: [i8; 16] = [-1, -1, 2, -1, 1, -1, -8, -1, 0, -1, -7, -1, -6, -1, -1, -1];
/// `i8 [0xB5A570..0xB5A579]`: the vertex numbers the region table points into. A vertex region v reads
/// `[0xB5A570 + v]` and `[0xB5A572 + v]`; an edge region e < 0 reads `[0xB5A578 + e]` and `[0xB5A57A + e]`, whose
/// last two bytes are the low bytes of the double `[0xB5A578]` (code 0 reads them: the segment V0..V0).
const REGION_VERTS: [i8; 10] = [2, 0, 1, 2, 0, 0, 0, 0, 0, 0];

/// The byte of [`REGION_VERTS`] at `0xB5A570 + base + i` (`movsx`).
fn region_vert(base: i32, i: i32) -> usize {
    let at = base + i;
    usize::try_from(REGION_VERTS[usize::try_from(at).expect("0x9227B0 reads below 0xB5A570")]).expect("a vertex number")
}

/// f32(p − q) in the first `n` lanes (`fld; fsub; fstp` each), the rest +0.
fn sub(p: &Vec4, q: &Vec4, n: usize) -> Vec4 {
    let mut d = [0.0f32; 4];
    for k in 0..n {
        d[k] = st(fsub(ld(p[k]), ld(q[k])));
    }
    d
}

/// f32((x² + y²) + z²) of the first three lanes.
fn len2(d: &Vec4) -> f32 {
    let x = d.map(ld);
    st(fadd(fadd(fmul(x[0], x[0]), fmul(x[1], x[1])), fmul(x[2], x[2])))
}

/// `FUN_00921DF0` (cdecl vertices, out): a triangle's cache from a = V0 − V1 and b = V2 − V1 (three lanes each):
/// aa = f32((ax² + ay²) + az²), bb likewise, ab = f32((ay·by + ax·bx) + az·bz), inv = f32(1 / f32(f32(bb·aa) −
/// f32(ab²))); out = (f32(inv·aa), f32(inv·bb), f32(inv·ab), f32(1 / f32(√|n|²))) with n = b × a
/// (nx = f32(bz·ay − by·az), ny = f32(az·bx − bz·ax), nz = f32(ax·by − bx·ay)) and |n|² = f32((nx² + ny²) + nz²).
fn triangle_cache(v: &[Vec4; 3]) -> [f32; 4] {
    let a = sub(&v[0], &v[1], 3).map(ld);
    let b = sub(&v[2], &v[1], 3).map(ld);
    let aa = st(fadd(fadd(fmul(a[0], a[0]), fmul(a[1], a[1])), fmul(a[2], a[2])));
    let bb = st(fadd(fadd(fmul(b[0], b[0]), fmul(b[1], b[1])), fmul(b[2], b[2])));
    let ab = st(fadd(fadd(fmul(b[1], a[1]), fmul(b[0], a[0])), fmul(b[2], a[2])));
    let p = st(fmul(ld(bb), ld(aa)));
    let q = st(fmul(ld(ab), ld(ab)));
    let det = st(fsub(ld(p), ld(q)));
    let inv = ld(st(fdiv(1.0, ld(det))));
    let n = [st(fsub(fmul(b[2], a[1]), fmul(b[1], a[2]))), st(fsub(fmul(a[2], b[0]), fmul(b[2], a[0]))), st(fsub(fmul(a[0], b[1]), fmul(b[0], a[1])))];
    let l = st(fsqrt(len2(&[n[0], n[1], n[2], 0.0])));
    [st(fmul(inv, ld(aa))), st(fmul(inv, ld(bb))), st(fmul(inv, ld(ab))), st(fdiv(1.0, ld(l)))]
}

/// `FUN_00921C90` (cdecl P, A, B, out): the closest point to P on the segment A..B, with r = f32(P − A) (three
/// lanes), d = f32(B − A) (four), t = f32((dx·rx + dy·ry) + dz·rz) and L = f32((dx² + dy²) + dz²):
/// - t ≤ 0 (ordered): A, code 8;
/// - else, L ≤ t (ordered): f32(A + d) in every lane, code 4;
/// - else (L > t, or a NaN): s = f32(t / L), f32(d·s + A) in every lane, code 0.
pub(super) fn point_segment(p: &Vec4, a: &Vec4, b: &Vec4) -> (u32, Vec4) {
    let r = sub(p, a, 3).map(ld);
    let d = sub(b, a, 4);
    let dd = d.map(ld);
    let t = st(fadd(fadd(fmul(dd[0], r[0]), fmul(dd[1], r[1])), fmul(dd[2], r[2])));
    let l = len2(&d);
    let (t, l) = (ld(t), ld(l));
    if t <= 0.0 {
        return (8, *a);
    }
    if !t.is_nan() && l <= t {
        return (4, [0, 1, 2, 3].map(|k| st(fadd(ld(a[k]), dd[k]))));
    }
    let s = ld(st(fdiv(t, l)));
    (0, [0, 1, 2, 3].map(|k| st(fadd(fmul(dd[k], s), ld(a[k])))))
}

/// The answer of [`point_triangle`]: its EAX (0 the face, 1 an edge or a vertex), the unit normal from the
/// triangle towards P (four lanes, out `+0x00`) and the distance (out `+0x10`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TriangleClosest {
    pub(crate) eax: u32,
    pub(crate) normal: Vec4,
    pub(crate) distance: f32,
}

/// The normal and distance from the segment point `q` to P (`0x922A96`..`0x922B28`): diff = f32(P − q) (four
/// lanes), l = f32(√f32((x² + y²) + z²)), inv = f32(1 / l), normal = f32(diff·inv) each lane, distance l.
fn from_edge(p: &Vec4, q: &Vec4) -> TriangleClosest {
    let diff = sub(p, q, 4);
    let l = st(fsqrt(len2(&diff)));
    let inv = ld(st(fdiv(1.0, ld(l))));
    TriangleClosest { eax: 1, normal: diff.map(|x| st(fmul(ld(x), inv))), distance: l }
}

/// The nearer of the two edge points at a vertex (`0x922B6A`..`0x922CB8`): diff_i = f32(P − q_i) (four lanes),
/// d_i = f32((x² + y²) + z²); the first when d₂ > d₁ (ordered), else the second; with l = f32(√d), inv =
/// f32(1 / l): normal = f32(diff·inv) each lane, distance f32(inv·d).
fn from_vertex(p: &Vec4, q1: &Vec4, q2: &Vec4) -> TriangleClosest {
    let (diff1, diff2) = (sub(p, q1, 4), sub(p, q2, 4));
    let (d1, d2) = (len2(&diff1), len2(&diff2));
    let (diff, d) = if ld(d2) > ld(d1) { (diff1, d1) } else { (diff2, d2) };
    let inv = ld(st(fdiv(1.0, ld(st(fsqrt(d))))));
    TriangleClosest { eax: 1, normal: diff.map(|x| st(fmul(ld(x), inv))), distance: st(fmul(inv, ld(d))) }
}

/// `FUN_009227B0` (cdecl P, vertices, cache, out): the closest feature of a triangle to the point P. With
/// q = f32(V1 − P), e0 = f32(V0 − V1), e1 = f32(V2 − V1) (three lanes), d0 = f32((e0x·qx + e0y·qy) + e0z·qz),
/// d1 = f32((qx·e1x + qy·e1y) + e1z·qz), u = f32(c.z·d1 − c.y·d0), v = f32(c.z·d0 − c.x·d1) (c the
/// [`triangle_cache`]), the region code has bit 8 for f32(u + m) > 0, bit 4 for f32((1 + m − u) − v) > 0, bit 2
/// for f32(v + m) > 0 (m [`BARY_MARGIN`], each ordered) and the constant bit 1, `& 0xE`:
/// - 0xE, the face (EAX 0): n = (f32(e1z·e0y − e1y·e0z), f32(e0z·e1x − e1z·e0x), f32(e0x·e1y − e1x·e0y)) scaled
///   by c.w (f32 each), w = f32(c.w·0); dist = f32((n.y·qy + n.x·qx) + n.z·qz); when dist > 0 (ordered) the
///   normal −n (all four lanes) and the distance dist, else n and −dist;
/// - an edge region (EAX 1): the segment point of [`point_segment`] on the edge [`REGION`] names, [`from_edge`];
/// - a vertex region (EAX 1): the segment points on the two edges at the vertex, [`from_vertex`].
fn point_triangle(p: &Vec4, v: &[Vec4; 3], c: &[f32; 4]) -> TriangleClosest {
    let q = sub(&v[1], p, 3).map(ld);
    let e0 = sub(&v[0], &v[1], 3).map(ld);
    let e1 = sub(&v[2], &v[1], 3).map(ld);
    let d0 = ld(st(fadd(fadd(fmul(e0[0], q[0]), fmul(e0[1], q[1])), fmul(e0[2], q[2]))));
    let d1 = ld(st(fadd(fadd(fmul(q[0], e1[0]), fmul(q[1], e1[1])), fmul(e1[2], q[2]))));
    let cc = c.map(ld);
    let u = ld(st(fsub(fmul(cc[2], d1), fmul(cc[1], d0))));
    let w = ld(st(fsub(fmul(cc[2], d0), fmul(cc[0], d1))));
    let terms = [st(fadd(u, BARY_MARGIN)), st(fsub(fsub(BARY_ONE, u), w)), st(fadd(w, BARY_MARGIN))];
    let mut code = REGION_BIT1;
    for (bit, (t, th)) in [8u32, 4, 2].into_iter().zip(terms.into_iter().zip(BARY_THRESHOLD)) {
        if ld(t) > ld(th) {
            code |= bit;
        }
    }
    let code = code & 0xE;
    if code == 0xE {
        let n = [st(fsub(fmul(e1[2], e0[1]), fmul(e1[1], e0[2]))), st(fsub(fmul(e0[2], e1[0]), fmul(e1[2], e0[0]))), st(fsub(fmul(e0[0], e1[1]), fmul(e1[0], e0[1])))];
        let cw = cc[3];
        let n = [st(fmul(ld(n[0]), cw)), st(fmul(ld(n[1]), cw)), st(fmul(ld(n[2]), cw)), st(fmul(cw, FACE_W_FACTOR))];
        let nn = n.map(ld);
        let dist = st(fadd(fadd(fmul(nn[1], q[1]), fmul(nn[0], q[0])), fmul(nn[2], q[2])));
        let neg = |x: f32| f32::from_bits(x.to_bits() ^ 0x8000_0000);
        return if ld(dist) > 0.0 { TriangleClosest { eax: 0, normal: n.map(neg), distance: dist } } else { TriangleClosest { eax: 0, normal: n, distance: neg(dist) } };
    }
    let region = i32::from(REGION[code as usize]);
    if region < 0 {
        let (a, b) = (region_vert(0xA, region), region_vert(0x8, region));
        from_edge(p, &point_segment(p, &v[a], &v[b]).1)
    } else {
        let i = usize::try_from(region).expect("a vertex region");
        let q1 = point_segment(p, &v[i], &v[region_vert(2, region)]).1;
        let q2 = point_segment(p, &v[region_vert(0, region)], &v[i]).1;
        from_vertex(p, &q1, &q2)
    }
}

/// `0x8B4810` up to its test (`0x8B485C`..`0x8B49B1`): the [`point_triangle`] answer for A's translation against
/// the triangle B in the world, its cache made from B's local vertices.
pub(crate) fn sphere_triangle_feature(b: &TriangleShape, world_from_a: &Transform, world_from_b: &Transform) -> TriangleClosest {
    let cache = triangle_cache(&b.vertices);
    let world = b.vertices.map(|v| transform_position(world_from_b, &v));
    let p = [world_from_a[12], world_from_a[13], world_from_a[14], world_from_a[15]];
    point_triangle(&p, &world, &cache)
}

/// agent2 #35's getClosestPoints `0x8B4810(cdBodyA, cdBodyB, input, collector)`: the sphere A's centre P is A's
/// translation (`TA[12..15]`, `0x8B48F8`); the triangle's cache is made from its local vertices (`0x8B485C`) and
/// its vertices taken to the world by B's transform ([`transform_position`]'s grouping, w +0; `0x8B490E`); then
/// [`point_triangle`]. sumR = f32(rA + rB) and lim = f32(sumR + tolerance): a point only when lim > dist
/// (ordered, `0x8B49E3`), with k = f32(rB − dist), position = f32(n·k + P) (four lanes) and normal =
/// (n.xyz, f32(dist − sumR)); it goes to the collector's addCdPoint (`0x8B4A7E`), its bodies the call's own.
pub fn sphere_triangle_closest_points(a: &SphereShape, b: &TriangleShape, world_from_a: &Transform, world_from_b: &Transform, tolerance: f32) -> Option<CastPoint> {
    let p = [world_from_a[12], world_from_a[13], world_from_a[14], world_from_a[15]];
    let found = sphere_triangle_feature(b, world_from_a, world_from_b);
    let sum_r = st(fadd(ld(a.radius), ld(b.radius)));
    let lim = st(fadd(ld(sum_r), ld(tolerance)));
    let dist = ld(found.distance);
    // `fcomp; test ah, 0x41; jne`: no point when lim < dist, lim = dist or either is a NaN
    let within = ld(lim) > dist;
    within.then(|| {
        let k = ld(st(fsub(ld(b.radius), dist)));
        let n = found.normal;
        let position = [0, 1, 2, 3].map(|j| st(fadd(fmul(ld(n[j]), k), ld(p[j]))));
        CastPoint { position, normal: [n[0], n[1], n[2], st(fsub(dist, ld(sum_r)))] }
    })
}

/// agent2 #33's getPenetrations `0x8B28D0(cdBodyA, cdBodyB, input, collector)` (`hkpSphereCapsuleAgent`), whether it hands
/// the pair to the collector: the capsule's vertexB then vertexA to the world by B's transform ([`transform_position`]'s
/// grouping, w +0; `0x8B29AD`..`0x8B2A33`); the closest point q to the sphere's centre P (A's translation, `TA[12..15]`) on
/// the segment vertexA..vertexB ([`point_segment`], `0x8B2A50`); D = f32(q − P) (three lanes); sumR = f32(rB + rA);
/// len² = f32((D.y² + D.x²) + D.z²) and sumR² = f32(sumR·sumR), each stored and reloaded; the pair (A, B) to the collector's
/// slot 1 (`0x8B2AD4`) only when sumR² > len² (`fcompp; test ah, 0x41; jne`: not on equal or a NaN). The input's tolerance is
/// not read.
pub fn sphere_capsule_penetrates(a: &SphereShape, b: &CapsuleShape, world_from_a: &Transform, world_from_b: &Transform) -> bool {
    let p = [world_from_a[12], world_from_a[13], world_from_a[14], world_from_a[15]];
    let wb = transform_position(world_from_b, &b.vertex_b);
    let wa = transform_position(world_from_b, &b.vertex_a);
    let (_, q) = point_segment(&p, &wa, &wb);
    let d = [0, 1, 2].map(|k| ld(st(fsub(ld(q[k]), ld(p[k])))));
    let sum_r = ld(st(fadd(ld(b.radius), ld(a.radius))));
    let len2 = ld(st(fadd(fadd(fmul(d[1], d[1]), fmul(d[0], d[0])), fmul(d[2], d[2]))));
    let sum_r2 = ld(st(fmul(sum_r, sum_r)));
    sum_r2 > len2
}

/// What agent2 #33 finds for a sphere (A) against a capsule (B): the body of its process `0x8B3910` and of its instance
/// getClosestPoints `0x8B2F00`. The capsule's vertexB then vertexA go to the world by B's transform
/// ([`transform_position`]); q = [`point_segment`] of A's translation P on them; d = f32(P − q) (four lanes), sumR =
/// f32(rA + rB), lim = f32(tolerance + sumR), len² = f32((dx² + dy²) + dz²). Nothing when f32(lim²) ≤ len² (ordered,
/// `0x8B3B1E`: a NaN goes on). When 0 < len²: dist = f32(√len²) and n = d; else (`0x8B3B6C`) dist = +0 and n is
/// perpendicular to the capsule's axis f32(vertexB − vertexA) (world): with i the smaller of |x| and |y| (y only when
/// |x| > |y|) and k the other one, or z when not (|axis i| > |axis z|): n i = axis k, n k = −axis i, the other lanes +0.
/// n is scaled by inv = 0 when its f32((ny² + nx²) + nz²) is 0, else f32(1 / f32(√·)), all four lanes. The position is
/// f32(n·f32(rB − dist) + P) per lane and normal.w = f32(dist − sumR).
pub fn sphere_capsule_hit(a: &SphereShape, b: &CapsuleShape, world_from_a: &Transform, world_from_b: &Transform, tolerance: f32) -> Option<CastPoint> {
    let p = [world_from_a[12], world_from_a[13], world_from_a[14], world_from_a[15]];
    let wb = transform_position(world_from_b, &b.vertex_b);
    let wa = transform_position(world_from_b, &b.vertex_a);
    let (_, q) = point_segment(&p, &wa, &wb);
    let d = sub(&p, &q, 4);
    let sum_r = st(fadd(ld(a.radius), ld(b.radius)));
    let lim = st(fadd(ld(tolerance), ld(sum_r)));
    let dd = d.map(ld);
    let l2 = st(fadd(fadd(fmul(dd[0], dd[0]), fmul(dd[1], dd[1])), fmul(dd[2], dd[2])));
    let lim2 = st(fmul(ld(lim), ld(lim)));
    if ld(lim2) <= ld(l2) {
        return None;
    }
    let (dist, n) = if 0.0 < ld(l2) {
        (st(fsqrt(l2)), d)
    } else {
        let axis = sub(&wb, &wa, 4);
        let [ax, ay, az, _] = axis.map(f32::abs);
        let (min, i, other) = if ax > ay { (ay, 0usize, 1usize) } else { (ax, 1, 0) };
        let k = if min > az { other } else { 2 };
        let mut n = [0.0f32; 4];
        n[i] = axis[k];
        n[k] = -axis[i];
        (0.0, n)
    };
    let nn = n.map(ld);
    let nl2 = st(fadd(fadd(fmul(nn[1], nn[1]), fmul(nn[0], nn[0])), fmul(nn[2], nn[2])));
    let inv = if nl2 == 0.0 { 0.0 } else { ld(st(fdiv(1.0, ld(st(fsqrt(nl2)))))) };
    let n = nn.map(|x| st(fmul(x, inv)));
    let k = ld(st(fsub(ld(b.radius), ld(dist))));
    let position = [0, 1, 2, 3].map(|j| st(fadd(fmul(ld(n[j]), k), ld(p[j]))));
    Some(CastPoint { position, normal: [n[0], n[1], n[2], st(fsub(ld(dist), ld(sum_r)))] })
}

/// agent2 #37's getPenetrations `0x8B51C0(cdBodyA, cdBodyB, input, collector)` (the record's; the instance's slot `+0x0C`
/// `0x8B53E0` forwards to it), whether it hands the pair to the collector's slot 1: L = A's translation P in B's space
/// ([`to_box_space`]); c = the half extent per lane unless it is above |L| (ordered), then |L|, with the sign bit of L
/// xored in; q = c to the world by B's transform; D = f32(q − P); sumR = f32(rB + rA); the pair goes to the collector
/// only when f32((Dy² + Dx²) + Dz²) < sumR² (ordered; the product unrounded). The input's tolerance is not read.
pub fn sphere_box_penetrates(a: &SphereShape, b: &BoxShape, world_from_a: &Transform, world_from_b: &Transform) -> bool {
    let p = [world_from_a[12], world_from_a[13], world_from_a[14], world_from_a[15]];
    let l = to_box_space(world_from_b, &p);
    let c = [0, 1, 2, 3].map(|k| {
        let abs = l[k].abs();
        let c = if ld(b.half_extents[k]) > ld(abs) { abs } else { b.half_extents[k] };
        f32::from_bits(c.to_bits() ^ (l[k].to_bits() & 0x8000_0000))
    });
    let q = transform_position(world_from_b, &c);
    let d = [0, 1, 2].map(|k| ld(st(fsub(ld(q[k]), ld(p[k])))));
    let sum_r = ld(st(fadd(ld(b.radius), ld(a.radius))));
    let len2 = ld(st(fadd(fadd(fmul(d[1], d[1]), fmul(d[0], d[0])), fmul(d[2], d[2]))));
    len2 < fmul(sum_r, sum_r)
}

/// `0x88EAA0(out; T, p)`: p in T's space, the fourth lane +0: f32(p − t) per lane, then the dot with each rotation column.
fn to_box_space(t: &Transform, p: &Vec4) -> Vec4 {
    let r = [0, 1, 2].map(|k| ld(st(fsub(ld(p[k]), ld(t[12 + k])))));
    let col = |c: usize| [ld(t[4 * c]), ld(t[4 * c + 1]), ld(t[4 * c + 2])];
    let (c0, c1, c2) = (col(0), col(1), col(2));
    [
        st(fadd(fadd(fmul(r[1], c0[1]), fmul(r[0], c0[0])), fmul(r[2], c0[2]))),
        st(fadd(fadd(fmul(c1[2], r[2]), fmul(c1[0], r[0])), fmul(c1[1], r[1]))),
        st(fadd(fadd(fmul(r[2], c2[2]), fmul(c2[1], r[1])), fmul(c2[0], r[0]))),
        0.0,
    ]
}

/// What agent2 #37 finds for a sphere (A) against a box (B): the body of its process `0x8B5400` and of its instance
/// getClosestPoints `0x8B58A0`. L = A's translation in B's space (`0x88EAA0`); per lane c = |L| when the half extent is
/// above it (ordered), else the half extent, and e = f32(c − |L|). With e < 0 (ordered) in any of x, y, z (the lane 3 bit
/// of the region code is masked out, `0x8B55B4`) the centre is outside: dist = f32(√f32((ex² + ey²) + ez²)), sep =
/// f32(dist − (rB + rA)), nothing when tolerance < sep (ordered); n = (f32(e·f32(1/dist)) with the sign of L flipped and
/// negated, per lane) turned by B's rotation, n.w = +0. Else (`0x8B56F0`, no range test) g = f32(|L| − halfExtent), the
/// face i is y when not (g.y < g.x) and not (g.z < g.y), x when g.y < g.x and g.z < g.x, else z; n = column i of B's
/// rotation, all four lanes negated when 0 > L i (ordered), and sep = f32((g i − rB) − rA). The position is
/// f32(n·f32(−sep − rA) + A's translation) per lane (with n.w), and normal = (n.xyz, sep).
///
/// `stale_w` is n's lane 3 on the inside path, which the exe does not write: the word already at `+0x1C` of the slot the
/// point is built in (`0x8B579C`, `0x8B57EE`). It reaches the position's lane 3 only.
pub fn sphere_box_hit(a: &SphereShape, b: &BoxShape, world_from_a: &Transform, world_from_b: &Transform, tolerance: f32, stale_w: f32) -> Option<CastPoint> {
    let p = [world_from_a[12], world_from_a[13], world_from_a[14], world_from_a[15]];
    let t = world_from_b;
    let col = |c: usize| [ld(t[4 * c]), ld(t[4 * c + 1]), ld(t[4 * c + 2])];
    let (c0, c1, c2) = (col(0), col(1), col(2));
    let l = to_box_space(t, &p);
    let abs = l.map(f32::abs);
    let c = [0, 1, 2, 3].map(|k| if ld(b.half_extents[k]) > ld(abs[k]) { abs[k] } else { b.half_extents[k] });
    let e = [0, 1, 2, 3].map(|k| st(fsub(ld(c[k]), ld(abs[k]))));
    let sum = fadd(ld(b.radius), ld(a.radius));
    let (n, sep) = if ld(e[0]) < 0.0 || ld(e[1]) < 0.0 || ld(e[2]) < 0.0 {
        let ee = e.map(ld);
        let l2 = st(fadd(fadd(fmul(ee[0], ee[0]), fmul(ee[1], ee[1])), fmul(ee[2], ee[2])));
        let dist = st(fsqrt(l2));
        let inv = ld(st(fdiv(1.0, ld(dist))));
        let sep = st(fsub(ld(dist), sum));
        if ld(tolerance) < ld(sep) {
            return None;
        }
        // e·inv, the sign bit of L xored in, then negated (`0x8B5651`..`0x8B568B`)
        let m = [0, 1, 2].map(|k| ld(-f32::from_bits(st(fmul(ee[k], inv)).to_bits() ^ (l[k].to_bits() & 0x8000_0000))));
        let n = [
            st(fadd(fadd(fmul(c0[0], m[0]), fmul(c1[0], m[1])), fmul(c2[0], m[2]))),
            st(fadd(fadd(fmul(c0[1], m[0]), fmul(c1[1], m[1])), fmul(c2[1], m[2]))),
            st(fadd(fadd(fmul(c0[2], m[0]), fmul(c1[2], m[1])), fmul(c2[2], m[2]))),
            0.0,
        ];
        (n, sep)
    } else {
        let g = [0, 1, 2].map(|k| st(fsub(ld(abs[k]), ld(b.half_extents[k]))));
        let i = if ld(g[1]) < ld(g[0]) {
            if ld(g[2]) < ld(g[0]) {
                0
            } else {
                2
            }
        } else if ld(g[2]) < ld(g[1]) {
            1
        } else {
            2
        };
        let mut n = [t[4 * i], t[4 * i + 1], t[4 * i + 2], stale_w];
        if 0.0 > ld(l[i]) {
            n = n.map(|x| -x);
        }
        (n, st(fsub(fsub(ld(g[i]), ld(b.radius)), ld(a.radius))))
    };
    let k = ld(st(fsub(-ld(sep), ld(a.radius))));
    let position = [0, 1, 2, 3].map(|j| st(fadd(fmul(ld(n[j]), k), ld(p[j]))));
    Some(CastPoint { position, normal: [n[0], n[1], n[2], sep] })
}

/// agent2 #31's getPenetrations `0x8B2040(cdBodyA, cdBodyB, input, collector)` (`hkpSphereSphereAgent`), whether it
/// hands the pair to the collector's slot 1 (`0x8B20B0`..): D = f32(tB − tA) in the three lanes (`fld [B+0x30+4k]; fsub
/// [A+0x30+4k]; fstp`), sumR = f32(rA + rB) (radii at `shape+0x10`), len² = f32((D.x² + D.y²) + D.z²); the pair goes
/// to the collector only when len² < sumR² (the product of the two f32 held in the x87 register, not stored;
/// `fcomp; test ah, 5; jp`: not on equal or a NaN). The input's tolerance is not read.
pub fn sphere_sphere_penetrates(a: &SphereShape, b: &SphereShape, world_from_a: &Transform, world_from_b: &Transform) -> bool {
    let d = [0, 1, 2].map(|k| ld(st(fsub(ld(world_from_b[12 + k]), ld(world_from_a[12 + k])))));
    let sum_r = ld(st(fadd(ld(a.radius), ld(b.radius))));
    let len2 = ld(st(fadd(fadd(fmul(d[0], d[0]), fmul(d[1], d[1])), fmul(d[2], d[2]))));
    len2 < fmul(sum_r, sum_r)
}

/// What agent2 #31 finds for a sphere pair (`0x8B2130`, `0x8B2380`, `0x8B2580`): the unit normal from B towards A
/// (four lanes), the point on B's surface along it, and the two separations the callers store as the normal's w lane.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SphereSphereHit {
    /// `f32(n·rB + tB)` in the four lanes (`0x8B2290`.. in the process, `0x8B24F0`.. in the closest points).
    pub position: Vec4,
    /// n's three lanes; the fourth is +0 (the zero path's n is (1, 0, 0, 0), the normal path's d lane 3 · inv).
    pub normal: Vec4,
    /// The w lane of the contact `0x8B2130` stores: f32(f32-held inv·len² − (rA + rB)), −(rA + rB) on the zero path.
    pub process_w: f32,
    /// The w lane `0x8B2380`/`0x8B2580` hand the collector: f32(dist − (rB + rA)) with dist = f32(inv·len²), +0 on the
    /// zero path.
    pub closest_w: f32,
}

/// The shared body of agent2 #31's process `0x8B2130` and getClosestPoints `0x8B2380`/`0x8B2580`: d = f32(tA − tB) in
/// four lanes, len² = f32((dx² + dy²) + dz²), sumR = f32((rA + rB) + tolerance); nothing unless len² < sumR² (x87
/// product, ordered). When 0 < len²: len = f32(√len²) (`_CIsqrt`), inv = f32(1/len), n = f32(d·inv) per lane; else n =
/// (1, 0, 0, 0) (`f32 [0xBF65A0]`..`[0xBF65AC]`). The position is f32(n·rB + tB) per lane, taken with n's lane 3 before
/// the w lane replaces it.
pub fn sphere_sphere_hit(a: &SphereShape, b: &SphereShape, world_from_a: &Transform, world_from_b: &Transform, tolerance: f32) -> Option<SphereSphereHit> {
    let d = [0, 1, 2, 3].map(|k| st(fsub(ld(world_from_a[12 + k]), ld(world_from_b[12 + k]))));
    let l2 = len2(&d);
    let sum = st(fadd(fadd(ld(a.radius), ld(b.radius)), ld(tolerance)));
    // `fcomp; test ah, 5; jp`: a pair only when len² < sum² (ordered)
    if ld(l2).partial_cmp(&fmul(ld(sum), ld(sum))) != Some(std::cmp::Ordering::Less) {
        return None;
    }
    let (n, process_w, closest_w) = if 0.0 < ld(l2) {
        let len = st(fsqrt(l2));
        let inv = ld(st(fdiv(1.0, ld(len))));
        let n = d.map(|x| st(fmul(ld(x), inv)));
        let dist = st(fmul(inv, ld(l2)));
        (n, st(fsub(fmul(inv, ld(l2)), fadd(ld(a.radius), ld(b.radius)))), st(fsub(ld(dist), fadd(ld(b.radius), ld(a.radius)))))
    } else {
        ([UNIT_X[0], UNIT_X[1], UNIT_X[2], UNIT_X[3]], st(-fadd(ld(a.radius), ld(b.radius))), st(fsub(0.0, fadd(ld(b.radius), ld(a.radius)))))
    };
    let position = [0, 1, 2, 3].map(|k| st(fadd(fmul(ld(n[k]), ld(b.radius)), ld(world_from_b[12 + k]))));
    Some(SphereSphereHit { position, normal: [n[0], n[1], n[2], 0.0], process_w, closest_w })
}

/// `f32 [0xBF65A0..0xBF65AC]` = (1, 0, 0, 0): the normal the zero path of agent2 #31 uses.
const UNIT_X: [f32; 4] = [1.0, 0.0, 0.0, 0.0];

/// agent2 #31's getClosestPoints `0x8B2380` (the instance's slot `+0x10`) and `0x8B2580` (the record's slot `+8`;
/// the same body, cdecl): the point [`sphere_sphere_hit`] finds, as the collector's addCdPoint takes it
/// (position, normal xyz and the closest w).
pub fn sphere_sphere_closest_points(a: &SphereShape, b: &SphereShape, world_from_a: &Transform, world_from_b: &Transform, tolerance: f32) -> Option<CastPoint> {
    sphere_sphere_hit(a, b, world_from_a, world_from_b, tolerance).map(|h| CastPoint { position: h.position, normal: [h.normal[0], h.normal[1], h.normal[2], h.closest_w] })
}

/// Lane agent2: the exe's own bytes (`tests/fn_vectors/<va>.vec`) against agent2 #31's functions.
#[cfg(test)]
mod fn_vectors_agent2 {
    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};

    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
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

    fn sphere(b: &[u8]) -> SphereShape {
        SphereShape { radius: f32::from_bits(word(b, 0x10)) }
    }

    /// `0x8B2040`, agent2 #31's getPenetrations record: the pair reaches the collector's slot 1 (the stub counts the
    /// call at sink `+8`) exactly when the port's [`sphere_sphere_penetrates`] says so; the two bodies the stub
    /// received are the call's (`cd_a`, `cd_b`) when it did.
    #[test]
    fn fn_008b2040_sphere_sphere_penetrates() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/008b2040.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x008b2040"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        let (mut called, mut not_called) = (0, 0);
        let mut bad: Vec<String> = Vec::new();
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let (a, b) = (sphere(&c.inputs[1]), sphere(&c.inputs[2]));
            let (ta, tb) = (transform(&c.inputs[3]), transform(&c.inputs[4]));
            let got = sphere_sphere_penetrates(&a, &b, &ta, &tb);
            // the collector stub records the two bodies it got at sink `+0`/`+4` only when it is called: otherwise the exe
            // leaves those words as they were
            if !got && c.outputs[0][..8] != c.inputs[6][..8] {
                bad.push(format!("case {}: no call, but the exe changed sink +0..+8", c.index));
            }
            // the sink is a global the case may have filled: the count of calls is its `+8` word after minus before
            let exe_calls = word(&c.outputs[0], 8).wrapping_sub(word(&c.inputs[6], 8));
            if exe_calls > 1 || (exe_calls == 1) != got {
                bad.push(format!("case {}: exe collector calls {exe_calls}, port {got}", c.index));
            }
            if got {
                called += 1;
            } else {
                not_called += 1;
            }
        }
        assert!(bad.is_empty(), "{} cases differ: {bad:#?}", bad.len());
        assert!(called > 0 && not_called > 0, "both branches reached: {called} called, {not_called} not");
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

    /// The closest-points vectors of `0x8B2580` / `0x8B2380` (`first` is the index of the first case-body `in` argument:
    /// 7 for the cdecl record, 8 after the instance's `this`): the stub counted one addCdPoint call (sink `+8` after minus
    /// before) exactly when the port finds a point, and the 0x20 bytes it copied (sink `+0x10`) are the port's position
    /// and normal bit for bit.
    fn closest_points_case(file: &str, text: &str, function: &str, first: usize) {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function ({file})");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        let snan_rows = nan_rows(&v);
        let (mut found, mut none, mut zero_path) = (0, 0, 0);
        let mut bad: Vec<String> = Vec::new();
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let snan_row = snan_rows.contains(&c.index);
            let (a, b) = (sphere(&c.inputs[1]), sphere(&c.inputs[2]));
            let (ta, tb) = (transform(&c.inputs[3]), transform(&c.inputs[4]));
            let tol = f32::from_bits(word(&c.inputs[first + 2], 4));
            let calls = word(&c.outputs[0], 8).wrapping_sub(word(&c.inputs[6], 8));
            // the stubs write nothing at sink `+0`..`+8`: the exe leaves those words as they were
            if c.outputs[0][..8] != c.inputs[6][..8] {
                bad.push(format!("case {}: the exe changed sink +0..+8", c.index));
            }
            let got = sphere_sphere_closest_points(&a, &b, &ta, &tb, tol);
            match (calls, got) {
                (0, None) => none += 1,
                (1, Some(p)) => {
                    found += 1;
                    if ta[12..16] == tb[12..16] {
                        zero_path += 1;
                    }
                    let want: [u32; 8] = [0, 1, 2, 3, 4, 5, 6, 7].map(|i| word(&c.outputs[0], 0x10 + 4 * i));
                    let have = [p.position[0], p.position[1], p.position[2], p.position[3], p.normal[0], p.normal[1], p.normal[2], p.normal[3]].map(f32::to_bits);
                    for (i, (e, g)) in want.into_iter().zip(have).enumerate() {
                        if !same_bits_on_row(e, g, snan_row) {
                            bad.push(format!("case {} word {i}: exe {e:#010x}, port {g:#010x}", c.index));
                        }
                    }
                }
                (calls, got) => bad.push(format!("case {}: exe collector calls {calls}, port {got:?}", c.index)),
            }
        }
        assert!(bad.is_empty(), "{} words differ: {bad:#?}", bad.len());
        assert!(found > 0 && none > 0 && zero_path > 0, "all branches reached: {found} points, {none} none, {zero_path} on the zero path");
    }

    /// `0x8B2580`, agent2 #31's getClosestPoints record (cdecl).
    #[test]
    fn fn_008b2580_sphere_sphere_closest_points() {
        closest_points_case("008b2580.vec", include_str!("../../tests/fn_vectors/008b2580.vec"), "0x008b2580", 7);
    }

    /// `0x8B2380`, agent2 #31's instance getClosestPoints (thiscall, `this` unused): the same port item as the record.
    #[test]
    fn fn_008b2380_sphere_sphere_closest_points() {
        closest_points_case("008b2380.vec", include_str!("../../tests/fn_vectors/008b2380.vec"), "0x008b2380", 8);
    }

    /// The instance getClosestPoints vectors of a sphere against another shape (arguments as [`closest_points_case`]
    /// with `first` = 8): one addCdPoint call exactly when the port finds a point, and its 0x20 bytes. Answers the
    /// cases whose bits differ only in the signs of NaNs; any other difference fails.
    fn instance_closest_points(text: &str, function: &str, hit: impl Fn(&[u8], &[u8], &Transform, &Transform, f32) -> Option<CastPoint>) -> Vec<u32> {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        let snan_rows = nan_rows(&v);
        let (mut found, mut none) = (0, 0);
        let mut signs: Vec<u32> = Vec::new();
        let mut bad: Vec<String> = Vec::new();
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let snan_row = snan_rows.contains(&c.index);
            let (ta, tb) = (transform(&c.inputs[3]), transform(&c.inputs[4]));
            let calls = word(&c.outputs[0], 8).wrapping_sub(word(&c.inputs[6], 8));
            // the stubs write nothing at sink `+0`..`+8`: the exe leaves those words as they were
            if c.outputs[0][..8] != c.inputs[6][..8] {
                bad.push(format!("case {}: the exe changed sink +0..+8", c.index));
            }
            let got = hit(&c.inputs[1], &c.inputs[2], &ta, &tb, f32::from_bits(word(&c.inputs[10], 4)));
            match (calls, got) {
                (0, None) => none += 1,
                (1, Some(p)) => {
                    found += 1;
                    let want: [u32; 8] = [0, 1, 2, 3, 4, 5, 6, 7].map(|i| word(&c.outputs[0], 0x10 + 4 * i));
                    let have = [p.position[0], p.position[1], p.position[2], p.position[3], p.normal[0], p.normal[1], p.normal[2], p.normal[3]].map(f32::to_bits);
                    for (i, (e, g)) in want.into_iter().zip(have).enumerate() {
                        if !same_bits_on_row(e, g, snan_row) {
                            if f32::from_bits(e).is_nan() && e ^ g == 0x8000_0000 {
                                signs.push(c.index);
                            } else {
                                bad.push(format!("case {} word {i}: exe {e:#010x}, port {g:#010x}", c.index));
                            }
                        }
                    }
                }
                (calls, got) => bad.push(format!("case {}: exe collector calls {calls}, port {got:?}", c.index)),
            }
        }
        assert!(bad.is_empty(), "{} words differ: {bad:#?}", bad.len());
        assert!(found > 0 && none > 0, "both outcomes reached: {found} points, {none} none");
        signs.dedup();
        signs
    }

    fn lanes(b: &[u8], off: usize) -> Vec4 {
        [0, 4, 8, 12].map(|k| f32::from_bits(word(b, off + k)))
    }

    /// A getPenetrations vectors file (slot `+0x0C`): the collector's slot 1 ran (sink `+8` advanced) exactly when the
    /// port says the pair penetrates.
    fn penetrates_agrees(text: &str, function: &str, hit: impl Fn(&[u8], &[u8], &Transform, &Transform) -> bool) {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        let (mut yes, mut no) = (0, 0);
        let mut bad: Vec<String> = Vec::new();
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            if c.outputs[0][..8] != c.inputs[6][..8] && word(&c.outputs[0], 8) == word(&c.inputs[6], 8) {
                bad.push(format!("case {}: the exe wrote the sink without a call", c.index));
            }
            let calls = word(&c.outputs[0], 8).wrapping_sub(word(&c.inputs[6], 8));
            let got = hit(&c.inputs[1], &c.inputs[2], &transform(&c.inputs[3]), &transform(&c.inputs[4]));
            // on a call the stub stored the two cdBodies it was handed, two different buffers
            if calls == 1 && word(&c.outputs[0], 0) == word(&c.outputs[0], 4) {
                bad.push(format!("case {}: the collector got one body twice", c.index));
            }
            if calls > 1 || (calls == 1) != got {
                bad.push(format!("case {}: exe calls {calls}, port {got}", c.index));
            }
            yes += usize::from(got);
            no += usize::from(!got);
        }
        assert!(bad.is_empty(), "{} cases differ: {bad:#?}", bad.len());
        assert!(yes > 0 && no > 0, "both outcomes reached: {yes} yes, {no} no");
    }

    /// `0x8B2B10`, agent2 #33's slot `+0x0C`: [`sphere_capsule_penetrates`].
    #[test]
    fn fn_008b2b10_sphere_capsule_penetrates() {
        penetrates_agrees(include_str!("../../tests/fn_vectors/008b2b10.vec"), "0x008b2b10", |a, b, ta, tb| sphere_capsule_penetrates(&sphere(a), &capsule(b), ta, tb));
    }

    /// `0x8B53E0`, agent2 #37's slot `+0x0C`: [`sphere_box_penetrates`].
    #[test]
    fn fn_008b53e0_sphere_box_penetrates() {
        penetrates_agrees(include_str!("../../tests/fn_vectors/008b53e0.vec"), "0x008b53e0", |a, b, ta, tb| {
            sphere_box_penetrates(&sphere(a), &BoxShape { radius: f32::from_bits(word(b, 0x10)), half_extents: lanes(b, 0x20) }, ta, tb)
        });
    }

    /// `0x8B68C0`, agent2 #38's slot `+0x0C`: [`crate::hkp::agent2::capsule_capsule_penetrates`].
    #[test]
    fn fn_008b68c0_capsule_capsule_penetrates() {
        penetrates_agrees(include_str!("../../tests/fn_vectors/008b68c0.vec"), "0x008b68c0", |a, b, ta, tb| crate::hkp::agent2::capsule_capsule_penetrates(&capsule(a), &capsule(b), ta, tb));
    }

    /// `0x8B2F00`, agent2 #33's instance getClosestPoints.
    #[test]
    fn fn_008b2f00_sphere_capsule_closest_points() {
        let signs = instance_closest_points(include_str!("../../tests/fn_vectors/008b2f00.vec"), "0x008b2f00", |a, b, ta, tb, tol| {
            sphere_capsule_hit(&sphere(a), &capsule(b), ta, tb, tol)
        });
        assert_eq!(signs, Vec::<u32>::new(), "the rows whose NaN signs differ");
    }

    fn capsule(b: &[u8]) -> CapsuleShape {
        CapsuleShape { radius: f32::from_bits(word(b, 0x10)), vertex_a: lanes(b, 0x20), vertex_b: lanes(b, 0x30) }
    }

    /// `0x8B6E00`, agent2 #38's instance getClosestPoints: the port's item for its record `0x8B7130`. Every bit but the
    /// signs of NaNs: [`crate::hkp::capsule_agent`] computes in plain `f64`, whose NaN signs Rust does not fix, so the
    /// signs are not compared.
    #[test]
    fn fn_008b6e00_capsule_capsule_closest_points_all_but_nan_signs() {
        instance_closest_points(include_str!("../../tests/fn_vectors/008b6e00.vec"), "0x008b6e00", |a, b, ta, tb, tol| {
            crate::hkp::capsule_agent::capsule_capsule_closest_points(&capsule(a), &capsule(b), ta, tb, tol)
        });
    }

    /// `0x8B58A0`, agent2 #37's instance getClosestPoints. The inside path's unwritten word is the harness's zeroed stack.
    /// Not equal in NaN signs on the rows listed: a signalling NaN taken straight from memory against a quiet one in the
    /// register, as in `fn_008b5400_sphere_box_process_all_but_nan_signs_on_eight_rows` (agent2.rs).
    #[test]
    fn fn_008b58a0_sphere_box_closest_points_all_but_nan_signs() {
        let signs = instance_closest_points(include_str!("../../tests/fn_vectors/008b58a0.vec"), "0x008b58a0", |a, b, ta, tb, tol| {
            sphere_box_hit(&sphere(a), &BoxShape { radius: f32::from_bits(word(b, 0x10)), half_extents: lanes(b, 0x20) }, ta, tb, tol, 0.0)
        });
        assert_eq!(signs, [26, 103, 117, 131, 231, 243, 255, 340], "the rows whose NaN signs differ");
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/008b58a0.vec")).expect("vectors file parses");
        for c in v.cases.iter().filter(|c| signs.contains(&c.index)) {
            let signalling = |w: u32| w & 0x7FC0_0000 == 0x7F80_0000 && w & 0x003F_FFFF != 0;
            assert!([1, 2, 3, 4].iter().any(|&k| c.inputs[k].as_chunks::<4>().0.iter().any(|b| signalling(u32::from_le_bytes(*b)))), "case {} has no signalling NaN", c.index);
        }
    }
}

/// Lane p2_physics_5: the exe's own bytes (`tests/fn_vectors/<va>.vec`) against the port's private `triangle_cache`.
#[cfg(test)]
mod fn_vectors_p2_physics_5 {
    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};

    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// `0x921DF0` (`FUN_00921df0`), the sphere-triangle cache: the edge dot products, the inverse determinant, and
    /// 1/|normal| through the C runtime's `_CIsqrt` (run from the msvcr80 of the mid-mission dump). The port's item is
    /// `triangle_cache` (`sphere_agent.rs:58`). The four out floats are compared bit for bit.
    #[test]
    fn fn_00921df0_triangle_cache() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/00921df0.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x00921df0"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert_eq!(v.cases.len(), 309);
        let mut bad: Vec<String> = Vec::new();
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let verts: [Vec4; 3] = [0, 1, 2].map(|k| [0, 1, 2, 3].map(|j| f32::from_bits(word(&c.inputs[0], 16 * k + 4 * j))));
            let got = triangle_cache(&verts);
            let exe = [0, 1, 2, 3].map(|i| word(&c.outputs[0], 4 * i));
            for (i, (e, g)) in exe.into_iter().zip(got.map(f32::to_bits)).enumerate() {
                if !same_bits(e, g) {
                    bad.push(format!("case {} out word {i}: exe {e:#010x}, port {g:#010x} (vertices {verts:?})", c.index));
                }
            }
        }
        assert!(bad.is_empty(), "{} words differ: {bad:#?}", bad.len());
    }

    /// The one allowance of BRIEF_LANE.md "The NaN an invalid operation gives": the exe's `0xFFC00000` (x86 gives it for an
    /// invalid operation) against the port's `0x7FC00000` (the arm64 test machine gives that for the same Rust) compare
    /// equal. Every other pair is a difference.
    fn same_bits(exe: u32, port: u32) -> bool {
        exe == port || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }
}
