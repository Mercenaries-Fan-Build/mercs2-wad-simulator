//! The GSK closest-point query between two convex shapes as pc-v10 runs it: the wrapper
//! `FUN_00913970`, the core `FUN_00912130` with its callees (the triangle classifier `FUN_0090E200`,
//! the segment/triangle step `FUN_0090F7D0`, the tetrahedron reducer `FUN_0090E640` and its tie
//! breaker `FUN_0090E010`, segment/segment `FUN_009219B0`, the penetration fallback `FUN_009118D0`
//! and its simplex reducer `FUN_00910030`), and the cache write-back `FUN_0090FE80`.
//!
//! Sources: the notes repo's [`docs/reverse_engineer/havok_contact/n2/gsk/gsk_core.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n2/gsk/gsk_core.md),
//! `convex_triangle.md` §2.3 and §3, `manifold_arithmetic.md` §4.5 and `support_and_tim.md` §1, each
//! function read again in the listings of the patched copy (`objdump -d --x86-asm-syntax=intel`) at
//! the addresses named below. Every x87 expression follows [`super::x87`]: operands in `f64`, rounded
//! to `f32` at every `fstp dword`. Vertex moves (`fld dword` + `fstp dword` per lane) are raw-bit
//! copies.

use super::shape::{transform_position, ConvexShape, Transform, Vec4};
use super::x87::{fadd, fdiv, fmul, fsqrt, fsub, ld, st};

/// `f32 [0xB5A3B8]` = bits `0x2EDBE6FF` (1.0000000133e-10): the core's initial eps, doubled at the
/// head of every outer iteration (`0x91227B`, `0x912299`).
const GSK_EPS0: u32 = 0x2EDB_E6FF;
/// `f32 [0xB12A50]` = −1.0: TET_PT's sign (`0x91271E`) and the tie breaker's face mark (`0x90E18A`).
const MINUS_ONE: f32 = -1.0;
/// `f32 [0xBEAA2C]` = bits `0x80000000`: the classifier's n.w when it flips the normal (`0x90E53B`).
const FLIP_NW: u32 = 0x8000_0000;
/// `f32 [0xBEAB40]` = bits `0x7F7FFFEE`: the tetrahedron weight of a zero-area face (`0x90E92E`) and
/// the reducer's initial best distance (`0x9100A5`).
const BIG: u32 = 0x7F7F_FFEE;
/// `f32 [0xB5A398]` = bits `0x358637BE` (1.0000001e-6): the tetrahedron reducer's minimum weight
/// (`0x90EA4A`).
const TET_MIN_WEIGHT: u32 = 0x3586_37BE;
/// `f64 [0xB5A390]` = `0x3FF19999A0000000` (1.100000023841858): the tetrahedron reducer's
/// clear-winner ratio (`0x90EA65`).
const TET_RATIO: u64 = 0x3FF1_9999_A000_0000;
/// `f64 [0xB57010]` = `0x3EB0000000000000` (2⁻²⁰): segment/segment's near-parallel factor
/// (`0x921B34`).
const SEGSEG_PARALLEL: u64 = 0x3EB0_0000_0000_0000;
/// `f32 [0xB11AD0]` = 0: the segment/triangle step's crossing threshold (`0x90FC35`).
const ZERO: f32 = 0.0;
/// `f32 [0xB43C58]` = bits `0x38D1B717` (9.99999975e-5): the eps the penetration fallback passes to
/// `FUN_00941E10` (`0x911CDB`).
const EPA_EPS: u32 = 0x38D1_B717;
/// `u32 [0x245D664]` = 1 (.data, the same in the exe and the captures): the swap count the
/// write-back starts A's three-id rotation with after its first swap (`0x476D31`, reached from
/// `0x90FEB2`).
const WRITEBACK_A_FIRST_SWAP: i32 = 1;
/// The bits of a vertex's w lane the penetration fallback compares ids by (`0x911D2A`..).
const ID_MASK: u32 = 0xC0FF_FFFF;
/// `i8 [0xB5A560]`: the vertex a triangle region code keeps (≥ 0), or −8 + the edge (< 0)
/// (`0x9124E0`, `0x912773`).
const REGION_VERTEX: [i8; 16] = [-1, -1, 2, -1, 1, -1, -8, -1, 0, -1, -7, -1, -6, -1, -1, -1];
/// `i8 [0xB5A570]` = {2, 0, 1} (`0x9124EF`, `0x90E02D`, `0x910296`).
const PREV: [usize; 3] = [2, 0, 1];
/// `i8 [0xB5A572]` = {1, 2, 0} (`0x9124F8`, `0x90E023`, `0x910103`).
const NEXT: [usize; 3] = [1, 2, 0];
/// `u8 [0x91394C]`: the case of each `(dimA·8 | dimB) − 9` (`0x9122D0`); 10 is FAIL. The cases are
/// the dword table at `0x913920`.
const DISPATCH: [u8; 25] = [0, 1, 2, 3, 10, 10, 10, 10, 4, 5, 6, 10, 10, 10, 10, 10, 7, 8, 10, 10, 10, 10, 10, 10, 9];

/// Region code 0xE of `FUN_0090E200`: the point is inside all three edges.
const INSIDE: i32 = 0xE;

/// The first slot of A (`+0x20`) in [`Verts`].
const A: usize = 0;
/// The first slot of A's companion array (`+0x60`).
const AC: usize = 4;
/// The first slot of B in A space (`+0xA0`).
const B: usize = 8;
/// The first slot of B in B space (`+0xE0`).
const BRAW: usize = 12;
/// The generic code moves an array's companion through the array pointer + 0x40, four slots on.
const COMPANION: usize = 4;

/// The 12-byte GSK cache at agentData+0x00 (`convex_triangle.md` §2.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GskCache {
    /// `+0x00` u16 vertexId[4]: A's dimA ids, then B's dimB ids.
    pub vertex_ids: [u16; 4],
    /// `+0x08` dimA.
    pub dim_a: u8,
    /// `+0x09` dimB.
    pub dim_b: u8,
    /// `+0x0A` low nibble maxA, high nibble maxB.
    pub max_dims: u8,
    /// `+0x0B` flags: bit 0x10 weld-forced.
    pub flags: u8,
}

/// The GSK object's four vertex arrays (`+0x20`..`+0x11F`) as sixteen slots: A (`+0x20`, slots
/// 0..4), A's companion (`+0x60`, 4..8), B in A space (`+0xA0`, 8..12) and B raw (`+0xE0`, 12..16).
/// `init` marks the slots something wrote: the caller writes only A[0..dimA] and Braw[0..dimB]
/// (`0x9139CF`, `0x9139ED`), so the rest is the stack frame's garbage, which moves (`copy`, `swap`)
/// but must never be computed with.
#[derive(Clone, Debug)]
struct Verts {
    v: [Vec4; 16],
    init: [bool; 16],
}

impl Verts {
    #[track_caller]
    fn get(&self, i: usize) -> Vec4 {
        if !self.init[i] {
            panic!("GSK vertex slot {i} (+0x{:X}) is read before anything wrote it", 0x20 + 16 * i);
        }
        self.v[i]
    }

    fn set(&mut self, i: usize, v: Vec4) {
        self.v[i] = v;
        self.init[i] = true;
    }

    /// Four `fld dword` / `fstp dword` lane copies.
    fn copy(&mut self, dst: usize, src: usize) {
        self.v[dst] = self.v[src];
        self.init[dst] = self.init[src];
    }

    fn swap(&mut self, a: usize, b: usize) {
        self.v.swap(a, b);
        self.init.swap(a, b);
    }
}

/// How a case block of the core ends (`gsk_core.md` §3.2).
enum Exit {
    /// `0x91325E`: a new n was written.
    Normal,
    /// `0x912935`: no new normal.
    Fail,
    /// `0x91291E`: the simplex shrank; dispatch again without doubling eps.
    Redispatch,
}

/// The GSK object (`this` of `FUN_00912130`, a 16-byte aligned stack object of `FUN_00913970`;
/// `gsk_core.md` §2).
struct Gsk {
    /// `+0x000` dimA.
    dim_a: i32,
    /// `+0x004` dimB.
    dim_b: i32,
    /// `+0x008` maxA.
    max_a: i32,
    /// `+0x00C` maxB.
    max_b: i32,
    /// `+0x010` selects the clamp exit `0x9138DC` instead of the penetration fallback (read only at
    /// `0x913795`); `0x913970` writes 0 (`0x9139B8`), the convex agent's getPenetrations `0x8CE990`
    /// writes 1 (`0x8CEA3F`), and nothing in the core writes it.
    clamp: i32,
    /// `+0x014` "simplex changed".
    chg: i32,
    /// `+0x020`..`+0x11F` the vertex arrays.
    v: Verts,
    /// `+0x120` n (unwritten at entry).
    n: Option<Vec4>,
    /// `+0x130` the last `FUN_009219B0` output: point on A's segment, that minus the point on B's, the
    /// squared distance (unwritten at entry).
    seg: Option<[f32; 9]>,
    /// `+0x160` the last classifier's edge values (unwritten at entry).
    w: Option<Vec4>,
    /// `+0x170` dimB when the last normal was produced (unwritten at entry).
    last_b: Option<i32>,
    /// `+0x174` one-iteration block: 8 blocks A's support, −8 B's.
    blk: i32,
}

fn d3(p: &Vec4, q: &Vec4) -> [f32; 3] {
    [0, 1, 2].map(|k| st(ld(p[k]) - ld(q[k])))
}

fn d4(p: &Vec4, q: &Vec4) -> Vec4 {
    [0, 1, 2, 3].map(|k| st(ld(p[k]) - ld(q[k])))
}

/// `_CIsqrt` (`0x9EE730` → MSVCR80 through `[0xB053AC]`): `fsqrt` of st0.
fn sqrt(x: f32) -> f64 {
    ld(x).sqrt()
}

impl Gsk {
    /// `0x91398B`..`0x9139ED`: dims and max dims from the cache, `+0x10` = `clamp` (0 there), `+0x14` =
    /// 0, then A's ids through shapeA's vtable `+0x34` into A and B's (the ids after A's) through shapeB's
    /// into Braw; `0x8CEA13`..`0x8CEA87` the same with `+0x10` = 1.
    fn load(shape_a: &dyn ConvexShape, shape_b: &dyn ConvexShape, cache: &GskCache, clamp: i32) -> Gsk {
        let (dim_a, dim_b) = (usize::from(cache.dim_a), usize::from(cache.dim_b));
        if dim_a == 0 || dim_b == 0 || dim_a + dim_b > 4 {
            panic!("0x913970: cache dims ({dim_a}, {dim_b}) are not a simplex of the cache's four ids");
        }
        let mut g = Gsk {
            dim_a: dim_a as i32,
            dim_b: dim_b as i32,
            max_a: i32::from(cache.max_dims & 0xF),
            max_b: i32::from(cache.max_dims >> 4),
            clamp,
            chg: 0,
            v: Verts { v: [[0.0; 4]; 16], init: [false; 16] },
            n: None,
            seg: None,
            w: None,
            last_b: None,
            blk: 0,
        };
        let mut va = [[0.0f32; 4]; 4];
        shape_a.convert_vertex_ids(&cache.vertex_ids[..dim_a], &mut va[..dim_a]);
        let mut vb = [[0.0f32; 4]; 4];
        shape_b.convert_vertex_ids(&cache.vertex_ids[dim_a..dim_a + dim_b], &mut vb[..dim_b]);
        for (i, v) in va.iter().enumerate().take(dim_a) {
            g.v.set(A + i, *v);
        }
        for (i, v) in vb.iter().enumerate().take(dim_b) {
            g.v.set(BRAW + i, *v);
        }
        g
    }

    #[track_caller]
    fn n(&self) -> Vec4 {
        self.n.unwrap_or_else(|| panic!("GSK +0x120 (n) is read before any case wrote it"))
    }

    fn dim(&mut self, of_a: bool) -> &mut i32 {
        if of_a {
            &mut self.dim_a
        } else {
            &mut self.dim_b
        }
    }

    /// `FUN_00912130` (thiscall, `ret 0x10`): the closest points of the simplex in `self` (A in A
    /// space, B raw in B space), with `t` = aTb. Answers `out` = (n.xyz unit, A space; d = n·(A0 − B0))
    /// with EAX 0, or `None` for the clamp exit's EAX 4, which leaves `out` unwritten ([`Self::terminate`]).
    fn run(&mut self, shape_a: &dyn ConvexShape, shape_b: &dyn ConvexShape, t: &Transform) -> Option<Vec4> {
        // 0x912141..0x912269: B into A space, i = dimB − 1 down to 0.
        for i in (0..self.dim_b as usize).rev() {
            let r = self.v.get(BRAW + i);
            self.v.set(B + i, transform_position(t, &r));
        }
        let mut eps = f32::from_bits(GSK_EPS0);
        let mut iter: u32 = 0;
        loop {
            // 0x912290..0x9122B9
            eps = st(ld(eps) + ld(eps));
            iter = iter.wrapping_add(1);
            let sum0 = self.dim_a.wrapping_add(self.dim_b);
            self.blk = 0;
            let nonew = loop {
                match self.dispatch() {
                    Exit::Normal => {
                        self.last_b = Some(self.dim_b);
                        break false;
                    }
                    Exit::Fail => break true,
                    Exit::Redispatch => {}
                }
            };
            // POST 0x91293D: the bookkeeping, then (0x9129CC) FAIL terminates; n, L and d are
            // computed before that test but only read after it.
            self.chg |= self.dim_a.wrapping_sub(sum0).wrapping_add(self.dim_b);
            if nonew {
                return self.terminate(shape_a, shape_b, t);
            }
            let n = self.n();
            let len = st((ld(n[1]) * ld(n[1]) + ld(n[0]) * ld(n[0])) + ld(n[2]) * ld(n[2]));
            let w0 = d3(&self.v.get(A), &self.v.get(B));
            let d = st((ld(n[1]) * ld(w0[1]) + ld(n[0]) * ld(w0[0])) + ld(n[2]) * ld(w0[2]));
            let el_reg = ld(len) * ld(eps);
            // 0x9129F0: d·|d| ≤ L·eps (ordered), both unrounded.
            if ld(d) * ld(d.abs()) <= el_reg {
                return self.terminate(shape_a, shape_b, t);
            }
            // 0x9129FD: eps > L (ordered, strict).
            if eps > len {
                return self.terminate(shape_a, shape_b, t);
            }
            let el = st(el_reg);
            let odd = iter & 1 != 0;
            if odd && self.dim_a != self.max_a && self.blk != 8 && self.try_a(shape_a, el) {
                continue;
            }
            if self.dim_b != self.max_b && self.blk != -8 && self.try_b(shape_b, t, el) {
                continue;
            }
            if !odd && self.dim_a != self.max_a && self.blk != 8 && self.try_a(shape_a, el) {
                continue;
            }
            return Some(self.finish());
        }
    }

    /// `0x9122A0`..`0x9122D7` / `0x91291E`: `idx = (dimA·8 | dimB) − 9`, FAIL when above 24 unsigned,
    /// else the case `[0x913920 + 4·[0x91394C + idx]]`.
    fn dispatch(&mut self) -> Exit {
        let idx = ((self.dim_a << 3) | self.dim_b).wrapping_sub(9) as u32;
        if idx > 24 {
            return Exit::Fail;
        }
        match DISPATCH[idx as usize] {
            0 => self.pt_pt(),
            1 => self.pt_seg(),
            2 => self.pt_tri(),
            3 => self.pt_tet(),
            4 => self.seg_pt(),
            5 => self.seg_seg(),
            6 => self.seg_tri(true),
            7 => self.tri_pt(),
            8 => self.seg_tri(false),
            9 => self.tet_pt(),
            _ => Exit::Fail,
        }
    }

    /// PT_PT `0x913230`: n = A0 − B0, four lanes.
    fn pt_pt(&mut self) -> Exit {
        self.n = Some(d4(&self.v.get(A), &self.v.get(B)));
        Exit::Normal
    }

    /// PT_SEG `0x912D71` (A point a, B segment b0 b1).
    fn pt_seg(&mut self) -> Exit {
        let a = self.v.get(A);
        let (b0, b1) = (self.v.get(B), self.v.get(B + 1));
        let e = d3(&b1, &b0);
        let u1 = d3(&b1, &a);
        let u0 = d3(&b0, &a);
        let dot0 = st((ld(u0[0]) * ld(e[0]) + ld(u0[1]) * ld(e[1])) + ld(u0[2]) * ld(e[2]));
        let dot1 = st((ld(u1[0]) * ld(e[0]) + ld(u1[1]) * ld(e[1])) + ld(u1[2]) * ld(e[2]));
        // 0x912E3B / 0x912E4F: 8 when the dot is below 0 (strict, NaN no).
        let (f1, f0) = (dot1 < 0.0, dot0 < 0.0);
        if f1 == f0 {
            // 0x912F7B: a vertex region.
            if f1 {
                self.v.copy(B, B + 1);
                self.v.copy(BRAW, BRAW + 1);
            }
            self.dim_b -= 1;
            return self.pt_pt();
        }
        let e = unit(e);
        let c = [
            st(ld(u0[2]) * ld(u1[1]) - ld(u0[1]) * ld(u1[2])),
            st(ld(u1[2]) * ld(u0[0]) - ld(u0[2]) * ld(u1[0])),
            st(ld(u1[0]) * ld(u0[1]) - ld(u0[0]) * ld(u1[1])),
        ];
        // 0x912F1D..0x912F74: n = e × c, w from fldz.
        self.n = Some([
            st(ld(c[2]) * ld(e[1]) - ld(c[1]) * ld(e[2])),
            st(ld(e[2]) * ld(c[0]) - ld(c[2]) * ld(e[0])),
            st(ld(e[0]) * ld(c[1]) - ld(c[0]) * ld(e[1])),
            0.0,
        ]);
        Exit::Normal
    }

    /// SEG_PT `0x912FED` (A segment a0 a1, B point b): PT_SEG mirrored, n = c × e.
    fn seg_pt(&mut self) -> Exit {
        let (a0, a1) = (self.v.get(A), self.v.get(A + 1));
        let b = self.v.get(B);
        let e = d3(&a1, &a0);
        let u1 = d3(&a1, &b);
        let u0 = d3(&a0, &b);
        let dot0 = st((ld(u0[0]) * ld(e[0]) + ld(u0[1]) * ld(e[1])) + ld(u0[2]) * ld(e[2]));
        let dot1 = st((ld(u1[0]) * ld(e[0]) + ld(u1[1]) * ld(e[1])) + ld(u1[2]) * ld(e[2]));
        let (f1, f0) = (dot1 < 0.0, dot0 < 0.0);
        if f1 == f0 {
            // 0x9131F4
            if f1 {
                self.v.copy(A, A + 1);
                self.v.copy(AC, AC + 1);
            }
            self.dim_a -= 1;
            return self.pt_pt();
        }
        let e = unit(e);
        let c = [
            st(ld(u0[2]) * ld(u1[1]) - ld(u0[1]) * ld(u1[2])),
            st(ld(u1[2]) * ld(u0[0]) - ld(u0[2]) * ld(u1[0])),
            st(ld(u1[0]) * ld(u0[1]) - ld(u0[0]) * ld(u1[1])),
        ];
        // 0x913199..0x9131F0
        self.n = Some([
            st(ld(c[1]) * ld(e[2]) - ld(c[2]) * ld(e[1])),
            st(ld(c[2]) * ld(e[0]) - ld(e[2]) * ld(c[0])),
            st(ld(e[1]) * ld(c[0]) - ld(c[1]) * ld(e[0])),
            0.0,
        ]);
        Exit::Normal
    }

    /// PT_TET `0x912457`: the tetrahedron reducer with P = A0, T = B, sign +1 (`fld1`); the vertex it
    /// answers is replaced by B[3]; then PT_TRI.
    fn pt_tet(&mut self) -> Exit {
        let r = self.tet(self.v.get(A), B, 1.0);
        if r < 0 {
            return Exit::Fail;
        }
        self.dim_b -= 1;
        self.v.copy(B + r as usize, B + 3);
        self.v.copy(BRAW + r as usize, BRAW + 3);
        self.pt_tri()
    }

