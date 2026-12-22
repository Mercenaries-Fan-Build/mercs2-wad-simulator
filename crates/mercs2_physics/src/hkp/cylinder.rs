//! `hkpCylinderShape` (vtable `0xB57FE4`, type 3, `0x60` bytes): the shape the drop-zone probe casts (`0x415020` →
//! ctor `0x8C2F20`). Its own home: no body of the game's worlds holds one, it is only ever cast.
//!
//! Every x87 expression follows [`super::x87`]: `f64` on the stack, [`st`] where the code stores a float. The CRT
//! `sqrt` (`0x9EE730` → `_CIsqrt`) is the x87 `fsqrt` at 53 bits.

use super::shape::{vertex_id_w, Aabb, ConvexShape, Transform, Vec4};
use super::x87::{fadd, fdiv, fmul, fsqrt, fsub, ld, st};

/// `hkpShapeType` 3, `HK_SHAPE_CYLINDER` (`0x8C2F39`).
pub const SHAPE_CYLINDER: u8 = 3;
/// `f32 [0xCDBC88]` and `[0xCDBC8C]`: the virtual side segments' scale and angle step, the same in all five captures.
const SEGMENT_SCALE: f32 = f32::from_bits(0x402B_FE8D);
const SEGMENT_STEP: f32 = f32::from_bits(0x3EBE_8495);
/// `f64 [0xB57FB8]`: 0.05 (as a float, widened), added before the segment index is rounded (`0x8C2728`).
const SEGMENT_BIAS: f64 = f64::from_bits(0x3FA9_9999_A000_0000);
/// `f64 [0xBEA940]`: 0.5.
const HALF: f64 = 0.5;
/// `f32 [0xB57FC0]`: a direction this close to the axis takes the first segment (`0x8C2625`).
const ON_AXIS: f32 = f32::from_bits(0x2880_0000);
/// `f64 [0xB58028]`: 1.01 (as a float, widened), under the AABB's root (`0x8C31D8`).
const AABB_ONE: f64 = f64::from_bits(0x3FF0_28F5_C000_0000);
/// `f32 [0xB57FD8]`: the ctor's `+0x18` (`0x8C2FAA`), not read by the virtuals here.
const BASE_RADIUS_FACTOR: f32 = f32::from_bits(0x3F4C_CCCD);
/// `f64 [0xB57FB0]` and `f32 [0xB57FAC]`: the step and the end of `0x8C2320`'s search.
const ROUND_STEP: f64 = f64::from_bits(0x3F84_7AE1_4000_0000);
const ROUND_END: f32 = f32::from_bits(0x3F8C_CCCD);
/// `0x8C22E0`: 18.
const SUPPORT_VERTICES: i32 = 18;

/// `fistp` under the control word's round to nearest even.
fn fistp(x: f64) -> i32 {
    if x.is_nan() || !(-2_147_483_648.5..2_147_483_647.5).contains(&x) {
        i32::MIN
    } else {
        x.round_ties_even() as i32
    }
}

/// `0x8C2320`: the least float, counted up from 0 by 0.01, that rounds to an integer other than 0 (1.0 past 1.1).
fn least_rounding_up() -> f64 {
    search_least_rounding_up(ROUND_END)
}

/// `0x8C2320` with the end word `[0xB57FAC]` passed in as `end` (the image holds [`ROUND_END`]; the vectors poke another).
fn search_least_rounding_up(end: f32) -> f64 {
    let mut f = 0.0f32;
    loop {
        if fistp(ld(f)) != 0 {
            return ld(f);
        }
        f = st(fadd(ld(f), ROUND_STEP));
        if end <= f || f.is_nan() {
            return 1.0;
        }
    }
}

/// `[0xCDBC90]`, which the first ctor sets (`0x8C2F46`–`0x8C2F5C`, −1 before: the new-game capture) to
/// 1 − [`least_rounding_up`] and every later one keeps.
pub fn round_up_threshold() -> f32 {
    st(1.0 - least_rounding_up())
}

/// `hkpCylinderShape`.
#[derive(Clone, Debug, PartialEq)]
pub struct CylinderShape {
    /// `+0x10` the convex radius (the padding).
    pub radius: f32,
    /// `+0x14` the cylinder's own radius.
    pub cylinder_radius: f32,
    /// `+0x18`
    pub base_radius_factor: f32,
    /// `+0x20`, `+0x30`: the ends; w = radius + cylinder radius.
    pub vertex_a: Vec4,
    pub vertex_b: Vec4,
    /// `+0x40`, `+0x50`: two unit vectors across the axis.
    pub perp1: Vec4,
    pub perp2: Vec4,
}

impl CylinderShape {
    /// The ctor `0x8C2F20(vertexA, vertexB, cylinderRadius, radius)`.
    pub fn new(a: Vec4, b: Vec4, cylinder_radius: f32, radius: f32) -> CylinderShape {
        let mut s = CylinderShape { radius, cylinder_radius: 0.0, base_radius_factor: 0.0, vertex_a: a, vertex_b: b, perp1: [0.0; 4], perp2: [0.0; 4] };
        s.set_cylinder_radius(cylinder_radius);
        s.preset_perpendiculars();
        s.base_radius_factor = BASE_RADIUS_FACTOR;
        s
    }

    /// `0x8C2590`: `+0x14` = r, and both ends' w = radius + r. The `fld` of r is [`ld`] (a signalling r is quieted, as the
    /// processor does at the load), the `fst` stores that, and each sum is the x87 `fadd` (its NaN rule, [`fadd`]).
    fn set_cylinder_radius(&mut self, r: f32) {
        self.cylinder_radius = st(ld(r));
        self.vertex_a[3] = st(fadd(ld(self.radius), ld(r)));
        self.vertex_b[3] = st(fadd(ld(r), ld(self.radius)));
    }

    /// `0x8C2370`: n = the axis B − A made unit; perp1 = n turned a quarter in the plane of its two largest lanes
    /// (the third zero), made unit; perp2 = n × perp1.
    fn preset_perpendiculars(&mut self) {
        let (a, b) = (self.vertex_a, self.vertex_b);
        let d: Vec4 = [0, 1, 2, 3].map(|k| st(fsub(ld(b[k]), ld(a[k]))));
        let inv = inverse_length(&d);
        let n: Vec4 = d.map(|v| st(fmul(ld(inv), ld(v))));
        let abs = [n[0].abs(), n[1].abs(), n[2].abs()];
        // `0x8C246F`: |nx| > |ny| keeps y as the smaller
        let (larger, smaller, smaller_abs) = if abs[0] > abs[1] { (0, 1, abs[1]) } else { (1, 0, abs[0]) };
        // `0x8C248D`: z is the second axis unless the smaller of x and y is above |z|
        let smaller = if smaller_abs > abs[2] { smaller } else { 2 };
        let mut p: Vec4 = [0.0; 4];
        p[larger] = n[smaller];
        p[smaller] = -n[larger];
        let inv = inverse_length(&p);
        self.perp1 = p.map(|v| st(fmul(ld(inv), ld(v))));
        let p = self.perp1;
        let (nx, ny, nz) = (ld(n[0]), ld(n[1]), ld(n[2]));
        // `0x8C2555` (y), `0x8C2563` (z), `0x8C2571` (x): each a difference of two products.
        self.perp2 = [
            st(fsub(fmul(ny, ld(p[2])), fmul(nz, ld(p[1])))),
            st(fsub(fmul(nz, ld(p[0])), fmul(ld(p[2]), nx))),
            st(fsub(fmul(nx, ld(p[1])), fmul(ny, ld(p[0])))),
            0.0,
        ];
    }

