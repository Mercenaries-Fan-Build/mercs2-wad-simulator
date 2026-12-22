//! The GSK's penetration-depth subtree as pc-v10 runs it: `FUN_00941E10` and everything it calls. The
//! initial-simplex repair `FUN_00940F50` (with `FUN_00940E40`, `FUN_00940980`), the EPA driver
//! `FUN_00941C50` (with the polytope build `FUN_009423C0` / `FUN_00943A10` / `FUN_009434E0`, the
//! minimum face `FUN_009426A0`, the Minkowski support `FUN_00940820`, one expansion `FUN_009409F0`
//! with the horizon walk `FUN_00942630` / `FUN_00942570` / `FUN_00943660` and the new-face cone
//! `FUN_00943730`), the extraction `FUN_00940BC0` (with `FUN_009223C0`, `FUN_00943B30`,
//! `FUN_00944040`), the retry perturbation `FUN_009407B0`, and the direction-sampling fallback
//! `FUN_00944270` / `FUN_00944090`. The Havok monitor-stream records the entry writes
//! (`TlsGetValue`, `rdtsc` at `0x941E22`..`0x941E48`, `0x941ED6`..`0x941F03`) do no arithmetic and
//! are not part of this port.
//!
//! Sources: the notes repo's [`docs/reverse_engineer/havok_contact/n2/gsk/pd/pd_subtree.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n2/gsk/pd/pd_subtree.md),
//! `epa_growth.md`, `epa_horizon.md` and `epa_fallback.md` (and `gsk_core.md` §9), each function read
//! again in the listing of the unpacked exe at the addresses named below. Every x87 expression follows
//! [`super::x87`]; `FUN_0041BC80` is SSE scalar code and runs in plain `f32`.

use super::shape::{ConvexShape, Transform, Vec4};
use super::x87::{ld, st};

/// `f32 [0xBEAB40]` = bits `0x7F7FFFEE`: the horizon walk's initial minimum (`0x942657`) and the plane
/// distance of a removed face (`0x943705`).
const REMOVED_D: u32 = 0x7F7F_FFEE;
/// `f32 [0xB11AD8]` = bits `0xFF7FFFEE`: the fallback's initial best value (`0x94427C`).
const FALLBACK_INITIAL_BEST: u32 = 0xFF7F_FFEE;
/// `f32 [0xB5AA30]` = bits `0x33D6BF95` (1e-7): the horizon walk's initial tolerance (`0x942630`).
const HORIZON_TOL0: u32 = 0x33D6_BF95;
/// `f64 [0xB5AA08]` = `0x3E7AD7F2A0000000` (1e-7f widened): the tolerance raise of `0x942570`
/// (`0x9425E1`).
const HORIZON_TOL_RAISE: u64 = 0x3E7A_D7F2_A000_0000;
/// `f64 [0xB58930]` = `0x3F1A36E2E0000000` (1e-4f widened): the perturbation offset (`0x941D75`).
const PERTURB_OFFSET: u64 = 0x3F1A_36E2_E000_0000;
/// `f64 [0xB5AA40]` = `0x3F2A36E2E0000000` (2e-4f widened): the perturbation scale (`0x941D7B`).
const PERTURB_SCALE: u64 = 0x3F2A_36E2_E000_0000;
/// `f64 [0xB5AA38]` = 2⁻³¹: the LCG's integer to [0, 1) (`0x9407CA`).
const LCG_SCALE: u64 = 0x3E00_0000_0000_0000;
/// `imul eax, eax, 0x3E39B193` (`0x9407B1`).
const LCG_MUL: i32 = 0x3E39_B193;
/// `mov ecx, 0x3039` (`0x9407B7`).
const LCG_ADD: i32 = 0x3039;
/// `f64 [0xBEA968]` = +0.0: the w-lane subtrahend of `0x940962` and the w scale of every normal
/// (`0x9416FA`, `0x941805`, `0x94362D`, `0x943939`, `0x9444FF`).
const ZERO_F64: u64 = 0;
/// `f64 [0xBEAA68]` = 2⁻²³: the degenerate-triangle exit's bias (`0x941A7D`).
const DEGENERATE_BIAS: u64 = 0x3E80_0000_0000_0000;
/// `f32 [0xB11AD0]` = 0: the tetrahedron orientation threshold (`0x943AE7`).
const ORIENT_ZERO: f32 = 0.0;
/// `f64 [0xB5AB50]` = `0x3FEFAE1480000000` (0.99f widened): the fallback's step shrink (`0x94432E`).
const FALLBACK_SHRINK: u64 = 0x3FEF_AE14_8000_0000;
/// `f64 [0xBEA940]` = 0.5: the fallback's step halving (`0x944743`).
const FALLBACK_HALF: u64 = 0x3FE0_0000_0000_0000;
/// `f32 [0xB126E0]` = bits `0x3A83126F` (0.001): the fallback's last step (`0x944750`).
const FALLBACK_MIN_STEP: u32 = 0x3A83_126F;
/// `f64 [0xB5AB30]` = `0xBDDB7CDFC28AE400` (−(f32 1e-5)²): the extraction walk's edge test
/// (`0x943B41`).
const EDGE_K: u64 = 0xBDDB_7CDF_C28A_E400;
/// `f64 [0xB59C18]` = `0x3FECCCCCC0000000` (0.9f widened): the extraction walk's neighbour ratio
/// (`0x943C4B`).
const NEIGHBOUR_RATIO: u64 = 0x3FEC_CCCC_C000_0000;
/// `f32[4] [0xB132F0]` = 0: the point `0x9223C0` projects (`0x940C40`, `0x941B19`).
const ORIGIN: Vec4 = [0.0; 4];
/// `.data 0xBF65A0` (hkTransform identity, its getter `0x893A80`): the identity's rows, file values,
/// and the same words in the captures `20261103_new-game-first-mission-start`,
/// `20261021_chris-jacobs-flying-winch` and `20261021_chris-jacobs-mid-mission`. Row 1 is case 0's
/// fallback direction (`0x9412EA`), rows 0..2 are the fallback's axes (`0x94428F`).
const IDENTITY_ROWS: [[u32; 4]; 3] = [[0x3F80_0000, 0, 0, 0], [0, 0x3F80_0000, 0, 0], [0, 0, 0x3F80_0000, 0]];
/// The polytope's vertex records (`+0x20`, 0x40 bytes each, up to `+0xDE0`); `0x941CF4` stops at 55.
const MAX_VERTICES: usize = 55;
/// The polytope's face slots (`+0xF70`, 0x50 bytes each, to the end of `0x941C50`'s 0x2EC4-byte
/// frame) and the face budget of `0x940B5F` (`add edx, 0x64`).
const MAX_FACES: usize = 100;
/// `cmp eax, 0x14; jge` (`0x941D60`): the attempt that hands over to the fallback.
const MAX_ATTEMPTS: i32 = 20;
/// `cmp ebx, 0xA; jl` (`0x940C80`): the extraction's face count.
const EXTRACT_FACES: usize = 10;
/// `[0xB5AAA0]` u32[36]: the tetrahedron's face wiring (`0x943A10`), per face and half-edge (vertex
/// record, twin face, twin half-edge) — offsets 0x40·v, 0x50·f, 0x10·e in the table.
const TETRA_WIRING: [[(usize, usize, usize); 3]; 4] = [
    [(0, 2, 2), (2, 3, 0), (1, 1, 0)],
    [(0, 0, 2), (1, 3, 2), (3, 2, 0)],
    [(0, 1, 2), (3, 3, 1), (2, 0, 0)],
    [(1, 0, 1), (2, 2, 1), (3, 1, 1)],
];

/// One vertex record of the polytope (0x40 bytes): `+0x00` M = A − T(B), `+0x10` A's support (A
/// space), `+0x20` B's support (B space), `+0x30` the horizon link (a half-edge; 0 = none).
#[derive(Clone, Copy, Debug)]
struct Vrec {
    m: Vec4,
    a: Vec4,
    b: Vec4,
    link: Option<usize>,
}

/// A half-edge (16 bytes): `+0` origin vertex record, `+4` next, `+8` twin, `+0xC` face. Half-edge
/// `e` of face `f` is `3·f + e`.
#[derive(Clone, Copy, Debug)]
struct HalfEdge {
    vrec: usize,
    next: usize,
    twin: usize,
    face: usize,
}

/// A face (0x50 bytes): `+0x00` unit normal (w = scale·0), `+0x10`/`+0x20`/`+0x30` its half-edges,
/// `+0x40` the plane distance, `+0x44` the flag (0 unvisited, 1 visible, 2 not visible, 3 walked, 4
/// conflict).
#[derive(Clone, Copy, Debug)]
struct Face {
    n: Vec4,
    he: [HalfEdge; 3],
    d: f32,
    flag: i32,
}

/// The polytope (`0x941C50`'s local at `esp+0x20`): `+0x00` tol, `+0x04` minv, `+0x08` nv, `+0x0C`
/// the removed-face count, `+0x10` nf, `+0x20` the vertex records, `+0xDE0` the removed-face stack,
/// `+0xF70` the faces.
struct Poly {
    tol: f32,
    minv: f32,
    vrecs: Vec<Vrec>,
    removed: Vec<usize>,
    faces: Vec<Face>,
}

/// `+0x00` A's support along −d, `+0x10` B's support (B space), `+0x20` d.xyz of 0x944090's best record;
/// written on its first strictly greater value.
#[derive(Clone, Copy, Debug)]
struct BestPoints {
    sa: Vec4,
    sb: Vec4,
    d: [f32; 3],
}

/// 0x944270's best record (0x30 bytes at `G+0x90`): `+0x2C` the value (initialised), the rest on the
/// first update.
struct Best {
    val: f32,
    points: Option<BestPoints>,
}

impl Best {
    #[track_caller]
    fn points(&self) -> BestPoints {
        self.points.unwrap_or_else(|| {
            panic!("0x944270: the best record (+0x00..+0x2B) is read before any 0x944090 evaluation exceeded its initial value 0xFF7FFFEE (the exe reads stack garbage there)")
        })
    }
}

/// The context `0x941E10` builds on its stack.
struct Ctx<'s, 'v> {
    shape_a: &'s dyn ConvexShape,
    shape_b: &'s dyn ConvexShape,
    /// `+0x00`..`+0x3B` the copy of aTb (`0x41DE00`), translation perturbed by `0x941C50`; lane 15 is
    /// never read through here.
    t: Transform,
    /// `+0x3C` T.t.w: aTb's until the second perturbed attempt adds a never-written stack lane to it
    /// (`0x941DB9`), unknown from then on.
    t_w: Option<f32>,
    /// `+0x40`..`+0x4C` eps (four equal lanes).
    eps: f32,
    /// `+0x50` f32(eps·eps).
    eps2: f32,
    /// `+0x5C` the attempt counter.
    attempt: i32,
    /// `+0x60` A's vertex array.
    a: &'v mut [Vec4; 4],
    /// `+0x64` B's raw vertex array.
    b: &'v mut [Vec4; 4],
    /// `+0x68` M, the caller's Minkowski points (the caller reads them no more after the call:
    /// 0x9118D0 has no reference to its M at `esp+0x90`..`+0xCF` after `0x911D0F`).
    m: [Vec4; 4],
    /// `+0x6C` the simplex size, the switch selector of `0x940F50`.
    count: usize,
}

fn d3(p: &Vec4, q: &Vec4) -> [f32; 3] {
    [0, 1, 2].map(|k| st(ld(p[k]) - ld(q[k])))
}

fn d4(p: &Vec4, q: &Vec4) -> Vec4 {
    [0, 1, 2, 3].map(|k| st(ld(p[k]) - ld(q[k])))
}

/// `FUN_0041BC80` (SSE scalar; ecx = out, the matrix and the vector on the stack, `ret 8`): out[k] =
/// (m_k.z·v.z + m_k.y·v.y) + m_k.x·v.x for the three rows, every operation one f32 SSE operation (`mulss`, `addss`,
/// in that order), and out[3] = +0.0. The x87 control word plays no part.
#[doc(hidden)]
pub fn dot_rows(m: &[Vec4; 3], v: &[f32; 3]) -> [f32; 4] {
    let row = |r: &Vec4| (r[2] * v[2] + r[1] * v[1]) + r[0] * v[0];
    [row(&m[0]), row(&m[1]), row(&m[2]), 0.0]
}

/// `(y² + x²) + z²` of three f32 lanes, stored.
fn norm2(v: &[f32]) -> f32 {
    st((ld(v[1]) * ld(v[1]) + ld(v[0]) * ld(v[0])) + ld(v[2]) * ld(v[2]))
}

/// `_CIsqrt` (`0x9EE730` → MSVCR80 through `[0xB053AC]`): `fsqrt` of st0.
fn sqrt(x: f32) -> f64 {
    ld(x).sqrt()
}

/// The reciprocal length of the f32 squared length `q`: 0 when q is ordered-equal to 0 (`fucom; test
/// ah, 0x44; jnp`), else f32(1 / f32(sqrt q)).
fn inv_len(q: f32) -> f32 {
    if q == 0.0 {
        0.0
    } else {
        st(1.0 / ld(st(sqrt(q))))
    }
}

/// `n = (v0 − v1) × (v1 − v2)` as `0x9434E0` and `0x940F50` cases 3/4 build it, with p = v0 − v1,
/// q = v1 − v2: (f32(q.z·p.y − q.y·p.z), f32(p.z·q.x − q.z·p.x), f32(p.x·q.y − q.x·p.y)).
fn cross_pq(p: &[f32; 3], q: &[f32; 3]) -> [f32; 3] {
    [st(ld(q[2]) * ld(p[1]) - ld(q[1]) * ld(p[2])), st(ld(p[2]) * ld(q[0]) - ld(q[2]) * ld(p[0])), st(ld(p[0]) * ld(q[1]) - ld(q[0]) * ld(p[1]))]
}

/// The largest-two-components perpendicular of `0x9418EC`, `0x941550` and `0x944340`: big = 0 when
/// |e.x| > |e.y| (strict, so ties and NaN take 1), small the other; k = small when the smaller of
/// those two is above |e.z| (strict), else 2. u[big] = e[k], u[k] = −e[big], the other lanes `fill`.
fn perpendicular(e: &[f32], fill: f32) -> [f32; 4] {
    let (ax, ay, az) = (e[0].abs(), e[1].abs(), e[2].abs());
    let (big, small, m) = if ax > ay { (0, 1, ay) } else { (1, 0, ax) };
    let k = if m > az { small } else { 2 };
    let mut u = [fill; 4];
    u[big] = e[k];
    u[k] = -e[big];
    u
}