    /// TET_PT `0x91271E`: P = B0, T = A, sign f32 `[0xB12A50]`; only A is moved; then TRI_PT.
    fn tet_pt(&mut self) -> Exit {
        let r = self.tet(self.v.get(B), A, MINUS_ONE);
        if r < 0 {
            return Exit::Fail;
        }
        self.dim_a -= 1;
        self.v.copy(A + r as usize, A + 3);
        self.tri_pt()
    }

    /// PT_TRI `0x9124CC` (A point, B triangle).
    fn pt_tri(&mut self) -> Exit {
        let code = self.classify(self.v.get(A), B, 8);
        if code == INSIDE {
            return Exit::Normal;
        }
        let k = REGION_VERTEX[code as usize];
        if k < 0 {
            // 0x912D09: an edge region; the triangle loses vertex j, then PT_SEG.
            let mut j = (k + 8) as usize;
            if j > 3 {
                j = 1;
            }
            self.dim_b -= 1;
            self.v.copy(B + j, B + 2);
            self.v.copy(BRAW + j, BRAW + 2);
            return self.pt_seg();
        }
        let k = k as usize;
        let (c1, c2) = (PREV[k], NEXT[k]);
        let bk = self.v.get(B + k);
        let u = d3(&self.v.get(A), &bk);
        let e1 = d3(&self.v.get(B + c1), &bk);
        let e2 = d3(&self.v.get(B + c2), &bk);
        self.dim_b = 2;
        let d1 = st((ld(e1[0]) * ld(u[0]) + ld(e1[1]) * ld(u[1])) + ld(e1[2]) * ld(u[2]));
        // 0x9125DB: `fldz; fcom d1; test ah, 0x41; jne` — on only when 0 > d1.
        if !(d1 < 0.0) {
            self.v.copy(B + c2, B + 2);
            self.v.copy(BRAW + c2, BRAW + 2);
            return Exit::Redispatch;
        }
        self.v.copy(B + c1, B + 2);
        self.v.copy(BRAW + c1, BRAW + 2);
        let d2 = st((ld(u[0]) * ld(e2[0]) + ld(u[1]) * ld(e2[1])) + ld(u[2]) * ld(e2[2]));
        // 0x912662
        if !(d2 < 0.0) {
            return Exit::Redispatch;
        }
        let j = if c2 as i32 == self.dim_b { c1 } else { c2 };
        self.dim_b = 1;
        self.v.copy(B + j, B + 1);
        self.v.copy(BRAW + j, BRAW + 1);
        Exit::Redispatch
    }

    /// TRI_PT `0x91275F` (A triangle, B point): PT_TRI with the roles swapped, the classifier's flag
    /// −8, only A moved, the edge path into SEG_PT.
    fn tri_pt(&mut self) -> Exit {
        let code = self.classify(self.v.get(B), A, -8);
        if code == INSIDE {
            return Exit::Normal;
        }
        let k = REGION_VERTEX[code as usize];
        if k < 0 {
            // 0x912FBD
            let mut j = (k + 8) as usize;
            if j > 3 {
                j = 1;
            }
            self.dim_a -= 1;
            self.v.copy(A + j, A + 2);
            return self.seg_pt();
        }
        let k = k as usize;
        let (c1, c2) = (PREV[k], NEXT[k]);
        let ak = self.v.get(A + k);
        let u = d3(&self.v.get(B), &ak);
        let e1 = d3(&self.v.get(A + c1), &ak);
        let e2 = d3(&self.v.get(A + c2), &ak);
        self.dim_a = 2;
        let d1 = st((ld(e1[1]) * ld(u[1]) + ld(e1[0]) * ld(u[0])) + ld(e1[2]) * ld(u[2]));
        // 0x91286D
        if !(d1 < 0.0) {
            self.v.copy(A + c2, A + 2);
            return Exit::Redispatch;
        }
        self.v.copy(A + c1, A + 2);
        let d2 = st((ld(u[1]) * ld(e2[1]) + ld(u[0]) * ld(e2[0])) + ld(u[2]) * ld(e2[2]));
        // 0x9128B8
        if !(d2 < 0.0) {
            return Exit::Redispatch;
        }
        let j = if c2 as i32 == self.dim_a { c1 } else { c2 };
        self.dim_a = 1;
        self.v.copy(A + j, A + 1);
        Exit::Redispatch
    }

    /// SEG_SEG `0x91232D`: `FUN_009219B0` on the two segments; code 0 is an interior pair with
    /// n = dA × dB turned towards A0 − B0, otherwise the ends it names are kept.
    fn seg_seg(&mut self) -> Exit {
        let (a0, a1) = (self.v.get(A), self.v.get(A + 1));
        let (b0, b1) = (self.v.get(B), self.v.get(B + 1));
        let da = d4(&a1, &a0);
        let db = d4(&b1, &b0);
        let (r, out) = segment_segment(&a0, &da, &b0, &db);
        self.seg = Some(out);
        if r == 0 {
            // 0x912C10
            let n = [
                st(ld(db[2]) * ld(da[1]) - ld(db[1]) * ld(da[2])),
                st(ld(da[2]) * ld(db[0]) - ld(db[2]) * ld(da[0])),
                st(ld(da[0]) * ld(db[1]) - ld(db[0]) * ld(da[1])),
                0.0,
            ];
            let w0 = d3(&a0, &b0);
            let s = st((ld(n[1]) * ld(w0[1]) + ld(n[0]) * ld(w0[0])) + ld(n[2]) * ld(w0[2]));
            // 0x912CC3: `fldz; fcomp s; test ah, 0x41; jne` keeps n unless 0 > s.
            self.n = Some(if s < 0.0 { n.map(|x| -x) } else { n });
            return Exit::Normal;
        }
        // 0x9123B9..0x912452
        if r & 1 != 0 {
            self.v.copy(A, A + 1);
        }
        if r & 3 != 0 {
            self.dim_a = 1;
        }
        if r & 4 != 0 {
            self.v.copy(B, B + 1);
            self.v.copy(BRAW, BRAW + 1);
            self.dim_b = 1;
        } else if r & 8 != 0 {
            self.dim_b = 1;
        }
        Exit::Redispatch
    }

    /// SEG_TRI `0x9122DE` (`seg_is_a`: A segment, B triangle, sign +8) and TRI_SEG `0x9122FA`
    /// (B segment, A triangle, sign −8): `FUN_0090F7D0` with prev2 = (lastB == 2); 1 is FAIL, 2 goes
    /// straight to SEG_SEG, anything else is NORMAL.
    fn seg_tri(&mut self, seg_is_a: bool) -> Exit {
        let last_b = self.last_b.unwrap_or_else(|| panic!("GSK +0x170 (lastB) is read at 0x9122DE/0x9122FA before any normal was produced"));
        let prev2 = last_b == 2;
        let r = if seg_is_a { self.segment_triangle(A, B, true, prev2, 8) } else { self.segment_triangle(B, A, false, prev2, -8) };
        match r {
            1 => Exit::Fail,
            2 => self.seg_seg(),
            _ => Exit::Normal,
        }
    }

    /// TRY_A (`0x912A37` on odd iterations, `0x9135B4` on even): A's support along −n into A[dimA];
    /// accepted when it advances past A0 (and A1, A2 of a segment or triangle) by more than eL.
    fn try_a(&mut self, shape_a: &dyn ConvexShape, el: f32) -> bool {
        let n = self.n();
        let dir = n.map(|x| -x);
        let k = self.dim_a as usize;
        if k > 3 {
            panic!("0x912A37: TRY_A with dimA {k} would write A[{k}] past A's four slots");
        }
        let v = shape_a.support(&dir);
        self.v.set(A + k, v);
        let q = |p: Vec4| {
            let w = d3(&v, &p);
            let dt = st((ld(w[0]) * ld(dir[0]) + ld(w[1]) * ld(dir[1])) + ld(w[2]) * ld(dir[2]));
            st(ld(dt) * ld(dt.abs()))
        };
        // 0x912B04: strict, NaN rejects.
        if !(el < q(self.v.get(A))) {
            return false;
        }
        // 0x912B84: NaN passes.
        if self.dim_a == 3 && q(self.v.get(A + 2)) < el {
            return false;
        }
        // 0x912BF2
        if (self.dim_a == 2 || self.dim_a == 3) && q(self.v.get(A + 1)) < el {
            return false;
        }
        self.dim_a += 1;
        self.chg = 1;
        true
    }

    /// TRY_B `0x9132AE`: B's support along Rᵀn (B space) into Braw[dimB]; the same acceptance
    /// against Braw; on acceptance B[dimB] = aTb·v (`0x913500`).
    fn try_b(&mut self, shape_b: &dyn ConvexShape, t: &Transform, el: f32) -> bool {
        let n = self.n();
        let (nx, ny, nz) = (ld(n[0]), ld(n[1]), ld(n[2]));
        let db = [
            st((ld(t[1]) * ny + nx * ld(t[0])) + ld(t[2]) * nz),
            st((nx * ld(t[4]) + ld(t[5]) * ny) + nz * ld(t[6])),
            st((ny * ld(t[9]) + nx * ld(t[8])) + nz * ld(t[10])),
            0.0,
        ];
        let k = self.dim_b as usize;
        if k > 3 {
            panic!("0x9132AE: TRY_B with dimB {k} would write Braw[{k}] past B's four slots");
        }
        let v = shape_b.support(&db);
        self.v.set(BRAW + k, v);
        let q = |p: Vec4| {
            let w = d3(&v, &p);
            let dt = st((ld(w[0]) * ld(db[0]) + ld(db[1]) * ld(w[1])) + ld(db[2]) * ld(w[2]));
            st(ld(dt) * ld(dt.abs()))
        };
        // 0x9133E5
        if !(el < q(self.v.get(BRAW))) {
            return false;
        }
        // 0x913472
        if self.dim_b == 3 && q(self.v.get(BRAW + 2)) < el {
            return false;
        }
        // 0x9134E9
        if (self.dim_b == 2 || self.dim_b == 3) && q(self.v.get(BRAW + 1)) < el {
            return false;
        }
        self.v.set(B + k, transform_position(t, &v));
        self.dim_b += 1;
        self.chg = 1;
        true
    }

    /// TERMINATE `0x913795`, reached from the three exits of the outer loop (`0x9129CC`, `0x9129F7`,
    /// `0x912A06`): with `+0x10` = 0 the penetration fallback, then FINISH (EAX 0). With `+0x10` ≠ 0 the
    /// clamp exit `0x9138DC` instead: when dimA + dimB is above 4 (signed, `jle` at `0x9138E6`), dimA
    /// above dimB (signed) gives (dimA, dimB) = (3, 1), else (1, 3); then EAX 4, with neither the fallback
    /// nor FINISH, so `out` and n are not written (`None`). ECX there is &dimB from `lea ecx, [esi + 4]`
    /// at `0x912959`, which every path to the three exits passes and none rewrites.
    fn terminate(&mut self, shape_a: &dyn ConvexShape, shape_b: &dyn ConvexShape, t: &Transform) -> Option<Vec4> {
        if self.clamp != 0 {
            if self.dim_a.wrapping_add(self.dim_b) > 4 {
                (self.dim_a, self.dim_b) = if self.dim_a > self.dim_b { (3, 1) } else { (1, 3) };
            }
            return None;
        }
        self.penetration(shape_a, shape_b, t);
        Some(self.finish())
    }

    /// FINISH `0x9137BC`: n normalised (s = 0 when |n|² is ordered-equal to 0), out = (n.xyz,
    /// d = n·(A0 − B0)), and n.w = d.
    fn finish(&mut self) -> Vec4 {
        let w0 = d3(&self.v.get(A), &self.v.get(B));
        let n = self.n();
        let len = st((ld(n[1]) * ld(n[1]) + ld(n[0]) * ld(n[0])) + ld(n[2]) * ld(n[2]));
        // 0x91380F: `fucom; test ah, 0x44; jnp`.
        let s = if len == 0.0 { 0.0 } else { st(1.0 / ld(st(sqrt(len)))) };
        let n = n.map(|x| st(ld(s) * ld(x)));
        let dist = st((ld(n[1]) * ld(w0[1]) + ld(w0[0]) * ld(n[0])) + ld(n[2]) * ld(w0[2]));
        self.n = Some([n[0], n[1], n[2], dist]);
        [n[0], n[1], n[2], dist]
    }

    /// `FUN_0090E200` (thiscall, `ret 0xC`): the region of point `p` against the triangle at slot
    /// `t`. The code has bit 8/4/2 set when p is outside edge T1T2/T2T0/T0T1 (edge value strictly
    /// below 0); 0xE is inside. The edge values go to `+0x160`. With a nonzero flag n = the face
    /// normal, and inside a face that A0 − B0 is behind, n is turned and T0/T1 swapped.
    fn classify(&mut self, p: Vec4, t: usize, flag: i32) -> i32 {
        let (t0, t1, t2) = (self.v.get(t), self.v.get(t + 1), self.v.get(t + 2));
        let e0 = d3(&t2, &t1);
        let e1 = d3(&t0, &t2);
        let e2 = d3(&t1, &t0);
        let nn = [
            st(ld(e1[2]) * ld(e0[1]) - ld(e1[1]) * ld(e0[2])),
            st(ld(e0[2]) * ld(e1[0]) - ld(e1[2]) * ld(e0[0])),
            st(ld(e1[1]) * ld(e0[0]) - ld(e0[1]) * ld(e1[0])),
        ];
        let p1 = d3(&p, &t1);
        let p2 = d3(&p, &t2);
        let p0 = d3(&p, &t0);
        let c0 = [
            st(ld(p1[1]) * ld(e0[2]) - ld(p1[2]) * ld(e0[1])),
            st(ld(p1[2]) * ld(e0[0]) - ld(e0[2]) * ld(p1[0])),
            st(ld(e0[1]) * ld(p1[0]) - ld(e0[0]) * ld(p1[1])),
        ];
        let c1 = [
            st(ld(p2[1]) * ld(e1[2]) - ld(p2[2]) * ld(e1[1])),
            st(ld(p2[2]) * ld(e1[0]) - ld(e1[2]) * ld(p2[0])),
            st(ld(p2[0]) * ld(e1[1]) - ld(p2[1]) * ld(e1[0])),
        ];
        let c2 = [
            st(ld(p0[1]) * ld(e2[2]) - ld(p0[2]) * ld(e2[1])),
            st(ld(p0[2]) * ld(e2[0]) - ld(e2[2]) * ld(p0[0])),
            st(ld(e2[1]) * ld(p0[0]) - ld(p0[1]) * ld(e2[0])),
        ];
        let dot = |c: &[f32; 3]| st((ld(c[0]) * ld(nn[0]) + ld(c[1]) * ld(nn[1])) + ld(c[2]) * ld(nn[2]));
        let d = [dot(&c0), dot(&c1), dot(&c2)];
        self.w = Some([d[0], d[1], d[2], 0.0]);
        // 0x90E459..0x90E497
        let code = ((if d[0] < 0.0 { 8 } else { 0 }) | (if d[1] < 0.0 { 4 } else { 0 }) | (if d[2] < 0.0 { 2 } else { 0 })) & 0xE;
        if flag == 0 {
            return code;
        }
        self.n = Some([nn[0], nn[1], nn[2], 0.0]);
        if code != INSIDE {
            return code;
        }
        // 0x90E4CF: the GSK's own A0 − B0.
        let w = d3(&self.v.get(A), &self.v.get(B));
        let s = st((ld(w[0]) * ld(nn[0]) + ld(w[1]) * ld(nn[1])) + ld(w[2]) * ld(nn[2]));
        // 0x90E510: `fldz; fcomp s; test ah, 0x41; jne` returns unless 0 > s.
        if !(s < 0.0) {
            return INSIDE;
        }
        self.n = Some([-nn[0], -nn[1], -nn[2], f32::from_bits(FLIP_NW)]);
        self.v.swap(t, t + 1);
        self.v.swap(t + COMPANION, t + COMPANION + 1);
        let mut w = self.w.expect("written above");
        w.swap(0, 1);
        self.w = Some(w);
        self.chg = 1;
        INSIDE
    }

    /// `FUN_0090F7D0` (thiscall, `ret 0x18`): segment at slot `s` against triangle at slot `t`;
    /// `seg_is_a` says which dim is the segment's. Answers 1 (the segment crosses the triangle), 2 (a
    /// triangle vertex dropped) or 0 (a segment end dropped, or the segment end projects inside).
    fn segment_triangle(&mut self, s: usize, t: usize, seg_is_a: bool, prev2: bool, sign: i32) -> i32 {
        if prev2 {
            // 0x90F7E9
            let t2 = self.v.get(t + 2);
            let e1 = d4(&self.v.get(t + 1), &t2);
            let e0 = d4(&self.v.get(t), &t2);
            let nn = [
                st(ld(e0[2]) * ld(e1[1]) - ld(e0[1]) * ld(e1[2])),
                st(ld(e1[2]) * ld(e0[0]) - ld(e0[2]) * ld(e1[0])),
                st(ld(e1[0]) * ld(e0[1]) - ld(e0[0]) * ld(e1[1])),
            ];
            let tt0 = self.v.get(t);
            let (s0, s1) = (self.v.get(s), self.v.get(s + 1));
            let q0 = d3(&s0, &tt0);
            let q1 = d3(&s1, &tt0);
            let h0 = st((ld(q0[1]) * ld(nn[1]) + ld(nn[0]) * ld(q0[0])) + ld(q0[2]) * ld(nn[2]));
            let h1 = st((ld(nn[1]) * ld(q1[1]) + ld(nn[0]) * ld(q1[0])) + ld(nn[2]) * ld(q1[2]));
            // 0x90F90A / 0x90F920: `test ah, 5; jp` — 8 only below 0.
            if (h0 < 0.0) != (h1 < 0.0) {
                let tc = st(ld(h0) / (ld(h0) - ld(h1)));
                let sc = st(1.0 - ld(tc));
                let p = [
                    st(ld(s0[0]) * ld(sc) + ld(tc) * ld(s1[0])),
                    st(ld(s1[1]) * ld(tc) + ld(s0[1]) * ld(sc)),
                    st(ld(s1[2]) * ld(tc) + ld(sc) * ld(s0[2])),
                    st(ld(tc) * ld(s1[3]) + ld(s0[3]) * ld(sc)),
                ];
                if self.classify(p, t, 0) == INSIDE {
                    return 1;
                }
            } else {
                // 0x90F9BD: `fcompp |h1|, |h0|; test ah, 5; jp` swaps only when |h1| < |h0|.
                if h1.abs() < h0.abs() {
                    self.v.swap(s, s + 1);
                    self.v.swap(s + COMPANION, s + COMPANION + 1);
                }
                if self.classify(self.v.get(s), t, 8) == INSIDE {
                    *self.dim(seg_is_a) -= 1;
                    return 0;
                }
            }
            // EDGES 0x90FA9D: the segment against the triangle's edges T2→T1 and T2→T0.
            let s0 = self.v.get(s);
            let ds = d4(&self.v.get(s + 1), &s0);
            let t2 = self.v.get(t + 2);
            let (_, buf_a) = segment_segment(&s0, &ds, &t2, &e1);
            let (_, buf_b) = segment_segment(&s0, &ds, &t2, &e0);
            // 0x90FB04: k = 1 only when bufB's distance is strictly below bufA's.
            let k = usize::from(buf_b[8] < buf_a[8]);
            self.v.copy(t + k, t + 2);
            self.v.copy(t + COMPANION + k, t + COMPANION + 2);
            *self.dim(!seg_is_a) -= 1;
            return 2;
        }
        // 0x90FB67: the previous classifier's edge values and the previous normal.
        let saved = self.w.unwrap_or_else(|| panic!("GSK +0x160 (edge values) is read at 0x90FB75 before any classifier wrote them"));
        let n = self.n();
        let tt0 = self.v.get(t);
        let (s0, s1) = (self.v.get(s), self.v.get(s + 1));
        let r1 = d3(&s1, &tt0);
        let g1 = st((ld(n[1]) * ld(r1[1]) + ld(r1[0]) * ld(n[0])) + ld(n[2]) * ld(r1[2]));
        let r0 = d3(&s0, &tt0);
        let g0 = st((ld(n[1]) * ld(r0[1]) + ld(r0[0]) * ld(n[0])) + ld(n[2]) * ld(r0[2]));
        // 0x90FC35: crossing only when f32(g0·g1) < 0 (strict).
        if st(ld(g0) * ld(g1)) < ZERO {
            let tc = st(ld(g0) / (ld(g0) - ld(g1)));
            let sc = st(1.0 - ld(tc));
            let p = [
                st(ld(s0[0]) * ld(sc) + ld(s1[0]) * ld(tc)),
                st(ld(s1[1]) * ld(tc) + ld(s0[1]) * ld(sc)),
                st(ld(s1[2]) * ld(tc) + ld(sc) * ld(s0[2])),
                st(ld(sc) * ld(s0[3]) + ld(tc) * ld(s1[3])),
            ];
            if self.classify(p, t, 0) == INSIDE {
                return 1;
            }
        }
        // 0x90FCC0
        let code = self.classify(s1, t, 0);
        if code == INSIDE {
            *self.dim(seg_is_a) -= 1;
            self.v.copy(s, s + 1);
            self.blk = sign;
            self.v.copy(s + COMPANION, s + COMPANION + 1);
            return 0;
        }
        let new = self.w.expect("written by the classifier above");
        // (a·W_y) > (W_x·b) with a = f32(new_x' − W_x'), b = f32(new_y' − W_y'), products unrounded
        // (0x90FD66, 0x90FDA9, 0x90FE2A).
        let gt = |i: usize, j: usize| {
            let a = st(ld(new[i]) - ld(saved[i]));
            let b = st(ld(new[j]) - ld(saved[j]));
            ld(a) * ld(saved[j]) > ld(saved[i]) * ld(b)
        };
        // 0: T0 takes T2's place, 1: T1 does, 2: T2 is dropped.
        let drop = match code {
            6 => 0,
            0xA => 1,
            0xC => 2,
            8 if gt(1, 2) => 2,
            8 => 1,
            4 if gt(2, 0) => 0,
            4 => 2,
            2 if gt(0, 1) => 1,
            _ => 0,
        };
        if drop < 2 {
            self.v.copy(t + drop, t + 2);
            self.v.copy(t + COMPANION + drop, t + COMPANION + 2);
        }
        *self.dim(!seg_is_a) -= 1;
        2
    }