    /// The point of segment id `id` (support `0x8C2725`–`0x8C28EC`, convert `0x8C2924`–`0x8C2AE3`): the end A when
    /// bit 7 is set, else B, plus the cylinder radius times (perp2·s + perp1·c), where segment `id & 0xF` gives
    /// v = (k + 0.5)·step and w = √(1 − v²), bit 4 puts v in s (else in c), and bits 6 and 5 the signs of s and c.
    fn segment_point(&self, id: u32) -> Vec4 {
        let k = id & 0xF;
        // `0x8C2936`..`0x8C296D`: (k + ½) stored, times the step, stored; `0x8C2971`..`0x8C2988`: the root (`_CIsqrt`) of
        // 1 − v·v stored; a negative argument (k >= 3) gives the indefinite.
        let v = st(fmul(ld(st(fadd(f64::from(k), HALF))), ld(SEGMENT_STEP)));
        let w = st(fsqrt(st(fsub(1.0, fmul(ld(v), ld(v))))));
        let (mut s, mut c) = if id & 0x10 != 0 { (v, w) } else { (w, v) };
        if id >> 6 & 1 == 0 {
            s = -s;
        }
        if id >> 5 & 1 == 0 {
            c = -c;
        }
        let end = if id >> 7 & 1 != 0 { self.vertex_a } else { self.vertex_b };
        let r = ld(self.cylinder_radius);
        let mut out = [0.0f32; 4];
        for k in 0..4 {
            // `0x8C2A0A`..`0x8C2AE3`: perp1·c and perp2·s stored, their sum stored, times r stored, added to the end.
            let t1 = st(fmul(ld(self.perp1[k]), ld(c)));
            let t2 = st(fmul(ld(self.perp2[k]), ld(s)));
            let sum = st(fadd(ld(t2), ld(t1)));
            out[k] = st(fadd(ld(end[k]), ld(st(fmul(ld(sum), r)))));
        }
        out[3] = vertex_id_w(id);
        out
    }

    /// getAabb (slot 7, `0x8C3010`): the ends under `t` (A', B'), the axis made unit n, the extent on each lane
    /// f32(radius + tol) + f32(√(1.01 − n²)·cylinderRadius) (w: + n.w·cylinderRadius); min and max of the ends less and
    /// plus that.
    pub fn get_aabb(&self, t: &Transform, tolerance: f32) -> Aabb {
        let world = |v: &Vec4| -> Vec4 {
            let (x, y, z) = (ld(v[0]), ld(v[1]), ld(v[2]));
            let m = |i: usize| ld(t[i]);
            // `0x8C30A0`..`0x8C3121`: each lane a chain of products and sums kept on the x87 stack, stored once; the
            // x87 `fadd` and `fmul` keep the NaN of the larger significand.
            [
                st(fadd(fadd(fadd(fmul(y, m(4)), fmul(x, m(0))), fmul(z, m(8))), m(12))),
                st(fadd(fadd(fadd(fmul(m(5), y), fmul(m(1), x)), fmul(m(9), z)), m(13))),
                st(fadd(fadd(fadd(fmul(y, m(6)), fmul(x, m(2))), fmul(z, m(10))), m(14))),
                0.0,
            ]
        };
        let (b, a) = (world(&self.vertex_b), world(&self.vertex_a));
        // `0x8C312C`..`0x8C3158`: the axis B' − A', each lane stored.
        let axis: Vec4 = [0, 1, 2, 3].map(|k| st(fsub(ld(b[k]), ld(a[k]))));
        let inv = inverse_length(&axis);
        let n: Vec4 = axis.map(|v| st(fmul(ld(inv), ld(v))));
        let r = ld(self.cylinder_radius);
        // `0x8C31D2`..`0x8C323D`: 1.01 − n² stored, its root stored; `0x8C3241`..`0x8C326E`: times the radius, stored.
        let root = |k: usize| ld(st(fsqrt(st(fsub(AABB_ONE, fmul(ld(n[k]), ld(n[k])))))));
        let e: Vec4 = [st(fmul(r, root(0))), st(fmul(root(1), r)), st(fmul(root(2), r)), st(fmul(r, ld(n[3])))];
        // `0x8C3272`..`0x8C32A2`: radius + tolerance stored, then added to each extent.
        let pad = st(fadd(ld(self.radius), ld(tolerance)));
        let ext: Vec4 = [st(fadd(ld(pad), ld(e[0]))), st(fadd(ld(e[1]), ld(pad))), st(fadd(ld(e[2]), ld(pad))), st(fadd(ld(pad), ld(e[3])))];
        // `0x8C32AE`..: ties and unordered lanes take B'
        let lo: Vec4 = [0, 1, 2, 3].map(|k| if b[k] > a[k] { a[k] } else { b[k] });
        let hi: Vec4 = [0, 1, 2, 3].map(|k| if k == 0 { if a[k] > b[k] { a[k] } else { b[k] } } else if b[k] < a[k] { a[k] } else { b[k] });
        // `0x8C332F`..`0x8C3361` (`FSUBP`) and `0x8C33EA`..`0x8C3407` (`FADDP`, `FADD`).
        Aabb { min: [0, 1, 2, 3].map(|k| st(fsub(ld(lo[k]), ld(ext[k])))), max: [0, 1, 2, 3].map(|k| st(fadd(ld(ext[k]), ld(hi[k])))) }
    }
}

/// The reciprocal length `0x8C2370` and `0x8C3010` take of x, y, z: the squared length (y² + x²) + z² as a float;
/// 0 for 0 (`fucom; test ah, 0x44; jnp`), else 1 / f32(√).
fn inverse_length(v: &Vec4) -> f32 {
    let (x, y, z) = (ld(v[0]), ld(v[1]), ld(v[2]));
    let sq = st(fadd(fadd(fmul(y, y), fmul(x, x)), fmul(z, z)));
    if sq == 0.0 {
        0.0
    } else {
        st(fdiv(1.0, ld(st(fsqrt(sq)))))
    }
}

impl ConvexShape for CylinderShape {
    fn radius(&self) -> f32 {
        self.radius
    }