/// `FUN_009223C0` (cdecl P, a, b, c, out): the weights of a, b, c for the projection of P on the
/// triangle; the degenerate branch takes one edge's segment parameter.
fn barycentric(p: &Vec4, a: &Vec4, b: &Vec4, c: &Vec4) -> [f32; 3] {
    let u = d3(a, b);
    let v = d3(c, b);
    let uu = st((ld(u[0]) * ld(u[0]) + ld(u[1]) * ld(u[1])) + ld(u[2]) * ld(u[2]));
    let vv = st((ld(v[0]) * ld(v[0]) + ld(v[1]) * ld(v[1])) + ld(v[2]) * ld(v[2]));
    let uv = st((ld(v[1]) * ld(u[1]) + ld(v[0]) * ld(u[0])) + ld(v[2]) * ld(u[2]));
    let dd = st(ld(st(ld(vv) * ld(uu))) - ld(st(ld(uv) * ld(uv))));
    // 0x9224A1: `fcom D, 0; test ah, 0x41; jne` — the regular branch only on D > 0.
    if dd > 0.0 {
        let inv = st(1.0 / ld(dd));
        let w = d3(b, p);
        let uw = st((ld(u[0]) * ld(w[0]) + ld(u[1]) * ld(w[1])) + ld(u[2]) * ld(w[2]));
        let vw = st((ld(v[0]) * ld(w[0]) + ld(v[1]) * ld(w[1])) + ld(v[2]) * ld(w[2]));
        let s1 = st(ld(vw) * ld(uv) - ld(uw) * ld(vv));
        let s2 = st(ld(uw) * ld(uv) - ld(vw) * ld(uu));
        return [st(ld(s1) * ld(inv)), st(((ld(dd) - ld(s1)) - ld(s2)) * ld(inv)), st(ld(s2) * ld(inv))];
    }
    // 0x922579
    let q = d3(a, c);
    let qq = st((ld(q[0]) * ld(q[0]) + ld(q[1]) * ld(q[1])) + ld(q[2]) * ld(q[2]));
    let edge = |r: [f32; 3], e: &[f32; 3], len: f32| st(ld(st((ld(r[1]) * ld(e[1]) + ld(r[0]) * ld(e[0])) + ld(r[2]) * ld(e[2]))) / ld(len));
    // 0x9225C3: `fcom vv, uu; test ah, 0x41; jp` — taken on vv > uu or unordered.
    if vv > uu || vv.is_nan() || uu.is_nan() {
        // 0x9226D8: `fcom qq, vv; test ah, 1; jne` — taken on qq < vv or unordered.
        if qq < vv || qq.is_nan() || vv.is_nan() {
            // Path D 0x922748: edge b–c.
            let t = edge(d3(p, b), &v, vv);
            [0.0, st(1.0 - ld(t)), t]
        } else {
            // Path C 0x9226E4: edge c–a.
            let t = edge(d3(p, c), &q, qq);
            [t, 0.0, st(1.0 - ld(t))]
        }
    } else if uu > qq || qq.is_nan() {
        // Path B 0x92266D: edge a–b.
        let t = edge(d3(p, b), &u, uu);
        [t, st(1.0 - ld(t)), 0.0]
    } else if 0.0 < qq {
        // Path A 0x922606 (0x9225FD `fcom 0, qq; test ah, 5; jp`): edge c–a.
        let t = edge(d3(p, c), &q, qq);
        [t, 0.0, st(1.0 - ld(t))]
    } else {
        // 0x922661
        [0.0, 0.0, 0.0]
    }
}

/// The point of `0x940BC0` and `0x941AE5` from A's three vertices and the weights: lane l =
/// f32(A2[l]·b2 + f32(A1[l]·b1 + f32(A0[l]·b0))).
fn weighted(a: &[Vec4], w: &[f32; 3]) -> Vec4 {
    [0, 1, 2, 3].map(|l| {
        let p0 = st(ld(a[0][l]) * ld(w[0]));
        let p1 = st(ld(a[1][l]) * ld(w[1]) + ld(p0));
        st(ld(a[2][l]) * ld(w[2]) + ld(p1))
    })
}

impl Poly {
    fn he(&self, id: usize) -> &HalfEdge {
        &self.faces[id / 3].he[id % 3]
    }

    fn he_mut(&mut self, id: usize) -> &mut HalfEdge {
        &mut self.faces[id / 3].he[id % 3]
    }

    fn vrec_of(&self, he: usize) -> &Vrec {
        &self.vrecs[self.he(he).vrec]
    }

    /// `FUN_009423C0` (thiscall poly; A, B, M): vertex records 0..3 from the arrays (links 0), nv = 4,
    /// then `FUN_00943A10`, then the removed count 0.
    fn from_tetra(a: &[Vec4; 4], b: &[Vec4; 4], m: &[Vec4; 4]) -> Poly {
        let vrecs = (0..4).map(|i| Vrec { m: m[i], a: a[i], b: b[i], link: None }).collect();
        let mut p = Poly { tol: 0.0, minv: 0.0, vrecs, removed: Vec::with_capacity(MAX_FACES), faces: Vec::with_capacity(MAX_FACES) };
        p.wire_tetra();
        p
    }

    /// `FUN_00943A10`: four faces wired from `[0xB5AAA0]` (nf = 4, flags 0), face 3's plane; when
    /// f32(n₃·(v0 − v1)) > 0 vertex records 0 and 1 trade places in every half-edge (`0x943AF4`); then
    /// the planes of faces 0..3.
    fn wire_tetra(&mut self) {
        for (f, row) in TETRA_WIRING.iter().enumerate() {
            let he = [0, 1, 2].map(|e| HalfEdge { vrec: row[e].0, next: 3 * f + (e + 1) % 3, twin: 3 * row[e].1 + row[e].2, face: f });
            self.faces.push(Face { n: [0.0; 4], he, d: 0.0, flag: 0 });
        }
        self.plane(3);
        let w = d3(&self.vrecs[0].m, &self.vrecs[1].m);
        let n = self.faces[3].n;
        let s = st((ld(n[1]) * ld(w[1]) + ld(n[0]) * ld(w[0])) + ld(n[2]) * ld(w[2]));
        // 0x943AE7: `fcomp s, 0; test ah, 0x41; jne` keeps the wiring unless s > 0.
        if s > ORIENT_ZERO {
            for f in &mut self.faces {
                for h in &mut f.he {
                    h.vrec = match h.vrec {
                        0 => 1,
                        1 => 0,
                        v => v,
                    };
                }
            }
        }
        for f in 0..4 {
            self.plane(f);
        }
    }

    /// `FUN_009434E0` (thiscall face): n = (v0 − v1) × (v1 − v2) of the half-edges' origins, scaled
    /// by 0 (|n|² = 0) or f32(1/f32(sqrt)), n.w = f32(s·0); d = f32((n.y·v0.y + n.x·v0.x) + n.z·v0.z).
    fn plane(&mut self, f: usize) {
        let [v0, v1, v2] = [0, 1, 2].map(|e| self.vrecs[self.faces[f].he[e].vrec].m);
        let n = cross_pq(&d3(&v0, &v1), &d3(&v1, &v2));
        let s = inv_len(st((ld(n[0]) * ld(n[0]) + ld(n[1]) * ld(n[1])) + ld(n[2]) * ld(n[2])));
        let n = [st(ld(n[0]) * ld(s)), st(ld(n[1]) * ld(s)), st(ld(n[2]) * ld(s)), st(ld(s) * f64::from_bits(ZERO_F64))];
        let face = &mut self.faces[f];
        face.n = n;
        face.d = st((ld(n[1]) * ld(v0[1]) + ld(n[0]) * ld(v0[0])) + ld(n[2]) * ld(v0[2]));
    }

    /// `FUN_009426A0`: the first face of minimum d over faces 0..nf (`best > cand` strict).
    fn min_face(&self) -> usize {
        let mut best = 0;
        for f in 1..self.faces.len() {
            if self.faces[best].d > self.faces[f].d {
                best = f;
            }
        }
        best
    }

    /// `0x941CB4`..`0x941CCC` / `0x941D06`..`0x941D18`: the next vertex record (nv += 1, link 0).
    fn alloc_vrec(&mut self, v: Vrec) -> usize {
        if self.vrecs.len() >= MAX_VERTICES {
            panic!("0x941C50: a vertex record past the polytope's {MAX_VERTICES}");
        }
        self.vrecs.push(Vrec { link: None, ..v });
        self.vrecs.len() - 1
    }

    /// `FUN_00942570` (thiscall face; v, poly, &minv): 1 when v lies above the face by more than tol
    /// (minv lowered to that distance), else 2 with tol raised to f32(dist + 1e-7) when that is larger;
    /// 4 when minv ≤ tol afterwards.
    fn visible(&mut self, f: usize, v: usize) -> i32 {
        let v0 = self.vrec_of(3 * f).m;
        let w = d3(&self.vrecs[v].m, &v0);
        let n = self.faces[f].n;
        let dist = st((ld(n[1]) * ld(w[1]) + ld(n[0]) * ld(w[0])) + ld(n[2]) * ld(w[2]));
        let mut code = 1;
        // 0x9425C9: `fcomp tol, dist; test ah, 5; jp` — visible only on tol < dist.
        if self.tol < dist {
            // 0x9425D4: `fcomp minv, dist; test ah, 0x41; jne`.
            if self.minv > dist {
                self.minv = dist;
            }
        } else {
            let t9 = ld(dist) + f64::from_bits(HORIZON_TOL_RAISE);
            // 0x9425E9: `fcomp tol, t9; test ah, 5; jp`.
            if ld(self.tol) < t9 {
                self.tol = st(t9);
            }
            code = 2;
        }
        // 0x94260A: `fld tol; fld minv; fcompp; test ah, 0x41; jnp` — 4 on minv ≤ tol.
        if self.minv <= self.tol {
            return 4;
        }
        code
    }

    /// `FUN_00942630` (thiscall poly; seed, v, &cnt, &list): the horizon of v seen from the seed face;
    /// 0 when the walk completed, 2 when the seed is not visible or a conflict was met.
    fn horizon(&mut self, seed: usize, v: usize, cnt: &mut i32, list: &mut Option<usize>) -> i32 {
        *list = None;
        *cnt = 0;
        self.tol = f32::from_bits(HORIZON_TOL0);
        self.minv = f32::from_bits(REMOVED_D);
        let rc = self.visible(seed, v);
        self.faces[seed].flag = rc;
        if rc != 1 {
            return 2;
        }
        self.flood(seed, v, cnt, list)
    }

    /// `FUN_00943660` (thiscall poly; f, v, &cnt, &list): the depth-first visibility flood across the
    /// twins of f's edges; records each horizon half-edge (link of its origin, count, last one in
    /// list); removes f (d = `0x7F7FFFEE`, pushed on the removed stack) on every exit; 0, or 2 on a
    /// conflict.
    fn flood(&mut self, f: usize, v: usize, cnt: &mut i32, list: &mut Option<usize>) -> i32 {
        let mut ret = 0;
        for i in 0..3 {
            let h = self.faces[f].he[i].twin;
            let g = self.he(h).face;
            let mut fl = self.faces[g].flag;
            if fl == 0 {
                fl = self.visible(g, v);
                self.faces[g].flag = fl;
                if fl == 1 {
                    ret = self.flood(g, v, cnt, list);
                    if ret == 2 {
                        break;
                    }
                    continue;
                }
                if fl == 4 {
                    ret = 2;
                    break;
                }
            }
            if fl == 2 {
                let o = self.he(h).vrec;
                self.vrecs[o].link = Some(h);
                *cnt += 1;
                *list = Some(h);
            }
        }
        self.faces[f].d = f32::from_bits(REMOVED_D);
        if self.removed.len() >= MAX_FACES {
            panic!("0x943712: the removed-face stack is full ({MAX_FACES})");
        }
        self.removed.push(f);
        ret
    }

    /// `FUN_00943730` (thiscall poly; cnt, h0, v): one new face per horizon edge, walking the vertex
    /// links from h0; slots from the removed stack (LIFO), then fresh ones. 0 when the walk closes on
    /// h0, 2 on a missing link, a zero-area face or an open walk.
    fn cone(&mut self, cnt: i32, h0: Option<usize>, v: usize) -> i32 {
        let mut newf: Vec<usize> = Vec::with_capacity(MAX_FACES);
        if cnt != 0 {
            let mut c = cnt;
            // 0x943759..0x943775
            while let Some(f) = self.removed.pop() {
                newf.push(f);
                c -= 1;
                if c == 0 {
                    break;
                }
            }
            // 0x943777..0x9437A6
            for _ in 0..c.max(0) {
                if self.faces.len() >= MAX_FACES {
                    panic!("0x943790: a new face past the polytope's {MAX_FACES} slots");
                }
                newf.push(self.faces.len());
                // A fresh slot: the loop below writes its n, d and half-edges; the tail (or, on a
                // failure exit, the rebuild of the next attempt) its flag.
                self.faces.push(Face { n: [0.0; 4], he: [HalfEdge { vrec: 0, next: 0, twin: 0, face: 0 }; 3], d: 0.0, flag: 0 });
            }
        }
        let mut h = h0;
        for k in 0..cnt.max(0) as usize {
            // 0x9437BB: `test ebx, ebx; je 0x9439F7`.
            let Some(hh) = h else {
                return 2;
            };
            let f = newf[k];
            let nf = if k + 1 < cnt as usize { newf[k + 1] } else { newf[0] };
            let a = self.he(self.he(hh).next).vrec;
            let b = self.he(hh).vrec;
            let (e0, e1, e2) = (3 * f, 3 * f + 1, 3 * f + 2);
            {
                let face = &mut self.faces[f];
                let he1_twin = face.he[1].twin;
                face.he[0] = HalfEdge { vrec: a, next: e1, twin: hh, face: f };
                face.he[1] = HalfEdge { vrec: b, next: e2, twin: he1_twin, face: f };
                face.he[2] = HalfEdge { vrec: v, next: e0, twin: 3 * nf + 1, face: f };
            }
            self.he_mut(hh).twin = e0;
            self.he_mut(3 * nf + 1).twin = e2;
            // 0x94382A..0x94397A: the plane, 0x9434E0's arithmetic with no zero scale.
            let (am, bm, cm) = (self.vrecs[a].m, self.vrecs[b].m, self.vrecs[v].m);
            let n = cross_pq(&d3(&am, &bm), &d3(&bm, &cm));
            let l = st((ld(n[0]) * ld(n[0]) + ld(n[1]) * ld(n[1])) + ld(n[2]) * ld(n[2]));
            // 0x9438DB: `fucom; test ah, 0x44; jnp 0x9439F5`.
            if l == 0.0 {
                return 2;
            }
            let s = st(1.0 / ld(st(sqrt(l))));
            let n = [st(ld(s) * ld(n[0])), st(ld(s) * ld(n[1])), st(ld(s) * ld(n[2])), st(ld(s) * f64::from_bits(ZERO_F64))];
            let face = &mut self.faces[f];
            face.d = st((ld(am[1]) * ld(n[1]) + ld(am[0]) * ld(n[0])) + ld(n[2]) * ld(am[2]));
            face.n = n;
            // 0x94397D..0x943985
            let nxt = self.he(self.he(hh).next).vrec;
            h = self.vrecs[nxt].link;
            self.vrecs[nxt].link = None;
        }
        // 0x9439A2..0x9439DF
        self.clear();
        if h0 != h {
            2
        } else {
            0
        }
    }

    /// `FUN_00944040`: face flags 0 over 0..nf, vertex links 0 over 0..nv.
    fn clear(&mut self) {
        for f in &mut self.faces {
            f.flag = 0;
        }
        for v in &mut self.vrecs {
            v.link = None;
        }
    }