    /// `FUN_0090E640` (ecx = P, edx = T, one stack f32 sign; plain `ret`): which vertex of the
    /// tetrahedron at slot `t` to replace by T[3] for the point `p`, or −1.
    fn tet(&self, p: Vec4, t: usize, sign: f32) -> i32 {
        let tv = [self.v.get(t), self.v.get(t + 1), self.v.get(t + 2), self.v.get(t + 3)];
        let a = d3(&tv[2], &tv[1]);
        let b = d3(&tv[0], &tv[2]);
        let c = d3(&tv[1], &tv[0]);
        let d = d3(&tv[3], &tv[0]);
        let e = d3(&tv[3], &tv[1]);
        let f = d3(&tv[3], &tv[2]);
        let cross = |u: &[f32; 3], v: &[f32; 3]| {
            [
                st(ld(v[2]) * ld(u[1]) - ld(v[1]) * ld(u[2])),
                st(ld(u[2]) * ld(v[0]) - ld(v[2]) * ld(u[0])),
                st(ld(u[0]) * ld(v[1]) - ld(v[0]) * ld(u[1])),
            ]
        };
        let n = [cross(&a, &e), cross(&b, &f), cross(&c, &d)];
        let pr = d3(&p, &tv[3]);
        let r = [st(ld(pr[0]) * ld(sign)), st(ld(pr[1]) * ld(sign)), st(ld(sign) * ld(pr[2]))];
        let s = [
            st((ld(n[0][0]) * ld(r[0]) + ld(n[0][1]) * ld(r[1])) + ld(n[0][2]) * ld(r[2])),
            st((ld(n[1][0]) * ld(r[0]) + ld(n[1][1]) * ld(r[1])) + ld(n[1][2]) * ld(r[2])),
            st((ld(r[0]) * ld(n[2][0]) + ld(r[1]) * ld(n[2][1])) + ld(r[2]) * ld(n[2][2])),
            0.0,
        ];
        let w = [0, 1, 2].map(|i| {
            let q = st(ld(s[i]) * ld(s[i].abs()));
            let len = st((ld(n[i][0]) * ld(n[i][0]) + ld(n[i][1]) * ld(n[i][1])) + ld(n[i][2]) * ld(n[i][2]));
            // 0x90E928 / 0x90E973 / 0x90E9B2: `fucom; test ah, 0x44; jnp` on ordered-equal.
            if len == 0.0 {
                f32::from_bits(BIG)
            } else {
                st(ld(q) / ld(len))
            }
        });
        // 0x90E9CB..0x90EA48: ties and NaN go to the later index.
        let (mut idx, mut mx, mut mn) = (1, w[1], w[0]);
        if w[1] < w[0] {
            (idx, mx, mn) = (0, w[0], w[1]);
        }
        let second;
        if !(w[2] < mx) {
            second = mx;
            mx = w[2];
            idx = 2;
        } else if !(w[2] < mn) {
            second = w[2];
        } else {
            second = mn;
        }
        // 0x90EA50: −1 when f32 [0xB5A398] > max (strict).
        if f32::from_bits(TET_MIN_WEIGHT) > mx {
            return -1;
        }
        // 0x90EA6B: a clear winner when second·1.1 < max (strict, unrounded).
        if ld(second) * f64::from_bits(TET_RATIO) < ld(mx) {
            return idx;
        }
        tet_tie(&p, s, &tv)
    }

    /// `FUN_009118D0` (thiscall, `ret 0xC`): the penetration fallback. The simplex is padded to the
    /// point count the fallback `FUN_00941E10` takes, M[i] = A[i] − B[i], and afterwards the simplex
    /// is rebuilt from the vertices it left, deduplicated by id; n = its normal.
    fn penetration(&mut self, shape_a: &dyn ConvexShape, shape_b: &dyn ConvexShape, t: &Transform) {
        let mut count: usize = 4;
        if self.dim_b >= 3 {
            if self.dim_b == 3 {
                if self.dim_a <= 1 {
                    count = 3;
                } else {
                    self.v.copy(A + 3, A + 1);
                    self.v.copy(BRAW + 3, BRAW);
                    self.v.copy(B + 3, B);
                }
            } else {
                self.v.copy(A + 3, A);
            }
            self.v.copy(A + 1, A);
            self.v.copy(A + 2, A);
        } else if self.dim_a < 3 {
            count = 1;
        } else {
            if self.dim_a == 3 {
                if self.dim_b <= 1 {
                    count = 3;
                } else {
                    self.v.copy(A + 3, A);
                    self.v.copy(BRAW + 3, BRAW + 1);
                    self.v.copy(B + 3, B + 1);
                }
            } else {
                self.v.copy(BRAW + 3, BRAW);
                self.v.copy(B + 3, B);
            }
            self.v.copy(BRAW + 1, BRAW);
            self.v.copy(B + 1, B);
            self.v.copy(BRAW + 2, BRAW);
            self.v.copy(B + 2, B);
        }
        // 0x911BB0 (four at a time) / 0x911CA0: M[i] = A[i] − B[i], four lanes.
        let mut m = [[0.0f32; 4]; 4];
        for (i, mi) in m.iter_mut().enumerate().take(count) {
            *mi = d4(&self.v.get(A + i), &self.v.get(B + i));
        }
        let mut va = self.slots4(A);
        let mut vb = self.slots4(BRAW);
        let mut out = [0.0f32; 9];
        let ret = super::epa::penetration_depth(shape_a, shape_b, t, f32::from_bits(EPA_EPS), &mut va, &mut vb, &m, count, &mut out);
        self.store4(A, &va);
        self.store4(BRAW, &vb);
        if count == 1 || ret == 1 {
            // 0x911FC0: B[0] (A space) is not recomputed.
            self.dim_a = 1;
            self.dim_b = 1;
        } else {
            let id = |v: &Verts, i: usize| v.get(i)[3].to_bits() & ID_MASK;
            self.dim_a = 3;
            self.dim_b = 3;
            let (a1, a2) = (id(&self.v, A + 1), id(&self.v, A + 2));
            if a1 == a2 || id(&self.v, A) == a2 {
                self.dim_a = 2;
            }
            if id(&self.v, A) == a1 {
                self.dim_a -= 1;
                self.v.copy(A, A + self.dim_a as usize);
            }
            let (b1, b2) = (id(&self.v, BRAW + 1), id(&self.v, BRAW + 2));
            if b1 == b2 || id(&self.v, BRAW) == b2 {
                self.dim_b -= 1;
            }
            if self.dim_b >= 2 && id(&self.v, BRAW) == b1 {
                self.dim_b -= 1;
                self.v.copy(BRAW, BRAW + self.dim_b as usize);
            }
            // 0x911E8F: B[i] = aTb·Braw[i], i = dimB − 1 down to 0.
            for i in (0..self.dim_b as usize).rev() {
                let r = self.v.get(BRAW + i);
                self.v.set(B + i, transform_position(t, &r));
            }
            if self.dim_a + self.dim_b > 4 {
                self.reduce();
            }
            if self.dim_a == 2 && self.dim_b == 2 {
                let (a0, a1) = (self.v.get(A), self.v.get(A + 1));
                let (b0, b1) = (self.v.get(B), self.v.get(B + 1));
                let (_, s) = segment_segment(&a0, &d4(&a1, &a0), &b0, &d4(&b1, &b0));
                self.seg = Some(s);
            }
        }
        // 0x911FCD
        self.n = Some([out[0], out[1], out[2], out[3]]);
        self.chg = 1;
    }

    /// The four slots from `base` as the fallback's vertex array (`+0x20` / `+0xE0`); a slot nothing
    /// wrote is passed as it lies (zero here), as the stack frame's garbage was.
    fn slots4(&self, base: usize) -> [Vec4; 4] {
        [0, 1, 2, 3].map(|i| self.v.v[base + i])
    }

    /// The fallback's vertex array back into the four slots from `base`; a slot whose bits changed
    /// was written by it.
    fn store4(&mut self, base: usize, vs: &[Vec4; 4]) {
        for (i, v) in vs.iter().enumerate() {
            let slot = base + i;
            if self.v.v[slot].map(f32::to_bits) != v.map(f32::to_bits) {
                self.v.set(slot, *v);
            }
        }
    }

    /// `FUN_00910030` (thiscall, plain `ret`): reduce dims (3,3), (3,2) or (2,3) to at most four
    /// points: a vertex of one simplex inside the other's triangle keeps that vertex alone;
    /// otherwise the closest edge pair keeps its edges.
    fn reduce(&mut self) {
        if self.dim_b == 3 {
            let mut i = 0;
            while i < self.dim_a as usize {
                if self.classify(self.v.get(A + i), B, 0) == INSIDE {
                    self.v.copy(A, A + i);
                    self.dim_a = 1;
                    return;
                }
                i += 1;
            }
        }
        if self.dim_a == 3 {
            let mut j = 0;
            while j < self.dim_b as usize {
                if self.classify(self.v.get(B + j), A, 0) == INSIDE {
                    self.v.copy(BRAW, BRAW + j);
                    self.v.copy(B, B + j);
                    self.dim_b = 1;
                    return;
                }
                j += 1;
            }
        }
        let mut best = f32::from_bits(BIG);
        let (mut bi, mut bj) = (0, 0);
        let na = if self.dim_a == 3 { 3 } else { 1 };
        let nb = if self.dim_b == 3 { 3 } else { 1 };
        for i in 0..na {
            for j in 0..nb {
                let ai = self.v.get(A + i);
                let bjv = self.v.get(B + j);
                let da = d4(&self.v.get(A + NEXT[i]), &ai);
                let db = d4(&self.v.get(B + NEXT[j]), &bjv);
                let (_, buf) = segment_segment(&ai, &da, &bjv, &db);
                // 0x910197: `fcomp; test ah, 0x41; jne` — only best > buf[8].
                if best > buf[8] {
                    best = buf[8];
                    bi = i;
                    bj = j;
                }
            }
        }
        if na == 3 {
            self.dim_a -= 1;
            self.v.copy(A + PREV[bi], A + self.dim_a as usize);
        }
        if nb == 3 {
            self.dim_b -= 1;
            self.v.copy(BRAW + PREV[bj], BRAW + self.dim_b as usize);
            self.v.copy(B + PREV[bj], B + self.dim_b as usize);
        }
    }

    /// `FUN_0090FE80` (thiscall on the GSK, `ret 4`): dims and the simplex's vertex ids (low u16 of
    /// each w lane) into the cache. Two ids: the larger first. Three ids: rotated so the largest comes
    /// first, the cyclic order kept (`manifold_arithmetic.md` §4.5). B's ids follow A's.
    fn write_back(&self, cache: &mut GskCache) {
        let (dim_a, dim_b) = (self.dim_a, self.dim_b);
        if !(1..=3).contains(&dim_a) || !(1..=3).contains(&dim_b) || dim_a + dim_b > 4 {
            panic!("0x90FE80: dims ({dim_a}, {dim_b}) do not fit the cache's four ids");
        }
        cache.dim_a = dim_a as u8;
        cache.dim_b = dim_b as u8;
        let id = |slot: usize| (self.v.get(slot)[3].to_bits() & 0xFFFF) as u16;
        let ids = |base: usize, dim: i32, first_swap: i32| -> Vec<u16> {
            let mut ax = id(base);
            if dim < 2 {
                return vec![ax];
            }
            let mut si = id(base + 1);
            let mut swaps = 0;
            if si > ax {
                std::mem::swap(&mut si, &mut ax);
                swaps = first_swap;
            }
            if dim <= 2 {
                return vec![ax, si];
            }
            let mut dx = id(base + 2);
            if dx > ax {
                std::mem::swap(&mut dx, &mut ax);
                swaps += 1;
            }
            if swaps == 1 {
                std::mem::swap(&mut dx, &mut si);
            }
            vec![ax, si, dx]
        };
        // 0x90FE91..0x90FEE7 (A, through the 0x476D31 hop), 0x90FEEA..0x90FF60 (B, `mov edi, 1`).
        for (k, v) in ids(A, dim_a, WRITEBACK_A_FIRST_SWAP).into_iter().enumerate() {
            cache.vertex_ids[k] = v;
        }
        for (k, v) in ids(BRAW, dim_b, 1).into_iter().enumerate() {
            cache.vertex_ids[dim_a as usize + k] = v;
        }
    }
}

/// `e` scaled to unit length: inv = f32(1 / f32(sqrt(L))) with L = f32((e.x² + e.y²) + e.z²), no
/// zero test (PT_SEG `0x912E6B`..`0x912EB6`, SEG_PT `0x9130E7`..`0x913132`).
fn unit(e: [f32; 3]) -> [f32; 3] {
    let len = st((ld(e[1]) * ld(e[1]) + ld(e[0]) * ld(e[0])) + ld(e[2]) * ld(e[2]));
    let inv = st(1.0 / ld(st(sqrt(len))));
    [st(ld(inv) * ld(e[0])), st(ld(e[1]) * ld(inv)), st(ld(inv) * ld(e[2]))]
}

/// `FUN_0090E010` (cdecl P, s; edx = T): the tie breaker of the tetrahedron reducer on a copy of the
/// face values s: the marks ([`tet_tie_marks`], `0x90E010`..`0x90E1B2`), then the first positive face.
fn tet_tie(p: &Vec4, s: [f32; 4], tv: &[Vec4; 4]) -> i32 {
    let s = tet_tie_marks(p, s, tv);
    // 0x90E1B2..0x90E1E6: the first strictly positive face.
    for (i, si) in s.iter().take(3).enumerate() {
        if *si > 0.0 {
            return i as i32;
        }
    }
    -1
}

/// The face marks of `FUN_0090E010` (`0x90E010`..`0x90E1B2`) on the copy `s`, returned marked. Cut out of [`tet_tie`]
/// without a change of behaviour, so that a test can read the marks the exe writes into its `s` (`0x90E184`).
fn tet_tie_marks(p: &Vec4, mut s: [f32; 4], tv: &[Vec4; 4]) -> [f32; 4] {
    for i in 0..3 {
        let (j, k) = (NEXT[i], PREV[i]);
        // 0x90E034 / 0x90E045: `fcom 0, s; test ah, 0x41; jp` skips below 0 or unordered.
        if !(s[j] >= 0.0) || !(s[k] >= 0.0) {
            continue;
        }
        let u = d3(&tv[j], &tv[i]);
        let v = d3(&tv[k], &tv[i]);
        let pp = d3(p, &tv[i]);
        let w = d3(&tv[3], &tv[i]);
        let a1 = st((ld(w[1]) * ld(v[1]) + ld(w[0]) * ld(v[0])) + ld(w[2]) * ld(v[2]));
        let a2 = st((ld(pp[1]) * ld(u[1]) + ld(pp[0]) * ld(u[0])) + ld(pp[2]) * ld(u[2]));
        let b1 = st((ld(v[0]) * ld(pp[0]) + ld(v[1]) * ld(pp[1])) + ld(pp[2]) * ld(v[2]));
        let b2 = st((ld(w[1]) * ld(u[1]) + ld(w[0]) * ld(u[0])) + ld(w[2]) * ld(u[2]));
        let det = st(ld(a1) * ld(a2) - ld(b1) * ld(b2));
        // 0x90E184: `fldz; fcom det; test ah, 0x41; jne` marks s[j] unless 0 > det.
        if !(det < 0.0) {
            s[j] = MINUS_ONE;
        } else {
            s[k] = MINUS_ONE;
        }
    }
    s
}

/// `FUN_009219B0` (cdecl P0, d1, Q0, d2, out): the closest points of segments P0 + s·d1 and
/// Q0 + t·d2. out = (P(s), P(s) − Q(t), |P(s) − Q(t)|²), all four lanes; the code has bit 1 for s = 1,
/// 2 for s = 0, 4 for t = 1, 8 for t = 0.
pub(crate) fn segment_segment(p0: &Vec4, d1: &Vec4, q0: &Vec4, d2: &Vec4) -> (i32, [f32; 9]) {
    let r = d3(q0, p0);
    let b = st((ld(d1[1]) * ld(d2[1]) + ld(d1[0]) * ld(d2[0])) + ld(d1[2]) * ld(d2[2]));
    let c = st((ld(d1[0]) * ld(r[0]) + ld(r[1]) * ld(d1[1])) + ld(d1[2]) * ld(r[2]));
    let f = st((ld(r[0]) * ld(d2[0]) + ld(r[1]) * ld(d2[1])) + ld(r[2]) * ld(d2[2]));
    let a = st((ld(d1[1]) * ld(d1[1]) + ld(d1[0]) * ld(d1[0])) + ld(d1[2]) * ld(d1[2]));
    let e = st((ld(d2[1]) * ld(d2[1]) + ld(d2[0]) * ld(d2[0])) + ld(d2[2]) * ld(d2[2]));
    let ea = ld(e) * ld(a);
    let bb = ld(b) * ld(b);
    let dd = st(ea - bb).abs();
    let sn = st(ld(e) * ld(c) - ld(f) * ld(b));
    // 0x921ABE: `fcompp sN·D, D·D; test ah, 1; jne` — s = 1 only on ordered ≥; 0x921AE0: s = 0 on
    // ordered ≤ 0; 0x921B42: the divide only when f32((ea + bb)·2⁻²⁰) < D (strict).
    let (mut s, mut code) = if ld(sn) * ld(dd) >= ld(dd) * ld(dd) {
        (1.0f32, 1)
    } else if sn <= 0.0 {
        (0.0, 2)
    } else if st((ea + bb) * f64::from_bits(SEGSEG_PARALLEL)) < dd {
        (st(ld(sn) / ld(dd)), 0)
    } else {
        (1.0, 1)
    };
    let tn = st(ld(s) * ld(b) - ld(f));
    // 0x921B12: t = 1 on ordered tN ≥ e; 0x921B66: t = 0 on ordered tN ≤ 0; both overwrite the code
    // and recompute s.
    let recompute;
    let t = if tn >= e {
        code = 4;
        recompute = true;
        1.0f32
    } else if tn <= 0.0 {
        code = 8;
        recompute = true;
        0.0
    } else {
        recompute = false;
        st(ld(tn) / ld(e))
    };
    if recompute {
        let sn2 = st(ld(b) * ld(t) + ld(c));
        // 0x921B96: s = 0 on ordered sN2 ≤ 0; 0x921BB4: s = 1 on ordered a ≤ sN2.
        if sn2 <= 0.0 {
            s = 0.0;
            code |= 2;
        } else if a <= sn2 {
            s = 1.0;
            code |= 1;
        } else {
            s = st(ld(sn2) / ld(a));
        }
    }
    let (s, t) = (ld(s), ld(t));
    let mut out = [0.0f32; 9];
    out[0] = st(ld(d1[0]) * s + ld(p0[0]));
    out[1] = st(s * ld(d1[1]) + ld(p0[1]));
    out[2] = st(ld(d1[2]) * s + ld(p0[2]));
    out[3] = st(s * ld(d1[3]) + ld(p0[3]));
    let q = [st(ld(d2[0]) * t + ld(q0[0])), st(t * ld(d2[1]) + ld(q0[1])), st(ld(d2[2]) * t + ld(q0[2])), st(t * ld(d2[3]) + ld(q0[3]))];
    for k in 0..4 {
        out[4 + k] = st(ld(out[k]) - ld(q[k]));
    }
    out[8] = st((ld(out[5]) * ld(out[5]) + ld(out[4]) * ld(out[4])) + ld(out[6]) * ld(out[6]));
    (code, out)
}