    /// `0x8C25B0`: c and s the direction along perp1 and perp2 made unit (c = 1, s = 0 within [`ON_AXIS`] of the
    /// axis); the segment k = round(f32(f32(scale·min(|c|, |s|)) − threshold) + 0.05); the id (dir·(B − A) ≤ 0) << 7 |
    /// (s ≥ 0) << 6 | (c ≥ 0) << 5 | (|c| ≥ |s|) << 4, plus k ([`Self::segment_point`]).
    fn support(&self, dir: &Vec4) -> Vec4 {
        let (a, b) = (self.vertex_a, self.vertex_b);
        let e = [0, 1, 2].map(|k| st(fsub(ld(b[k]), ld(a[k]))));
        let (p1, p2) = (self.perp1, self.perp2);
        let (dx, dy, dz) = (ld(dir[0]), ld(dir[1]), ld(dir[2]));
        // `0x8C25DF`..`0x8C260D`: c and s, each (y term + x term) + z term on the x87 stack, stored once.
        let mut c = st(fadd(fadd(fmul(ld(p1[1]), dy), fmul(ld(p1[0]), dx)), fmul(ld(p1[2]), dz)));
        let mut s = st(fadd(fadd(fmul(ld(p2[1]), dy), fmul(dx, ld(p2[0]))), fmul(ld(p2[2]), dz)));
        // `0x8C2611`..`0x8C2621`: s·s + c·c.
        let q = st(fadd(fmul(ld(s), ld(s)), fmul(ld(c), ld(c))));
        let s_positive = if q < ON_AXIS || q.is_nan() {
            (c, s) = (1.0, 0.0);
            true
        } else {
            // `0x8C263A`..`0x8C265D`: the root stored, 1 / root stored, times s and c stored.
            let inv = st(fdiv(1.0, ld(st(fsqrt(q)))));
            s = st(fmul(ld(inv), ld(s)));
            c = st(fmul(ld(inv), ld(c)));
            s >= 0.0
        };
        let c_positive = c >= 0.0;
        let (ac, as_) = (c.abs(), s.abs());
        let c_larger = ac >= as_;
        let m = if c_larger { as_ } else { ac };
        // `0x8C26E8`..`0x8C2700`: the dot with B − A.
        let dot = st(fadd(fadd(fmul(dy, ld(e[1])), fmul(dx, ld(e[0]))), fmul(dz, ld(e[2]))));
        let bits = u32::from(c_larger) | u32::from(c_positive) << 1 | u32::from(s_positive) << 2 | u32::from(dot <= 0.0) << 3;
        let round_up = round_up_threshold();
        // `0x8C2718`..`0x8C272E`: scale · m − threshold + 0.05, stored.
        let t = st(fadd(fsub(fmul(ld(SEGMENT_SCALE), ld(m)), ld(round_up)), SEGMENT_BIAS));
        let id = (bits << 4).wrapping_add(fistp(ld(t)) as u32);
        self.segment_point(id)
    }

    /// `0x8C2900`: each id's [`Self::segment_point`], w = bits(id | 0x3F000000).
    fn convert_vertex_ids(&self, ids: &[u16], out: &mut [Vec4]) {
        for (o, &id) in out[..ids.len()].iter_mut().zip(ids) {
            *o = self.segment_point(u32::from(id));
        }
    }

    fn num_support_vertices(&self) -> i32 {
        SUPPORT_VERTICES
    }
}

/// `f64 [0xB57FC8]`: 0.7071067690849304 (√½ as a float, widened), the scale of `0x8C2B70`'s corner offsets.
const SQRT_HALF: f64 = f64::from_bits(0x3FE6_A09E_6000_0000);
/// `f64 [0xB57FD0]`: 4.0.
const FOUR: f64 = 4.0;

/// `0x8C2F46`..`0x8C2F5C` and `0x8C2FD9`..`0x8C2FF1`: the round-up threshold word `[0xCDBC90]` after a constructor has
/// run: a word that is below 0 (−1 before the first constructor) becomes [`round_up_threshold`]; a word that is 0 or
/// above, or a NaN (`fcomp`, `test ah, 0x41`, `jnz`), is kept.
pub fn threshold_word_after_ctor(word: f32) -> f32 {
    if word < 0.0 {
        round_up_threshold()
    } else {
        word
    }
}

impl CylinderShape {
    /// The bare constructor `0x8C2FC0(init)`: the shape's header words (`+6` = 1, `+0xC` = 1 and then 3, the vtable
    /// `0xB57FE4`) and no field of the cylinder; the fields stay as the object held them, so the shape here is all zero.
    /// With `init` not 0 the round-up threshold word is brought up as the other constructor does
    /// ([`threshold_word_after_ctor`]); `threshold` is `[0xCDBC90]`.
    pub fn new_bare(init: u32, threshold: &mut f32) -> CylinderShape {
        if init != 0 {
            *threshold = threshold_word_after_ctor(*threshold);
        }
        CylinderShape { radius: 0.0, cylinder_radius: 0.0, base_radius_factor: 0.0, vertex_a: [0.0; 4], vertex_b: [0.0; 4], perp1: [0.0; 4], perp2: [0.0; 4] }
    }

    /// Slot 15 (`0x8C2B00`): the centre, each lane (A + B) stored, then times ½ and stored (lanes 0 to 2 as `FMUL ST1`,
    /// `FMUL ST0, ST1`, lane 3 as `FMUL m32`).
    pub fn centre(&self) -> Vec4 {
        let sum: Vec4 = [0, 1, 2, 3].map(|k| st(fadd(ld(self.vertex_a[k]), ld(self.vertex_b[k]))));
        [st(fmul(ld(sum[0]), HALF)), st(fmul(ld(sum[1]), HALF)), st(fmul(ld(sum[2]), HALF)), st(fmul(HALF, ld(sum[3])))]
    }

    /// Slot 11 (`0x8C2B50`): the end B (`+0x30`), each lane loaded and stored (a signalling NaN comes out quiet).
    pub fn first_vertex(&self) -> Vec4 {
        self.vertex_b.map(|x| st(ld(x)))
    }