    /// `FUN_00943B30` (thiscall poly; S): from S, cross the first edge the origin lies outside of by
    /// more than 1e-5 into a neighbour whose d is not below 0.9·S.d (when S.d > 0); stop on a face
    /// with no such edge or on re-entering a walked face.
    fn next_face(&mut self, s: usize) -> usize {
        self.clear();
        let k = f64::from_bits(EDGE_K);
        let mut cur = s;
        let mut skip: Option<usize> = None;
        let mut done = false;
        loop {
            if done {
                return cur;
            }
            self.faces[cur].flag = 3;
            let mut next = None;
            for i in 0..3 {
                let he = 3 * cur + i;
                if skip == Some(he) {
                    continue;
                }
                let p0 = self.vrec_of(he).m;
                let p1 = self.vrec_of(self.he(he).next).m;
                let e = d3(&p1, &p0);
                let n = self.faces[cur].n;
                let c = [st(ld(e[1]) * ld(n[2]) - ld(n[1]) * ld(e[2])), st(ld(n[0]) * ld(e[2]) - ld(e[0]) * ld(n[2])), st(ld(n[1]) * ld(e[0]) - ld(n[0]) * ld(e[1]))];
                let q = st((ld(c[0]) * ld(p0[0]) + ld(c[1]) * ld(p0[1])) + ld(p0[2]) * ld(c[2]));
                let sq = ld(q) * ld(q.abs());
                let l = st((ld(e[0]) * ld(e[0]) + ld(e[1]) * ld(e[1])) + ld(e[2]) * ld(e[2]));
                let r = st(ld(l) * k);
                // 0x943C26: `fcompp r, sq; test ah, 0x41; jne` skips unless r > sq.
                if !(ld(r) > sq) {
                    continue;
                }
                let g = self.he(self.he(he).twin).face;
                // 0x943C38 / 0x943C51: with 0 < S.d, a neighbour below 0.9·S.d is passed over.
                let sd = self.faces[s].d;
                if 0.0 < sd && ld(sd) * f64::from_bits(NEIGHBOUR_RATIO) > ld(self.faces[g].d) {
                    continue;
                }
                next = Some((g, self.he(he).twin));
                break;
            }
            match next {
                Some((g, twin)) => {
                    done = self.faces[g].flag == 3;
                    skip = Some(twin);
                    cur = g;
                }
                None => return cur,
            }
        }
    }
}

impl Ctx<'_, '_> {
    /// `FUN_00940820` (thiscall ctx; dir, vrec): A's support along dir, B's along Rᵀ(−dir) (w 0), and
    /// M = A − (R·B + t) with M.w = f32(A.w − 0.0).
    fn support(&self, dir: &Vec4) -> Vrec {
        let t = &self.t;
        let a = self.shape_a.support(dir);
        let nd = [-dir[0], -dir[1], -dir[2]];
        let col = |c: usize| st((ld(t[4 * c]) * ld(nd[0]) + ld(nd[1]) * ld(t[4 * c + 1])) + ld(nd[2]) * ld(t[4 * c + 2]));
        let db = [col(0), col(1), col(2), 0.0];
        let b = self.shape_b.support(&db);
        let pb = [0, 1, 2].map(|r| st(((ld(t[r]) * ld(b[0]) + ld(t[4 + r]) * ld(b[1])) + ld(t[8 + r]) * ld(b[2])) + ld(t[12 + r])));
        let m = [st(ld(a[0]) - ld(pb[0])), st(ld(a[1]) - ld(pb[1])), st(ld(a[2]) - ld(pb[2])), st(ld(a[3]) - f64::from_bits(ZERO_F64))];
        Vrec { m, a, b, link: None }
    }

    /// `FUN_00940980` (thiscall ctx; vrec): M[count], A[count], B[count] = the record's, count += 1.
    fn append(&mut self, v: &Vrec) {
        let k = self.count;
        if k >= 4 {
            panic!("0x940980: an append at index {k}, past the simplex arrays' four slots");
        }
        self.m[k] = v.m;
        self.a[k] = v.a;
        self.b[k] = v.b;
        self.count = k + 1;
    }

    /// `FUN_00940E40` (thiscall ctx; dir, ref, vrec, &dist): the supports along dir and −dir; the one
    /// farther along its own probe from ref (ties keep +dir), with that distance.
    fn best_of_both(&self, dir: &Vec4, r: &Vec4) -> (Vrec, f32) {
        let nd = [-dir[0], -dir[1], -dir[2], -dir[3]];
        let l = self.support(dir);
        let v = self.support(&nd);
        let w = d3(&l.m, r);
        let d1 = st((ld(dir[1]) * ld(w[1]) + ld(dir[0]) * ld(w[0])) + ld(dir[2]) * ld(w[2]));
        let w = d3(&v.m, r);
        let d2 = st((ld(w[1]) * ld(nd[1]) + ld(w[0]) * ld(nd[0])) + ld(w[2]) * ld(nd[2]));
        // 0x940F12: `fcom d2, d1; test ah, 0x41; jp` — −dir on d2 > d1 or unordered.
        if d2 > d1 || d2.is_nan() || d1.is_nan() {
            (v, d2)
        } else {
            // 0x42C800 copies +0x00..+0x33; its +0x30 lane (a stale stack word of 0x940E40) is never
            // read: 0x940980 takes +0x00..+0x2F only.
            (l, d1)
        }
    }

    /// `FUN_00940F50` (thiscall ctx; out, &res): the simplex repair and growth state machine on the
    /// count, jump table `0x941C34`. Answers 0 (res 0: a tetrahedron, ready for the polytope) or 1
    /// (res 0: `out` written by an exit; res 3: no progress).
    fn simplex(&mut self, out: &mut [f32; 9], res: &mut i32) -> i32 {
        // ebx: the highest level already grown from.
        let mut level: i32 = -1;
        // 0x940F66: `cmp eax, 4; ja 0x941C1C`.
        if self.count > 4 {
            *res = 3;
            return 1;
        }
        let mut state = self.count;
        loop {
            if state == 4 {
                let p = self.m;
                let n = cross_pq(&d3(&p[0], &p[1]), &d3(&p[1], &p[2]));
                let w = d3(&p[3], &p[0]);
                let d = st((ld(w[1]) * ld(n[1]) + ld(w[0]) * ld(n[0])) + ld(w[2]) * ld(n[2]));
                let le = st(ld(norm2(&n)) * ld(self.eps2));
                // 0x9410AF: `fcompp f32(L·eps2), d·d; test ah, 1; jne 0x941C06` — on lt or unordered.
                let dd = ld(d) * ld(d);
                if ld(le) < dd || le.is_nan() || dd.is_nan() {
                    *res = 0;
                    return 0;
                }
                if level >= 3 {
                    // 0x941BED
                    *res = 3;
                    return 1;
                }
                self.count = 3;
                state = 3;
            } else if state == 3 {
                let p = self.m;
                let n = cross_pq(&d3(&p[0], &p[1]), &d3(&p[1], &p[2]));
                let q = norm2(&n);
                // 0x9411A8: `fucomp q, 0; test ah, 0x44; jp 0x941766` — growth unless q == 0.
                if q != 0.0 {
                    if self.grow_triangle(n, out) {
                        *res = 0;
                        return 1;
                    }
                    level = 3;
                    state = 4;
                } else if level >= 2 {
                    self.degenerate_exit(out);
                    *res = 0;
                    return 1;
                } else {
                    self.count = 2;
                    state = 2;
                }
            } else if state == 2 {
                let l2 = norm2(&d3(&self.m[0], &self.m[1]));
                // 0x941224: `fcompp eps2, L2; test ah, 1; jne 0x9414DD` — on lt or unordered.
                if self.eps2 < l2 || l2.is_nan() {
                    self.grow_segment();
                    level = 2;
                    state = 3;
                } else if level >= 1 {
                    // 0x9418DA
                    *res = 3;
                    return 1;
                } else {
                    self.count = 1;
                    state = 1;
                }
            } else if state == 1 {
                let l = norm2(&self.m[0]);
                // 0x94126D: `fcompp eps2, |p0|²; test ah, 1; jne 0x94137E`.
                if self.eps2 < l || l.is_nan() {
                    self.grow_point();
                    level = 1;
                    state = 2;
                } else if level >= 0 {
                    // 0x941C1C
                    *res = 3;
                    return 1;
                } else {
                    self.count = 0;
                    state = 0;
                }
            } else {
                let t = &self.t;
                // 0x94128D..0x9412B6: dir = −T.t (four lanes; T.t.w unknown once perturbed twice).
                let mut dir = [-t[12], -t[13], -t[14], 0.0];
                let mut dir_w = self.t_w.map(|w| -w);
                let lt = norm2(&t[12..15]);
                // 0x9412E1: `fcompp eps2, |t|²; test ah, 1; jne 0x94131E` keeps −T.t on lt or
                // unordered, else the identity's row 1.
                if !(self.eps2 < lt || lt.is_nan()) {
                    let row = IDENTITY_ROWS[1].map(f32::from_bits);
                    dir = row;
                    dir_w = Some(row[3]);
                }
                // No support reads dir.w (the hull `0x8BAF45`..`0x8BAF5B` and the triangle
                // `0x8AB12D`..`0x8AB13E` load x, y, z only), so an unknown lane is passed as NaN.
                dir[3] = dir_w.unwrap_or(f32::NAN);
                let v = self.support(&dir);
                self.append(&v);
                let l = norm2(&self.m[0]);
                // 0x94136A: `fcompp eps2, |p0|²; test ah, 1; je 0x94183E` — on eq or gt.
                if self.eps2 >= l {
                    // 0x94183E: the separated exit.
                    // 0x94189B: out.n.w = −T.t.w. From the second attempt T.t.w holds the never-written
                    // stack lane 0x941C50 adds at 0x941DB9, so it is carried as NaN: its only reader,
                    // 0x9118D0, copies it into the GSK's n.w (0x911FF0), which FINISH scales and then
                    // overwrites with the distance (0x9138C8, 0x9138CD) before anything reads it.
                    let nw = dir_w.unwrap_or(f32::NAN);
                    out[8] = st(sqrt(l));
                    out[0..3].copy_from_slice(&dir[0..3]);
                    out[3] = nw;
                    out[4..8].copy_from_slice(&v.a);
                    *res = 0;
                    return 1;
                }
                level = 0;
                state = 1;
            }
        }
    }

    /// `0x94137E`..`0x9414D8`: the supports along +p0 and −p0; the one farther from p0 (the second on
    /// a greater or unordered squared distance) is appended.
    fn grow_point(&mut self) {
        let p0 = self.m[0];
        let v1 = self.support(&p0);
        let e1 = d3(&v1.m, &p0);
        let v2 = self.support(&[-p0[0], -p0[1], -p0[2], -p0[3]]);
        let e2 = d3(&v2.m, &p0);
        let (l1, l2) = (norm2(&e1), norm2(&e2));
        // 0x9414A8: `fcompp l2, l1; test ah, 0x41; jp 0x9414C7`.
        if l2 > l1 || l2.is_nan() || l1.is_nan() {
            self.append(&v2);
        } else {
            self.append(&v1);
        }
    }

    /// `0x9414DD`..`0x941761` (`epa_growth.md` §1): u ⟂ e = p0 − p1 from its two largest lanes, c = e ×
    /// u, both normalised; the better of ±u and ±c by `0x940E40` is appended (c's on d2 ≥ d1 or
    /// unordered).
    fn grow_segment(&mut self) {
        let (p0, p1) = (self.m[0], self.m[1]);
        let e = d3(&p0, &p1);
        let u = perpendicular(&e, 0.0);
        let c = [st(ld(e[1]) * ld(u[2]) - ld(u[1]) * ld(e[2])), st(ld(e[2]) * ld(u[0]) - ld(u[2]) * ld(e[0])), st(ld(e[0]) * ld(u[1]) - ld(e[1]) * ld(u[0]))];
        let s1 = inv_len(norm2(&u));
        let u = [st(ld(u[0]) * ld(s1)), st(ld(u[1]) * ld(s1)), st(ld(u[2]) * ld(s1)), st(ld(s1) * ld(u[3]))];
        let s2 = inv_len(norm2(&c));
        let c = [st(ld(s2) * ld(c[0])), st(ld(c[1]) * ld(s2)), st(ld(c[2]) * ld(s2)), st(ld(s2) * f64::from_bits(ZERO_F64))];
        let (v1, d1) = self.best_of_both(&u, &p0);
        let (v2, d2) = self.best_of_both(&c, &p0);
        // 0x941731: `fcompp d2, d1; test ah, 5; jp 0x941750` — on eq, gt or unordered.
        if d2 >= d1 || d2.is_nan() || d1.is_nan() {
            self.append(&v2);
        } else {
            self.append(&v1);
        }
    }

    /// `0x941766`..`0x941839` (`epa_growth.md` §2): n normalised, the better of ±n by `0x940E40`; when
    /// it does not reach eps past the plane (`eps.x > d`) the touching exit `0x941AE5` writes `out`
    /// and this answers true, else the point is appended.
    fn grow_triangle(&mut self, n: [f32; 3], out: &mut [f32; 9]) -> bool {
        let s = inv_len(norm2(&n));
        let n = [st(ld(n[0]) * ld(s)), st(ld(n[1]) * ld(s)), st(ld(n[2]) * ld(s)), st(ld(s) * f64::from_bits(ZERO_F64))];
        let p0 = self.m[0];
        let (v, d) = self.best_of_both(&n, &p0);
        // 0x94181B: `fld d; fld eps; fcompp; test ah, 0x41; je` — the exit only on eps > d.
        if self.eps > d {
            out[8] = 0.0;
            out[0..4].copy_from_slice(&n);
            let w = barycentric(&ORIGIN, &self.m[0], &self.m[1], &self.m[2]);
            let pt = weighted(&self.a[..3], &w);
            out[4..8].copy_from_slice(&pt);
            return true;
        }
        self.append(&v);
        false
    }

    /// `0x9418EC`..`0x941AE2`: the degenerate-triangle exit after a segment growth. dist = +0; n ⟂
    /// e = p0 − p1 from its two largest lanes, normalised (all four lanes); the point on A is
    /// f32(t·A1 + (1 − t)·A0) with t = f32(L / ((L + L) + 2⁻²³)), L = f32((|p0.y| + |p0.x|) + |p0.z|).
    fn degenerate_exit(&mut self, out: &mut [f32; 9]) {
        out[8] = 0.0;
        let e = d4(&self.m[0], &self.m[1]);
        let n = perpendicular(&e, 0.0);
        let s = inv_len(norm2(&n));
        for (o, x) in out[0..4].iter_mut().zip(n) {
            *o = st(ld(s) * ld(x));
        }
        let p0 = self.m[0];
        let l = st((ld(p0[1].abs()) + ld(p0[0].abs())) + ld(p0[2].abs()));
        let t = st(ld(l) / ((ld(l) + ld(l)) + f64::from_bits(DEGENERATE_BIAS)));
        let u = st(1.0 - ld(t));
        let (a0, a1) = (self.a[0], self.a[1]);
        for k in 0..4 {
            out[4 + k] = st(ld(t) * ld(a1[k]) + ld(u) * ld(a0[k]));
        }
    }

    /// `FUN_009409F0` (thiscall ctx; poly, face, vrec, &res): one EPA step. Converged (res 0) when v
    /// is within eps of the face plane at any of its vertices (SSE distances, `FUN_0041BC80`); res 3
    /// when the horizon or the cone fails; res 2 over the face budget; else answers 0.
    fn expand(&mut self, poly: &mut Poly, face: usize, v: usize, res: &mut i32) -> i32 {
        let n = poly.faces[face].n;
        let vm = poly.vrecs[v].m;
        let w = [0, 1, 2].map(|i| d4(&vm, &poly.vrec_of(3 * face + i).m));
        let dists = dot_rows(&w, &[n[0], n[1], n[2]]);
        // 0x940A9D / 0x940AB5 / 0x940ACE: `fcompp eps, dist; test ah, 0x41` — a bit on eps > dist.
        let conv = dists[..3].iter().any(|&dist| self.eps > dist);
        if conv {
            *res = 0;
            return 1;
        }
        let mut cnt = 0;
        let mut list = None;
        if poly.horizon(face, v, &mut cnt, &mut list) != 0 {
            *res = 3;
            return 1;
        }
        // 0x940B55..0x940B64: continue only while removed − nf + 100 ≥ cnt (signed).
        if (poly.removed.len() as i32 - poly.faces.len() as i32 + MAX_FACES as i32) < cnt {
            *res = 2;
            return 1;
        }
        if poly.cone(cnt, list, v) != 0 {
            *res = 3;
            return 1;
        }
        0
    }