/// `f64 [0xBEB788]` = `0x408F400000000000` (1000.0): the point/point arm's ratio of |d|² to the hint's dot (`0x90EE0B`).
const FEATURE_RATIO: f64 = 1000.0;
/// `f64 [0xB12A58]` = `0x3F50624DE0000000` (0.0010000000474974513): the edge/edge arm's ratio of |n|² to (|d1|² + |d2|²)²
/// (`0x90F39F`).
const FEATURE_PARALLEL: u64 = 0x3F50_624D_E000_0000;

/// A float lane as `fld dword; fstp dword` moves it (a signalling NaN comes out quiet).
fn lane(x: f32) -> f32 {
    st(ld(x))
}

/// `fsub` of two lanes stored as a float.
fn sub_lane(p: f32, q: f32) -> f32 {
    st(fsub(ld(p), ld(q)))
}

/// `(y·y' + x·x') + z·z'`, the sum order of the code at `0x90F1B3` (y first, then x, then z), stored as a float.
fn dot_yxz(a: &[f32; 3], b: &[f32; 3]) -> f32 {
    st(fadd(fadd(fmul(ld(a[1]), ld(b[1])), fmul(ld(a[0]), ld(b[0]))), fmul(ld(a[2]), ld(b[2]))))
}

/// `1 / f32(sqrt(l))` as the exe forms a normalizing factor: `_CIsqrt` of the float `l` stored as a float, `fld1; fdivrp`
/// stored as a float (`0x90EE50`..`0x90EE6B`, `0x90F0D5`..`0x90F0EA`, `0x90F430`..`0x90F445`).
fn inverse_root(l: f32) -> f32 {
    let r = st(fsqrt(l));
    st(fdiv(1.0, ld(r)))
}

/// `FUN_0090ED70` (cdecl `a`, `b`, `type_a`, `type_b`, `hint`, `out_a`, `plane`; each feature is the first one, two or
/// three vertices of its record by type 1, 2, 3): the GSK's closest-feature direction. The switch is on
/// `type_a·8 | type_b` (`0x90ED79`..`0x90ED9F`): 9 (point/point), 0xA (point/edge), 0xB (point/triangle), 0x11
/// (edge/point), 0x12 (edge/edge) and 0x19 (triangle/point) answer `Some((out_a, plane))`, the words the exe writes at
/// `out_a` and at `plane` (xyz = a unit direction, w = the offset); any other value reaches `0x90F4DB` and writes nothing
/// (`None`). `hint` is read-only (the exe's `[ebp+0x18]`).
///
/// * 9: plane = a − b (four lanes); when `|d|²` is above 1000·(hint·d) (`0x90EE0B`..`0x90EE1E`) the plane is the hint with
///   w = hint·d, else d scaled by 1/|d| with w = |d|. `out_a` = a.
/// * 0xA: plane = hint, w = hint·(a − b); `out_a` = a.
/// * 0x11: plane = hint, `out_a` = b − hint·(hint·(b − a)) on all four lanes, w = −(hint·(b − a)).
/// * 0xB and 0x19: the triangle's normal (T2 − T1) × (T0 − T2) (w = 0), turned to face the hint, divided by its length
///   (zero when the length is zero); w = n·(p − T0) for 0xB, and for 0x19 `out_a` = p − n·w' and w = −w'.
/// * 0x12: `segment_segment` on the two edges, the cross product of the edge vectors; the hint when `|n|²·0.001 ≤
///   (|d1|²+|d2|²)²` (or unordered), else the normal turned to face the hint and normalized; w = n·(a0 − b0); `out_a` is the
///   segment/segment point.
pub fn feature_direction(a: &[Vec4; 3], b: &[Vec4; 3], type_a: i32, type_b: i32, hint: &Vec4) -> Option<(Vec4, Vec4)> {
    let code = type_a.wrapping_mul(8) | type_b;
    match code {
        9 => {
            let d = [0, 1, 2, 3].map(|k| sub_lane(a[0][k], b[0][k]));
            let l = st(fadd(fadd(fmul(ld(d[1]), ld(d[1])), fmul(ld(d[0]), ld(d[0]))), fmul(ld(d[2]), ld(d[2]))));
            let dot = st(fadd(fadd(fmul(ld(hint[0]), ld(d[0])), fmul(ld(d[1]), ld(hint[1]))), fmul(ld(d[2]), ld(hint[2]))));
            // 0x90EE1E: `fcom; test ah, 0x41; jnz` keeps the hint only on an ordered |d|² above 1000·dot.
            let plane = if ld(l) > fmul(ld(dot), FEATURE_RATIO) {
                [lane(hint[0]), lane(hint[1]), lane(hint[2]), dot]
            } else {
                let r = st(fsqrt(l));
                let inv = st(fdiv(1.0, ld(r)));
                [st(fmul(ld(d[0]), ld(inv))), st(fmul(ld(d[1]), ld(inv))), st(fmul(ld(d[2]), ld(inv))), r]
            };
            Some((a[0].map(lane), plane))
        }
        0xA => {
            let v = [0, 1, 2].map(|k| sub_lane(a[0][k], b[0][k]));
            let p = hint.map(lane);
            let w = dot_yxz(&[p[0], p[1], p[2]], &v);
            Some((a[0].map(lane), [p[0], p[1], p[2], w]))
        }
        0x11 => {
            let v = [0, 1, 2].map(|k| sub_lane(b[0][k], a[0][k]));
            let p = hint.map(lane);
            let dot = dot_yxz(&[p[0], p[1], p[2]], &v);
            let out_a = b[0].map(lane);
            let out_a = [0, 1, 2, 3].map(|k| st(fsub(ld(out_a[k]), fmul(ld(p[k]), ld(dot)))));
            Some((out_a, [p[0], p[1], p[2], st(-ld(dot))]))
        }
        0xB | 0x19 => {
            let (t, pt) = if code == 0xB { (b, &a[0]) } else { (a, &b[0]) };
            let e1 = [0, 1, 2].map(|k| sub_lane(t[2][k], t[1][k]));
            let e2 = [0, 1, 2].map(|k| sub_lane(t[0][k], t[2][k]));
            let nx = st(fsub(fmul(ld(e2[2]), ld(e1[1])), fmul(ld(e2[1]), ld(e1[2]))));
            let ny = st(fsub(fmul(ld(e1[2]), ld(e2[0])), fmul(ld(e2[2]), ld(e1[0]))));
            let nz = st(fsub(fmul(ld(e1[0]), ld(e2[1])), fmul(ld(e2[0]), ld(e1[1]))));
            let l = st(fadd(fadd(fmul(ld(ny), ld(ny)), fmul(ld(nx), ld(nx))), fmul(ld(nz), ld(nz))));
            // 0x90F0C2: `fucom; test ah, 0x44; jnp` skips the root only on an ordered |n|² equal to 0 (inv = +0).
            let inv = if l == 0.0 { 0.0 } else { inverse_root(l) };
            let mut p = [nx, ny, nz, 0.0f32];
            // 0x90F123: `fcomp hn; test ah, 0x41; jnz` flips only on an ordered hint·n below 0.
            let hn = dot_yxz(&[hint[0], hint[1], hint[2]], &[nx, ny, nz]);
            if 0.0 > ld(hn) {
                p = [st(-ld(nx)), st(-ld(ny)), st(-ld(nz)), f32::from_bits(FLIP_NW)];
            }
            let p = [st(fmul(ld(p[0]), ld(inv))), st(fmul(ld(p[1]), ld(inv))), st(fmul(ld(p[2]), ld(inv))), st(fmul(ld(inv), ld(p[3])))];
            let d = [0, 1, 2].map(|k| sub_lane(pt[k], t[0][k]));
            let dp = dot_yxz(&[p[0], p[1], p[2]], &d);
            let mut out_a = pt.map(lane);
            if code == 0xB {
                return Some((out_a, [p[0], p[1], p[2], dp]));
            }
            out_a = [0, 1, 2, 3].map(|k| st(fsub(ld(out_a[k]), fmul(ld(p[k]), ld(dp)))));
            Some((out_a, [p[0], p[1], p[2], st(-ld(dp))]))
        }
        0x12 => {
            let d1 = [0, 1, 2, 3].map(|k| sub_lane(a[1][k], a[0][k]));
            let d2 = [0, 1, 2, 3].map(|k| sub_lane(b[1][k], b[0][k]));
            let (_, seg) = segment_segment(&a[0], &d1, &b[0], &d2);
            let nx = st(fsub(fmul(ld(d2[2]), ld(d1[1])), fmul(ld(d2[1]), ld(d1[2]))));
            let ny = st(fsub(fmul(ld(d1[2]), ld(d2[0])), fmul(ld(d2[2]), ld(d1[0]))));
            let nz = st(fsub(fmul(ld(d2[1]), ld(d1[0])), fmul(ld(d1[1]), ld(d2[0]))));
            let sq = |x: f32| st(fmul(ld(x), ld(x)));
            let sx = st(fadd(ld(sq(d2[0])), ld(sq(d1[0]))));
            let sy = st(fadd(ld(sq(d2[1])), ld(sq(d1[1]))));
            let sz = st(fadd(ld(sq(d2[2])), ld(sq(d1[2]))));
            let s = st(fadd(fadd(ld(sy), ld(sx)), ld(sz)));
            let l = st(fadd(fadd(fmul(ld(ny), ld(ny)), fmul(ld(nx), ld(nx))), fmul(ld(nz), ld(nz))));
            // 0x90F3A9: `fcompp; test ah, 0x41; jnz` keeps the hint unless an ordered |n|²·0.001 is above s².
            let mut p = if fmul(ld(l), f64::from_bits(FEATURE_PARALLEL)) > fmul(ld(s), ld(s)) {
                let mut p = [nx, ny, nz, 0.0f32];
                let dh = dot_yxz(&[hint[0], hint[1], hint[2]], &[p[0], p[1], p[2]]);
                if 0.0 > ld(dh) {
                    p = [st(-ld(p[0])), st(-ld(p[1])), st(-ld(p[2])), f32::from_bits(FLIP_NW)];
                }
                let l2 = st(fadd(fadd(fmul(ld(p[1]), ld(p[1])), fmul(ld(p[0]), ld(p[0]))), fmul(ld(p[2]), ld(p[2]))));
                let inv = if l2 == 0.0 { 0.0 } else { inverse_root(l2) };
                [st(fmul(ld(inv), ld(p[0]))), st(fmul(ld(p[1]), ld(inv))), st(fmul(ld(p[2]), ld(inv))), st(fmul(ld(inv), ld(p[3])))]
            } else {
                hint.map(lane)
            };
            let d = [0, 1, 2].map(|k| sub_lane(a[0][k], b[0][k]));
            p[3] = dot_yxz(&[p[0], p[1], p[2]], &d);
            Some(([seg[0], seg[1], seg[2], seg[3]].map(lane), p))
        }
        _ => None,
    }
}

/// `FUN_00913970`: answers 1 when separated by at least the tolerance (or unordered), else 0 and
/// writes `point`. Always writes `sep` (xyz = R_A·n, w = the distance less both radii), before the
/// tolerance test.
///
/// The cache's ids are converted to vertices (vtable `+0x34`, `0x9139CF` / `0x9139ED`), the core runs
/// on them with `a_t_b`, and a changed simplex is written back (`0x913A08` → `0x90FE80`). Then
/// dist = f32((d − rA) − rB) (one store, `0x913A1C`..`0x913A31`), sep = (R_A·n, dist); below the
/// tolerance the point is A0 + f32(rB − d)·n when dimA = 1, B0 + rB·n when dimB = 1, else the point
/// on A's segment + f32(rB − d)·n, taken to world by `world_from_a`, w = +0 (the `fldz` of
/// `0x913A8B`, stored by `0x913BE0` on every path).
pub fn get_closest_point(shape_a: &dyn ConvexShape, shape_b: &dyn ConvexShape, a_t_b: &Transform, world_from_a: &Transform, tolerance: f32, cache: &mut GskCache, sep: &mut Vec4, point: &mut Vec4) -> i32 {
    let mut g = Gsk::load(shape_a, shape_b, cache, 0);
    let out = g.run(shape_a, shape_b, a_t_b).unwrap_or_else(|| panic!("0x913970 writes GSK +0x10 = 0 (0x9139B8), yet the core took the clamp exit 0x9138DC"));
    if g.chg != 0 {
        g.write_back(cache);
    }
    let (ra, rb) = (shape_a.radius(), shape_b.radius());
    let d = out[3];
    let dist = st((ld(d) - ld(ra)) - ld(rb));
    let r = world_from_a;
    let (nx, ny, nz) = (ld(out[0]), ld(out[1]), ld(out[2]));
    // 0x913A35..0x913A94
    *sep = [
        st((ld(r[0]) * nx + ld(r[4]) * ny) + ld(r[8]) * nz),
        st((ld(r[5]) * ny + ld(r[1]) * nx) + ld(r[9]) * nz),
        st((ld(r[6]) * ny + ld(r[2]) * nx) + ld(r[10]) * nz),
        dist,
    ];
    // 0x913A9A: `fld tol; fcompp; test ah, 0x41; jne` answers 1 unless tol > dist.
    if !(tolerance > dist) {
        return 1;
    }
    let (s, base) = if g.dim_a == 1 {
        (st(ld(rb) - ld(d)), g.v.get(A))
    } else if g.dim_b == 1 {
        (rb, g.v.get(B))
    } else {
        let seg = g.seg.unwrap_or_else(|| panic!("0x913B4C reads GSK +0x130 (the segment point) that no segment/segment step wrote"));
        (st(ld(rb) - ld(d)), [seg[0], seg[1], seg[2], seg[3]])
    };
    let s = ld(s);
    let p = [st(nx * s + ld(base[0])), st(ny * s + ld(base[1])), st(s * nz + ld(base[2])), 0.0];
    *point = transform_position(world_from_a, &p);
    0
}

/// The core `FUN_00912130` as the convex agent's getPenetrations `0x8CE990` runs it: its own GSK object
/// loaded from `cache` with `+0x10` = 1 (`0x8CEA13`..`0x8CEA87`), run with `a_t_b` (`0x8CEA9C`). `None`
/// is the clamp exit's EAX 4 ([`Gsk::terminate`]); otherwise EAX 0 and the core's `out` (n.xyz, d). The
/// cache is not written back (`0x8CE990` calls no `0x90FE80`).
pub fn clamped_core(shape_a: &dyn ConvexShape, shape_b: &dyn ConvexShape, a_t_b: &Transform, cache: &GskCache) -> Option<Vec4> {
    Gsk::load(shape_a, shape_b, cache, 1).run(shape_a, shape_b, a_t_b)
}

/// The GSK as the convex agent's getClosestPoints `0x8CEB30` runs it: its own GSK object loaded from
/// `cache` with `+0x10` = 0 (`0x8CEBC6`..`0x8CEC1D`), run with `a_t_b` (`0x8CEC65`), the cache not written
/// back; then `FUN_0090FF70(out, pts)` (`0x8CEC83`). Answers (out, point), both in A space: out = (n.xyz,
/// d) is `pts + 0x00` (`+0x20` holds d again), and the point `pts + 0x10` is A0 (GSK `+0x20`) when dimA = 1
/// (`0x90FF94`), else d·n + B0 (GSK `+0xA0`, B0 in A space) when dimB = 1, each lane f32(n·d + B0), w too
/// (`0x90FFB4`..`0x90FFFD`), else the segment point GSK `+0x130` (`0x910003`).
pub fn closest_points(shape_a: &dyn ConvexShape, shape_b: &dyn ConvexShape, a_t_b: &Transform, cache: &GskCache) -> (Vec4, Vec4) {
    let mut g = Gsk::load(shape_a, shape_b, cache, 0);
    // 0x8CEC6C: EAX ≠ 0 leaves without a point; with +0x10 = 0 only the clamp exit (EAX 4) could set it.
    let out = g.run(shape_a, shape_b, a_t_b).unwrap_or_else(|| panic!("0x8CEB30 writes GSK +0x10 = 0 (0x8CEC12), yet the core took the clamp exit 0x9138DC"));
    let point = closest_point(g.dim_a, g.dim_b, g.v.get(A), g.v.get(B), g.seg, out);
    (out, point)
}