    /// Slot 10 (`0x8C2B70`): the 18 collision spheres. With r the cylinder radius (stored), `4·r·r ≤ |B − A|²` (ordered)
    /// the end radius l0 = r·`+0x18` and l4 = r, else l0 = r and l4 = 0. Q = P1 + P2, T = P1 − P2 and m = l0·√½ scale
    /// Q and T (`m·Q`, `m·T`); U = l0·P1 and V = l0·P2. For each end E (A, then B) the eight points E + U, E + Q, E + V,
    /// E − T, E − U, E − Q, E − V, E + T, the first three and the last with w = radius + 0, the middle four radius − 0.
    /// Then the cross product X = P1 × P2: the points A + l4·X and B − l4·X, both with w = l4 + radius.
    pub fn collision_spheres(&self) -> [Vec4; 18] {
        let (a, b, p1, p2) = (self.vertex_a, self.vertex_b, self.perp1, self.perp2);
        let cr = st(ld(self.cylinder_radius));
        let mut l4 = 0.0f32;
        let mut l0 = cr;
        // `0x8C2B94`..`0x8C2BCD`: D = B − A and its squared length (y² + x²) + z².
        let d: [f32; 3] = [0, 1, 2].map(|k| st(fsub(ld(b[k]), ld(a[k]))));
        let (d0, d1, d2) = (ld(d[0]), ld(d[1]), ld(d[2]));
        let sq = st(fadd(fadd(fmul(d1, d1), fmul(d0, d0)), fmul(d2, d2)));
        // `0x8C2BD5`..`0x8C2BF3`: (r·4)·r against the squared length; the `jp` skips when it is above or unordered.
        if fmul(fmul(ld(cr), FOUR), ld(cr)) <= ld(sq) {
            l4 = st(ld(cr));
            l0 = st(fmul(ld(cr), ld(self.base_radius_factor)));
        }
        let q: [f32; 3] = [0, 1, 2].map(|k| st(fadd(ld(p2[k]), ld(p1[k]))));
        let m = ld(st(fmul(SQRT_HALF, ld(l0))));
        let q = [st(fmul(m, ld(q[0]))), st(fmul(ld(q[1]), m)), st(fmul(m, ld(q[2])))];
        let t: [f32; 3] = [0, 1, 2].map(|k| st(fsub(ld(p1[k]), ld(p2[k]))));
        let t = [st(fmul(m, ld(t[0]))), st(fmul(ld(t[1]), m)), st(fmul(m, ld(t[2])))];
        let l0v = ld(l0);
        let u = [st(fmul(ld(p1[0]), l0v)), st(fmul(ld(p1[1]), l0v)), st(fmul(ld(p1[2]), l0v))];
        let v = [st(fmul(ld(p2[0]), l0v)), st(fmul(ld(p2[1]), l0v)), st(fmul(l0v, ld(p2[2])))];
        let radius = st(ld(self.radius));
        let wm = st(fsub(ld(radius), 0.0));
        let wp = st(fadd(ld(radius), 0.0));
        let mut out = [[0.0f32; 4]; 18];
        for (half, e) in [a, b].into_iter().enumerate() {
            let (ex, ey, ez) = (ld(e[0]), ld(e[1]), ld(e[2]));
            let add = |o: &[f32; 3], w: f32| [st(fadd(ex, ld(o[0]))), st(fadd(ey, ld(o[1]))), st(fadd(ez, ld(o[2]))), w];
            let sub = |o: &[f32; 3], w: f32| [st(fsub(ex, ld(o[0]))), st(fsub(ey, ld(o[1]))), st(fsub(ez, ld(o[2]))), w];
            let ring = [add(&u, wp), add(&q, wp), add(&v, wp), sub(&t, wm), sub(&u, wm), sub(&q, wm), sub(&v, wm), add(&t, wp)];
            out[8 * half..8 * half + 8].copy_from_slice(&ring);
        }
        // `0x8C2E32`..`0x8C2E64`: X = P1 × P2.
        let cross = [
            st(fsub(fmul(ld(p1[1]), ld(p2[2])), fmul(ld(p1[2]), ld(p2[1])))),
            st(fsub(fmul(ld(p2[0]), ld(p1[2])), fmul(ld(p1[0]), ld(p2[2])))),
            st(fsub(fmul(ld(p1[0]), ld(p2[1])), fmul(ld(p2[0]), ld(p1[1])))),
        ];
        let w = st(fadd(ld(l4), ld(radius)));
        let l4v = ld(l4);
        out[16] = [st(fadd(fmul(ld(cross[0]), l4v), ld(a[0]))), st(fadd(fmul(ld(cross[1]), l4v), ld(a[1]))), st(fadd(fmul(ld(cross[2]), l4v), ld(a[2]))), w];
        let nl = ld(st(-l4v));
        out[17] = [st(fadd(fmul(ld(cross[0]), nl), ld(b[0]))), st(fadd(fmul(ld(cross[1]), nl), ld(b[1]))), st(fadd(fmul(ld(cross[2]), nl), ld(b[2]))), w];
        out
    }
}

/// Table gates against the exe's listing: every expected word is what the listing of `0x8C2F20`, `0x8C25B0`,
/// `0x8C2900` and `0x8C3010` left in memory when executed instruction by instruction (exact-rational x87 at precision
/// control 53, the statics from the flying-winch capture), never a transcription. Generator and run:
/// `handoff/parity/ws-dropzone1/d_cylinder_gate.py`; tables in `gate_data/cylinder/`.
#[cfg(test)]
mod tests {
    use super::*;

    /// `[0xCDBC90]` of the flying-winch and mid-mission captures (`0x3EFAE14E`) is what `0x8C2320` gives.
    #[test]
    fn the_round_up_threshold_is_the_captured_word() {
        assert_eq!(round_up_threshold().to_bits(), 0x3EFA_E14E);
    }

    fn rows(text: &str) -> Vec<(Vec<u32>, Vec<u32>)> {
        let hex = |s: &str| s.split_whitespace().map(|w| u32::from_str_radix(w, 16).unwrap_or_else(|e| panic!("{w}: {e}"))).collect::<Vec<u32>>();
        text.lines()
            .filter(|l| !l.starts_with('#') && !l.is_empty())
            .map(|l| {
                let (a, b) = l.split_once('|').unwrap_or_else(|| panic!("no | in {l}"));
                (hex(a), hex(b))
            })
            .collect()
    }

    fn v4(w: &[u32]) -> Vec4 {
        [0, 1, 2, 3].map(|k| f32::from_bits(w[k]))
    }

    /// The shape from its words `+0x10`..`+0x5C` (`+0x1C` is not the shape's).
    fn shape(w: &[u32]) -> CylinderShape {
        CylinderShape {
            radius: f32::from_bits(w[0]),
            cylinder_radius: f32::from_bits(w[1]),
            base_radius_factor: f32::from_bits(w[2]),
            vertex_a: v4(&w[4..]),
            vertex_b: v4(&w[8..]),
            perp1: v4(&w[12..]),
            perp2: v4(&w[16..]),
        }
    }

    fn bits(v: &[f32]) -> Vec<u32> {
        v.iter().map(|f| f.to_bits()).collect()
    }

    #[test]
    fn the_ctor_equals_the_executable() {
        let rows = rows(include_str!("gate_data/cylinder/cylinder_ctor.txt"));
        assert_eq!(rows.len(), 54);
        for (i, o) in rows {
            let s = CylinderShape::new(v4(&i), v4(&i[4..]), f32::from_bits(i[8]), f32::from_bits(i[9]));
            let mut want = o.clone();
            want[3] = 0;
            let got = [&[s.radius, s.cylinder_radius, s.base_radius_factor, 0.0][..], &s.vertex_a, &s.vertex_b, &s.perp1, &s.perp2].concat();
            assert_eq!(bits(&got), want, "ctor of {i:08x?}");
        }
    }