    /// `FUN_00940BC0` (thiscall ctx; poly, face, out): up to 10 faces, each one's M into M[0..2] and
    /// its weights of the origin (`0x9223C0`), until none is below 0 (ordered), else the next face
    /// (`0x943B30`); then that face's A and B into the arrays (count 3), out.pt = the last weights
    /// over A, out.dist = −d, out.n = −n.
    fn extract(&mut self, poly: &mut Poly, face: usize, out: &mut [f32; 9]) {
        let mut f = face;
        let mut w;
        let mut k = 0;
        loop {
            for i in 0..3 {
                self.m[i] = poly.vrec_of(3 * f + i).m;
            }
            w = barycentric(&ORIGIN, &self.m[0], &self.m[1], &self.m[2]);
            // 0x940C4C..0x940C6E: rejected on 0 > b (ordered) for any weight.
            if !(w[0] < 0.0) && !(w[1] < 0.0) && !(w[2] < 0.0) {
                break;
            }
            f = poly.next_face(f);
            k += 1;
            if k >= EXTRACT_FACES {
                break;
            }
        }
        for i in 0..3 {
            let r = *poly.vrec_of(3 * f + i);
            self.a[i] = r.a;
            self.b[i] = r.b;
        }
        self.count = 3;
        let pt = weighted(&self.a[..3], &w);
        out[4..8].copy_from_slice(&pt);
        let face = &poly.faces[f];
        out[8] = -face.d;
        for (o, n) in out[0..4].iter_mut().zip(face.n) {
            *o = -n;
        }
    }

    /// `FUN_00941C50` (thiscall ctx; out, `ret 4`): the EPA with perturbed retries; 0 or 2 with `out`
    /// written, or 3 after 20 attempts.
    fn driver(&mut self, out: &mut [f32; 9]) -> i32 {
        loop {
            let mut res = 0;
            if self.simplex(out, &mut res) == 1 {
                if res != 3 {
                    return res;
                }
            } else {
                let mut poly = Poly::from_tetra(self.a, self.b, &self.m);
                let mut face = poly.min_face();
                let mut v = poly.alloc_vrec(self.support(&poly.faces[face].n));
                let mut r2 = self.expand(&mut poly, face, v, &mut res);
                let mut status = None;
                while r2 != 1 {
                    // 0x941CF4: `cmp nv, 0x37; jge 0x941DE2`.
                    if poly.vrecs.len() >= MAX_VERTICES {
                        status = Some(2);
                        break;
                    }
                    face = poly.min_face();
                    v = poly.alloc_vrec(self.support(&poly.faces[face].n));
                    r2 = self.expand(&mut poly, face, v, &mut res);
                }
                if status.is_some() || res != 3 {
                    self.extract(&mut poly, face, out);
                    return status.unwrap_or(res);
                }
            }
            // 0x941D49: the retry.
            self.attempt += 1;
            if self.attempt == 1 {
                self.count = 1;
                continue;
            }
            if self.attempt >= MAX_ATTEMPTS {
                return res;
            }
            self.count = 0;
            self.perturb();
        }
    }

    /// `0x941D70`..`0x941DDA`: the translation moved by delta = f32((r − 1e-4)·2e-4) on x, y and z,
    /// r = `FUN_009407B0`(attempt); T.t.w = f32(T.t.w + [esp+0x1C]), a lane nothing in 0x941C50 writes
    /// before (the first time); from then on that lane holds the previous T.t.w.
    fn perturb(&mut self) {
        let delta = st((ld(lcg(self.attempt)) - f64::from_bits(PERTURB_OFFSET)) * f64::from_bits(PERTURB_SCALE));
        self.t[12] = st(ld(delta) + ld(self.t[12]));
        self.t[13] = st(ld(self.t[13]) + ld(delta));
        self.t[14] = st(ld(self.t[14]) + ld(delta));
        self.t_w = None;
    }
}

/// `FUN_009407B0` (eax = n): u = (0x3039 − n·0x3E39B193) & 0x7FFFFFFF, f32(u·2⁻³¹).
fn lcg(n: i32) -> f32 {
    let u = LCG_ADD.wrapping_sub(n.wrapping_mul(LCG_MUL)) & 0x7FFF_FFFF;
    st(f64::from(u) * f64::from_bits(LCG_SCALE))
}

/// `FUN_00944090` (ecx = shapeA, edi = d, esi = aTb; shapeB, best): A's support along −d, B's along
/// Rᵀd; val = d·(A − T(B)); the best record takes all of it on best.val < val (strict).
fn evaluate(shape_a: &dyn ConvexShape, shape_b: &dyn ConvexShape, t: &Transform, d: &Vec4, best: &mut Best) {
    let nd = [-d[0], -d[1], -d[2], -d[3]];
    let sa = shape_a.support(&nd);
    let col = |c: usize| st((ld(t[4 * c]) * ld(d[0]) + ld(t[4 * c + 1]) * ld(d[1])) + ld(t[4 * c + 2]) * ld(d[2]));
    let db = [col(0), col(1), col(2), 0.0];
    let sb = shape_b.support(&db);
    let pb = [0, 1, 2].map(|r| st(((ld(t[r]) * ld(sb[0]) + ld(t[4 + r]) * ld(sb[1])) + ld(t[8 + r]) * ld(sb[2])) + ld(t[12 + r])));
    let w = [0, 1, 2].map(|k| st(ld(sa[k]) - ld(pb[k])));
    let val = st((ld(d[0]) * ld(w[0]) + ld(d[1]) * ld(w[1])) + ld(d[2]) * ld(w[2]));
    // 0x9441FC: `fld best.val; fcomp val; test ah, 5; jp` — the update only on best.val < val.
    if best.val < val {
        best.points = Some(BestPoints { sa, sb, d: [d[0], d[1], d[2]] });
        best.val = val;
    }
}

/// `FUN_00944270` (cdecl shapeA, shapeB, aTb, A, Braw, out): ±X, ±Y, ±Z, then ten shrinking rings of
/// four directions around the best one (`epa_fallback.md` §3); A[0], Braw[0] and out from the best.
fn fallback(shape_a: &dyn ConvexShape, shape_b: &dyn ConvexShape, t: &Transform, verts_a: &mut [Vec4; 4], verts_b_raw: &mut [Vec4; 4], out: &mut [f32; 9]) {
    let mut best = Best { val: f32::from_bits(FALLBACK_INITIAL_BEST), points: None };
    for row in &IDENTITY_ROWS {
        let d = row.map(f32::from_bits);
        evaluate(shape_a, shape_b, t, &d, &mut best);
        evaluate(shape_a, shape_b, t, &d.map(|x| -x), &mut best);
    }
    let mut s = 1.0f32;
    loop {
        s = st(ld(s) * f64::from_bits(FALLBACK_SHRINK));
        let p = best.points();
        let n = [p.d[0], p.d[1], p.d[2], best.val];
        let u = perpendicular(&n, 0.0);
        let sc = inv_len(st((ld(u[0]) * ld(u[0]) + ld(u[1]) * ld(u[1])) + ld(u[2]) * ld(u[2])));
        let u = u.map(|x| st(ld(sc) * ld(x)));
        let v = [st(ld(n[1]) * ld(u[2]) - ld(n[2]) * ld(u[1])), st(ld(n[2]) * ld(u[0]) - ld(n[0]) * ld(u[2])), st(ld(n[0]) * ld(u[1]) - ld(n[1]) * ld(u[0]))];
        let us = u.map(|x| st(ld(x) * ld(s)));
        let vs = [st(ld(v[0]) * ld(s)), st(ld(v[1]) * ld(s)), st(ld(v[2]) * ld(s)), st(ld(s) * f64::from_bits(ZERO_F64))];
        let mut c = [
            [0, 1, 2, 3].map(|l| st(ld(n[l]) + ld(us[l]))),
            [0, 1, 2, 3].map(|l| st(ld(n[l]) - ld(us[l]))),
            [0, 1, 2, 3].map(|l| st(ld(n[l]) + ld(vs[l]))),
            [0, 1, 2, 3].map(|l| st(ld(n[l]) - ld(vs[l]))),
        ];
        let kk = inv_len(st((ld(c[0][0]) * ld(c[0][0]) + ld(c[0][1]) * ld(c[0][1])) + ld(c[0][2]) * ld(c[0][2])));
        for ci in &mut c {
            *ci = ci.map(|x| st(ld(x) * ld(kk)));
        }
        for ci in &c {
            evaluate(shape_a, shape_b, t, ci, &mut best);
        }
        s = st(ld(s) * f64::from_bits(FALLBACK_HALF));
        // 0x94475A: `fcom s, 0.001f; test ah, 0x41; je` — another ring only on s > 0.001.
        if !(s > f32::from_bits(FALLBACK_MIN_STEP)) {
            break;
        }
    }
    let p = best.points();
    verts_a[0] = p.sa;
    verts_b_raw[0] = p.sb;
    out[8] = best.val;
    out[0..3].copy_from_slice(&p.d);
    out[3] = best.val;
    out[4..8].copy_from_slice(&p.sa);
}

/// A face of a polytope as `0x943CA0` reads it: the unit normal (`+0x00`, w at `+0x0C`) and the plane distance (`+0x40`)
/// of the 0x50-byte record at `poly + 0xF70 + 0x50·k`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FacePlane {
    pub n: Vec4,
    pub d: f32,
}

/// What `0x943CA0` writes: `dir` the four lanes of its third argument, `a` and `b` the faces its fourth and fifth
/// arguments name (the indices into the two face lists; `None` where the slot still holds the face it came in with).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FacePair {
    pub dir: Vec4,
    pub a: Option<usize>,
    pub b: Option<usize>,
}

/// `f32 [0xBEAB40]` = `0x7F7FFFEE`, the first best value of `0x943CA0`.
const FACE_PAIR_BEST_INIT: f32 = f32::from_bits(0x7F7F_FFEE);