/// The point `0x90FF70` writes at `pts + 0x10` (`0x90FF94`..`0x910024`): A0 when dim A = 1; else d·n + B0 when dim B = 1
/// (d = out[3], each lane f32(n·d + B0), w too); else the segment point GSK `+0x130`. Cut out of [`closest_points`] so
/// that the exe's function can run on its own; the same operations in the same order.
fn closest_point(dim_a: i32, dim_b: i32, a0: Vec4, b0: Vec4, seg: Option<[f32; 9]>, out: Vec4) -> Vec4 {
    if dim_a == 1 {
        a0
    } else if dim_b == 1 {
        let d = ld(out[3]);
        [0, 1, 2, 3].map(|k| st(ld(out[k]) * d + ld(b0[k])))
    } else {
        let seg = seg.unwrap_or_else(|| panic!("0x910003 reads GSK +0x130 (the segment point) that no segment/segment step wrote"));
        [seg[0], seg[1], seg[2], seg[3]]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hkp::shape::{a_inverse_times_b, ConvexVerticesShape, TriangleShape};

    fn bits4(b: [u32; 4]) -> Vec4 {
        b.map(f32::from_bits)
    }

    fn bits16(b: [u32; 16]) -> Transform {
        b.map(f32::from_bits)
    }

    fn words(v: &[f32]) -> Vec<u32> {
        v.iter().map(|x| x.to_bits()).collect()
    }

    /// Winch capture `20261021_chris-jacobs-flying-winch.dmp`: the boat's list child 2,
    /// `hkpConvexVerticesShape` 0x29C70DA0 (radius `+0x10`, aabbHalfExtents `+0x20`, aabbCenter
    /// `+0x30`, numVertices `+0x4C` = 177), its 45 rotatedVertices blocks at 0x29C70E00 (X[4], Y[4],
    /// Z[4] each; the last block's padding lanes repeat vertex 176).
    mod winch {
        pub const HULL_RADIUS: u32 = 0x3d4c_cccd;
        pub const HULL_HALF_EXTENTS: [u32; 4] = [0x3faa44fd, 0x3fc9313e, 0x40bea9ba, 0x00000000];
        pub const HULL_CENTER: [u32; 4] = [0x00000000, 0x3dbcb2c8, 0x3e3211f0, 0x00000000];
        pub const HULL_NUM_VERTICES: i32 = 177;
        pub const HULL_BLOCKS: [[u32; 12]; 45] = [
            [0xbfaa44fd, 0xbfaa44fd, 0xbfaa3454, 0xbfaa27ee, 0x3f0f32b6, 0x3f0f32b8, 0x3f0e6175, 0x3f0f8f84, 0xbfc099f1, 0xc0ac14e4, 0xbfb7b446, 0xc0ad65f3],
            [0xbfaa171f, 0xbfa91657, 0xbf9ed1a6, 0xbf9e43d2, 0x3f0e44e7, 0x3f06cde3, 0x3f0e8e17, 0x3f0e05ea, 0xbfb41571, 0xc0ad8094, 0x3f163446, 0x3f2d9453],
            [0xbf9e2441, 0xbf99748f, 0xbf947d1b, 0xbf942f08, 0x3f0dfa41, 0x3f0fc169, 0x3f0dfa40, 0x3f0dd040, 0x3f31db57, 0xc0b2c619, 0x3fe9b4e6, 0x3fee1ef8],
            [0xbf93e573, 0xbf8ddde6, 0xbf8dd1d6, 0xbf8dd1d5, 0x3f0d5525, 0xbeb5cea6, 0xbf5632b1, 0xbebb759c, 0x3ff1f617, 0xc0ad8093, 0xbfc5838a, 0xc0ab0af1],
            [0xbf8d86ec, 0xbf8d7ff0, 0xbf8d7e2d, 0xbf8d3ea3, 0xbf59dfb5, 0xbeb5f7ef, 0xbf5a10ab, 0xbf5b113e, 0xbfb7b451, 0xc0adace5, 0xbfb70d8a, 0xbfb1421b],
            [0xbf83b193, 0xbf8372f6, 0xbf82367c, 0xbf7f6428, 0xbf745b24, 0xbf74e2fb, 0xbe8a0205, 0xbeae2d6e, 0x3f243038, 0x3f2d93eb, 0xc0b46d3a, 0xc0b496e8],
            [0xbf7c04a3, 0xbf75fe56, 0xbf75ed96, 0xbf75b165, 0xbeb07aae, 0xbf7366ab, 0xbf7362f4, 0xbf735d02, 0xc0b4a9ad, 0x3fef0cec, 0x3fefa6d9, 0x3ff16ff2],
            [0xbf749936, 0xbf743a5c, 0xbf726439, 0xbf5f6798, 0xbf6f6c01, 0xbf6de4cf, 0xbeb753fe, 0x3f0d5557, 0x3ff723ff, 0x3ff90f21, 0xc0b4ce18, 0x4072d350],
            [0xbf5e6922, 0xbf5cd7d6, 0xbf4551bf, 0xbf3830f2, 0x3f0d0aee, 0x3f0cf8f9, 0x3fb9eeaf, 0xbe531783, 0x40746f3b, 0x4076699a, 0xc0ad6c5d, 0x4075f271],
            [0xbf37fa22, 0xbf33be46, 0xbf324115, 0xbf322124, 0xbe4fea08, 0xbe33828a, 0x3fc926fd, 0x3fc8fcfb, 0x40766998, 0x407b4e5d, 0xc0ab5dcc, 0xc0aa4402],
            [0xbf320f0a, 0xbf293350, 0xbf29310a, 0xbf28f9ab, 0x3fc94eef, 0x3fb2e54f, 0x3fb29e08, 0x3fb357ed, 0xc0accb07, 0xbfb27577, 0xbfaedae9, 0xbfb7ffdb],
            [0xbf27ede4, 0xbf204b3f, 0xbf202a31, 0xbf202a06, 0xbde9fd4c, 0x3f9f9e5e, 0x3f9f0bcc, 0x3f9ebf03, 0x40836eae, 0x3f1f5ca3, 0x3f2d17bb, 0x3f33823f],
            [0xbf20113e, 0xbf13d24b, 0xbf1345e9, 0xbf1302f1, 0x3f9ea9ed, 0x3f9009f9, 0x3f8f6cbf, 0x3f8f4ba5, 0x3f35698e, 0x3ff1f9f9, 0x3ff7fe71, 0x3ff95e17],
            [0xbef9a599, 0xbef84802, 0xbeeec497, 0xbeed7539, 0x3f0d0668, 0x3f0cf9cf, 0x3f0d62a9, 0x3f0d765d, 0x40a53c6c, 0x40a587e1, 0x40a73188, 0x40a76961],
            [0xbeded70a, 0xbedc5816, 0xbeda629d, 0xbed724fd, 0x3f0dc065, 0x3f0dbc9a, 0x3f6970dd, 0x3f686a1c, 0x40a9c91d, 0x40aa2f08, 0x4076a6b7, 0x407926fe],
            [0xbed51682, 0xbec7d928, 0xbe86594a, 0xbe844707, 0x3f67e221, 0x3ea5a589, 0x3f0dbc86, 0x3f0e0690, 0x407a83ee, 0x40a73191, 0x40b7b742, 0x40b7ee9f],
            [0xbe80584e, 0xbe6ffabc, 0xbe6c3e98, 0xbe661477, 0x3ecc43ac, 0x3ed5b72f, 0x3ed88ac1, 0x3edcc9a5, 0x40b4b647, 0x40b68e07, 0x40b70133, 0x40b7b25a],
            [0xbe60bb0a, 0xbe5994aa, 0xbde76c67, 0xbde1dac2, 0x3f3cf0ee, 0x3f3c0937, 0x3f2db3a1, 0x3f2d7b83, 0x40a76962, 0x40a86ec2, 0x40b7a145, 0x40b7eea4],
            [0xbd96638f, 0xbd0fbad1, 0xbbb1d5ee, 0xb9a809a3, 0xbf3bbfda, 0x3f0f5bee, 0x3f111f25, 0x3f101aa9, 0xc0b0437b, 0x40c2fee6, 0x40c415c9, 0xc0b9192b],
            [0xb59d1a89, 0xb583a92d, 0xb55973fe, 0xb546a196, 0x3f4f8e18, 0x3f389c01, 0xbfb7522e, 0xbfbd49f2, 0x40a777a9, 0x40b70e7c, 0x3ff16ff0, 0x3f34cd22],
            [0xb531179c, 0xb51d016a, 0xb503f84d, 0xb5001fe7, 0x3f8097a8, 0x3f8021f7, 0xbfaa4d4c, 0xbf2dd6b7, 0x4074e854, 0x4076be7f, 0xbfbf2de3, 0x40732724],
            [0xb4c1426b, 0xb4a836f1, 0xb4a1be34, 0xb499983e, 0x3f9bd6bc, 0x3faa3764, 0xbf4337b2, 0xbfab4ec3, 0x3ff04508, 0x3f2d17a5, 0xc0afeefe, 0xbfb70d84],
            [0xb48bc9c1, 0xb48a2558, 0xb4605237, 0xb3b6d42b, 0xbf1448c0, 0xbfbd419b, 0x3f3728ef, 0x3fd4fc6a, 0x40801758, 0x3f24b385, 0x40b801ff, 0xc0acc944],
            [0xb399aff2, 0xb392f70a, 0xb3912134, 0x80000000, 0x3fc156eb, 0xbebb45cf, 0xbf28b586, 0x3ea4e4f4, 0xbfbd00a5, 0xc0b892d5, 0x4075f256, 0x40b7b259],
            [0x80000000, 0x80000000, 0x00000000, 0x80000000, 0x3f112902, 0x3f51509b, 0x3f9ba9a3, 0x3fc11d2d, 0x40c43a4a, 0x40a6398d, 0x3ff1fa74, 0xbfb7ff5d],
            [0x3377a041, 0x35738e61, 0x3bb1c158, 0x3d0fbce5, 0xbfbd6611, 0x3fc0e201, 0x3f111f27, 0x3f0f5bdd, 0x3f2e326d, 0xbfb503ac, 0x40c415ce, 0x40c2fedf],
            [0x3d965abb, 0x3dde8aea, 0x3de76d14, 0x3e598bd3, 0xbf3bc00e, 0x3f2d82bd, 0x3f2db3ab, 0x3f3c0810, 0xc0b04370, 0x40b80200, 0x40b7a13a, 0x40a8700c],
            [0x3e60592d, 0x3e65ee86, 0x3e6c4196, 0x3e6ffa7b, 0x3f3ce67d, 0x3edcf1b5, 0x3ed888c4, 0x3ed5b72f, 0x40a77686, 0x40b7b748, 0x40b700ce, 0x40b68e07],
            [0x3e805697, 0x3e844760, 0x3e865909, 0x3ec7d9ca, 0x3ecc4644, 0x3f0e0680, 0x3f0dbc8b, 0x3ea5a62a, 0x40b4b6aa, 0x40b7ee95, 0x40b7b74a, 0x40a7317b],
            [0x3ed515ae, 0x3ed725de, 0x3eda4057, 0x3edc5bef, 0x3f67e1fc, 0x3f686a45, 0x3f69688a, 0x3f0dbca0, 0x407a8434, 0x40792693, 0x4076be73, 0x40aa2e69],
            [0x3eded74b, 0x3eed74b6, 0x3eeec475, 0x3ef84800, 0x3f0dc05e, 0x3f0d765d, 0x3f0d62a2, 0x3f0cf9ca, 0x40a9c90d, 0x40a7696b, 0x40a7318a, 0x40a587e6],
            [0x3ef9a684, 0x3f13032c, 0x3f1345d7, 0x3f13d1eb, 0x3f0d0669, 0x3f8f4bb9, 0x3f8f6cb4, 0x3f90095d, 0x40a53c3d, 0x3ff95d52, 0x3ff7fef1, 0x3ff1fff6],
            [0x3f20112d, 0x3f202a0a, 0x3f202a35, 0x3f204b3e, 0x3f9ea9d9, 0x3f9ebf07, 0x3f9f0bf6, 0x3f9f9e71, 0x3f356b91, 0x3f338191, 0x3f2d1417, 0x3f1f5ca3],
            [0x3f27efb1, 0x3f28f9bc, 0x3f2930fe, 0x3f293331, 0xbdea127d, 0x3fb357e4, 0x3fb29e06, 0x3fb2e25f, 0x40836da1, 0xbfb7ff4e, 0xbfaedae9, 0xbfb24f52],
            [0x3f31f380, 0x3f327163, 0x3f32abca, 0x3f33be3e, 0x3fc964ef, 0x3fc90069, 0x3fc8d1cc, 0xbe3381f9, 0xc0acc943, 0xc0aa7b8c, 0xc0a99320, 0x407b4e6d],
            [0x3f37fa20, 0x3f3830fc, 0x3f4551e9, 0x3f5c94a5, 0xbe4fea22, 0xbe5317d7, 0x3fb9eea4, 0x3f0d066d, 0x40766993, 0x4075f25d, 0xc0ad6c5e, 0x4076a6a2],
            [0x3f5e6927, 0x3f5f6780, 0x3f726428, 0x3f743a55, 0x3f0d0af5, 0x3f0d5552, 0xbeb753fe, 0xbf6de4d4, 0x40746f39, 0x4072d374, 0xc0b4ce18, 0x3ff90f21],
            [0x3f74992d, 0x3f75acfe, 0x3f75eda1, 0x3f75fed3, 0xbf6f6baf, 0xbf72f58d, 0xbf7362e7, 0xbf7366bb, 0x3ff72450, 0x3ff1f625, 0x3fefa64f, 0x3fef08b7],
            [0x3f7c0486, 0x3f7f6420, 0x3f8236a4, 0x3f836dd5, 0xbeb07ab4, 0xbeae2d61, 0xbe8a0047, 0xbf74ecfe, 0xc0b4a9ac, 0xc0b496e8, 0xc0b46d37, 0x3f2e3227],
            [0x3f83b196, 0x3f8d3e9e, 0x3f8d7e30, 0x3f8d7ff3, 0xbf745b12, 0xbf5b1153, 0xbf5a109f, 0xbeb5f7e9, 0x3f242f0c, 0xbfb14194, 0xbfb70dd5, 0xc0adacdf],
            [0x3f8d86ea, 0x3f8dd1d5, 0x3f8dd1d7, 0x3f8ddde7, 0xbf59dfba, 0xbebb7607, 0xbf56329b, 0xbeb5cea1, 0xbfb7b435, 0xc0ab0ac3, 0xbfc583c5, 0xc0ad8090],
            [0x3f93e3f3, 0x3f942f0c, 0x3f947d13, 0x3f995590, 0x3f0d554e, 0x3f0dd044, 0x3f0dfa42, 0x3f101a9b, 0x3ff20039, 0x3fee1ec1, 0x3fe9b52b, 0xc0b2c715],
            [0x3f9e244a, 0x3f9e43c6, 0x3f9e8456, 0x3fa91677, 0x3f0dfa41, 0x3f0e05df, 0x3f0e43e1, 0x3f06ce94, 0x3f31da72, 0x3f2d95b5, 0x3f22f1e7, 0xc0ad8091],
            [0x3faa1709, 0x3faa184a, 0x3faa3453, 0x3faa44fd, 0x3f0e43e0, 0x3f0fc167, 0x3f0e6171, 0x3f0f32b7, 0xbfb41545, 0xc0ad6c56, 0xbfb7b44f, 0xbfc07f3d],
            [0x3faa44fd, 0x3faa44fd, 0x3faa44fd, 0x3faa44fd, 0x3f0f32b9, 0x3f0f32b9, 0x3f0f32b9, 0x3f0f32b9, 0xc0ac14f0, 0xc0ac14f0, 0xc0ac14f0, 0xc0ac14f0],
        ];
        /// The triangle of WpMesh key 0x01000756 (`WpMeshShape16` 0x29655400, subpart 1, triangle
        /// 1878), dequantised as `fl(origin + fl(scale·q))`, w = f32(origin.w + scale.w); extrusion
        /// (0, −extrusionLen 10, 0, 0); radius = the collection's `+0x18`.
        pub const TRI_VERTICES: [[u32; 4]; 3] = [
            [0xc2a0018a, 0xc212a9ac, 0x433fff87, 0x3f800000],
            [0xc2a0018a, 0xc21d422f, 0x4347ffff, 0x3f800000],
            [0xc290009a, 0xc21175e6, 0x4343fefb, 0x3f800000],
        ];
        pub const TRI_EXTRUSION: [u32; 4] = [0x00000000, 0xc1200000, 0x00000000, 0x00000000];
        pub const TRI_RADIUS: u32 = 0x3c23_d70a;
        /// T0: the boat's start-of-step transform, rebuilt by `n4/gate/prevxf.py` from rot0/com0 of
        /// motion 0x1DF9D0E0 (the same builder on rot1/com1 gives the captured transform's 16 words).
        pub const T0: [u32; 16] = [
            0x3f755221, 0xbcceb328, 0x3e91c43d, 0x00000000, 0x3cd7cc6a, 0x3f7fe942, 0xb8974800, 0x00000000, 0xbe91b70d, 0x3bf8044c, 0x3f7567e5, 0x00000000, 0x451da0d1,
            0xc210f86e, 0xc447cb8a, 0x4236e7c8,
        ];
        /// worldFromB: terrain motion 0x1E45C8E0.
        pub const TB: [u32; 16] = [
            0x3f800000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0x45228000,
            0x00000000, 0xc47a0000, 0x00000000,
        ];
        /// The aTb the replay used, `FUN_008933D0(T0, TB)`.
        pub const ATB: [u32; 16] = [
            0x3f755221, 0x3cd7cc6a, 0xbe91b70d, 0x00000000, 0xbcceb328, 0x3f7fe942, 0x3bf8044c, 0x00000000, 0x3e91c43d, 0xb8974800, 0x3f7567e5, 0x00000000, 0x4184e007,
            0x4219310b, 0xc3566b46, 0x00000000,
        ];
        /// The sub-entry 0x1E35C270's cache (entry + 0x20): `56 00 02 00 00 00 01 00 01 03 ff 00`.
        pub const CACHE_BYTES: [u8; 12] = [0x56, 0x00, 0x02, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x03, 0xff, 0x00];
        /// collisionInput 0x20017E80 + 4.
        pub const TOLERANCE: u32 = 0x3dcc_cccd;
        /// The entry's captured separatingNormal (entry + 0x10).
        pub const SEP: [u32; 4] = [0xbe41bbdc, 0x3f6ea3f0, 0x3e9dffec, 0xbbe2056a];
    }

    fn cache_of(b: [u8; 12]) -> GskCache {
        GskCache {
            vertex_ids: [u16::from_le_bytes([b[0], b[1]]), u16::from_le_bytes([b[2], b[3]]), u16::from_le_bytes([b[4], b[5]]), u16::from_le_bytes([b[6], b[7]])],
            dim_a: b[8],
            dim_b: b[9],
            max_dims: b[10],
            flags: b[11],
        }
    }

    fn winch_hull() -> ConvexVerticesShape {
        ConvexVerticesShape {
            radius: f32::from_bits(winch::HULL_RADIUS),
            aabb_half_extents: bits4(winch::HULL_HALF_EXTENTS),
            aabb_center: bits4(winch::HULL_CENTER),
            rotated_vertices: winch::HULL_BLOCKS.iter().map(|b| [0, 1, 2].map(|r| [0, 1, 2, 3].map(|k| f32::from_bits(b[4 * r + k])))).collect(),
            num_vertices: winch::HULL_NUM_VERTICES,
            plane_equations: Vec::new(),
        }
    }

    /// The welding fields and isExtruded are not read by the supports, the conversion or the GSK;
    /// they are what `WpMeshShape16`'s getChildShape builds for an extruded triangle (`0x725ABC`).
    fn winch_triangle() -> TriangleShape {
        TriangleShape {
            radius: f32::from_bits(winch::TRI_RADIUS),
            welding_info: 0,
            welding_type: crate::hkp::shape::WELDING_TYPE_NONE,
            is_extruded: true,
            vertices: winch::TRI_VERTICES.map(bits4),
            extrusion: bits4(winch::TRI_EXTRUSION),
        }
    }

    /// `support_and_tim.md` §2.6 / §1.6: the full-path GSK of the winch triangle sub-entry
    /// 0x1E35C270 at the start-of-step transform T0 writes the entry's separating normal. The
    /// captured sep.xyz words (`be41bbdc 3f6ea3f0 3e9dffec`) are gated bit for bit; sep.w is the GSK
    /// distance f32((d − rA) − rB) = `3814e200` of `n4/gate/gategsk_prev.py` (PC 53), which the 1n
    /// plane test then turns into the captured `bbe2056a`. The path: PT_TRI (inside, no flip),
    /// TRY_A rejects hull vertex 0x56, TRY_B rejects triangle vertex 1, FINISH; nothing changed, so
    /// the cache is not written back. The core's out (n, d) at `0x913A08`, the contact point and the
    /// cache after the call are the listing interpreter's run of `0x913970` on the same inputs (see
    /// [`LISTING_CASES`]'s source), which also gives the captured sep words.
    #[test]
    fn the_winch_triangle_gsk_reproduces_the_captured_separating_normal() {
        let (hull, tri) = (winch_hull(), winch_triangle());
        let (t0, tb, atb) = (bits16(winch::T0), bits16(winch::TB), bits16(winch::ATB));
        assert_eq!(words(&a_inverse_times_b(&t0, &tb)), words(&atb), "the replay's aTb is FUN_008933D0(T0, worldFromB)");
        let entry_cache = cache_of(winch::CACHE_BYTES);
        assert_eq!(entry_cache, GskCache { vertex_ids: [0x56, 2, 0, 1], dim_a: 1, dim_b: 3, max_dims: 0xFF, flags: 0 });

        let mut g = Gsk::load(&hull, &tri, &entry_cache, 0);
        let out = g.run(&hull, &tri, &atb).expect("+0x10 = 0: no clamp exit");
        assert_eq!(words(&out), vec![0xbdef8b79, 0x3f6d46a8, 0x3eb6a453, 0x3d75e7c8], "core n(A) and d");
        assert_eq!((g.dim_a, g.dim_b, g.chg), (1, 3, 0));

        let mut cache = entry_cache;
        let (mut sep, mut point) = ([f32::NAN; 4], [f32::NAN; 4]);
        let r = get_closest_point(&hull, &tri, &atb, &t0, f32::from_bits(winch::TOLERANCE), &mut cache, &mut sep, &mut point);
        assert_eq!(words(&sep[..3]), words(&bits4(winch::SEP)[..3]), "captured sep.xyz");
        assert_eq!(sep[3].to_bits(), 0x3814_e200, "sep.w = f32((d - rA) - rB)");
        assert_eq!(r, 0);
        assert_eq!(words(&point), vec![0x451db9af, 0xc2145f67, 0xc4491dd4, 0x0000_0000], "contact point (world), w = +0");
        assert_eq!(cache, entry_cache, "no write-back");
    }

    /// `FUN_0090FE80` rotates three ids so the largest comes first in cyclic order and puts the
    /// larger of two first (`manifold_arithmetic.md` §4.5); a triangle loaded as (0, 1, 2) is written
    /// back as (2, 0, 1), the order of the winch cache.
    #[test]
    fn the_write_back_rotates_three_ids_and_orders_two() {
        let (hull, tri) = (winch_hull(), winch_triangle());
        let check = |ids: [u16; 4], dims: (u8, u8), want: [u16; 4]| {
            let mut cache = GskCache { vertex_ids: ids, dim_a: dims.0, dim_b: dims.1, max_dims: 0xFF, flags: 0 };
            Gsk::load(&hull, &tri, &cache, 0).write_back(&mut cache);
            assert_eq!((cache.vertex_ids, cache.dim_a, cache.dim_b), (want, dims.0, dims.1), "{ids:?} {dims:?}");
        };
        check([0x56, 0, 1, 2], (1, 3), [0x56, 2, 0, 1]);
        check([0x56, 1, 2, 0], (1, 3), [0x56, 2, 0, 1]);
        check([0x56, 2, 0, 1], (1, 3), [0x56, 2, 0, 1]);
        check([0x56, 0, 2, 1], (1, 3), [0x56, 2, 1, 0]);
        check([0x10, 0x30, 0x20, 5], (3, 1), [0x30, 0x20, 0x10, 5]);
        check([0x10, 0x20, 0x30, 5], (3, 1), [0x30, 0x10, 0x20, 5]);
        check([0x10, 0x20, 3, 5], (2, 2), [0x20, 0x10, 5, 3]);
        check([0x20, 0x10, 5, 3], (2, 2), [0x20, 0x10, 5, 3]);
    }

    /// A pair separated by more than the tolerance answers 1, writes sep (w ≥ tolerance) and leaves
    /// the point alone (`0x913A9A`).
    #[test]
    fn a_separated_pair_answers_1_and_writes_only_sep() {
        let (hull, tri) = (winch_hull(), winch_triangle());
        let t0 = bits16(winch::T0);
        let mut atb = bits16(winch::ATB);
        atb[13] = st(ld(atb[13]) - 50.0);
        let mut cache = cache_of(winch::CACHE_BYTES);
        let untouched = f32::from_bits(0xAAAA_AAAA);
        let (mut sep, mut point) = ([untouched; 4], [untouched; 4]);
        let r = get_closest_point(&hull, &tri, &atb, &t0, f32::from_bits(winch::TOLERANCE), &mut cache, &mut sep, &mut point);
        assert_eq!(r, 1);
        assert!(sep[3] >= f32::from_bits(winch::TOLERANCE), "{sep:?}");
        assert!((ld(sep[0]).powi(2) + ld(sep[1]).powi(2) + ld(sep[2]).powi(2) - 1.0).abs() < 1e-6, "{sep:?}");
        assert_eq!(words(&point), vec![0xAAAA_AAAA; 4]);
    }

    /// A cache entering with dims (2, 3) would read lastB, n and the edge values before anything
    /// wrote them (`gsk_core.md` §2); it does not fit the cache's four ids either.
    #[test]
    #[should_panic(expected = "not a simplex of the cache's four ids")]
    fn a_cache_with_dims_2_3_is_refused() {
        let (hull, tri) = (winch_hull(), winch_triangle());
        let mut cache = GskCache { vertex_ids: [1, 2, 0, 1], dim_a: 2, dim_b: 3, max_dims: 0xFF, flags: 0 };
        let (mut sep, mut point) = ([0.0; 4], [0.0; 4]);
        get_closest_point(&hull, &tri, &bits16(winch::ATB), &bits16(winch::T0), 0.1, &mut cache, &mut sep, &mut point);
    }

    /// One run of `0x913970` on the winch hull and triangle with worldFromA = T0: the inputs, and
    /// what the listing wrote (the return, sep, the point (`0xAAAAAAAA` = left untouched), the cache
    /// after the call, the core's out at `0x913A08`).
    struct Case {
        atb: [u32; 16],
        cache: [u8; 12],
        tol: u32,
        ret: i32,
        sep: [u32; 4],
        point: [u32; 4],
        cache_out: [u8; 12],
        out: [u32; 4],
    }

    /// The listing interpreter `n4/gate/x86mini.py` (exact-rational x87 at PC 53, f32 rounding at
    /// every dword store), in a copy extended by `movsx`, `sete`/`setne`, the `bp` register and a
    /// `_CIsqrt` shim at `0x9EE730` (the exact square root rounded at PC 53; that `_CIsqrt` is
    /// `fsqrt` is inferred, and FINISH's square root of the capture gate above agrees), executing the
    /// patched copy's listings of `0x913970`, `0x912130`, `0x90E200`, `0x90E640`, `0x90E010`,
    /// `0x90F7D0`, `0x9219B0`, `0x910030`, `0x9118D0`, `0x90FE80`, `0x476D31` and the exe's
    /// supports `0x8BAF00` / `0x8AB120` and conversions `0x8BB230` / `0x8AB260`, with the hull read
    /// from the winch capture and the triangle in an overlay. The cases: the captured entry; the
    /// winch create cache {0x17; 2} (1, 1), which the listing grows into exactly the captured cache
    /// {0x56; 2, 0, 1} and sep; and random rotations / translations / caches, chosen to cover every
    /// case block, classifier, segment/triangle, tetrahedron and segment/segment branch and every
    /// wrapper exit the 485 non-penetrating runs reached.
    const LISTING_CASES: &[Case] = &[
        // captured: PT_TRI, TRY_A and TRY_B reject, the dimA = 1 point
        Case { atb: [0x3f755221, 0x3cd7cc6a, 0xbe91b70d, 0x00000000, 0xbcceb328, 0x3f7fe942, 0x3bf8044c, 0x00000000, 0x3e91c43d, 0xb8974800, 0x3f7567e5, 0x00000000, 0x4184e007, 0x4219310b, 0xc3566b46, 0x00000000], cache: [0x56, 0x00, 0x02, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x03, 0xff, 0x00], tol: 0x3dcccccd, ret: 0, sep: [0xbe41bbdc, 0x3f6ea3f0, 0x3e9dffec, 0x3814e200], point: [0x451db9af, 0xc2145f67, 0xc4491dd4, 0x00000000], cache_out: [0x56, 0x00, 0x02, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x03, 0xff, 0x00], out: [0xbdef8b79, 0x3f6d46a8, 0x3eb6a453, 0x3d75e7c8] },
        // create: PT_PT PT_SEG PT_TET PT_TRI SEG_PT SEG_SEG SEG_TRI (prev2 false, segment end inside) TRY_A/TRY_B accepts, write-back
        Case { atb: [0x3f755221, 0x3cd7cc6a, 0xbe91b70d, 0x00000000, 0xbcceb328, 0x3f7fe942, 0x3bf8044c, 0x00000000, 0x3e91c43d, 0xb8974800, 0x3f7567e5, 0x00000000, 0x4184e007, 0x4219310b, 0xc3566b46, 0x00000000], cache: [0x17, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x01, 0xff, 0x00], tol: 0x3dcccccd, ret: 0, sep: [0xbe41bbdc, 0x3f6ea3f0, 0x3e9dffec, 0x3814e200], point: [0x451db9af, 0xc2145f67, 0xc4491dd4, 0x00000000], cache_out: [0x56, 0x00, 0x02, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x03, 0xff, 0x00], out: [0xbdef8b79, 0x3f6d46a8, 0x3eb6a453, 0x3d75e7c8] },
        // r129: CLASSIFY_FLIP PT_DIMB1 SEGSEG_FLIP SEGTRI_2 SEGTRI_CROSS TET_PT TET_TIE TIE_1 TIE_2 TRI_SEG WB_A_SWAP
        Case { atb: [0xbf520a8f, 0x3e315d76, 0x3f0b78ea, 0x00000000, 0xbdc39a68, 0xbf7b2b99, 0x3e2c1fa4, 0x00000000, 0x3f104b59, 0x3dafe0e3, 0x3f525049, 0x00000000, 0xc32bf1dd, 0xc249f317, 0xc2e02200, 0x00000000], cache: [0x8b, 0x00, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x01, 0xff, 0x00], tol: 0x447a0000, ret: 0, sep: [0xbf6d10d3, 0x3e1d205a, 0xbeb08dbc, 0x3f768a37], point: [0x451db6c2, 0xc213a7d3, 0xc4473045, 0x00000000], cache_out: [0xa9, 0x00, 0x95, 0x00, 0xa4, 0x00, 0x05, 0x00, 0x03, 0x01, 0xff, 0x00], out: [0xbf7d4ccc, 0x3e041e1c, 0xbd86dc1d, 0x3f82f330] },
        // r376: PT_SEGPOINT SS_RS1 SS_T1 TRI_PT_V1 TRI_PT_V2 WB_B_SWAP
        Case { atb: [0xbf38ef89, 0x3f0b0749, 0xbedb2487, 0x00000000, 0xbf1a91ce, 0xbe466659, 0x3f45f322, 0x00000000, 0x3eac8bd5, 0x3f51285d, 0x3eef8cbc, 0x00000000, 0xc30bc08e, 0xc30377c3, 0xc2c010a6, 0x00000000], cache: [0x09, 0x00, 0x76, 0x00, 0x72, 0x00, 0x04, 0x00, 0x03, 0x01, 0xff, 0x00], tol: 0x447a0000, ret: 0, sep: [0xbe250ba9, 0x3f7c002d, 0x3d9123c3, 0x40013a1d], point: [0x451dac3c, 0xc21e7fce, 0xc4482e6c, 0x00000000], cache_out: [0x57, 0x00, 0x52, 0x00, 0x05, 0x00, 0x02, 0x00, 0x02, 0x02, 0xff, 0x00], out: [0xbe22ef0b, 0x3f7ad333, 0x3df85606, 0x40051127] },
        // r41: PT_TRI_EDGE TRI_PT_EDGE RET1
        Case { atb: [0x3f6134c7, 0xbe99680f, 0x3ebd0c52, 0x00000000, 0xbeb7c0c2, 0x3dba6855, 0x3f6dce62, 0x00000000, 0xbe9fb602, 0xbf731ff4, 0xbce0f6a3, 0x00000000, 0x42e70a53, 0x432c2106, 0x42a3f8f1, 0x00000000], cache: [0x40, 0x00, 0x02, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x03, 0xff, 0x00], tol: 0x3dcccccd, ret: 1, sep: [0xbe06b48f, 0xbf7baac8, 0xbe029270, 0x3ec2e973], point: [0xaaaaaaaa, 0xaaaaaaaa, 0xaaaaaaaa, 0xaaaaaaaa], cache_out: [0x80, 0x00, 0x54, 0x00, 0x55, 0x00, 0x04, 0x00, 0x03, 0x01, 0xff, 0x00], out: [0xbe0cdc17, 0xbf7c76ec, 0xbdbce6cb, 0x3ee1a1c5] },
        // r10: PT_TRI_V2 SEGTRI_CROSS2
        Case { atb: [0xbeffe5f6, 0xbf560142, 0xbe6819b4, 0x00000000, 0x3f2c4073, 0xbe56fe79, 0xbf35981a, 0x00000000, 0x3f0b9f47, 0xbf01cdbd, 0x3f2adbcc, 0x00000000, 0xc2ea58b5, 0x41c6dbcb, 0xc3402320, 0x00000000], cache: [0x26, 0x00, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x01, 0x03, 0xff, 0x00], tol: 0x447a0000, ret: 0, sep: [0x3eba5e17, 0xbed98421, 0x3f54308f, 0x3c320f7a], point: [0x451da835, 0xc20e6963, 0xc4493a0b, 0x00000000], cache_out: [0x22, 0x00, 0x09, 0x00, 0x04, 0x00, 0x01, 0x00, 0x02, 0x02, 0xff, 0x00], out: [0x3f187382, 0xbed48fd6, 0x3f3010b8, 0x3d912337] },
        // r132: SEGTRI_8
        Case { atb: [0xbe914fba, 0x3f4ab72f, 0x3f0a6eb6, 0x00000000, 0x3ef81915, 0xbebc83d4, 0x3f4b2246, 0x00000000, 0x3f53d2b2, 0x3ef9767e, 0xbe8ef4a2, 0x00000000, 0xc31d010f, 0xc261a725, 0x4301c905, 0x00000000], cache: [0x10, 0x00, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x01, 0x03, 0xff, 0x00], tol: 0x3dcccccd, ret: 1, sep: [0xbf6f050b, 0x3e3a292a, 0xbe9dfb73, 0x3ffc10c0], point: [0xaaaaaaaa, 0xaaaaaaaa, 0xaaaaaaaa, 0xaaaaaaaa], cache_out: [0xac, 0x00, 0xa0, 0x00, 0x9c, 0x00, 0x05, 0x00, 0x03, 0x01, 0xff, 0x00], out: [0xbf7cb643, 0x3e20eef3, 0xbceb0a39, 0x4001df6a] },
        // r277: SEGTRI_4
        Case { atb: [0x3f3e79a4, 0x3f04b94e, 0x3ed7c61f, 0x00000000, 0x3f29c058, 0xbefdc90b, 0xbf0f979e, 0x00000000, 0xbda7c06e, 0x3f3260b7, 0xbf366bf3, 0x00000000, 0x42b8bc5e, 0xc2e85c65, 0x4314c88c, 0x00000000], cache: [0x64, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x01, 0x02, 0xff, 0x00], tol: 0x3dcccccd, ret: 1, sep: [0x3f3e71cb, 0xbf240026, 0x3e42c255, 0x3ea4495a], point: [0xaaaaaaaa, 0xaaaaaaaa, 0xaaaaaaaa, 0xaaaaaaaa], cache_out: [0x29, 0x00, 0x06, 0x00, 0x04, 0x00, 0x02, 0x00, 0x03, 0x01, 0xff, 0x00], out: [0x3f488003, 0xbf1eee2d, 0xbd0c454b, 0x3ec301ac] },
        // r12: (1, 1) entry to (2, 2), RET1
        Case { atb: [0xbf3eadcc, 0x3e17abaa, 0xbf268d80, 0x00000000, 0x3e888fdc, 0x3f75b8f2, 0xbdb1d7c4, 0x00000000, 0x3f1c92d2, 0xbe73ecf8, 0xbf412323, 0x00000000, 0xc3272885, 0x42bc1b3a, 0x42cc8324, 0x00000000], cache: [0x38, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x01, 0xff, 0x00], tol: 0x3dcccccd, ret: 1, sep: [0x3f315602, 0x3f30d209, 0xbe54822e, 0x3e903ab0], point: [0xaaaaaaaa, 0xaaaaaaaa, 0xaaaaaaaa, 0xaaaaaaaa], cache_out: [0x41, 0x00, 0x2c, 0x00, 0x02, 0x00, 0x01, 0x00, 0x02, 0x02, 0xff, 0x00], out: [0x3f1659fa, 0x3f356f35, 0xbec81eb5, 0x3eaef302] },
        // r29: (2, 2) entry, RET1
        Case { atb: [0x3eb545b2, 0x3f6e4858, 0x3dba5545, 0x00000000, 0x3e87e532, 0xbe45ed1f, 0x3f71cea1, 0x00000000, 0x3f6592f0, 0xbe9edbb3, 0xbea1871e, 0x00000000, 0xc306237f, 0x42f10161, 0x42ed4b4b, 0x00000000], cache: [0x53, 0x00, 0x7e, 0x00, 0x01, 0x00, 0x02, 0x00, 0x02, 0x02, 0xff, 0x00], tol: 0x3dcccccd, ret: 1, sep: [0xbee575e0, 0x3f263fe1, 0xbf1d454c, 0x3fdee06b], point: [0xaaaaaaaa, 0xaaaaaaaa, 0xaaaaaaaa, 0xaaaaaaaa], cache_out: [0x6d, 0x00, 0x05, 0x00, 0x03, 0x00, 0x02, 0x00, 0x01, 0x02, 0xff, 0x00], out: [0xbf1ee9fc, 0x3f232e4f, 0xbee9b41d, 0x3fe68e7f] },
        // r5: (1, 2) entry, PT_SEGPOINT
        Case { atb: [0xbe5f6c12, 0x3f59f4de, 0xbef438e1, 0x00000000, 0x3f73537c, 0x3e97a8c1, 0x3dc060e6, 0x00000000, 0x3e62939e, 0xbedda349, 0xbf5fb603, 0x00000000, 0xc1d3ecc2, 0x43224432, 0x430321f2, 0x00000000], cache: [0x65, 0x00, 0x01, 0x00, 0x05, 0x00, 0x00, 0x00, 0x01, 0x02, 0xff, 0x00], tol: 0x447a0000, ret: 0, sep: [0x3f74909f, 0x3daf05dc, 0x3e90d981, 0x3d5f069e], point: [0x451d9636, 0xc20eb804, 0xc4487bd3, 0x00000000], cache_out: [0x02, 0x00, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x02, 0x02, 0xff, 0x00], out: [0x3f7e6e1c, 0x3de275cc, 0xb821f5a1, 0x3dea6497] },
        // r65: (2, 1) entry
        Case { atb: [0xbeeaca18, 0xbf63588d, 0x3d0440ee, 0x00000000, 0xbf4fd9d7, 0x3eddef65, 0x3ec833a5, 0x00000000, 0xbeb8f587, 0x3e1cc4fe, 0xbf6b7911, 0x00000000, 0x40d91e1b, 0xc2a815af, 0x433fc087, 0x00000000], cache: [0x82, 0x00, 0x14, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x01, 0xff, 0x00], tol: 0x447a0000, ret: 0, sep: [0xbf413cf0, 0x3f2381f9, 0xbe18dacc, 0x3fa5eb1e], point: [0x451dce2d, 0xc2175d94, 0xc4485194, 0x00000000], cache_out: [0xa2, 0x00, 0xa1, 0x00, 0x02, 0x00, 0x00, 0x00, 0x02, 0x02, 0xff, 0x00], out: [0xbf482e9c, 0x3f1e5d03, 0x3d9cce70, 0x3fad9932] },
        // r130: (2, 1) entry, RET1
        Case { atb: [0xbf37d276, 0xbf2532f7, 0xbe857cae, 0x00000000, 0x3f2af316, 0xbf088004, 0xbf04f752, 0x00000000, 0x3e48dd89, 0xbf0c0be2, 0x3f505470, 0x00000000, 0xc28f17fa, 0x4215ccba, 0xc3407c4b, 0x00000000], cache: [0x3f, 0x00, 0x6c, 0x00, 0x05, 0x00, 0x00, 0x00, 0x02, 0x01, 0xff, 0x00], tol: 0x3dcccccd, ret: 1, sep: [0x3f529aee, 0xbf10cdc3, 0x3d69b0c2, 0x3fcdf543], point: [0xaaaaaaaa, 0xaaaaaaaa, 0xaaaaaaaa, 0xaaaaaaaa], cache_out: [0x21, 0x00, 0x02, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x03, 0xff, 0x00], out: [0x3f51a1b0, 0xbf0b34e8, 0xbe3c21be, 0x3fd5a357] },
        // r34: (2, 2) entry, PT_DIMB1
        Case { atb: [0x3e71b4eb, 0xbe98ca89, 0xbf6cbecb, 0x00000000, 0xbe74b9f9, 0xbf70b5da, 0x3e783c8b, 0x00000000, 0xbf712016, 0x3e27b9ba, 0xbe9626aa, 0x00000000, 0x43408ed4, 0xc2ad8555, 0x406b5341, 0x00000000], cache: [0x35, 0x00, 0x13, 0x00, 0x04, 0x00, 0x00, 0x00, 0x02, 0x02, 0xff, 0x00], tol: 0x3dcccccd, ret: 0, sep: [0x3e5333d1, 0xbf79dd4a, 0xbd8e2f10, 0x3d441356], point: [0x451d89c7, 0xc20cc3de, 0xc446de91, 0x00000000], cache_out: [0x61, 0x00, 0x3a, 0x00, 0x50, 0x00, 0x02, 0x00, 0x03, 0x01, 0xff, 0x00], out: [0x3e4f5ecd, 0xbf7862b1, 0xbe07d2a3, 0x3ddceaf3] },
        // r25: (3, 1) entry
        Case { atb: [0xbe9db509, 0x3ac93959, 0xbf738d83, 0x00000000, 0xbf1903cf, 0x3f4716a8, 0x3e4772a3, 0x00000000, 0x3f3d7c28, 0x3f20eefe, 0xbe745ad1, 0x00000000, 0xc34304df, 0xc2c1797d, 0xc1a776ff, 0x00000000], cache: [0x1b, 0x00, 0xa8, 0x00, 0xa6, 0x00, 0x03, 0x00, 0x03, 0x01, 0xff, 0x00], tol: 0x447a0000, ret: 0, sep: [0xbd9a6388, 0x3f7f113e, 0x3d2356e3, 0x3ea4d147], point: [0x451da5d5, 0xc217eb79, 0xc44811bc, 0x00000000], cache_out: [0x59, 0x00, 0x57, 0x00, 0x02, 0x00, 0x01, 0x00, 0x02, 0x02, 0xff, 0x00], out: [0xbdb02f06, 0x3f7e7840, 0x3d89ac6b, 0x3ec38999] },
    ];

    fn cache_bytes(c: &GskCache) -> Vec<u8> {
        let mut b: Vec<u8> = c.vertex_ids.iter().flat_map(|id| id.to_le_bytes()).collect();
        b.extend([c.dim_a, c.dim_b, c.max_dims, c.flags]);
        b
    }

    /// Every [`LISTING_CASES`] run: the core's out, the return, sep, the point and the cache after
    /// the call, word for word.
    #[test]
    fn the_port_matches_the_listing_on_every_reached_gsk_path() {
        let (hull, tri) = (winch_hull(), winch_triangle());
        let t0 = bits16(winch::T0);
        for (i, c) in LISTING_CASES.iter().enumerate() {
            let atb = bits16(c.atb);
            let mut g = Gsk::load(&hull, &tri, &cache_of(c.cache), 0);
            assert_eq!(g.run(&hull, &tri, &atb).map(|o| words(&o)), Some(c.out.to_vec()), "case {i}: core out");
            let mut cache = cache_of(c.cache);
            let untouched = f32::from_bits(0xAAAA_AAAA);
            let (mut sep, mut point) = ([untouched; 4], [untouched; 4]);
            let r = get_closest_point(&hull, &tri, &atb, &t0, f32::from_bits(c.tol), &mut cache, &mut sep, &mut point);
            assert_eq!(r, c.ret, "case {i}: return");
            assert_eq!(words(&sep), c.sep.to_vec(), "case {i}: sep");
            assert_eq!(words(&point), c.point.to_vec(), "case {i}: point");
            assert_eq!(cache_bytes(&cache), c.cache_out.to_vec(), "case {i}: cache");
        }
    }

    /// A deep penetration of the winch hull and triangle: the `0x941E10` call (its aTb, count and
    /// arrays in; the return, the arrays and out9 after), and, when `gsk` is set, the run of
    /// `0x913970` around it.
    struct DeepCase {
        gsk: Option<Case>,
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

    /// The listing interpreter of [`LISTING_CASES`], extended for the penetration subtree
    /// (`hkp::epa`'s tests name the extensions and the listings), with the 0x941E10 call snapshotted
    /// at its entry and at the return `0x911D0F`, under two stack poisons (no word differs). The
    /// wrapper runs are three of the 319 penetrating random cases of `LISTING_CASES`' source, all of
    /// which the port matched word for word in a file-driven comparison of the interpreter's output
    /// (`run_pen.py`, beside the interpreter); the direct runs enter `0x941E10` with the count 1 and
    /// the first vertex of such a case's simplex (slots past the count: the NaN pattern
    /// `0x7FC0DEAD`), so the growth from a point runs on the winch shapes. Each comment names the
    /// branch labels its run reached.
    const DEEP_CASES: &[DeepCase] = &[
        // r0 (0x913970, then 0x941E10 inside 0x9118D0): C30_FRESH_SLOTS C30_LOOP C30_TAIL C3_REGULAR C50_EXTRACT F50_CASE4 F50_TETRA_READY F9_CONTINUE F9_CONVERGED H60_FL_NOT1 H60_HORIZON_EDGE H60_RECURSE H70_MINV
        DeepCase { gsk: Some(Case { atb: [0xbe9ea717, 0xbe7fcaa6, 0x3f6ad950, 0x00000000, 0xbf58bcc2, 0x3f02f642, 0xbe1631bc, 0x00000000, 0xbedd863b, 0xbf52771d, 0xbebd7143, 0x00000000, 0x41cad6c9, 0x431f8bdb, 0x43054427, 0x00000000], cache: [0x8d, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x01, 0xff, 0x00], tol: 0x3dcccccd, ret: 0, sep: [0x3d331b28, 0x3f1f77f3, 0x3f47f380, 0xbfe2f316], point: [0x451dad15, 0xc20e2f34, 0xc448e14e, 0x00000000], cache_out: [0x1e, 0x00, 0x05, 0x00, 0x00, 0x00, 0x03, 0x00, 0x01, 0x03, 0xff, 0x00], out: [0x3e7e84bd, 0x3f1fb194, 0x3f3db29a, 0xbfdb4502] }), atb: [0xbe9ea717, 0xbe7fcaa6, 0x3f6ad950, 0x00000000, 0xbf58bcc2, 0x3f02f642, 0xbe1631bc, 0x00000000, 0xbedd863b, 0xbf52771d, 0xbebd7143, 0x00000000, 0x41cad6c9, 0x431f8bdb, 0x43054427, 0x00000000], count: 4, va: [0x3377a041, 0xbfbd6611, 0x3f2e326d, 0x3f000064, 0x3377a041, 0xbfbd6611, 0x3f2e326d, 0x3f000064, 0x3377a041, 0xbfbd6611, 0x3f2e326d, 0x3f000064, 0x3f7f6420, 0xbeae2d61, 0xc0b496e8, 0x3f000099], vb: [0xc2a0018a, 0xc23aa9ac, 0x433fff87, 0x3f000003, 0xc290009a, 0xc21175e6, 0x4343fefb, 0x3f000002, 0xc2a0018a, 0xc212a9ac, 0x433fff87, 0x3f000000, 0xc2a0018a, 0xc23aa9ac, 0x433fff87, 0x3f000003], m: [0xc0d2a859, 0x3f35b316, 0x40a01754, 0x3f000064, 0x40cb1a57, 0x3f39d47e, 0x3f26f632, 0x3f000064, 0x3ff10e65, 0xc08cfd70, 0x40cf06df, 0x3f000064, 0xc0b2bbd5, 0x3fecb444, 0xbfa91788, 0x3f000099], ret: 0, va_out: [0xbf726439, 0xbeb753fe, 0xc0b4ce18, 0x3f00001e, 0xbf726439, 0xbeb753fe, 0xc0b4ce18, 0x3f00001e, 0xbf726439, 0xbeb753fe, 0xc0b4ce18, 0x3f00001e, 0x3f7f6420, 0xbeae2d61, 0xc0b496e8, 0x3f000099], vb_out: [0xc290009a, 0xc23975e6, 0x4343fefb, 0x3f000005, 0xc2a0018a, 0xc212a9ac, 0x433fff87, 0x3f000000, 0xc2a0018a, 0xc23aa9ac, 0x433fff87, 0x3f000003, 0xc2a0018a, 0xc23aa9ac, 0x433fff87, 0x3f000003], out: [0x3e7e84bd, 0x3f1fb194, 0x3f3db29a, 0x80000000, 0xbf726439, 0xbeb753fe, 0xc0b4ce18, 0x3f00001e, 0xbfdb4502] },
        // r1 (0x913970, then 0x941E10 inside 0x9118D0): A10_SWAP C30_FRESH_SLOTS C30_LOOP C30_TAIL C3_REGULAR C50_EXTRACT F50_CASE4 F50_TETRA_READY F9_CONTINUE F9_CONVERGED H60_FL_NOT1 H60_HORIZON_EDGE H60_RECURSE H70_MINV H70_TOL_RAISE
        DeepCase { gsk: Some(Case { atb: [0x3f43f0d5, 0x3e469618, 0x3f1d17fe, 0x00000000, 0xbec6b8a4, 0x3f665245, 0x3e4c91ae, 0x00000000, 0xbf036b01, 0xbec83b92, 0x3f438e42, 0x00000000, 0x430f1b7b, 0x42fec91a, 0xc2c1704f, 0x00000000], cache: [0x1e, 0x00, 0x00, 0x00, 0x04, 0x00, 0x02, 0x00, 0x01, 0x03, 0xff, 0x00], tol: 0x447a0000, ret: 0, sep: [0x3f667475, 0x3ec37f03, 0x3e565bc8, 0xc08b4732], point: [0x451dca2c, 0xc20e156b, 0xc44763cd, 0x00000000], cache_out: [0x19, 0x00, 0x15, 0x00, 0x05, 0x00, 0x02, 0x00, 0x02, 0x02, 0xff, 0x00], out: [0x3f69a1c9, 0x3ecf8fe7, 0xbd579c41, 0xc0895bad] }), atb: [0x3f43f0d5, 0x3e469618, 0x3f1d17fe, 0x00000000, 0xbec6b8a4, 0x3f665245, 0x3e4c91ae, 0x00000000, 0xbf036b01, 0xbec83b92, 0x3f438e42, 0x00000000, 0x430f1b7b, 0x42fec91a, 0xc2c1704f, 0x00000000], count: 4, va: [0xbf726439, 0xbeb753fe, 0xc0b4ce18, 0x3f00001e, 0xbf726439, 0xbeb753fe, 0xc0b4ce18, 0x3f00001e, 0xbf726439, 0xbeb753fe, 0xc0b4ce18, 0x3f00001e, 0xbe86594a, 0x3f0dbc86, 0x40b7b742, 0x3f00003e], vb: [0xc2a0018a, 0xc245422f, 0x4347ffff, 0x3f000004, 0xc2a0018a, 0xc212a9ac, 0x433fff87, 0x3f000000, 0xc290009a, 0xc21175e6, 0x4343fefb, 0x3f000002, 0xc2a0018a, 0xc245422f, 0x4347ffff, 0x3f000004], m: [0x3f35a39b, 0x41259246, 0xc030d8fa, 0x3f00001e, 0x3fc16e32, 0xc085295c, 0x3f5284a0, 0x3f00001e, 0xc01c7135, 0xc08d70f5, 0xc0e67643, 0x3f00001e, 0x3fb26d98, 0x413428ae, 0x410a0c6e, 0x3f00003e], ret: 0, va_out: [0xbf8372f6, 0xbf74e2fb, 0x3f2d93eb, 0x3f000015, 0xbf8372f6, 0xbf74e2fb, 0x3f2d93eb, 0x3f000015, 0xbf75fe56, 0xbf7366ab, 0x3fef0cec, 0x3f000019, 0xbe86594a, 0x3f0dbc86, 0x40b7b742, 0x3f00003e], vb_out: [0xc290009a, 0xc23975e6, 0x4343fefb, 0x3f000005, 0xc290009a, 0xc21175e6, 0x4343fefb, 0x3f000002, 0xc290009a, 0xc21175e6, 0x4343fefb, 0x3f000002, 0xc2a0018a, 0xc245422f, 0x4347ffff, 0x3f000004], out: [0x3f69a1c9, 0x3ecf8fe7, 0xbd579c41, 0x80000000, 0xbf80ce0f, 0xbf746c03, 0x3f866bd0, 0x3f000017, 0xc0895bad] },
        // r113 (0x913970, then 0x941E10 inside 0x9118D0): A10_SWAP B30_TAKE_EDGE BC0_NEXT_FACE C30_FRESH_SLOTS C30_LOOP C30_TAIL C3_REGULAR C50_EXTRACT F50_CASE4 F50_TETRA_READY F9_CONTINUE F9_CONVERGED H60_FL_NOT1 H60_HORIZON_EDGE H60_RECURSE H70_MINV H70_TOL_RAISE
        DeepCase { gsk: Some(Case { atb: [0x3ee0b131, 0x3f4106f2, 0xbefa3d2f, 0x00000000, 0xbf0bc198, 0x3f27e00b, 0x3f057fe2, 0x00000000, 0x3f36b57d, 0x3d1b8141, 0x3f330cdc, 0x00000000, 0xc300d6c7, 0x4291eaaf, 0xc314595d, 0x00000000], cache: [0x1b, 0x00, 0x5f, 0x00, 0x05, 0x00, 0x00, 0x00, 0x02, 0x01, 0xff, 0x00], tol: 0x447a0000, ret: 0, sep: [0x3f23b5f5, 0x3f3c553c, 0xbe6493f3, 0xbfbee9b5], point: [0x451d9292, 0xc20c4f20, 0xc446ce1a, 0x00000000], cache_out: [0x41, 0x00, 0x2c, 0x00, 0x05, 0x00, 0x02, 0x00, 0x02, 0x02, 0xff, 0x00], out: [0x3f07dc45, 0x3f409593, 0xbec7e476, 0xbfb73ba1] }), atb: [0x3ee0b131, 0x3f4106f2, 0xbefa3d2f, 0x00000000, 0xbf0bc198, 0x3f27e00b, 0x3f057fe2, 0x00000000, 0x3f36b57d, 0x3d1b8141, 0x3f330cdc, 0x00000000, 0xc300d6c7, 0x4291eaaf, 0xc314595d, 0x00000000], count: 4, va: [0xb55973fe, 0xbfb7522e, 0x3ff16ff0, 0x3f00004e, 0xb55973fe, 0xbfb7522e, 0x3ff16ff0, 0x3f00004e, 0xb55973fe, 0xbfb7522e, 0x3ff16ff0, 0x3f00004e, 0x80000000, 0x3f112902, 0x40c43a4a, 0x3f000060], vb: [0xc290009a, 0xc23975e6, 0x4343fefb, 0x3f000005, 0xc2a0018a, 0xc212a9ac, 0x433fff87, 0x3f000000, 0xc290009a, 0xc21175e6, 0x4343fefb, 0x3f000002, 0xc290009a, 0xc23975e6, 0x4343fefb, 0x3f000005], m: [0xc09846d9, 0x403736b7, 0x4009050b, 0x3f00004e, 0x40dcd86a, 0x402bff17, 0xc0810514, 0x3f00004e, 0x3f33592b, 0xc06c7965, 0xc044baaa, 0x3f00004e, 0xc09846d7, 0x409b9507, 0x40cc60d3, 0x3f000060], ret: 0, va_out: [0xbe6ffabc, 0x3ed5b72f, 0x40b68e07, 0x3f000041, 0xbf27ede4, 0xbde9fd4c, 0x40836eae, 0x3f00002c, 0xbf27ede4, 0xbde9fd4c, 0x40836eae, 0x3f00002c, 0x80000000, 0x3f112902, 0x40c43a4a, 0x3f000060], vb_out: [0xc290009a, 0xc21175e6, 0x4343fefb, 0x3f000002, 0xc290009a, 0xc23975e6, 0x4343fefb, 0x3f000005, 0xc290009a, 0xc21175e6, 0x4343fefb, 0x3f000002, 0xc290009a, 0xc23975e6, 0x4343fefb, 0x3f000005], out: [0x3f07dc45, 0x3f409593, 0xbec7e476, 0x80000000, 0xbf0535d3, 0x3d688492, 0x4093e075, 0x3f000033, 0xbfb73ba1] },
        // r41_c1 (0x941E10 entered directly): A10_SWAP B30_TAKE_EDGE BC0_NEXT_FACE C30_FRESH_SLOTS C30_LOOP C30_TAIL C3_REGULAR C50_EXTRACT E40_NEG E40_POS F50_CASE1 F50_CASE2 F50_CASE3 F50_CASE4 F50_GROW_PT F50_GROW_SEG F50_GROW_TRI F50_PT_TAKE_NEG F50_SEG_TAKE_C F50_TETRA_READY F9_CONTINUE F9_CONVERGED H60_FL_NOT1 H60_HORIZON_EDGE H60_RECURSE H70_MINV
        DeepCase { gsk: None, atb: [0xbc87ee46, 0xbf75eed1, 0xbe8dea47, 0x00000000, 0xbeee57e9, 0xbe73a020, 0x3f5a3afd, 0x00000000, 0xbf6287ce, 0x3e129c91, 0xbee2f309, 0x00000000, 0x431bac7b, 0xc2e53637, 0x42c6c626, 0x00000000], count: 1, va: [0xbe5994aa, 0x3f3c0937, 0x40a86ec2, 0x3f000045, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], vb: [0xc2a0018a, 0xc212a9ac, 0x433fff87, 0x3f000000, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], m: [0xc08c5962, 0x401153e8, 0x3d808880, 0x3f000045, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], ret: 0, va_out: [0xb503f84d, 0xbfaa4d4c, 0xbfbf2de3, 0x3f000052, 0xb4a1be34, 0xbf4337b2, 0xc0afeefe, 0x3f000056, 0xb503f84d, 0xbfaa4d4c, 0xbfbf2de3, 0x3f000052, 0x3de76d14, 0x3f2db3ab, 0x40b7a13a, 0x3f00006a], vb_out: [0xc2a0018a, 0xc245422f, 0x4347ffff, 0x3f000004, 0xc2a0018a, 0xc21d422f, 0x4347ffff, 0x3f000001, 0xc2a0018a, 0xc21d422f, 0x4347ffff, 0x3f000001, 0xc290009a, 0xc21175e6, 0x4343fefb, 0x3f000002], out: [0xbe774e37, 0x3f75f5ef, 0x3e0b8898, 0x80000000, 0xb4e04788, 0xbf8e175e, 0xc0430ba4, 0x3f000054, 0xc0022e40] },
        // r0_c1 (0x941E10 entered directly): A10_SWAP C30_FRESH_SLOTS C30_LOOP C30_TAIL C3_REGULAR C50_EXTRACT E40_NEG E40_POS F50_CASE1 F50_CASE2 F50_CASE3 F50_CASE4 F50_GROW_PT F50_GROW_SEG F50_GROW_TRI F50_PT_TAKE_NEG F50_SEG_TAKE_U F50_TETRA_READY F9_CONTINUE F9_CONVERGED H60_FL_NOT1 H60_HORIZON_EDGE H60_RECURSE H70_MINV H70_TOL_RAISE
        DeepCase { gsk: None, atb: [0xbe9ea717, 0xbe7fcaa6, 0x3f6ad950, 0x00000000, 0xbf58bcc2, 0x3f02f642, 0xbe1631bc, 0x00000000, 0xbedd863b, 0xbf52771d, 0xbebd7143, 0x00000000, 0x41cad6c9, 0x431f8bdb, 0x43054427, 0x00000000], count: 1, va: [0x3377a041, 0xbfbd6611, 0x3f2e326d, 0x3f000064, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], vb: [0xc2a0018a, 0xc23aa9ac, 0x433fff87, 0x3f000003, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], m: [0xc0d2a859, 0x3f35b316, 0x40a01754, 0x3f000064, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], ret: 0, va_out: [0xbf726439, 0xbeb753fe, 0xc0b4ce18, 0x3f00001e, 0xbf726439, 0xbeb753fe, 0xc0b4ce18, 0x3f00001e, 0xbf726439, 0xbeb753fe, 0xc0b4ce18, 0x3f00001e, 0xbf320f0a, 0x3fc94eef, 0xc0accb07, 0x3f000028], vb_out: [0xc290009a, 0xc23975e6, 0x4343fefb, 0x3f000005, 0xc2a0018a, 0xc212a9ac, 0x433fff87, 0x3f000000, 0xc2a0018a, 0xc23aa9ac, 0x433fff87, 0x3f000003, 0xc2a0018a, 0xc245422f, 0x4347ffff, 0x3f000004], out: [0x3e7e84bd, 0x3f1fb194, 0x3f3db29a, 0x80000000, 0xbf726439, 0xbeb753fe, 0xc0b4ce18, 0x3f00001e, 0xbfdb4502] },
        // r4_c1 (0x941E10 entered directly): A10_SWAP C30_FRESH_SLOTS C30_LOOP C30_TAIL C3_REGULAR C50_EXTRACT E40_NEG F50_CASE1 F50_CASE2 F50_CASE3 F50_CASE4 F50_GROW_PT F50_GROW_SEG F50_GROW_TRI F50_PT_TAKE_POS F50_SEG_TAKE_U F50_TETRA_READY F9_CONTINUE F9_CONVERGED H60_FL_NOT1 H60_HORIZON_EDGE H60_RECURSE H70_MINV
        DeepCase { gsk: None, atb: [0x3f6cf28e, 0x3e403d7c, 0x3ea84f89, 0x00000000, 0x3eb15035, 0xbd8dba8c, 0xbf6f8102, 0x00000000, 0xbe1c8eaa, 0x3f7ad2ca, 0xbe042a80, 0x00000000, 0x42e4ba6e, 0xc3333af1, 0x41a7761a, 0x00000000], count: 1, va: [0x3f836dd5, 0xbf74ecfe, 0x3f2e3227, 0x3f00009b, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], vb: [0xc2a0018a, 0xc212a9ac, 0x433fff87, 0x3f000000, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], m: [0x4030df4a, 0x4028f0c8, 0xc05e63a6, 0x3f00009b, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead, 0x7fc0dead], ret: 0, va_out: [0x80000000, 0x3f112902, 0x40c43a4a, 0x3f000060, 0x80000000, 0x3f112902, 0x40c43a4a, 0x3f000060, 0x80000000, 0x3f112902, 0x40c43a4a, 0x3f000060, 0x3377a041, 0xbfbd6611, 0x3f2e326d, 0x3f000064], vb_out: [0xc2a0018a, 0xc21d422f, 0x4347ffff, 0x3f000001, 0xc2a0018a, 0xc212a9ac, 0x433fff87, 0x3f000000, 0xc290009a, 0xc21175e6, 0x4343fefb, 0x3f000002, 0xc2a0018a, 0xc245422f, 0x4347ffff, 0x3f000004], out: [0x3dcde6ff, 0x3e4f2e15, 0xbf796184, 0x80000000, 0x80000000, 0x3f112902, 0x40c43a4a, 0x3f000060, 0xbf68a272] },
    ];

    /// Every [`DEEP_CASES`] run: `0x941E10`'s return, arrays and out9; with a wrapper run, the
    /// core's out, the return, sep, the point and the cache after the call, word for word.
    #[test]
    fn a_deep_penetration_matches_the_listing_through_the_penetration_fallback() {
        let (hull, tri) = (winch_hull(), winch_triangle());
        let t0 = bits16(winch::T0);
        let slots = |w: &[u32; 16]| -> [Vec4; 4] { [0, 1, 2, 3].map(|i| bits4([w[4 * i], w[4 * i + 1], w[4 * i + 2], w[4 * i + 3]])) };
        let flat = |v: &[Vec4; 4]| -> Vec<u32> { v.iter().flat_map(|x| words(x)).collect() };
        for (i, c) in DEEP_CASES.iter().enumerate() {
            let (mut va, mut vb) = (slots(&c.va), slots(&c.vb));
            let mut out = [f32::from_bits(0xAAAA_AAAA); 9];
            let r = super::super::epa::penetration_depth(&hull, &tri, &bits16(c.atb), f32::from_bits(EPA_EPS), &mut va, &mut vb, &slots(&c.m), c.count, &mut out);
            assert_eq!(r, c.ret, "case {i}: 0x941E10 return");
            assert_eq!(flat(&va), c.va_out.to_vec(), "case {i}: A");
            assert_eq!(flat(&vb), c.vb_out.to_vec(), "case {i}: B raw");
            assert_eq!(words(&out), c.out.to_vec(), "case {i}: out9");
            let Some(g) = &c.gsk else {
                continue;
            };
            let atb = bits16(g.atb);
            let mut gsk = Gsk::load(&hull, &tri, &cache_of(g.cache), 0);
            assert_eq!(gsk.run(&hull, &tri, &atb).map(|o| words(&o)), Some(g.out.to_vec()), "case {i}: core out");
            let mut cache = cache_of(g.cache);
            let untouched = f32::from_bits(0xAAAA_AAAA);
            let (mut sep, mut point) = ([untouched; 4], [untouched; 4]);
            let r = get_closest_point(&hull, &tri, &atb, &t0, f32::from_bits(g.tol), &mut cache, &mut sep, &mut point);
            assert_eq!(r, g.ret, "case {i}: return");
            assert_eq!(words(&sep), g.sep.to_vec(), "case {i}: sep");
            assert_eq!(words(&point), g.point.to_vec(), "case {i}: point");
            assert_eq!(cache_bytes(&cache), g.cache_out.to_vec(), "case {i}: cache");
        }
    }

    /// `+0x10` = 1 (`0x8CE990`'s object, [`clamped_core`]) changes only TERMINATE: every
    /// [`LISTING_CASES`] run that leaves through FINISH answers the same out with EAX 0, and every
    /// [`DEEP_CASES`] wrapper run, whose core went through TERMINATE into the penetration fallback, takes
    /// the clamp exit instead (EAX 4, no out). The clamp exit's dims: a (1, 3) or (3, 1) simplex stays,
    /// and the (2, 2) one does too (dimA + dimB = 4 is not above 4).
    #[test]
    fn the_clamp_exit_replaces_terminate_and_only_terminate() {
        let (hull, tri) = (winch_hull(), winch_triangle());
        for (i, c) in LISTING_CASES.iter().enumerate() {
            assert_eq!(clamped_core(&hull, &tri, &bits16(c.atb), &cache_of(c.cache)).map(|o| words(&o)), Some(c.out.to_vec()), "listing case {i}");
        }
        let mut reached = 0;
        for (i, c) in DEEP_CASES.iter().enumerate() {
            let Some(g) = &c.gsk else { continue };
            let mut gsk = Gsk::load(&hull, &tri, &cache_of(g.cache), 1);
            assert_eq!(gsk.run(&hull, &tri, &bits16(g.atb)), None, "deep case {i}: the clamp exit");
            assert!(gsk.dim_a + gsk.dim_b <= 4, "deep case {i}: dims ({}, {})", gsk.dim_a, gsk.dim_b);
            reached += 1;
        }
        assert_eq!(reached, 3);
    }

    /// The clamp exit's rewrite of a simplex over four vertices (`0x9138E3`..`0x91390C`): dimA above dimB
    /// gives (3, 1), else (1, 3); at four or fewer the dims stay.
    #[test]
    fn the_clamp_exit_cuts_a_five_vertex_simplex() {
        let (hull, tri) = (winch_hull(), winch_triangle());
        let atb = bits16(winch::ATB);
        for ((a, b), want) in [((3, 2), (3, 1)), ((2, 3), (1, 3)), ((4, 1), (3, 1)), ((1, 4), (1, 3)), ((2, 2), (2, 2)), ((1, 3), (1, 3))] {
            let mut g = Gsk::load(&hull, &tri, &cache_of(winch::CACHE_BYTES), 1);
            (g.dim_a, g.dim_b) = (a, b);
            assert_eq!(g.terminate(&hull, &tri, &atb), None);
            assert_eq!((g.dim_a, g.dim_b), want, "({a}, {b})");
        }
    }
}

/// The exe's own bytes against this file's private items: `mercs2_probe fn-vectors` runs each exe function on the spec's
/// cases (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), and each test feeds the same inputs to the port's item and compares
/// every captured output bit for bit.
#[cfg(test)]
mod fn_vectors {
    use super::closest_point;
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// The image the vectors were recorded from (`game-files/canonical/dumps/mercs2_unpacked.exe`).
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// The vectors file of `text`, checked to be a run of `function` on the recorded image.
    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    fn u32_at(bytes: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(bytes[at..at + 4].try_into().expect("four bytes"))
    }

    fn f32_at(bytes: &[u8], at: usize) -> f32 {
        f32::from_bits(u32_at(bytes, at))
    }

    /// A signalling single: exponent all ones, fraction not zero, top fraction bit clear.
    fn is_snan(w: u32) -> bool {
        (w & 0x7F80_0000) == 0x7F80_0000 && (w & 0x007F_FFFF) != 0 && (w & 0x0040_0000) == 0
    }

    /// The signalling-NaN rule (brief, "Signalling NaNs"): on a row with a signalling-NaN input, the top fraction bit of
    /// every NaN word is set on both sides before comparing; every other row compares bit for bit. The harness keeps a
    /// signalling NaN's bits through `fld m32`, and the x87 quiets it at the load, as the port's `ld` does.
    fn quieted(w: u32) -> u32 {
        if (w & 0x7F80_0000) == 0x7F80_0000 && (w & 0x007F_FFFF) != 0 {
            w | 0x0040_0000
        } else {
            w
        }
    }

    /// The invalid-operation NaN (brief): the exe's `0xFFC00000` and the arm64 port's `0x7FC00000` compare equal.
    fn same_word(port: u32, exe: u32) -> bool {
        port == exe || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }

    /// `0x90FF70` (thiscall; the GSK object, `src` the core's out, and `pts`): the point at `pts + 0x10` is the port's
    /// `closest_point` on the object's fields (dim A and dim B, A0 at +0x20, B0 at +0xA0, the segment point at +0x130),
    /// compared bit for bit on every returned row. The exe's copy of `src` into `pts + 0..0xC` and its `pts + 0x20` = d
    /// are checked against the input (the exe's own stores; the port returns `src` as its `out`).
    #[test]
    fn fn_90ff70_closest_point() {
        let v = load(include_str!("../../tests/fn_vectors/90ff70.vec"), "0x0090ff70");
        let ok: Vec<_> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!((ok.len(), v.cases.len()), (438, 438), "every row returns");
        for c in ok {
            assert_eq!((c.inputs.len(), c.outputs.len()), (3, 1), "case {}: inputs g, src, pts; output pts", c.index);
            let (g, src_bytes, exe) = (&c.inputs[0], &c.inputs[1], &c.outputs[0]);
            let (dim_a, dim_b) = (u32_at(g, 0) as i32, u32_at(g, 4) as i32);
            let a0: [f32; 4] = core::array::from_fn(|k| f32_at(g, 0x20 + 4 * k));
            let b0: [f32; 4] = core::array::from_fn(|k| f32_at(g, 0xA0 + 4 * k));
            let mut seg = [0.0f32; 9];
            for (k, s) in seg.iter_mut().take(4).enumerate() {
                *s = f32_at(g, 0x130 + 4 * k);
            }
            let src: [f32; 4] = core::array::from_fn(|k| f32_at(src_bytes, 4 * k));
            let float_words: Vec<u32> = (0..4)
                .map(|k| u32_at(g, 0x20 + 4 * k))
                .chain((0..4).map(|k| u32_at(g, 0xA0 + 4 * k)))
                .chain((0..4).map(|k| u32_at(g, 0x130 + 4 * k)))
                .chain((0..4).map(|k| u32_at(src_bytes, 4 * k)))
                .collect();
            let snan = float_words.iter().any(|&w| is_snan(w));
            let norm = |w: u32| if snan { quieted(w) } else { w };
            let point = closest_point(dim_a, dim_b, a0, b0, Some(seg), src);
            for (k, x) in point.iter().enumerate() {
                let at = 0x10 + 4 * k;
                let (port, exe_w) = (norm(x.to_bits()), norm(u32_at(exe, at)));
                assert!(same_word(port, exe_w), "case {}: point word {k}: port {port:#010x}, exe {exe_w:#010x}", c.index);
            }
            for (k, s) in src.iter().enumerate() {
                assert_eq!(norm(u32_at(exe, 4 * k)), norm(s.to_bits()), "case {}: the copy of src, word {k}", c.index);
            }
            assert_eq!(norm(u32_at(exe, 0x20)), norm(src[3].to_bits()), "case {}: pts + 0x20 = d", c.index);
        }
    }
}

/// Lane p2_physics_7: the exe's own bytes (`tests/fn_vectors/0090e010.vec`, run by `mercs2_probe fn-vectors`) against
/// the port's tet_tie and its cut-out marks, in the file that holds them.
#[cfg(test)]
mod fn_vectors_p2_physics_7 {
    use super::{tet_tie, tet_tie_marks, Vec4};
    use mercs2_formats::fn_vectors::{End, Vectors};

    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    fn vec4_at(b: &[u8], off: usize) -> Vec4 {
        [0, 1, 2, 3].map(|k| f32::from_bits(word(b, off + 4 * k)))
    }

    fn is_signalling(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 && bits & 0x0040_0000 == 0
    }

    /// The invalid-operation NaN (BRIEF_LANE.md): the exe's `0xFFC00000` and the port's `0x7FC00000` are the same answer.
    fn same_word(exe: u32, port: u32) -> bool {
        exe == port || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }

    /// The signalling-NaN rule (BRIEF_LANE.md): on a row whose float inputs hold a signalling NaN, the top fraction bit
    /// of every NaN output word is set on both sides (the emulator keeps the bits; a real x87 load quiets them).
    fn quieted(bytes: &[u8]) -> Vec<u8> {
        let mut out = bytes.to_vec();
        for o in (0..bytes.len()).step_by(4) {
            let b = word(bytes, o);
            if b & 0x7F80_0000 == 0x7F80_0000 && b & 0x007F_FFFF != 0 {
                out[o..o + 4].copy_from_slice(&(b | 0x0040_0000).to_le_bytes());
            }
        }
        out
    }

    /// `0x90E010` (`FUN_0090e010`, cdecl, pops 0; edx = T): the tie breaker. Arguments: P (`[esp+4]`), s (`[esp+8]`, the
    /// caller's local copy, written in place) and T (edx). Each row's `out:s` is compared word by word with the marks
    /// [`tet_tie_marks`] gives (`0x90E184`), and eax with [`tet_tie`]'s answer, which is the first strictly positive face
    /// of the marked s among its first three entries, or -1.
    #[test]
    fn fn_0090e010_tet_tie() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/0090e010.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x0090e010"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        // answers: index 0 for -1, 1 for face 0, 2 for face 1, 3 for face 2
        let mut answers = [0usize; 4];
        let mut marked_rows = 0;
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let (p_bytes, s_bytes, t_bytes) = (&c.inputs[0], &c.inputs[1], &c.inputs[2]);
            let p = vec4_at(p_bytes, 0);
            let s = vec4_at(s_bytes, 0);
            let t = [0, 16, 32, 48].map(|o| vec4_at(t_bytes, o));
            let signalling = [p_bytes, s_bytes, t_bytes].iter().any(|b| (0..b.len()).step_by(4).any(|o| is_signalling(word(b, o))));
            let marks = tet_tie_marks(&p, s, &t);
            if marks != s {
                marked_rows += 1;
            }
            let want_s: Vec<u8> = marks.iter().flat_map(|x| x.to_bits().to_le_bytes()).collect();
            let got_s = &c.outputs[1];
            let (got, want) = if signalling { (quieted(got_s), quieted(&want_s)) } else { (got_s.clone(), want_s) };
            for o in (0..want.len()).step_by(4) {
                let (e, q) = (word(&got, o), word(&want, o));
                assert!(same_word(e, q), "case {} s word {} the exe {e:#010x}, the port {q:#010x}", c.index, o / 4);
            }
            let index = tet_tie(&p, s, &t);
            assert_eq!(c.output_u32(0) as i32, index, "case {} the answer (eax)", c.index);
            answers[(index + 1) as usize] += 1;
        }
        assert!(answers.iter().all(|&n| n > 0), "every answer -1, 0, 1, 2 is in the vectors: {answers:?}");
        assert!(marked_rows > 0, "some rows mark a face");
    }
}