    #[test]
    fn the_support_equals_the_executable() {
        let rows = rows(include_str!("gate_data/cylinder/cylinder_support.txt"));
        assert_eq!(rows.len(), 1674);
        for (i, o) in rows {
            let got = shape(&i).support(&v4(&i[20..]));
            assert_eq!(bits(&got), o, "support of {i:08x?}");
        }
    }

    #[test]
    fn the_vertex_ids_equal_the_executable() {
        let rows = rows(include_str!("gate_data/cylinder/cylinder_convert.txt"));
        assert_eq!(rows.len(), 918);
        for (i, o) in rows {
            let mut out = [[0.0f32; 4]];
            shape(&i).convert_vertex_ids(&[i[20] as u16], &mut out);
            assert_eq!(bits(&out[0]), o, "vertex id of {i:08x?}");
        }
    }

    #[test]
    fn the_aabb_equals_the_executable() {
        let rows = rows(include_str!("gate_data/cylinder/cylinder_getaabb.txt"));
        assert_eq!(rows.len(), 324);
        for (i, o) in rows {
            let t: Transform = std::array::from_fn(|k| f32::from_bits(i[20 + k]));
            let a = shape(&i).get_aabb(&t, f32::from_bits(i[36]));
            assert_eq!(bits(&[a.min, a.max].concat()), o, "getAabb of {i:08x?}");
        }
    }
}

/// The exe's own bytes against the port's private items: `mercs2_probe fn-vectors` runs each exe function on the spec's
/// cases (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), and each test feeds the same inputs to the port's item and compares
/// every captured output bit for bit.
#[cfg(test)]
mod fn_vectors {
    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// The little-endian word at `off` of a captured buffer.
    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// The signalling-NaN rule (the coordinator's, BRIEF_LANE.md "Signalling NaNs"). The harness's emulator keeps a
    /// signalling NaN's bits through `fld m32`; a real x87 with the invalid exception masked quiets it at the load (Intel's
    /// manual, INFERRED, not run on hardware), and the port follows the processor. So on a row where a float input is a
    /// signalling NaN, the top fraction bit of every NaN float output is set on both sides before the comparison; every
    /// other row compares bit for bit.
    fn is_signalling(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 && bits & 0x0040_0000 == 0
    }

    /// The top fraction bit set on each NaN float at `offsets` of `buf` (the signalling-NaN rule, see [`is_signalling`]).
    fn quieted(buf: &[u8], offsets: &[usize]) -> Vec<u8> {
        let mut out = buf.to_vec();
        for &o in offsets {
            let b = word(buf, o);
            if b & 0x7F80_0000 == 0x7F80_0000 && b & 0x007F_FFFF != 0 {
                out[o..o + 4].copy_from_slice(&(b | 0x0040_0000).to_le_bytes());
            }
        }
        out
    }

    /// The `hkpCylinderShape` the object bytes hold: +0x10 radius, +0x14 cylinder radius, +0x18 the base factor, the
    /// ends at +0x20 and +0x30, the perpendiculars at +0x40 and +0x50 (the struct's own offsets, as its doc lines give).
    fn cylinder_of(b: &[u8]) -> CylinderShape {
        let f = |off: usize| f32::from_bits(word(b, off));
        let v = |off: usize| [f(off), f(off + 4), f(off + 8), f(off + 12)];
        CylinderShape {
            radius: f(0x10),
            cylinder_radius: f(0x14),
            base_radius_factor: f(0x18),
            vertex_a: v(0x20),
            vertex_b: v(0x30),
            perp1: v(0x40),
            perp2: v(0x50),
        }
    }

    /// `fn_008c2590_set_cylinder_radius`: `0x8C2590` (`+0x14` = r, and both ends' w = radius + r), against
    /// `CylinderShape::set_cylinder_radius` on all 292 rows. One path through the exe (no branch), so the edge rows (the
    /// signalling and payload NaNs, the infinities, −0) reach all of it.
    #[test]
    fn fn_008c2590_set_cylinder_radius() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/008c2590.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x008c2590"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert_eq!(v.cases.len(), 292);
        // the object's float fields: radius, cylinder radius, the two ends' w
        const FLOATS: [usize; 4] = [0x10, 0x14, 0x2C, 0x3C];
        let mut snan_rows = 0;
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let (inp, out) = (&c.inputs[0], &c.outputs[0]);
            let mut s = cylinder_of(inp);
            s.set_cylinder_radius(c.input_f32(1));
            // the exe writes three words of the object and nothing else
            let mut want = inp.clone();
            want[0x14..0x18].copy_from_slice(&s.cylinder_radius.to_le_bytes());
            want[0x2C..0x30].copy_from_slice(&s.vertex_a[3].to_le_bytes());
            want[0x3C..0x40].copy_from_slice(&s.vertex_b[3].to_le_bytes());
            let snan_row = FLOATS.iter().any(|&o| is_signalling(word(inp, o))) || is_signalling(word(&c.inputs[1], 0));
            let (got, expect) = if snan_row {
                snan_rows += 1;
                (quieted(out, &FLOATS), quieted(&want, &FLOATS))
            } else {
                (out.clone(), want)
            };
            assert_eq!(got, expect, "case {} whole object", c.index);
        }
        assert!(snan_rows > 0, "the signalling-NaN rule is exercised by some rows");
    }

    /// The 80-bit x87 register image (10 bytes, little-endian: 64-bit significand with its integer bit, then sign and
    /// 15-bit exponent) of a finite `f64`, exact. The comparison is on these bytes so that every captured bit counts (an
    /// f64 conversion of the captured image drops the low bits of the significand).
    fn f64_to_ext(x: f64) -> [u8; 10] {
        assert!(x.is_finite(), "a finite st0");
        let bits = x.to_bits();
        let sign = (bits >> 63) as u16;
        let e = ((bits >> 52) & 0x7FF) as i32;
        let frac = bits & 0x000F_FFFF_FFFF_FFFF;
        let (m, se) = if e == 0 {
            assert_eq!(frac, 0, "a normal number or zero");
            (0u64, sign << 15)
        } else {
            ((1u64 << 63) | (frac << 11), sign << 15 | (e - 1023 + 16383) as u16)
        };
        let mut out = [0u8; 10];
        out[0..8].copy_from_slice(&m.to_le_bytes());
        out[8..10].copy_from_slice(&se.to_le_bytes());
        out
    }

    /// `fn_008c2320_least_rounding_up`: `0x8C2320` on its two specs, each one case with no arguments. `008c2320.vec` runs on
    /// the image's constants: the search returns at the first f that rounds to 1, after the loop has gone round. The
    /// second spec pokes the end word `[0xB57FAC]` to 0.0 (its yaml says so; the test checks that line), so the first
    /// comparison takes the 1.0 branch. Together the two reach every branch of the exe.
    #[test]
    fn fn_008c2320_least_rounding_up() {
        let image = Vectors::parse(include_str!("../../tests/fn_vectors/008c2320.vec")).expect("vectors file parses");
        let poked = Vectors::parse(include_str!("../../tests/fn_vectors/008c2320_round_end0.vec")).expect("vectors file parses");
        let poke_yaml = include_str!("../../tests/fn_vectors/008c2320_round_end0.yaml");
        assert!(poke_yaml.contains("address: 0x00B57FAC, bytes: \"00000000\""), "the poked spec sets the end word to 0.0");
        for (v, end) in [(&image, ROUND_END), (&poked, 0.0f32)] {
            assert_eq!(v.header("function"), Some("0x008c2320"), "vectors file is for another function");
            assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
            assert_eq!(v.cases.len(), 1);
            for c in &v.cases {
                assert_eq!(c.end, End::Returned, "case {} returned", c.index);
                assert_eq!(f64_to_ext(search_least_rounding_up(end)).as_slice(), c.outputs[0].as_slice(), "st0 of case {}", c.index);
            }
        }
    }
}