/// `0x943CA0(polyA, polyB, &dir, &faceA, &faceB)` (cdecl): the pair of faces, one of each polytope's list, whose blend
/// is nearest. Faces of A from the last to the first, of B from the last to the second (the exe's inner count stops at
/// 1): both with d² not above the best value (initially `0x7F7FFFEE`; a NaN passes). For each pair whose normals' dot
/// (`0x943D41`) is at least −0.5 (`[0xB5814C]`) a weight pair and a squared distance are made on one of the exe's five
/// arms (`0x943D8D`–`0x943ECC`), and a pair with a strictly smaller distance becomes the best (`0x943EDA`). The result
/// is the normalized blend of the two best faces' normals (`wA·nA + wB·nB`, the weights stored as f32), its w lane
/// the square root of the best value, which is 0 when that is negative (`0x944008`). `a_init` and `b_init` are the
/// faces the exe's output slots point at on entry (their records may lie past a list's count), read when no pair
/// becomes the best. The square root of a negative or of a NaN of the sign bit set is the MSVCR80 path the model does
/// not have: `Err`.
pub fn closest_face_pair(a: &[FacePlane], b: &[FacePlane], a_init: &FacePlane, b_init: &FacePlane) -> Result<FacePair, String> {
    use super::geometry::Fpu;
    let mut f = Fpu::new();
    // m0, m4, mc, m1c: the frame's temporaries ([esp+0x10], [esp+0x14], [esp+0x1c], [esp+0x2c] in the loop); m8 the best
    // value, m10 and m14 the best weights (`0x943CA3`–`0x943CBE`: the zero of FLDZ).
    let (mut m0, mut m4, mut mc, mut m1c): (f32, f32, f32, f32);
    let (mut m8, mut m10, mut m14) = (FACE_PAIR_BEST_INIT, 0.0f32, 0.0f32);
    let (mut fa, mut fb): (Option<usize>, Option<usize>) = (None, None);
    // st0 = 1.0, st1 = 0.0 (`0x943CB2`, `0x943CC3`).
    f.fldz();
    f.fld1();
    for ia in (0..a.len()).rev() {
        let (na, da) = (&a[ia].n, a[ia].d);
        // 0x943CDA..0x943CED: d² against the best, `fcompp`, `jnp`.
        f.fld(da);
        f.fmul_st(0);
        f.fld(m8);
        if !f.fcompp().even(5) {
            continue;
        }
        for ib in (1..b.len()).rev() {
            let (nb, db) = (&b[ib].n, b[ib].d);
            f.fld(db);
            f.fmul_st(0);
            f.fld(m8);
            if !f.fcompp().even(5) {
                continue;
            }
            // 0x943D2A..0x943D41: dot = (nB.y·nA.y + nB.x·nA.x) + nA.z·nB.z, stored.
            f.fld(nb[1]);
            f.fmul(na[1]);
            f.fld(nb[0]);
            f.fmul(na[0]);
            f.faddp(1);
            f.fld(na[2]);
            f.fmul(nb[2]);
            f.faddp(1);
            m1c = f.fstp();
            // 0x943D45..0x943D58: dot against −0.5 (`[0xB5814C]`).
            f.fld(f32::from_bits(0xBF00_0000));
            f.fld(m1c);
            let sw = f.fcom_st(1);
            f.fstp_st(1);
            if !sw.even(5) {
                f.pop();
                continue;
            }
            // 0x943D5E..0x943D89: the two projections, stored.
            f.fld(da);
            m1c = f.fstp();
            f.fld(db);
            mc = f.fstp();
            f.fld(m1c);
            f.fld_st(0);
            f.fld(mc);
            f.fld_st(0);
            f.fmul_st(4);
            f.fsubp(2);
            f.fxch(1);
            m1c = f.fstp();
            f.fld_st(0);
            f.fld_st(2);
            f.fmul_st(4);
            f.fsubp(1);
            mc = f.fstp();
            // 0x943D8D..: against 2⁻²³ (`[0xBEAAC0]`), the first projection.
            f.fld(f32::from_bits(0x3400_0000));
            f.fld(m1c);
            let sw = f.fcom_st(1);
            // f.st: [e1, eps, dB, dA, dot, 1, 0]
            if sw.any(0x41) {
                // 0x943E93
                f.pop();
                let sw = f.fcomp_st(2);
                f.fstp_st(1);
                if sw.even(5) {
                    // 0x943EB6
                    f.pop();
                    f.fld(f32::from_bits(0x3F00_0000));
                    m1c = f.fst();
                    m0 = f.fstp();
                    f.fld_st(0);
                    f.fchs();
                    f.fmulp(1);
                } else {
                    // 0x943EA0
                    f.fstp_st(1);
                    f.fxch(2);
                    m1c = f.fst();
                    f.fld1();
                    m0 = f.fstp();
                    f.fld_st(2);
                    f.fmulp(3);
                    f.fxch(2);
                }
                m4 = f.fstp();
                f.fxch(1);
            } else {
                // 0x943DA4: the second projection against 2⁻²³.
                f.fld(mc);
                let sw = f.fcom_st(2);
                f.fstp_st(2);
                if sw.any(0x41) {
                    // 0x943E70
                    f.pop();
                    f.pop();
                    let sw = f.fcomp_st(4);
                    if sw.any(0x41) {
                        // 0x943EB6
                        f.pop();
                        f.fld(f32::from_bits(0x3F00_0000));
                        m1c = f.fst();
                        m0 = f.fstp();
                        f.fld_st(0);
                        f.fchs();
                        f.fmulp(1);
                    } else {
                        // 0x943E7D
                        f.fstp_st(1);
                        f.fld1();
                        m1c = f.fstp();
                        f.fxch(2);
                        m0 = f.fst();
                        f.fld_st(2);
                        f.fmulp(3);
                        f.fxch(2);
                    }
                    m4 = f.fstp();
                    f.fxch(1);
                } else {
                    // 0x943DB7
                    f.fstp_st(6);
                    let sw = f.fcom_st(5);
                    if sw.even(5) {
                        // 0x943E02
                        f.fstp_st(2);
                        f.fxch(4);
                        f.fdivrp(1);
                        m1c = f.fstp();
                        f.fld(m1c);
                        f.fld_st(0);
                        f.fmul_st(2);
                        f.fadd_st(3);
                        f.fld_st(3);
                        f.fdiv_st(1);
                        m0 = f.fstp();
                        f.fld_st(1);
                        f.fmul(m0);
                        m1c = f.fstp();
                        f.fdivp(4);
                        f.fxch(3);
                        mc = f.fstp();
                        f.fld(mc);
                        f.fld_st(0);
                        f.fmulp(4);
                        f.fxch(3);
                        m4 = f.fstp();
                        f.fxch(2);
                    } else {
                        // 0x943DC2
                        f.fstp_st(1);
                        f.fdivrp(4);
                        f.fxch(3);
                        m1c = f.fstp();
                        f.fld(m1c);
                        f.fld_st(0);
                        f.fmul_st(2);
                        f.fadd_st(3);
                        f.fld_st(3);
                        f.fdiv_st(1);
                        m1c = f.fstp();
                        f.fld(m1c);
                        f.fmul_st(2);
                        m0 = f.fstp();
                        f.fdivp(4);
                        f.fxch(3);
                        m4 = f.fstp();
                        f.fld(m4);
                        f.fmulp(3);
                        f.fxch(2);
                        mc = f.fstp();
                        f.fld(mc);
                    }
                    // 0x943E40: the distance, (y·dot + x) squared plus y·(1 − dot²)·y.
                    f.fld_st(0);
                    f.fmul_st(3);
                    f.fadd(m4);
                    m4 = f.fstp();
                    f.fld(m4);
                    f.fld_st(3);
                    f.fmulp(4);
                    f.fld_st(2);
                    f.fsubrp(4);
                    f.fld_st(1);
                    f.fmulp(4);
                    f.fxch(3);
                    f.fmulp(1);
                    f.fld_st(2);
                    f.fmulp(3);
                    f.faddp(2);
                    f.fxch(1);
                    m4 = f.fstp();
                    f.fldz();
                }
            }
            // 0x943ED2: st = [0, 1] on every arm; a strictly smaller distance becomes the best.
            f.fld(m4);
            f.fld(m8);
            let sw = f.fcomp_st(1);
            if sw.any(0x41) {
                f.pop();
            } else {
                f.fld(m1c);
                m10 = f.fstp();
                fa = Some(ia);
                f.fld(m0);
                m14 = f.fstp();
                fb = Some(ib);
                m8 = f.fstp();
            }
            f.fxch(1);
        }
    }
    // 0x943F29: the one is dropped, the zero stays.
    f.pop();
    let (pa, pb) = (&fa.map_or(a_init, |i| &a[i]).n, &fb.map_or(b_init, |i| &b[i]).n);
    let mut o = [0.0f32; 4];
    // 0x943F33..0x943F8D: out = wA·nA, then += wB·nB.
    f.fld(pa[0]);
    f.fld(m10);
    f.fld_st(0);
    f.fmulp(2);
    f.fxch(1);
    o[0] = f.fstp();
    f.fld(pa[1]);
    f.fmul_st(1);
    o[1] = f.fstp();
    f.fld(pa[2]);
    f.fmul_st(1);
    o[2] = f.fstp();
    f.fmul(pa[3]);
    o[3] = f.fstp();
    f.fld(pb[0]);
    f.fld(m14);
    f.fld_st(0);
    f.fmulp(2);
    f.fld(o[0]);
    f.faddp(2);
    f.fxch(1);
    o[0] = f.fstp();
    f.fld(pb[1]);
    f.fmul_st(1);
    f.fadd(o[1]);
    o[1] = f.fstp();
    f.fld(pb[2]);
    f.fmul_st(1);
    f.fadd(o[2]);
    o[2] = f.fstp();
    f.fmul(pb[3]);
    f.fadd(o[3]);
    o[3] = f.fstp();
    // 0x943F90..0x943FAA: the squared length (x² + y²) + z², stored.
    f.fld(o[1]);
    f.fld(o[0]);
    f.fld(o[2]);
    f.fld_st(2);
    f.fmulp(3);
    f.fld_st(1);
    f.fmulp(2);
    f.fxch(2);
    f.faddp(1);
    f.fld_st(1);
    f.fmulp(2);
    f.faddp(1);
    let q = f.fstp();
    // 0x943FAE..0x943FEC: 1/√q, or 0 for q = 0 (`fucom`, `jnp`); the three lanes scaled.
    f.fld_st(0);
    f.fld(q);
    let sw = f.fcom_st(1);
    f.fstp_st(1);
    let inv;
    if !sw.even(0x44) {
        f.pop();
        inv = f.fst();
    } else {
        f.fstp_st(1);
        f.cisqrt()?;
        let r = f.fstp();
        f.fld(r);
        f.fld1();
        f.fdivrp(1);
        inv = f.fstp();
        f.fldz();
    }
    f.fld(o[0]);
    f.fld(inv);
    f.fld_st(0);
    f.fmulp(2);
    f.fxch(1);
    o[0] = f.fstp();
    f.fld(o[1]);
    f.fmul_st(1);
    o[1] = f.fstp();
    f.fld(o[2]);
    f.fmul_st(1);
    o[2] = f.fstp();
    f.fmul(o[3]);
    o[3] = f.fstp();
    // 0x944004..0x944030: w = √(best), the best taken as 0 when it is below 0.
    f.fld(m8);
    let sw = f.fcomq(0.0);
    if sw.even(5) {
        f.fstp_st(1);
    } else {
        f.pop();
    }
    let t = f.fstp();
    f.fld(t);
    f.cisqrt()?;
    o[3] = f.fstp();
    Ok(FacePair { dir: o, a: fa, b: fb })
}