/// Lane gsk_c053: the exe's own bytes (`tests/fn_vectors/*.vec`, run by `mercs2_probe fn-vectors`) against the items of this
/// file that the cluster adds.
#[cfg(test)]
mod fn_vectors_gsk_c053 {
    use super::{feature_direction, Vec4};
    use mercs2_formats::fn_vectors::{End, Vectors};

    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    fn vec4_at(b: &[u8], off: usize) -> Vec4 {
        [0, 1, 2, 3].map(|k| f32::from_bits(word(b, off + 4 * k)))
    }

    fn is_signalling(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 && bits & 0x0040_0000 == 0
    }

    /// The invalid-operation NaN (BRIEF_LANE.md): the exe's `0xFFC00000` and the arm64 port's `0x7FC00000` are the same answer.
    fn same_word(exe: u32, port: u32) -> bool {
        exe == port || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }

    /// The signalling-NaN rule (BRIEF_LANE.md): on a row whose float inputs hold a signalling NaN, the top fraction bit of
    /// every NaN output word is set on both sides (the emulator keeps the bits; a real x87 load quiets them).
    fn quieted(w: u32) -> u32 {
        if w & 0x7F80_0000 == 0x7F80_0000 && w & 0x007F_FFFF != 0 {
            w | 0x0040_0000
        } else {
            w
        }
    }

    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// `0x90ED70` (cdecl, pops 0): the six arms of `feature_direction` against the exe, every returned row, both written
    /// vectors word for word; the rows whose code no arm takes leave both buffers as they were.
    #[test]
    fn fn_0090ed70_feature_direction() {
        let v = load(include_str!("../../tests/fn_vectors/0090ed70.vec"), "0x0090ed70");
        let mut arms = std::collections::BTreeMap::new();
        let mut untouched = 0;
        let mut normalized = 0;
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            assert_eq!((c.inputs.len(), c.outputs.len()), (7, 2), "case {}: inputs a b type_a type_b hint out_a plane; outputs out_a plane", c.index);
            let a = [0, 16, 32].map(|o| vec4_at(&c.inputs[0], o));
            let b = [0, 16, 32].map(|o| vec4_at(&c.inputs[1], o));
            let (type_a, type_b) = (c.input_u32(2) as i32, c.input_u32(3) as i32);
            let hint = vec4_at(&c.inputs[4], 0);
            let snan = [&c.inputs[0], &c.inputs[1], &c.inputs[4]].iter().any(|bytes| (0..bytes.len()).step_by(4).any(|o| is_signalling(word(bytes, o))));
            let norm = |w: u32| if snan { quieted(w) } else { w };
            match feature_direction(&a, &b, type_a, type_b, &hint) {
                Some((out_a, plane)) => {
                    *arms.entry((type_a * 8) | type_b).or_insert(0) += 1;
                    // arm 0x12 answers the hint's own xyz unless it takes the normalizing branch (0x90F3B9..0x90F466).
                    if ((type_a * 8) | type_b) == 0x12 && (0..3).any(|k| norm(word(&c.outputs[1], 4 * k)) != norm(word(&c.inputs[4], 4 * k))) {
                        normalized += 1;
                    }
                    for (name, port, exe) in [("out_a", out_a, &c.outputs[0]), ("plane", plane, &c.outputs[1])] {
                        for (k, x) in port.iter().enumerate() {
                            let (p, e) = (norm(x.to_bits()), norm(word(exe, 4 * k)));
                            assert!(same_word(e, p), "case {} ({type_a},{type_b}) {name} word {k}: the exe {e:#010x}, the port {p:#010x}", c.index);
                        }
                    }
                }
                None => {
                    untouched += 1;
                    assert_eq!(c.outputs[0], [0xCD; 16], "case {}: out_a is not written (the harness fills an out buffer with 0xCD)", c.index);
                    assert_eq!(c.outputs[1], [0xCD; 16], "case {}: plane is not written", c.index);
                }
            }
        }
        for code in [9, 0xA, 0xB, 0x11, 0x12, 0x19] {
            assert!(arms.get(&code).copied().unwrap_or(0) > 20, "arm {code:#x} is reached by the rows: {arms:?}");
        }
        assert!(untouched > 0, "some rows take no arm");
        assert!(normalized >= 3, "the edge/edge normalizing branch is reached by the rows ({normalized})");
    }
}