/// Lane p2_physics_7: the exe's own bytes for `preset_perpendiculars` (`tests/fn_vectors/008c2370.vec`, run by
/// `mercs2_probe fn-vectors`), against the private method.
#[cfg(test)]
mod fn_vectors_p2_physics_7 {
    use super::CylinderShape;
    use crate::hkp::shape::ConvexShape;
    use mercs2_formats::fn_vectors::{End, Vectors};

    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// `0x8C2370` (`FUN_008c2370`, thiscall, `ret`): perp1 = `[this+0x40]`, perp2 = `[this+0x50]`, from the axis
    /// B − A (`[this+0x20]` and `[this+0x30]`). The whole block is compared: the exe writes nothing else.
    #[test]
    fn fn_008c2370_preset_perpendiculars() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/008c2370.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x008c2370"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert_eq!(v.cases.len(), 63);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let obj = &c.inputs[0];
            let f = |o: usize| f32::from_bits(word(obj, o));
            let lanes = |o: usize| [f(o), f(o + 4), f(o + 8), f(o + 12)];
            let mut s = CylinderShape {
                radius: f(0x10),
                cylinder_radius: f(0x14),
                base_radius_factor: f(0x18),
                vertex_a: lanes(0x20),
                vertex_b: lanes(0x30),
                perp1: [0.0; 4],
                perp2: [0.0; 4],
            };
            s.preset_perpendiculars();
            let mut want = obj.clone();
            for (base, perp) in [(0x40, s.perp1), (0x50, s.perp2)] {
                for (k, x) in perp.iter().enumerate() {
                    want[base + 4 * k..base + 4 * k + 4].copy_from_slice(&x.to_bits().to_le_bytes());
                }
            }
            assert_eq!(c.outputs[0], want, "case {} the block (perp1 at +0x40, perp2 at +0x50)", c.index);
        }
    }

    /// The signalling-NaN rule (BRIEF_LANE.md): a signalling NaN input's bits are kept by the emulator and quieted by a real
    /// x87 load (INFERRED); on such a row the top fraction bit of every NaN output word is set on both sides.
    fn is_signalling(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 && bits & 0x0040_0000 == 0
    }

    fn quieted_all(buf: &[u8]) -> Vec<u8> {
        let mut out = buf.to_vec();
        for o in (0..buf.len()).step_by(4) {
            let b = word(buf, o);
            if b & 0x7F80_0000 == 0x7F80_0000 && b & 0x007F_FFFF != 0 {
                out[o..o + 4].copy_from_slice(&(b | 0x0040_0000).to_le_bytes());
            }
        }
        out
    }

    /// The invalid-operation NaN (BRIEF_LANE.md): the exe's `0xFFC00000` and the port's `0x7FC00000` on the arm64 test
    /// machine are the same answer; any other pair is a difference.
    fn same_word(exe: u32, port: u32) -> bool {
        exe == port || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }

    /// `0x8C2900` (`FUN_008c2900`, thiscall, `ret 0xC`): for each of the `count` ids, the segment point (`segment_point`)
    /// in 16-byte lanes at `out`, w = bits(id | 0x3F000000). The exe takes `_CIsqrt(1 − v²)` for each id, and for an id with
    /// k = id & 0xF ≥ 3 that argument is negative: msvcr80's domain-error path (errno through the thread's FLS block, the
    /// spec's `thread:` key) runs as the dump holds it. Every row returns and is compared word by word; the bytes after
    /// `count·16` must still hold the harness's 0xCD fill (the exe writes nothing there).
    #[test]
    fn fn_008c2900_convert_vertex_ids() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/008c2900.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x008c2900"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert_eq!(v.cases.len(), 127);
        let (mut returned, mut domain_rows) = (0, 0);
        let mut differing: Vec<String> = Vec::new();
        for c in &v.cases {
            let count = c.input_u32(2) as usize;
            let ids: Vec<u16> = (0..count).map(|i| u16::from_le_bytes([c.inputs[1][2 * i], c.inputs[1][2 * i + 1]])).collect();
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            if ids.iter().any(|id| id & 0xF >= 3) {
                domain_rows += 1;
            }
            returned += 1;
            let obj = &c.inputs[0];
            let f = |o: usize| f32::from_bits(word(obj, o));
            let lanes = |o: usize| [f(o), f(o + 4), f(o + 8), f(o + 12)];
            let s = CylinderShape {
                radius: f(0x10),
                cylinder_radius: f(0x14),
                base_radius_factor: f(0x18),
                vertex_a: lanes(0x20),
                vertex_b: lanes(0x30),
                perp1: lanes(0x40),
                perp2: lanes(0x50),
            };
            let mut out = vec![[0.0f32; 4]; count];
            s.convert_vertex_ids(&ids, &mut out);
            let mut got_port = Vec::new();
            for lane in &out {
                for x in lane {
                    got_port.extend_from_slice(&x.to_bits().to_le_bytes());
                }
            }
            let exe = &c.outputs[0];
            let (written, tail) = exe.split_at(16 * count);
            assert!(tail.iter().all(|&b| b == 0xCD), "case {} the exe writes nothing past count·16 bytes", c.index);
            // the float inputs convert reads: the cylinder radius (+0x14) and all four lanes of A, B, perp1 and perp2
            let signalling = [0x14].into_iter().chain((0x20..0x60).step_by(4)).any(|o| is_signalling(word(obj, o)));
            let (exe_words, port_words) = if signalling {
                (quieted_all(written), quieted_all(&got_port))
            } else {
                (written.to_vec(), got_port)
            };
            assert_eq!(exe_words.len(), port_words.len());
            for o in (0..port_words.len()).step_by(4) {
                let (e, p) = (word(&exe_words, o), word(&port_words, o));
                if same_word(e, p) {
                    continue;
                }
                differing.push(format!("case {} word {} exe {e:#010x} port {p:#010x}", c.index, o / 4));
            }
        }
        // OPEN 0x8C2900: three rows whose perpendicular or B input is a signalling NaN (case 53 perp2.x 0xff803532, case 61
        // perp1.y 0x7f9416b2, case 70 B.x 0xff913cc2). The exe's `fmulp` of the loaded word with s or c (0x8C2A0A..0x8C2A2C)
        // meets the indefinite or its negation: the harness's emulator keeps the signalling NaN through `fld m32` and answers
        // the quiet one, while a processor quiets the loaded word and the larger significand wins (BRIEF_LANE.md), which is
        // the port's word (the same class as 0x9470B0). Every other word of every row is exact; these seven are asserted as
        // they are, so the test fails if any other word differs or any of these changes.
        let open = [
            "case 53 word 0 exe 0x7fc00000 port 0xffc03532",
            "case 53 word 8 exe 0x7fc00000 port 0xffc03532",
            "case 53 word 20 exe 0xffc00000 port 0xffc03532",
            "case 53 word 28 exe 0x7fc00000 port 0xffc03532",
            "case 61 word 5 exe 0xffc00000 port 0x7fd416b2",
            "case 70 word 0 exe 0x7fc00000 port 0xffd13cc2",
            "case 70 word 8 exe 0xffc00000 port 0xffd13cc2",
        ];
        assert_eq!(differing, open, "0x8C2900: the words that differ");
        assert_eq!(returned, 127, "rows compared in full");
        assert!(domain_rows > 100, "the vectors hold rows with an id on the domain-error path ({domain_rows})");
    }
}