/// `FUN_00941E10` (cdecl, 9 args): answers 0, 1 or 2; writes verts_a[0..3], verts_b_raw[0..3] as the
/// exe does, and out9 = {normal (4), point on A (4), distance}.
///
/// The context is aTb, eps (four lanes), f32(eps·eps), the shapes, the arrays and `count`; the driver
/// `0x941C50` answers 0 or 2, or 3, on which the fallback `0x944270` runs with the unperturbed aTb and
/// the answer is 1. `m` is copied: the exe writes it through the context (`0x940980`, `0x940BC0`) and
/// its caller does not read it afterwards.
pub fn penetration_depth(shape_a: &dyn ConvexShape, shape_b: &dyn ConvexShape, a_t_b: &Transform, eps: f32, verts_a: &mut [Vec4; 4], verts_b_raw: &mut [Vec4; 4], m: &[Vec4; 4], count: usize, out: &mut [f32; 9]) -> i32 {
    let status = {
        let mut ctx = Ctx { shape_a, shape_b, t: *a_t_b, t_w: Some(a_t_b[15]), eps, eps2: st(ld(eps) * ld(eps)), attempt: 0, a: verts_a, b: verts_b_raw, m: *m, count };
        ctx.driver(out)
    };
    if status == 3 {
        fallback(shape_a, shape_b, a_t_b, verts_a, verts_b_raw, out);
        return 1;
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hkp::shape::{ConvexVerticesShape, TriangleShape, WELDING_TYPE_NONE};

    /// A listing case's shape: a convex-vertices hull of these vertices (vtable `0xB578FC`, support
    /// `0x8BAF00`; each block's unused lanes repeat the last vertex, as every captured hull's do), or
    /// a triangle (vtable `0xB57B34`, support `0x8AB120`) of three vertices and an extrusion.
    enum Spec {
        Hull(&'static [[u32; 3]]),
        Tri([[u32; 4]; 3], [u32; 4]),
    }

    fn shape(s: &Spec) -> Box<dyn ConvexShape> {
        match s {
            Spec::Hull(vs) => {
                let n = vs.len();
                let blocks = n.div_ceil(4);
                let mut rv = vec![[[0.0f32; 4]; 3]; blocks];
                for i in 0..4 * blocks {
                    let v = vs[i.min(n - 1)];
                    for c in 0..3 {
                        rv[i / 4][c][i % 4] = f32::from_bits(v[c]);
                    }
                }
                Box::new(ConvexVerticesShape { radius: 0.05, aabb_half_extents: [0.0; 4], aabb_center: [0.0; 4], rotated_vertices: rv, num_vertices: n as i32, plane_equations: Vec::new() })
            }
            Spec::Tri(vs, ext) => {
                let extrusion = ext.map(f32::from_bits);
                Box::new(TriangleShape { radius: 0.01, welding_info: 0, welding_type: WELDING_TYPE_NONE, is_extruded: *ext != [0; 4], vertices: vs.map(|v| v.map(f32::from_bits)), extrusion })
            }
        }
    }

    fn slots(w: &[u32; 16]) -> [Vec4; 4] {
        [0, 1, 2, 3].map(|i| [0, 1, 2, 3].map(|l| f32::from_bits(w[4 * i + l])))
    }

    fn words(v: &[Vec4; 4]) -> Vec<u32> {
        v.iter().flatten().map(|x| x.to_bits()).collect()
    }

    /// One call of `0x941E10` with eps = f32 `[0xB43C58]` as `0x9118D0` passes it: the shapes, aTb,
    /// the count and the three arrays in (slots past the count hold the NaN pattern `0x7FC0DEAD`),
    /// and what the listing left: the return, the A and B arrays, out9.
    struct Case {
        a: Spec,
        b: Spec,
        atb: [u32; 16],
        count: usize,
        va: [u32; 16],
        vb: [u32; 16],
        m: [u32; 16],
        ret: i32,
        va_out: [u32; 16],
        vb_out: [u32; 16],
        out: [u32; 9],
    }

    /// The listing interpreter `n4/gate/x86mini.py` (exact-rational x87 at PC 53, every dword store
    /// rounded to f32), in a copy extended by `fild`, three-operand `imul`, `sbb`/`not`/`xchg`, qword
    /// stores, SSE `movss`/`mulss`/`addss`/`xorps` (each rounded once to f32), a `TlsGetValue` shim
    /// answering an empty monitor stream, and a raise on any f32 store overflow, any NaN or Inf
    /// load and any x87 stack past 8. It ran the unpacked exe's listings of `0x941E10` and every
    /// callee (`0x940820`..`0x944810`, `0x9407B0`, `0x9223C0`, `0x41BC80`, `0x41DE00`, `0x41F2C0`,
    /// `0x42C800`, `0x9EE850`; byte-equal to the patched copy) with the exe's supports `0x8BAF00` /
    /// `0x8AB120` on overlay shapes, entered directly with return address `0xDEADBEEF`, once with the
    /// stack poisoned 0x11 and once 0x5A; no word below differs between the two. The NaN pattern
    /// in the unused slots raises on any `fld`, so the listing never computed with them. The cases
    /// are a greedy cover of the branch labels over 1930 runs on small crafted shapes (points,
    /// segments, thin triangles, boxes, random hulls, a 60-vertex sphere); each comment names what
    /// its run reached. Label prefixes: E10 `0x941E10`, C50 `0x941C50`, F50 `0x940F50`, E40
    /// `0x940E40`, F9 `0x9409F0`, H30 `0x942630`, H70 `0x942570`, H60 `0x943660`, C30 `0x943730`, A10
    /// `0x943A10`, BC0 `0x940BC0`, B30 `0x943B30`, C3 `0x9223C0`, F270 `0x944270`, F090 `0x944090`.
    const CASES: &[Case] = &[
        // pt_pt: C50_ATTEMPT1 C50_PERTURB E10_FALLBACK F090_UPDATE F270_LOOP F50_CASE0_TABLE F50_CASE1 F50_CASE2 F50_GROW_PT F50_PT_TAKE_POS F50_RES3_CASE2
        Case { a: Spec::Hull(&[[0x00000000, 0x00000000, 0x00000000]]), b: Spec::Hull(&[[0x00000000, 0x00000000, 0x00000000]]), atb: [0x3f800000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0x3e99999a, 0xbe4ccccd, 0x3f000000, 0x00000000], count: 1, va: [0x00000000, 0x00000000, 0x00000000, 0x3f000000, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], vb: [0x00000000, 0x00000000, 0x00000000, 0x3f000000, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], m: [0xbe99999a, 0x3e4ccccd, 0xbf000000, 0x3f000000, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], ret: 1, va_out: [0x00000000, 0x00000000, 0x00000000, 0x3f000003, 0x00000000, 0x00000000, 0x00000000, 0x3f000003, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], vb_out: [0x00000000, 0x00000000, 0x00000000, 0x3f000003, 0x00000000, 0x00000000, 0x00000000, 0x3f000003, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], out: [0xbef8deb1, 0x3ea69e46, 0xbf4fa219, 0x3f1dcf15, 0x00000000, 0x00000000, 0x00000000, 0x3f000003, 0x3f1dcf15] },
        // seg_pt: E40_POS F50_CASE1 F50_CASE2 F50_CASE3 F50_DEGEN_TRI F50_GROW_PT F50_GROW_SEG F50_PT_TAKE_NEG F50_SEG_TAKE_C
        Case { a: Spec::Hull(&[[0xbf800000, 0x00000000, 0x00000000], [0x3f800000, 0x00000000, 0x00000000]]), b: Spec::Hull(&[[0x00000000, 0x00000000, 0x00000000]]), atb: [0x3f800000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0x3dcccccd, 0x00000000, 0x00000000, 0x00000000], count: 1, va: [0xbf800000, 0x00000000, 0x00000000, 0x3f000000, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], vb: [0x00000000, 0x00000000, 0x00000000, 0x3f000000, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], m: [0xbf8ccccd, 0x00000000, 0x00000000, 0x3f000000, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], ret: 0, va_out: [0xbf800000, 0x00000000, 0x00000000, 0x3f000000, 0x3f800000, 0x00000000, 0x00000000, 0x3f000003, 0x3f800000, 0x00000000, 0x00000000, 0x3f000003, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], vb_out: [0x00000000, 0x00000000, 0x00000000, 0x3f000000, 0x00000000, 0x00000000, 0x00000000, 0x3f000003, 0x00000000, 0x00000000, 0x00000000, 0x3f000003, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], out: [0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0xb3000000, 0x00000000, 0x00000000, 0x3f000001, 0x00000000] },
        // tri_pt: C3_REGULAR E40_POS F50_CASE1 F50_CASE2 F50_CASE3 F50_GROW_PT F50_GROW_SEG F50_GROW_TRI F50_PT_TAKE_NEG F50_SEG_TAKE_U F50_TOUCH
        Case { a: Spec::Tri([[0xbf800000, 0xbf800000, 0x00000000, 0x3f800000], [0x3f800000, 0xbf800000, 0x00000000, 0x3f800000], [0x00000000, 0x3f800000, 0x00000000, 0x3f800000]], [0x00000000, 0x00000000, 0x00000000, 0x00000000]), b: Spec::Hull(&[[0x00000000, 0x00000000, 0x00000000]]), atb: [0x3f800000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0x3dcccccd, 0x3dcccccd, 0x00000000, 0x00000000], count: 1, va: [0xbf800000, 0xbf800000, 0x00000000, 0x3f000000, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], vb: [0x00000000, 0x00000000, 0x00000000, 0x3f000000, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], m: [0xbf8ccccd, 0xbf8ccccd, 0x00000000, 0x3f000000, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], ret: 0, va_out: [0xbf800000, 0xbf800000, 0x00000000, 0x3f000000, 0x00000000, 0x3f800000, 0x00000000, 0x3f000002, 0x3f800000, 0xbf800000, 0x00000000, 0x3f000001, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], vb_out: [0x00000000, 0x00000000, 0x00000000, 0x3f000000, 0x00000000, 0x00000000, 0x00000000, 0x3f000003, 0x00000000, 0x00000000, 0x00000000, 0x3f000003, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], out: [0x80000000, 0x00000000, 0xbf800000, 0x00000000, 0x3dccccd0, 0x3dccccd0, 0x00000000, 0x3f000002, 0x00000000] },
        // sep_t: F50_CASE0_FALL F50_CASE1 F50_SEPARATED
        Case { a: Spec::Hull(&[[0x00000000, 0x00000000, 0xbf800000], [0x3f800000, 0x00000000, 0xc0000000], [0xbf800000, 0x00000000, 0xc0000000], [0x00000000, 0x3f800000, 0xc0000000]]), b: Spec::Hull(&[[0x00000000, 0x00000000, 0x00000000]]), atb: [0x3f800000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0x00000000, 0x00000000, 0xbf800000, 0x00000000], count: 1, va: [0x00000000, 0x00000000, 0xbf800000, 0x3f000000, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], vb: [0x00000000, 0x00000000, 0x00000000, 0x3f000000, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], m: [0x00000000, 0x00000000, 0x00000000, 0x3f000000, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], ret: 0, va_out: [0x00000000, 0x00000000, 0xbf800000, 0x3f000000, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], vb_out: [0x00000000, 0x00000000, 0x00000000, 0x3f000003, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], out: [0x80000000, 0x80000000, 0x3f800000, 0x80000000, 0x00000000, 0x00000000, 0xbf800000, 0x3f000000, 0x00000000] },
        // sep_row1: F50_CASE0_DATA_DIR F50_CASE0_FALL F50_CASE1 F50_SEPARATED
        Case { a: Spec::Hull(&[[0x00000000, 0x00000000, 0x00000000], [0x3f800000, 0xbf800000, 0x00000000], [0xbf800000, 0xbf800000, 0x00000000], [0x00000000, 0xbf800000, 0x3f800000]]), b: Spec::Hull(&[[0x00000000, 0x00000000, 0x00000000]]), atb: [0x3f800000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000], count: 1, va: [0x00000000, 0x00000000, 0x00000000, 0x3f000000, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], vb: [0x00000000, 0x00000000, 0x00000000, 0x3f000000, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], m: [0x00000000, 0x00000000, 0x00000000, 0x3f000000, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], ret: 0, va_out: [0x00000000, 0x00000000, 0x00000000, 0x3f000000, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], vb_out: [0x00000000, 0x00000000, 0x00000000, 0x3f000003, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], out: [0x00000000, 0x3f800000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x3f000000, 0x00000000] },
        // boxes2_55: A10_SWAP B30_TAKE_EDGE BC0_NEXT_FACE C30_FRESH_SLOTS C30_LOOP C30_TAIL C3_REGULAR C50_ATTEMPT1 C50_EXTRACT E40_NEG E40_POS F50_CASE1 F50_CASE2 F50_CASE3 F50_CASE4 F50_GROW_PT F50_GROW_SEG F50_GROW_TRI F50_PT_TAKE_NEG F50_SEG_TAKE_C F50_TETRA_READY F9_CONTINUE F9_CONVERGED F9_HORIZON_FAIL H30_RET2 H60_CONFLICT H60_FL_NOT1 H60_HORIZON_EDGE H60_RECURSE H70_MINV H70_RET4 H70_TOL_RAISE
        Case { a: Spec::Hull(&[[0xbfc00000, 0xbf800000, 0xbf800000], [0xbfc00000, 0xbf800000, 0x3f800000], [0xbfc00000, 0x3f800000, 0xbf800000], [0xbfc00000, 0x3f800000, 0x3f800000], [0x3fc00000, 0xbf800000, 0xbf800000], [0x3fc00000, 0xbf800000, 0x3f800000], [0x3fc00000, 0x3f800000, 0xbf800000], [0x3fc00000, 0x3f800000, 0x3f800000]]), b: Spec::Hull(&[[0xbf800000, 0xbf800000, 0xbf800000], [0xbf800000, 0xbf800000, 0x3f800000], [0xbf800000, 0x3f800000, 0xbf800000], [0xbf800000, 0x3f800000, 0x3f800000], [0x3f800000, 0xbf800000, 0xbf800000], [0x3f800000, 0xbf800000, 0x3f800000], [0x3f800000, 0x3f800000, 0xbf800000], [0x3f800000, 0x3f800000, 0x3f800000]]), atb: [0x3ef01178, 0xbee8350e, 0x3f4207c2, 0x00000000, 0xbf621799, 0xbe6a2417, 0x3ed1af5d, 0x00000000, 0xbc4bbef4, 0xbf5c856a, 0xbf01fc59, 0x00000000, 0xbf26f6e9, 0x3e800000, 0xbf000000, 0x00000000], count: 4, va: [0xbfc00000, 0xbf800000, 0xbf800000, 0x3f000000, 0xbfc00000, 0xbf800000, 0x3f800000, 0x3f000001, 0xbfc00000, 0x3f800000, 0xbf800000, 0x3f000002, 0xbfc00000, 0x3f800000, 0x3f800000, 0x3f000003], vb: [0xbf800000, 0xbf800000, 0xbf800000, 0x3f000000, 0xbf800000, 0xbf800000, 0x3f800000, 0x3f000001, 0xbf800000, 0x3f800000, 0xbf800000, 0x3f000002, 0xbf800000, 0x3f800000, 0x3f800000, 0x3f000003], m: [0xbfa32378, 0xc032ca3e, 0x3e238c60, 0x3f000000, 0xbf9ff47c, 0xbf890f11, 0x404b36f2, 0x3f000001, 0x3efbd084, 0xbeac2dd8, 0xbf28cc46, 0x3f000002, 0x3f044638, 0x3fb179f4, 0x4016cb1b, 0x3f000003], ret: 0, va_out: [0xbfc00000, 0x3f800000, 0xbf800000, 0x3f000002, 0xbfc00000, 0x3f800000, 0xbf800000, 0x3f000002, 0xbfc00000, 0x3f800000, 0xbf800000, 0x3f000002, 0xbfc00000, 0x3f800000, 0x3f800000, 0x3f000003], vb_out: [0x3f800000, 0xbf800000, 0xbf800000, 0x3f000004, 0x3f800000, 0x3f800000, 0x3f800000, 0x3f000007, 0x3f800000, 0x3f800000, 0xbf800000, 0x3f000006, 0x3f800000, 0xbf800000, 0x3f800000, 0x3f000005], out: [0x3ef0117a, 0xbee8350e, 0x3f4207c4, 0x80000000, 0xbfc00000, 0x3f800000, 0xbf800000, 0x3f000002, 0xc00776dd] },
        // s3_77: E40_POS F50_CASE2 F50_CASE3 F50_DEGEN_AX_LE_AY F50_DEGEN_K_SMALL F50_DEGEN_TRI F50_GROW_SEG F50_SEG_TAKE_U
        Case { a: Spec::Hull(&[[0x3f3a50d0, 0xbf5988ed, 0xbda83172], [0x3ef1184f, 0x3f4c782d, 0xbe9c59e3]]), b: Spec::Hull(&[[0x3da31128, 0xbe39642f, 0x3dcd1560]]), atb: [0x3f800000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0xbedd5e47, 0x3f9eb5dd, 0x00000000, 0x00000000], count: 3, va: [0x3f3a50d0, 0xbf5988ed, 0xbda83172, 0x3f000000, 0x3ef1184f, 0x3f4c782d, 0xbe9c59e3, 0x3f000001, 0x3f3a50d0, 0xbf5988ed, 0xbda83172, 0x3f000000, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], vb: [0x3da31128, 0xbe39642f, 0x3dcd1560, 0x3f000000, 0x3da31128, 0xbe39642f, 0x3dcd1560, 0x3f000000, 0x3da31128, 0xbe39642f, 0x3dcd1560, 0x3f000000, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], m: [0x3f8a4ee7, 0xbff44dce, 0xbe3aa369, 0x3f000000, 0x3f52d926, 0xbe853502, 0xbecf9f3b, 0x3f000001, 0x3f8a4ee7, 0xbff44dce, 0xbe3aa369, 0x3f000000, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], ret: 0, va_out: [0x3f3a50d0, 0xbf5988ed, 0xbda83172, 0x3f000000, 0x3ef1184f, 0x3f4c782d, 0xbe9c59e3, 0x3f000001, 0x3ef1184f, 0x3f4c782d, 0xbe9c59e3, 0x3f000003, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], vb_out: [0x3da31128, 0xbe39642f, 0x3dcd1560, 0x3f000000, 0x3da31128, 0xbe39642f, 0x3dcd1560, 0x3f000000, 0x3da31128, 0xbe39642f, 0x3dcd1560, 0x3f000003, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], out: [0x3f7cf254, 0x3e1daf1f, 0x00000000, 0x00000000, 0x3f196e7c, 0xbcd10c00, 0xbe466640, 0x3f000000, 0x00000000] },
        // thin3_0: C3_B C3_DEGEN E40_POS F50_CASE3 F50_CASE4 F50_GROW_TRI F50_TOUCH
        Case { a: Spec::Tri([[0xbf800000, 0x00000000, 0x00000000, 0x3f800000], [0x3f800000, 0x00000000, 0x00000000, 0x3f800000], [0x3e8e4be3, 0x38d1b717, 0x00000000, 0x3f800000]], [0x00000000, 0x00000000, 0x00000000, 0x00000000]), b: Spec::Hull(&[[0x00000000, 0x00000000, 0x00000000]]), atb: [0x3f800000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0x3f3faad9, 0x3851b717, 0x00000000, 0x00000000], count: 4, va: [0xbf800000, 0x00000000, 0x00000000, 0x3f000000, 0x3f800000, 0x00000000, 0x00000000, 0x3f000001, 0x3e8e4be3, 0x38d1b717, 0x00000000, 0x3f000002, 0xbf800000, 0x00000000, 0x00000000, 0x3f000000], vb: [0x00000000, 0x00000000, 0x00000000, 0x3f000000, 0x00000000, 0x00000000, 0x00000000, 0x3f000000, 0x00000000, 0x00000000, 0x00000000, 0x3f000000, 0x00000000, 0x00000000, 0x00000000, 0x3f000000], m: [0xbfdfd56c, 0xb851b717, 0x00000000, 0x3f000000, 0x3e80aa4e, 0xb851b717, 0x00000000, 0x3f000001, 0xbef109cf, 0x3851b717, 0x00000000, 0x3f000002, 0xbfdfd56c, 0xb851b717, 0x00000000, 0x3f000000], ret: 0, va_out: [0xbf800000, 0x00000000, 0x00000000, 0x3f000000, 0x3f800000, 0x00000000, 0x00000000, 0x3f000001, 0x3e8e4be3, 0x38d1b717, 0x00000000, 0x3f000002, 0xbf800000, 0x00000000, 0x00000000, 0x3f000000], vb_out: [0x00000000, 0x00000000, 0x00000000, 0x3f000000, 0x00000000, 0x00000000, 0x00000000, 0x3f000000, 0x00000000, 0x00000000, 0x00000000, 0x3f000000, 0x00000000, 0x00000000, 0x00000000, 0x3f000000], out: [0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0x3f3faad8, 0x00000000, 0x00000000, 0x3f000001, 0x00000000] },
        // s2_149: B30_TAKE_EDGE BC0_NEXT_FACE BC0_TEN_REJECTS C3_REGULAR C50_EXTRACT E40_POS F50_CASE3 F50_CASE4 F50_GROW_TRI F50_TETRA_READY F9_CONVERGED
        Case { a: Spec::Hull(&[[0x3f34850f, 0xbf01ec46, 0xbe052fd6], [0x3e794fa3, 0x3f522c3a, 0x3e8b8cac]]), b: Spec::Hull(&[[0xbefe2ffb, 0x3f17154f, 0x00000000], [0x3f69eaf5, 0x3bff9ed4, 0x00000000], [0x3edb99b8, 0x3eebf226, 0x00000000]]), atb: [0x3f128370, 0x3f3a2a2d, 0x3ec20940, 0x00000000, 0x3ecbf192, 0xbf2686f2, 0x3f258c8a, 0x00000000, 0x3f377f86, 0xbe606827, 0xbf297604, 0x00000000, 0x3ecd924c, 0xbf93e0ec, 0xbfbfe29c, 0x00000000], count: 3, va: [0x3f34850f, 0xbf01ec46, 0xbe052fd6, 0x3f000000, 0x3e794fa3, 0x3f522c3a, 0x3e8b8cac, 0x3f000001, 0x3f34850f, 0xbf01ec46, 0xbe052fd6, 0x3f000000, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], vb: [0xbefe2ffb, 0x3f17154f, 0x00000000, 0x3f000000, 0x3f69eaf5, 0x3bff9ed4, 0x00000000, 0x3f000001, 0x3edb99b8, 0x3eebf226, 0x00000000, 0x3f000002, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], m: [0x3eb4953a, 0x3fb244b3, 0x3f9677fc, 0x3f000000, 0xbf2f20fa, 0x3fa88fb1, 0x3fb5cd59, 0x3f000001, 0xbe0064dc, 0x3f22ba56, 0x3f68925a, 0x3f000000, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], ret: 0, va_out: [0x3f34850f, 0xbf01ec46, 0xbe052fd6, 0x3f000000, 0x3f34850f, 0xbf01ec46, 0xbe052fd6, 0x3f000000, 0x3f34850f, 0xbf01ec46, 0xbe052fd6, 0x3f000000, 0x3f34850f, 0xbf01ec46, 0xbe052fd6, 0x3f000000], vb_out: [0xbefe2ffb, 0x3f17154f, 0x00000000, 0x3f000000, 0x3f69eaf5, 0x3bff9ed4, 0x00000000, 0x3f000001, 0x3edb99b8, 0x3eebf226, 0x00000000, 0x3f000002, 0x3f69eaf5, 0x3bff9ed4, 0x00000000, 0x3f000001], out: [0xbf377f84, 0x3e606824, 0x3f297606, 0x80000000, 0x3f34850d, 0xbf01ec45, 0xbe052fd4, 0x3efffffe, 0x3f549f29] },
        // thin3_1: C3_D C3_DEGEN E40_POS F50_CASE3 F50_CASE4 F50_GROW_TRI F50_TOUCH
        Case { a: Spec::Tri([[0xbf800000, 0x00000000, 0x00000000, 0x3f800000], [0x3f800000, 0x00000000, 0x00000000, 0x3f800000], [0xbfa6d640, 0x33d6bf95, 0x00000000, 0x3f800000]], [0x00000000, 0x00000000, 0x00000000, 0x00000000]), b: Spec::Hull(&[[0x00000000, 0x00000000, 0x00000000]]), atb: [0x3f800000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0x3f1b8179, 0x3356bf95, 0x00000000, 0x00000000], count: 4, va: [0xbf800000, 0x00000000, 0x00000000, 0x3f000000, 0x3f800000, 0x00000000, 0x00000000, 0x3f000001, 0xbfa6d640, 0x33d6bf95, 0x00000000, 0x3f000002, 0xbf800000, 0x00000000, 0x00000000, 0x3f000000], vb: [0x00000000, 0x00000000, 0x00000000, 0x3f000000, 0x00000000, 0x00000000, 0x00000000, 0x3f000000, 0x00000000, 0x00000000, 0x00000000, 0x3f000000, 0x00000000, 0x00000000, 0x00000000, 0x3f000000], m: [0xbfcdc0bc, 0xb356bf95, 0x00000000, 0x3f000000, 0x3ec8fd0e, 0xb356bf95, 0x00000000, 0x3f000001, 0xbff496fc, 0x3356bf95, 0x00000000, 0x3f000002, 0xbfcdc0bc, 0xb356bf95, 0x00000000, 0x3f000000], ret: 0, va_out: [0xbf800000, 0x00000000, 0x00000000, 0x3f000000, 0x3f800000, 0x00000000, 0x00000000, 0x3f000001, 0xbfa6d640, 0x33d6bf95, 0x00000000, 0x3f000002, 0xbf800000, 0x00000000, 0x00000000, 0x3f000000], vb_out: [0x00000000, 0x00000000, 0x00000000, 0x3f000000, 0x00000000, 0x00000000, 0x00000000, 0x3f000000, 0x00000000, 0x00000000, 0x00000000, 0x3f000000, 0x00000000, 0x00000000, 0x00000000, 0x3f000000], out: [0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0x3f1b8179, 0x32926483, 0x00000000, 0x3f000001, 0x00000000] },
        // thin3_57: C3_A C3_DEGEN E40_POS F50_CASE3 F50_CASE4 F50_GROW_TRI F50_TOUCH
        Case { a: Spec::Tri([[0xbf800000, 0x00000000, 0x00000000, 0x3f800000], [0x3f800000, 0x00000000, 0x00000000, 0x3f800000], [0x3f8ddbb9, 0x3727c5ac, 0x00000000, 0x3f800000]], [0x00000000, 0x00000000, 0x00000000, 0x00000000]), b: Spec::Hull(&[[0x00000000, 0x00000000, 0x00000000]]), atb: [0x3f800000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0xbf42c344, 0x00000000, 0x00000000, 0x00000000], count: 4, va: [0xbf800000, 0x00000000, 0x00000000, 0x3f000000, 0x3f800000, 0x00000000, 0x00000000, 0x3f000001, 0x3f8ddbb9, 0x3727c5ac, 0x00000000, 0x3f000002, 0xbf800000, 0x00000000, 0x00000000, 0x3f000000], vb: [0x00000000, 0x00000000, 0x00000000, 0x3f000000, 0x00000000, 0x00000000, 0x00000000, 0x3f000000, 0x00000000, 0x00000000, 0x00000000, 0x3f000000, 0x00000000, 0x00000000, 0x00000000, 0x3f000000], m: [0xbe74f2f0, 0x00000000, 0x00000000, 0x3f000000, 0x3fe161a2, 0x00000000, 0x00000000, 0x3f000001, 0x3fef3d5b, 0x3727c5ac, 0x00000000, 0x3f000002, 0xbe74f2f0, 0x00000000, 0x00000000, 0x3f000000], ret: 0, va_out: [0xbf800000, 0x00000000, 0x00000000, 0x3f000000, 0x3f800000, 0x00000000, 0x00000000, 0x3f000001, 0x3f8ddbb9, 0x3727c5ac, 0x00000000, 0x3f000002, 0xbf800000, 0x00000000, 0x00000000, 0x3f000000], vb_out: [0x00000000, 0x00000000, 0x00000000, 0x3f000000, 0x00000000, 0x00000000, 0x00000000, 0x3f000000, 0x00000000, 0x00000000, 0x00000000, 0x3f000000, 0x00000000, 0x00000000, 0x00000000, 0x3f000000], out: [0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0xbf42c344, 0x35984932, 0x00000000, 0x3f000000, 0x00000000] },
        // thin2_21: C3_C C3_DEGEN E40_POS F50_CASE3 F50_GROW_TRI F50_TOUCH
        Case { a: Spec::Tri([[0x3f99ebc7, 0x00000000, 0x00000000, 0x3f800000], [0x3f0e312d, 0x33d6bf95, 0x00000000, 0x3f800000], [0xbee39534, 0x00000000, 0x00000000, 0x3f800000]], [0x00000000, 0x00000000, 0x00000000, 0x00000000]), b: Spec::Hull(&[[0x00000000, 0x00000000, 0x00000000]]), atb: [0x3f800000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0x3eff725d, 0x3356bf95, 0x00000000, 0x00000000], count: 3, va: [0x3f99ebc7, 0x00000000, 0x00000000, 0x3f000000, 0x3f0e312d, 0x33d6bf95, 0x00000000, 0x3f000001, 0xbee39534, 0x00000000, 0x00000000, 0x3f000002, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], vb: [0x00000000, 0x00000000, 0x00000000, 0x3f000000, 0x00000000, 0x00000000, 0x00000000, 0x3f000000, 0x00000000, 0x00000000, 0x00000000, 0x3f000000, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], m: [0x3f341e60, 0xb356bf95, 0x00000000, 0x3f000000, 0x3d677fe8, 0x3356bf95, 0x00000000, 0x3f000001, 0xbf7183c8, 0xb356bf95, 0x00000000, 0x3f000002, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], ret: 0, va_out: [0x3f99ebc7, 0x00000000, 0x00000000, 0x3f000000, 0x3f0e312d, 0x33d6bf95, 0x00000000, 0x3f000001, 0xbee39534, 0x00000000, 0x00000000, 0x3f000002, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], vb_out: [0x00000000, 0x00000000, 0x00000000, 0x3f000000, 0x00000000, 0x00000000, 0x00000000, 0x3f000000, 0x00000000, 0x00000000, 0x00000000, 0x3f000000, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], out: [0x80000000, 0x00000000, 0x3f800000, 0x00000000, 0x3eff725b, 0x00000000, 0x00000000, 0x3f000001, 0x00000000] },
        // sph60_0 (the face budget; the extraction walks removed faces, so out.dist = −d of a removed face = 0xFF7FFFEE): A10_SWAP C30_FRESH_SLOTS C30_LOOP C30_TAIL C3_REGULAR C50_EXTRACT E40_NEG E40_POS F50_CASE1 F50_CASE2 F50_CASE3 F50_CASE4 F50_GROW_PT F50_GROW_SEG F50_GROW_TRI F50_PT_TAKE_NEG F50_SEG_TAKE_C F50_TETRA_READY F9_BUDGET F9_CONTINUE H60_FL_NOT1 H60_HORIZON_EDGE H60_RECURSE H70_MINV
        Case { a: Spec::Hull(&[[0x3e3a2ce4, 0x3f7bbbbc, 0x00000000], [0xbe6bc4ea, 0x3f733333, 0x3e57fbe1], [0x3d0f1d2a, 0x3f6aaaab, 0xbecbd6b2], [0x3e92061d, 0x3f622222, 0x3ebe7659], [0xbf04cb7e, 0x3f59999a, 0xbdbbea97], [0x3ef9501d, 0x3f511111, 0xbe9e97ad], [0xbe253e50, 0x3f488889, 0x3f19aca0], [0xbe9c16c9, 0x3f400000, 0xbf16451b], [0x3f27b47a, 0x3f377777, 0x3e74fb7c], [0xbf2cc454, 0x3f2eeeef, 0x3e8ea19f], [0x3ea4e9a5, 0x3f266666, 0xbf303454], [0x3e71420f, 0x3f1dddde, 0x3f404acb], [0xbf33e79e, 0x3f155555, 0xbed08458], [0x3f50d0bd, 0x3f0ccccd, 0xbe37a141], [0xbefc1e3b, 0x3f044444, 0x3f334e57], [0xbde667f0, 0x3ef77777, 0xbf5e40e0], [0x3f2ecf7b, 0x3ee66666, 0x3f135498], [0xbf68853d, 0x3ed55555, 0x3d19d8e3], [0x3f27993d, 0x3ec44444, 0xbf26c871], [0xbd313bb3, 0x3eb33333, 0x3f6f8d4d], [0xbf1b949a, 0x3ea22222, 0xbf3a6ffa], [0x3f735124, 0x3e911111, 0x3e02f3aa], [0xbf4b7788, 0x3e800000, 0x3f0d9126], [0x3e5b6900, 0x3e5dddde, 0xbf73d336], [0x3efa3df9, 0x3e3bbbbc, 0x3f5a5a57], [0xbf712147, 0x3e19999a, 0xbe99daa5], [0x3f66cebb, 0x3deeeeef, 0xbed54723], [0xbec4f9cb, 0x3daaaaab, 0x3f6b54ed], [0xbead1221, 0x3d4ccccd, 0xbf70972a], [0x3f6293b8, 0x3c888889, 0x3eee2a42], [0xbf77828b, 0xbc888889, 0x3e827c54], [0x3f0a4802, 0xbd4ccccd, 0xbf570f26], [0x3e2cd682, 0xbdaaaaab, 0x3f7b6c71], [0xbf490473, 0xbdeeeeef, 0xbf1baddd], [0x3f7c3d4c, 0xbe19999a, 0xbda72e20], [0xbf2ae5d6, 0xbe3bbbbc, 0x3f38bc4a], [0x3b9c0de1, 0xbe5dddde, 0xbf79ea79], [0x3f268a72, 0xbe800000, 0x3f379641], [0xbf74763b, 0xbe911111, 0xbdb540db], [0x3f416cc6, 0xbea22222, 0xbf12cd77], [0xbe2bafcd, 0xbeb33333, 0x3f6bef7e], [0xbefbdcec, 0xbec44444, 0xbf481e24], [0x3f60716b, 0xbed55555, 0x3e760ac9], [0xbf4b655a, 0xbee66666, 0x3ed0c244], [0x3e9bcf5c, 0xbef77777, 0xbf5222a7], [0x3ea54884, 0xbf044444, 0x3f4b01d2], [0xbf41341d, 0xbf0ccccd, 0xbeb72024], [0x3f46b3bd, 0xbf155555, 0xbe750c45], [0xbecbcbab, 0xbf1dddde, 0x3f2ddeda], [0xbe236113, 0xbf266666, 0xbf3e3505], [0x3f186028, 0xbf2eeeef, 0x3ed87b22], [0xbf312af9, 0xbf377777, 0x3db0a406], [0x3edb81b0, 0xbf400000, 0xbf00f153], [0x3cb99327, 0xbf488889, 0x3f1f063d], [0xbecf66cc, 0xbf511111, 0xbed27594], [0x3f06ae31, 0xbf59999a, 0x3cdc5c94], [0xbeb903a3, 0xbf622222, 0x3e98de32], [0x3d62329c, 0xbf6aaaab, 0xbecaa8c3], [0x3e355558, 0xbf733333, 0x3e83ad14], [0xbe356f2d, 0xbf7bbbbc, 0xbd26fd8c]]), b: Spec::Hull(&[[0x00000000, 0x00000000, 0x00000000]]), atb: [0x3f800000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000], count: 1, va: [0x3e3a2ce4, 0x3f7bbbbc, 0x00000000, 0x3f000000, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], vb: [0x00000000, 0x00000000, 0x00000000, 0x3f000000, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], m: [0x3e3a2ce4, 0x3f7bbbbc, 0x00000000, 0x3f000000, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], ret: 2, va_out: [0x3f2ecf7b, 0x3ee66666, 0x3f135498, 0x3f000010, 0x3e2cd682, 0xbdaaaaab, 0x3f7b6c71, 0x3f000020, 0x3f268a72, 0xbe800000, 0x3f379641, 0x3f000025, 0x3f7c3d4c, 0xbe19999a, 0xbda72e20, 0x3f000022], vb_out: [0x00000000, 0x00000000, 0x00000000, 0x3f000003, 0x00000000, 0x00000000, 0x00000000, 0x3f000003, 0x00000000, 0x00000000, 0x00000000, 0x3f000003, 0x00000000, 0x00000000, 0x00000000, 0x3f000003], out: [0xbf03e910, 0xbe169369, 0xbf582511, 0x80000000, 0x3eee7a6c, 0x3e081c90, 0x3f4361c6, 0x3f000019, 0xff7fffee] },
    ];

    /// Every [`CASES`] run: the return, both arrays (all four slots) and out9, word for word.
    #[test]
    fn the_port_matches_the_listing_on_every_reached_path() {
        for (i, c) in CASES.iter().enumerate() {
            let (sa, sb) = (shape(&c.a), shape(&c.b));
            let (mut va, mut vb) = (slots(&c.va), slots(&c.vb));
            let mut out = [f32::from_bits(0xAAAA_AAAA); 9];
            let r = penetration_depth(&*sa, &*sb, &c.atb.map(f32::from_bits), f32::from_bits(0x38D1_B717), &mut va, &mut vb, &slots(&c.m), c.count, &mut out);
            assert_eq!(r, c.ret, "case {i}: return");
            assert_eq!(words(&va), c.va_out.to_vec(), "case {i}: A");
            assert_eq!(words(&vb), c.vb_out.to_vec(), "case {i}: B raw");
            assert_eq!(out.iter().map(|x| x.to_bits()).collect::<Vec<_>>(), c.out.to_vec(), "case {i}: out9");
        }
    }

    /// The translation after each perturbed attempt 2..19 (`0x941DDD`, ctx `+0x30`..`+0x38`), from the
    /// listing interpreter's run of [`CASES`]' first case, which perturbs eighteen times before the
    /// fallback (its outputs do not depend on these).
    #[test]
    fn the_perturbation_moves_the_translation_as_the_listing() {
        const T: [[u32; 3]; 18] = [
            [0x3e999a53, 0xbe4ccb5a, 0x3f00005d],
            [0x3e99a885, 0xbe4caef6, 0x3f000776],
            [0x3e99a9f9, 0xbe4cac0f, 0x3f000830],
            [0x3e99b8e5, 0xbe4c8e37, 0x3f000fa6],
            [0x3e99bb13, 0xbe4c89dc, 0x3f0010bd],
            [0x3e99cab9, 0xbe4c6a90, 0x3f001890],
            [0x3e99cda1, 0xbe4c64c1, 0x3f001a04],
            [0x3e99de01, 0xbe4c4401, 0x3f002234],
            [0x3e99e1a3, 0xbe4c3cbd, 0x3f002405],
            [0x3e99f2bd, 0xbe4c1a88, 0x3f002c92],
            [0x3e99f719, 0xbe4c11d0, 0x3f002ec0],
            [0x3e9a08ed, 0xbe4bee27, 0x3f0037aa],
            [0x3e9a0e03, 0xbe4be3fb, 0x3f003a35],
            [0x3e9a2091, 0xbe4bbede, 0x3f00437c],
            [0x3e9a2661, 0xbe4bb33e, 0x3f004664],
            [0x3e9a39aa, 0xbe4b8cad, 0x3f005008],
            [0x3e9a4034, 0xbe4b7f99, 0x3f00534d],
            [0x3e9a5437, 0xbe4b5794, 0x3f005d4e],
        ];
        let c = &CASES[0];
        let (sa, sb) = (shape(&c.a), shape(&c.b));
        let (mut va, mut vb) = (slots(&c.va), slots(&c.vb));
        let mut ctx = Ctx { shape_a: &*sa, shape_b: &*sb, t: c.atb.map(f32::from_bits), t_w: Some(0.0), eps: 0.0, eps2: 0.0, attempt: 1, a: &mut va, b: &mut vb, m: slots(&c.m), count: 0 };
        for want in &T {
            ctx.attempt += 1;
            ctx.perturb();
            assert_eq!([ctx.t[12].to_bits(), ctx.t[13].to_bits(), ctx.t[14].to_bits()], *want, "attempt {}", ctx.attempt);
            assert_eq!(ctx.t_w, None);
        }
    }

    /// Point A at aTb's translation moved by the deltas of attempts 2 and 3, point B at its origin:
    /// attempts 0..2 end at `0x9418DA` (res 3) and attempt 3 meets the separated exit `0x94183E` with
    /// dir = −T.t, whose out.n.w is −(T.t.w + the never-written lane of `0x941DB9`). The listing
    /// interpreter's two stack poisons give two different words there (every other word of out9, A
    /// and B agree); the port carries that lane as NaN.
    #[test]
    fn the_never_written_lane_on_the_separated_exit_is_carried_as_nan() {
        let a = Spec::Hull(&[[0x38eeb635, 0x38eeb635, 0xbf7ff88a]]);
        let b = Spec::Hull(&[[0, 0, 0]]);
        let (sa, sb) = (shape(&a), shape(&b));
        let nan = 0x7FC0_DEAD;
        let mut va = slots(&[0x38eeb635, 0x38eeb635, 0xbf7ff88a, 0x3f000000, nan, nan, nan, nan, nan, nan, nan, nan, nan, nan, nan, nan]);
        let mut vb = slots(&[0, 0, 0, 0x3f000000, nan, nan, nan, nan, nan, nan, nan, nan, nan, nan, nan, nan]);
        let m = slots(&[0x38eeb635, 0x38eeb635, 0x38eec000, 0x3f000000, nan, nan, nan, nan, nan, nan, nan, nan, nan, nan, nan, nan]);
        let atb = [0x3f800000, 0, 0, 0, 0, 0x3f800000, 0, 0, 0, 0, 0x3f800000, 0, 0, 0, 0xbf800000, 0].map(f32::from_bits);
        let mut out = [0.0; 9];
        penetration_depth(&*sa, &*sb, &atb, f32::from_bits(0x38D1_B717), &mut va, &mut vb, &m, 1, &mut out);
        assert!(out[3].is_nan(), "{out:?}");
        assert!(out[0..3].iter().chain(&out[4..9]).all(|x| x.is_finite()), "{out:?}");
    }
}

/// The exe's own bytes for the functions of this file (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`, made by
/// `mercs2_probe fn-vectors`), each read and compared bit for bit against the port's item below.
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

    /// The x87 extended value an `st0` capture holds (10 bytes: the 64-bit significand, then sign and 15-bit exponent),
    /// as the f32 it is. The exe's code leaves a float there (`FSTP float` then `FLD float`), so its significand has 24
    /// significant bits; a value with more is not an f32 and the function panics rather than round it.
    fn st0_f32(b: &[u8]) -> f32 {
        let mant = u64::from_le_bytes(b[0..8].try_into().expect("8 significand bytes"));
        let se = u16::from_le_bytes([b[8], b[9]]);
        let negative = se & 0x8000 != 0;
        let exp = i32::from(se & 0x7FFF);
        if mant == 0 {
            return if negative { -0.0 } else { 0.0 };
        }
        assert_eq!(mant & ((1 << 40) - 1), 0, "st0 holds more than an f32's 24 significant bits: {b:02x?}");
        assert!(exp != 0x7FFF && exp != 0, "st0 is a finite normal value here: {b:02x?}");
        // mant = significand * 2^63 with the integer bit at 63; the 24-bit significand is mant >> 40
        let k = exp - 16383 - 23;
        let v = ((mant >> 40) as f64) * 2f64.powi(k);
        let v = if negative { -v } else { v };
        v as f32
    }

    /// `0x9407B0`, the epa's pseudo-random step (`lcg`): `eax = n` in, `st0` = `(f32)((0x3039 - n*0x3E39B193) & 0x7FFFFFFF) *
    /// 2^-31` out. The masking takes both sign outcomes over the cases (checked below).
    #[test]
    fn fn_009407b0_lcg() {
        let v = load(include_str!("../../tests/fn_vectors/009407b0.vec"), "0x009407b0");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (305, 0));
        let (mut high_bit_set, mut high_bit_clear) = (0, 0);
        for c in ok {
            let n = c.input_u32(0) as i32;
            let sub = LCG_ADD.wrapping_sub(n.wrapping_mul(LCG_MUL));
            if sub < 0 {
                high_bit_set += 1;
            } else {
                high_bit_clear += 1;
            }
            let want = st0_f32(&c.outputs[0]);
            assert_eq!(lcg(n).to_bits(), want.to_bits(), "case {} n {n}", c.index);
        }
        assert!(high_bit_set > 0 && high_bit_clear > 0, "the cases reach both sides of the mask ({high_bit_set}, {high_bit_clear})");
    }

    /// The little-endian dword at `off` of a captured buffer.
    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// `0x944040`, Poly::clear: the face flags (`+0x44` of each face, faces at `+0xF70`) and the vertex links (`+0x30` of
    /// each record, records at `+0x20`) of the first `nf` and `nv` entries go to 0; nothing else of the polytope is
    /// written. The port's faces and vertex records are the vectors' `nf` and `nv` entries, mapped field by field (a
    /// link of 0 is the port's `None`). Branches: both counts positive, one of them 0, both 0 (checked below).
    #[test]
    fn fn_00944040_clear() {
        let v = load(include_str!("../../tests/fn_vectors/00944040.vec"), "0x00944040");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (44, 0));
        let (mut both, mut faces_only, mut vrecs_only, mut neither) = (0, 0, 0, 0);
        for c in ok {
            let (inp, out) = (&c.inputs[0], &c.outputs[0]);
            let nv = word(inp, 0x08) as usize;
            let nf = word(inp, 0x10) as usize;
            match (nf > 0, nv > 0) {
                (true, true) => both += 1,
                (true, false) => faces_only += 1,
                (false, true) => vrecs_only += 1,
                (false, false) => neither += 1,
            }
            let mut poly = Poly {
                tol: 0.0,
                minv: 0.0,
                vrecs: (0..nv)
                    .map(|i| {
                        let raw = word(inp, 0x20 + 0x40 * i + 0x30);
                        Vrec { m: [0.0; 4], a: [0.0; 4], b: [0.0; 4], link: (raw != 0).then_some(raw as usize) }
                    })
                    .collect(),
                removed: Vec::new(),
                faces: (0..nf)
                    .map(|j| Face {
                        n: [0.0; 4],
                        he: [HalfEdge { vrec: 0, next: 0, twin: 0, face: 0 }; 3],
                        d: 0.0,
                        flag: word(inp, 0xF70 + 0x50 * j + 0x44) as i32,
                    })
                    .collect(),
            };
            poly.clear();
            // what the exe writes: the zeroed dwords, and nothing else
            let mut want = inp.clone();
            for i in 0..nv {
                let off = 0x20 + 0x40 * i + 0x30;
                want[off..off + 4].copy_from_slice(&[0; 4]);
                assert_eq!(poly.vrecs[i].link, None, "case {} vertex {i} link", c.index);
            }
            for j in 0..nf {
                let off = 0xF70 + 0x50 * j + 0x44;
                want[off..off + 4].copy_from_slice(&[0; 4]);
                assert_eq!(poly.faces[j].flag, 0, "case {} face {j} flag", c.index);
            }
            assert_eq!(out, &want, "case {} the object after clear", c.index);
        }
        assert!(both > 0 && faces_only > 0 && vrecs_only > 0 && neither > 0, "the cases reach every branch ({both}, {faces_only}, {vrecs_only}, {neither})");
    }

    /// `0x942570`, the visibility test (`Poly::visible`): the face (this), v, poly (its tol), &minv, and v0's record (the
    /// face's first vertex, through its pointer). The code in eax and the tol and minv the function writes are compared
    /// bit for bit. Covers ONLY the x87 control word 0x027F (53-bit precision, the main thread's); at 0x007F (24-bit, the
    /// Pimp worker's) the exe's `minv` differs in its low bits on some rows. Which thread runs the EPA is not settled, so
    /// 0x942570 stays open.
    #[test]
    fn fn_00942570_visible_cw_027f_only() {
        let v = load(include_str!("../../tests/fn_vectors/00942570.vec"), "0x00942570");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (461, 0));
        let rec = |b: &[u8]| -> Vec4 { [f32::from_bits(word(b, 0)), f32::from_bits(word(b, 4)), f32::from_bits(word(b, 8)), 0.0] };
        let (mut code1, mut code2, mut code4, mut raised) = (0, 0, 0, 0);
        for c in ok {
            let (face, vin, poly_in, minv_in, v0) = (&c.inputs[0], &c.inputs[1], &c.inputs[2], &c.inputs[3], &c.inputs[4]);
            let tol_in = word(poly_in, 0);
            let mut poly = Poly {
                tol: f32::from_bits(tol_in),
                minv: f32::from_bits(word(minv_in, 0)),
                vrecs: vec![
                    Vrec { m: rec(v0), a: [0.0; 4], b: [0.0; 4], link: None },
                    Vrec { m: rec(vin), a: [0.0; 4], b: [0.0; 4], link: None },
                ],
                removed: Vec::new(),
                faces: vec![Face {
                    n: rec(face),
                    he: [HalfEdge { vrec: 0, next: 0, twin: 0, face: 0 }; 3],
                    d: 0.0,
                    flag: 0,
                }],
            };
            let code = poly.visible(0, 1);
            assert_eq!(code, word(&c.outputs[0], 0) as i32, "case {} code", c.index);
            assert_eq!(poly.tol.to_bits(), word(&c.outputs[1], 0), "case {} tol", c.index);
            assert_eq!(poly.minv.to_bits(), word(&c.outputs[2], 0), "case {} minv", c.index);
            match code {
                1 => code1 += 1,
                2 => code2 += 1,
                4 => code4 += 1,
                other => panic!("case {}: the function returns 1, 2 or 4, not {other}", c.index),
            }
            if poly.tol.to_bits() != tol_in {
                raised += 1;
            }
        }
        assert!(code1 > 0 && code2 > 0 && code4 > 0 && raised > 0, "the cases reach every branch ({code1}, {code2}, {code4}, raised {raised})");
    }

    /// `0x9426A0`, `Poly::min_face`: the first face of least distance over the `nf` faces (`+0x10`), each face's distance at
    /// `+0xFB0 + 0x50 k`. eax is the chosen face's address: the harness allocates the object at `0x0E000100` (the
    /// spec's header), so the index is `(eax − 0x0E000100 − 0xF70) / 0x50`. Compared as that index.
    #[test]
    fn fn_009426a0_min_face() {
        const OBJECT: u32 = 0x0E00_0100;
        const FACES: u32 = 0xF70;
        let v = load(include_str!("../../tests/fn_vectors/009426a0.vec"), "0x009426a0");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (214, 0));
        let (mut small, mut block, mut blocks) = (0, 0, 0);
        for c in ok {
            let inp = &c.inputs[0];
            let nf = word(inp, 0x10) as usize;
            match nf {
                0 | 1 => small += 1,
                2..=4 => block += 1,
                _ => blocks += 1,
            }
            let poly = Poly {
                tol: 0.0,
                minv: 0.0,
                vrecs: Vec::new(),
                removed: Vec::new(),
                faces: (0..nf)
                    .map(|k| Face {
                        n: [0.0; 4],
                        he: [HalfEdge { vrec: 0, next: 0, twin: 0, face: 0 }; 3],
                        d: f32::from_bits(word(inp, 0xFB0 + 0x50 * k)),
                        flag: 0,
                    })
                    .collect(),
            };
            let eax = word(&c.outputs[0], 0);
            let offset = eax.checked_sub(OBJECT + FACES).expect("eax is past the object's face array");
            assert_eq!(offset % 0x50, 0, "case {} eax {eax:#x} is not a face's address", c.index);
            assert_eq!(poly.min_face(), (offset / 0x50) as usize, "case {} nf {nf}", c.index);
        }
        assert!(small > 0 && block > 0 && blocks > 0, "the cases reach every count ({small}, {block}, {blocks})");
    }

    /// `0x9434E0` (`Poly::plane`, thiscall face), tested-agrees. The face object points at its three vertex records (+0x10,
    /// +0x20, +0x30; the port's vrecs 0, 1, 2). The exe writes the normal n = (v0 − v1) × (v1 − v2) scaled by 1/sqrt(|n|²)
    /// (0 when |n|² is ordered-equal to 0), with n.w = f32(s·0), to +0x00..+0x10, and d = f32((n.y·v0.y + n.x·v0.x) + n.z·v0.z)
    /// to +0x40. Every returned row is compared on those five words, bit for bit; every other object word is compared to its
    /// input (the exe does not write it). The sNaN rule applies on rows with a signalling input; the invalid-operation pair
    /// is the one the brief allows (exe 0xFFC00000, port 0x7FC00000).
    #[test]
    fn fn_9434e0_face_plane() {
        let v = load(include_str!("../../tests/fn_vectors/9434e0.vec"), "0x009434e0");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (61, 0), "every row returns");
        let word = |b: &[u8], at: usize| u32::from_le_bytes(b[at..at + 4].try_into().expect("four bytes"));
        let (mut zero_scale, mut scaled) = (0, 0);
        for c in ok {
            assert_eq!(c.inputs.len(), 4, "case {}: the object, then the vertex buffers at +0x20, +0x30, +0x10", c.index);
            let (obj_in, out) = (&c.inputs[0], &c.outputs[0]);
            let (v10, v20, v30) = (&c.inputs[3], &c.inputs[1], &c.inputs[2]);
            let verts: Vec<Vec4> = [v10, v20, v30].iter().map(|b| core::array::from_fn(|k| f32::from_bits(word(b, 4 * k)))).collect();
            let mut poly = Poly {
                tol: 0.0,
                minv: 0.0,
                vrecs: verts.iter().map(|&m| Vrec { m, a: [0.0; 4], b: [0.0; 4], link: None }).collect(),
                removed: Vec::new(),
                faces: vec![Face { n: [0.0; 4], he: [0, 1, 2].map(|e| HalfEdge { vrec: e, next: (e + 1) % 3, twin: 0, face: 0 }), d: 0.0, flag: 0 }],
            };
            poly.plane(0);
            let face = &poly.faces[0];
            if face.n[0] == 0.0 && face.n[1] == 0.0 && face.n[2] == 0.0 {
                zero_scale += 1;
            } else {
                scaled += 1;
            }
            let float_words: Vec<u32> = [v10, v20, v30].iter().flat_map(|b| (0..4).map(move |k| word(b, 4 * k))).collect();
            let is_nan = |x: u32| (x & 0x7F80_0000) == 0x7F80_0000 && (x & 0x007F_FFFF) != 0;
            let snan = float_words.iter().any(|&x| is_nan(x) && (x & 0x0040_0000) == 0);
            let norm = |x: u32| if snan && is_nan(x) { x | 0x0040_0000 } else { x };
            let same = |port: u32, exe: u32| norm(port) == norm(exe) || (norm(exe) == 0xFFC0_0000 && norm(port) == 0x7FC0_0000);
            for k in 0..4 {
                let (port, exe) = (face.n[k].to_bits(), word(out, 4 * k));
                assert!(same(port, exe), "case {}: normal word {k}: port {port:#010x}, exe {exe:#010x}", c.index);
            }
            let (port, exe) = (face.d.to_bits(), word(out, 0x40));
            assert!(same(port, exe), "case {}: d: port {port:#010x}, exe {exe:#010x}", c.index);
            for at in (0x10..0x50).step_by(4).filter(|&at| at != 0x40) {
                assert_eq!(word(out, at), word(obj_in, at), "case {}: the word at +{at:#x} is not written by the exe", c.index);
            }
        }
        assert!(zero_scale > 0 && scaled > 0, "rows with a zero normal and with a scaled one ({zero_scale}, {scaled}) both occur");
    }
}