/// Lane i1_physics_shapes: the exe's own bytes for the cylinder's slots 10, 11 and 15 and the bare constructor
/// (`tests/fn_vectors/008c2b70.vec`, `008c2b50.vec`, `008c2b00.vec`, `008c2fc0.vec`, run by `mercs2_probe fn-vectors`).
#[cfg(test)]
mod fn_vectors_i1_physics_shapes {
    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};

    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    fn is_snan(w: u32) -> bool {
        w & 0x7F80_0000 == 0x7F80_0000 && w & 0x007F_FFFF != 0 && w & 0x0040_0000 == 0
    }

    /// The two narrow NaN allowances of BRIEF_LANE.md. The harness's emulator keeps a signalling NaN's bits through `fld
    /// m32` and a real x87 quiets it at the load (INFERRED, Intel's manual): on a row with a signalling NaN input the
    /// top fraction bit of every NaN word is set on both sides. An invalid operation gives `0xFFC00000` on any x86
    /// processor and `0x7FC00000` on the arm64 machine the tests run on: exactly that pair compares equal.
    fn same(exe: u32, port: u32, snan_row: bool) -> bool {
        let quiet = |w: u32| if snan_row && w & 0x7F80_0000 == 0x7F80_0000 && w & 0x007F_FFFF != 0 { w | 0x0040_0000 } else { w };
        let (exe, port) = (quiet(exe), quiet(port));
        exe == port || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }

    fn lanes(b: &[u8], off: usize) -> Vec4 {
        [0, 1, 2, 3].map(|k| f32::from_bits(word(b, off + 4 * k)))
    }

    /// The shape the object block holds; a block shorter than 0x60 bytes (the specs of the slots that read less) is
    /// zero-filled past its end, which no lane read by the function under test reaches.
    fn shape_of(block: &[u8]) -> CylinderShape {
        let mut obj = block.to_vec();
        obj.resize(0x60, 0);
        let obj = obj.as_slice();
        CylinderShape {
            radius: f32::from_bits(word(obj, 0x10)),
            cylinder_radius: f32::from_bits(word(obj, 0x14)),
            base_radius_factor: f32::from_bits(word(obj, 0x18)),
            vertex_a: lanes(obj, 0x20),
            vertex_b: lanes(obj, 0x30),
            perp1: lanes(obj, 0x40),
            perp2: lanes(obj, 0x50),
        }
    }

    fn check(case: u32, exe: &[u8], port: &[Vec4], snan_row: bool) {
        assert_eq!(exe.len(), 16 * port.len(), "case {case}: output length");
        for (i, p) in port.iter().enumerate() {
            for (k, lane) in p.iter().enumerate() {
                let (e, g) = (word(exe, 16 * i + 4 * k), lane.to_bits());
                assert!(same(e, g, snan_row), "case {case}: point {i} lane {k}: exe {e:#010x}, port {g:#010x}");
            }
        }
    }

    /// `0x8C2B00` (slot 15): out = (A + B) · ½ per lane, on every row.
    #[test]
    fn fn_008c2b00_centre() {
        let v = load(include_str!("../../tests/fn_vectors/008c2b00.vec"), "0x008c2b00");
        assert_eq!(v.cases.len(), 309);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let obj = &c.inputs[0];
            let snan = (0x20..0x40).step_by(4).any(|o| is_snan(word(obj, o)));
            check(c.index, &c.outputs[1], &[shape_of(obj).centre()], snan);
        }
    }

    /// `0x8C2B50` (slot 11): out = B, each lane loaded and stored, on every row.
    #[test]
    fn fn_008c2b50_first_vertex() {
        let v = load(include_str!("../../tests/fn_vectors/008c2b50.vec"), "0x008c2b50");
        assert_eq!(v.cases.len(), 161);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let obj = &c.inputs[0];
            let snan = (0x30..0x40).step_by(4).any(|o| is_snan(word(obj, o)));
            check(c.index, &c.outputs[1], &[shape_of(obj).first_vertex()], snan);
        }
    }

    /// `0x8C2B70` (slot 10): the 18 collision spheres (0x120 bytes), on every row.
    #[test]
    fn fn_008c2b70_collision_spheres() {
        let v = load(include_str!("../../tests/fn_vectors/008c2b70.vec"), "0x008c2b70");
        assert_eq!(v.cases.len(), 421);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let obj = &c.inputs[0];
            // the floats it reads: radius, cylinder radius, factor, and x, y, z of A, B, P1, P2 (the w lanes only reach
            // words the last two stores overwrite)
            let read = [0x10, 0x14, 0x18].into_iter().chain([0x20, 0x30, 0x40, 0x50].into_iter().flat_map(|b| [b, b + 4, b + 8]));
            let snan = read.into_iter().any(|o| is_snan(word(obj, o)));
            let spheres = shape_of(obj).collision_spheres();
            check(c.index, &c.outputs[1], &spheres, snan);
        }
    }

    /// `0x8C2FC0`: the threshold word `[0xCDBC90]` after the call, on every row. The header words the exe writes into the
    /// object (`+6` = 1, `+0xC` = 3, the vtable `0xB57FE4`) are checked against the capture only: the port's shape has no field
    /// for them.
    #[test]
    fn fn_008c2fc0_new_bare_threshold_word() {
        let v = load(include_str!("../../tests/fn_vectors/008c2fc0.vec"), "0x008c2fc0");
        assert_eq!(v.cases.len(), 76);
        let (mut computed, mut kept) = (0, 0);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let obj = &c.outputs[1];
            assert_eq!(word(obj, 0), 0x00B5_7FE4, "case {}: the vtable word", c.index);
            assert_eq!(word(obj, 0xC), 3, "case {}: the shape type word", c.index);
            assert_eq!(u16::from_le_bytes([obj[6], obj[7]]), 1, "case {}: the +6 word", c.index);
            let before = f32::from_bits(word(&c.inputs[2], 0));
            let mut threshold = before;
            let shape = CylinderShape::new_bare(c.input_u32(1), &mut threshold);
            assert_eq!(shape.radius.to_bits(), 0);
            assert_eq!(threshold.to_bits(), word(&c.outputs[2], 0), "case {}: [0xCDBC90]", c.index);
            if threshold.to_bits() != before.to_bits() {
                computed += 1;
            } else {
                kept += 1;
            }
        }
        assert!(computed > 0 && kept > 0, "rows that compute ({computed}) and rows that keep ({kept}) both occur");
    }

    /// The rows of `exe` (16 bytes a point) that differ from `port`, with the first differing word of each.
    fn differing(case: u32, exe: &[u8], port: &[Vec4], snan_row: bool, rows: &mut Vec<(u32, String)>) {
        assert_eq!(exe.len(), 16 * port.len(), "case {case}: output length");
        for (i, p) in port.iter().enumerate() {
            for (k, lane) in p.iter().enumerate() {
                let (e, g) = (word(exe, 16 * i + 4 * k), lane.to_bits());
                if !same(e, g, snan_row) {
                    rows.push((case, format!("point {i} lane {k}: exe {e:#010x}, port {g:#010x}")));
                    return;
                }
            }
        }
    }

    /// `0x8C25B0` (slot 12, getSupportingVertex) on all 458 rows: every output word equal (the rows include infinite and
    /// NaN axes and perpendiculars, rows with two NaNs of different significands, the exe's `_CIsqrt` domain-error path and
    /// the signalling-NaN and invalid-operation allowances).
    #[test]
    fn fn_008c25b0_support() {
        let v = load(include_str!("../../tests/fn_vectors/008c25b0.vec"), "0x008c25b0");
        assert_eq!(v.cases.len(), 458);
        let mut rows = Vec::new();
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let (obj, dir) = (&c.inputs[0], &c.inputs[1]);
            let read = [0x14, 0x20, 0x24, 0x28, 0x30, 0x34, 0x38, 0x40, 0x44, 0x48, 0x50, 0x54, 0x58];
            let snan = read.into_iter().any(|o| is_snan(word(obj, o))) || (0..3).any(|k| is_snan(word(dir, 4 * k)));
            let d = [f32::from_bits(word(dir, 0)), f32::from_bits(word(dir, 4)), f32::from_bits(word(dir, 8)), 0.0];
            differing(c.index, &c.outputs[0], &[shape_of(obj).support(&d)], snan, &mut rows);
        }
        assert!(rows.is_empty(), "0x8C25B0: the rows where support differs: {rows:?}");
    }

    /// `0x8C3010` (slot 7, getAabb) on all 527 rows: every output word equal.
    #[test]
    fn fn_008c3010_get_aabb() {
        let v = load(include_str!("../../tests/fn_vectors/008c3010.vec"), "0x008c3010");
        assert_eq!(v.cases.len(), 527);
        let mut rows = Vec::new();
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let (obj, t) = (&c.inputs[0], &c.inputs[1]);
            let tol = f32::from_bits(c.input_u32(2));
            let read = [0x10, 0x14, 0x20, 0x24, 0x28, 0x30, 0x34, 0x38];
            let tr = [0, 1, 2, 4, 5, 6, 8, 9, 10, 12, 13, 14];
            let snan = read.into_iter().any(|o| is_snan(word(obj, o))) || tr.into_iter().any(|k| is_snan(word(t, 4 * k))) || is_snan(tol.to_bits());
            let mut tf = [0.0f32; 16];
            for (k, x) in tf.iter_mut().enumerate() {
                *x = f32::from_bits(word(t, 4 * k));
            }
            let aabb = shape_of(obj).get_aabb(&tf, tol);
            differing(c.index, &c.outputs[0], &[aabb.min, aabb.max], snan, &mut rows);
        }
        assert!(rows.is_empty(), "0x8C3010: the rows where get_aabb differs: {rows:?}");
    }

    /// `0x8C2F20` (the constructor) on all 347 rows of `8c2f20.vec`: the object's `+0x10`, `+0x14`, `+0x18`, `+0x20..+0x5F` and
    /// the global `[0xCDBC90]`, every word on every row (the rows with an axis end infinite in y make n = 0 · inf, the
    /// indefinite, at `0x8C2404`..`0x8C241B`, and `0x8C24BD`'s `fchs` flips it: `preset_perpendiculars` follows the x87 there).
    #[test]
    fn fn_008c2f20_new() {
        let v = load(include_str!("../../tests/fn_vectors/8c2f20.vec"), "0x008c2f20");
        assert_eq!(v.cases.len(), 347);
        let mut differing_words: Vec<(u32, usize)> = Vec::new();
        let (mut computed, mut kept) = (0, 0);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let (a, b) = (lanes(&c.inputs[1], 0), lanes(&c.inputs[2], 0));
            let (cyl, rad, cache) = (c.input_u32(3), c.input_u32(4), c.input_u32(5));
            let float_words = a.iter().chain(b.iter()).map(|x| x.to_bits()).chain([cyl, rad, cache]);
            let snan = float_words.into_iter().any(is_snan);
            let s = CylinderShape::new(a, b, f32::from_bits(cyl), f32::from_bits(rad));
            let obj = &c.outputs[1];
            let mut words: Vec<(usize, u32)> = vec![(0x10, s.radius.to_bits()), (0x14, s.cylinder_radius.to_bits()), (0x18, s.base_radius_factor.to_bits())];
            for (base, l) in [(0x20, s.vertex_a), (0x30, s.vertex_b), (0x40, s.perp1), (0x50, s.perp2)] {
                words.extend((0..4).map(|k| (base + 4 * k, l[k].to_bits())));
            }
            for (at, port) in words {
                if !same(word(obj, at), port, snan) {
                    differing_words.push((c.index, at));
                }
            }
            let mem = word(&c.outputs[2], 0);
            if f32::from_bits(cache) < 0.0 {
                assert_eq!(mem, threshold_word_after_ctor(f32::from_bits(cache)).to_bits(), "case {}: the global the exe computes", c.index);
                computed += 1;
            } else {
                assert_eq!(mem, threshold_word_after_ctor(f32::from_bits(cache)).to_bits(), "case {}: the global the exe keeps", c.index);
                kept += 1;
            }
        }
        assert!(differing_words.is_empty(), "0x8C2F20: (row, object offset) of the words that differ: {differing_words:?}");
        assert!(computed > 0 && kept > 0, "rows that compute the global ({computed}) and keep it ({kept}) both occur");
    }
}
