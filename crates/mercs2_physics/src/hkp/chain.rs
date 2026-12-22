//! The ball-and-socket chain: `hkpBallSocketChainData` (vtable `0xB5995C`, getType 0x65, 0x40 bytes) under an
//! `hkpConstraintChainInstance` (vtable `0xB599B8`), the one constraint of the winch's cable (`0x4436B0`). A chain holds
//! n + 1 entities and n links; each link keeps the two pivots of its bodies together, and the whole chain is solved
//! at once: its schema (opcode 0x1B) holds the links' rows and the block-tridiagonal factor of their effective mass,
//! and each solver walk solves the chain's velocity error through that factor (forward, then back).
//!
//! ```text
//! 0x8E8EA0  buildJacobian (data vtable +0x20): the header 0xA1C790, then per link the pivots in the world and
//!           0xA23D10 (its rows through 0xA18A20, or through 0x23EC5.. with pivots drawn together when the
//!           link's error passes maxErrorDistance), then 0xA251F0 (the 0x1B record and the factor)
//! 0xA269D0  the solver's opcode 0x1B (from 0xA353B3)
//! 0xA3E368  the export's opcode 0x1B
//! ```
//!
//! Every function here was read in the asm and in the notes emulator's symbolic trace of the exe running it on the
//! flying-winch capture's chain (`handoff/parity/ws-release1/w1_chain_tr.py`), and is gated against the exe's own
//! bytes ([`super::chain_gate`]).
//!
//! A new file beside [`super::joint`]: the chain is its own constraint class (an instance of N bodies, its own data,
//! schema record, solve and export), which `joint`'s two-body instance does not hold.

use super::joint::{cross, rotate, Axes};
use super::motion::Motion;
use super::solver::{effective_mass_sum, Accumulator, QueryIn, EPS};
use super::world::SolverInfo;
use super::x87::{fsqrt, ld, st};

type V3 = [f32; 3];

/// `[0xBEAAC0]`: the least a diagonal of a link's block keeps before it is inverted (`0xA2591C`).
const DIAGONAL_FLOOR: f32 = f32::from_bits(0x3400_0000);
/// `qword [0xB132E8]` and `[0xB132E0]`: a determinant at or under this is replaced by it (`0x894213`, `0x894220`).
const DETERMINANT_FLOOR: f32 = f32::from_bits(0x1D00_0000);

/// One link's pivots in its two bodies (data `+0x18`, 0x20 bytes each: pivotInA, pivotInB).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ChainLink {
    pub pivot_a: V3,
    pub pivot_b: V3,
}

/// `hkpBallSocketChainData`: `+0x18` the links, `+0x24` tau, `+0x28` damping, `+0x2C` cfm, `+0x30` maxErrorDistance.
#[derive(Clone, Debug, PartialEq)]
pub struct BallSocketChain {
    pub links: Vec<ChainLink>,
    pub tau: f32,
    pub damping: f32,
    pub cfm: f32,
    pub max_error_distance: f32,
}

impl BallSocketChain {
    /// The constructor `0x8E8DD0`: no link, tau `[0xB596B0]`, damping 1, cfm `[0xB59954]`, maxErrorDistance
    /// `[0xB11FD8]`.
    pub fn new() -> BallSocketChain {
        BallSocketChain { links: Vec::new(), tau: f32::from_bits(0x3F19_999A), damping: 1.0, cfm: f32::from_bits(0x324C_CCCD), max_error_distance: f32::from_bits(0x3DCC_CCCD) }
    }

    /// `0x8E8D60`: a link with pivot `a` in its first body and `b` in the next.
    pub fn add_link(&mut self, a: V3, b: V3) {
        self.links.push(ChainLink { pivot_a: a, pivot_b: b });
    }
}

impl Default for BallSocketChain {
    fn default() -> BallSocketChain {
        BallSocketChain::new()
    }
}

/// `hkpConstraintChainInstance` (0x40 bytes): `+0x2C` its chained entities (handles of
/// [`super::Entities::bodies`]), entity A and B (`+0x14`, `+0x18`) the first two; `+0x0C` its data; `+0x38` the action
/// that holds all its entities in one island (added with it, `0x8DC05F`).
#[derive(Clone, Debug, PartialEq)]
pub struct ChainInstance {
    pub entities: Vec<usize>,
    pub data: BallSocketChain,
    /// `+0x1C`.
    pub priority: u8,
    pub(crate) island: Option<usize>,
    pub(crate) master_is_b: bool,
    pub(crate) slave_index: u16,
    /// The action over [`Self::entities`] while the chain is in a world.
    pub(crate) action: Option<usize>,
    /// The runtime (getRuntimeInfo `0x8E8D20`: 0x18 bytes a link): a pair a row, the impulse and the row's memory.
    pub runtime: Vec<f32>,
    pub(crate) references: u16,
}

impl ChainInstance {
    pub(crate) fn new(entities: Vec<usize>, data: BallSocketChain, priority: u8) -> ChainInstance {
        let words = 6 * data.links.len();
        ChainInstance { entities, data, priority, island: None, master_is_b: false, slave_index: 0, action: None, runtime: vec![0.0; words], references: 1 }
    }

    pub fn island(&self) -> Option<usize> {
        self.island
    }
}

/// One row of a link's record (0x30 bytes, `0xA18A71`–`0xA18D64`): the world axis and the rhs (the pivots' gap along it
/// times 1/dt), A's angular row and 1/K, B's angular row and K.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ChainRow {
    pub lin: V3,
    pub rhs: f32,
    pub ang_a: V3,
    pub inv_k: f32,
    pub ang_b: V3,
    pub k: f32,
}

/// One link's block (0x90 bytes from the schema's `+0x10 + n·0x90`): the coupling with the link before it (columns),
/// the inverse of its reduced diagonal block, and its factor L (columns). Each column's fourth float is kept as the
/// exe writes it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ChainBlock {
    pub coupling: [[f32; 4]; 3],
    pub inverse: [[f32; 4]; 3],
    pub factor: [[f32; 4]; 3],
}

/// The 0x1B record: its header's tau (`+8`) and damping (`+0xC`), the links' rows, their blocks, and the accumulator
/// of each chained entity (the n + 1 offsets at `+0x20 + n·0x130`, as indices).
#[derive(Clone, Debug, PartialEq)]
pub struct ChainSchema {
    pub tau: f32,
    pub damping: f32,
    pub rows: Vec<[ChainRow; 3]>,
    pub blocks: Vec<ChainBlock>,
    pub accumulators: Vec<usize>,
    /// The instance, whose runtime the export writes.
    pub chain: usize,
}

/// A chained body as the build reads it: its accumulator (index and value) and its transform (entity `+0xE0`: the
/// rotation's columns and the translation).
pub struct ChainBody<'a> {
    pub index: usize,
    pub accumulator: &'a Accumulator,
    pub rotation: [[f32; 4]; 3],
    pub translation: [f32; 4],
}

impl<'a> ChainBody<'a> {
    pub(crate) fn new(index: usize, accumulator: &'a Accumulator, motion: &Motion) -> ChainBody<'a> {
        ChainBody { index, accumulator, rotation: motion.rotation, translation: motion.translation }
    }
}

const AXES: [V3; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

/// `0x8E9024`–`0x8E911E`: a pivot in the world, each lane f32(((p.x·c0 + p.y·c1) + p.z·c2) + t) in one x87 expression.
fn to_world(b: &ChainBody, p: V3) -> V3 {
    let c = b.rotation;
    [0, 1, 2].map(|k| st(((ld(p[0]) * ld(c[0][k]) + ld(p[1]) * ld(c[1][k])) + ld(p[2]) * ld(c[2][k])) + ld(b.translation[k])))
}

/// The three rows of a link with world pivots `pa`, `pb` (`0xA18A20`, and the same rows at `0xA23EC5`–`0xA241D5`):
/// row k's axis the world's k; the arms f32(p − centre of mass); A's angular row A·(rA × axis), B's B·(axis × rB);
/// K = f32(sum + FLT_EPSILON), f32(virt / K); rhs = f32(f32(((d.y·a.y + d.x·a.x) + d.z·a.z)) · 1/dt) with d = f32(pB − pA).
/// `virt` is the query's `+0x20` and `inv_dt` its `+0x1C`.
pub fn link_rows(a: &Accumulator, b: &Accumulator, pa: V3, pb: V3, inv_dt: f32, virt: f32) -> [ChainRow; 3] {
    let (ca, cb) = (a.center_of_mass(), b.center_of_mass());
    let ra = [0, 1, 2].map(|k| st(ld(pa[k]) - ld(ca[k])));
    let rb = [0, 1, 2].map(|k| st(ld(pb[k]) - ld(cb[k])));
    let d = [0, 1, 2].map(|k| st(ld(pb[k]) - ld(pa[k])));
    AXES.map(|axis| {
        let ang_a = a.rotate(cross(ra, axis));
        let ang_b = b.rotate(cross(axis, rb));
        let k = st(ld(effective_mass_sum(a, b, &ang_a, &ang_b, true)) + EPS);
        let along = st((ld(d[1]) * ld(axis[1]) + ld(d[0]) * ld(axis[0])) + ld(d[2]) * ld(axis[2]));
        ChainRow { lin: axis, rhs: st(ld(along) * ld(inv_dt)), ang_a, inv_k: st(ld(virt) / ld(k)), ang_b, k }
    })
}

/// `0xA23D10`: the link's rows; when the length of its rhs (f32 √((r.y² + r.x²) + r.z²)) passes
/// f32(maxErrorDistance · 1/dt) (`0xA23DA6`: not when equal or unordered), the pivots are drawn to the centres of
/// mass by s = √√(max / length): p' = f32(com·(1 − s) + p·s), the rows built again on them, and each row's rhs set
/// to f32(first rhs · s) (`0xA23DAC`–`0xA241FB`).
pub fn link_record(a: &Accumulator, b: &Accumulator, pa: V3, pb: V3, max_error_distance: f32, inv_dt: f32, virt: f32) -> [ChainRow; 3] {
    let rows = link_rows(a, b, pa, pb, inv_dt, virt);
    let (r0, r1, r2) = (ld(rows[0].rhs), ld(rows[1].rhs), ld(rows[2].rhs));
    let length = st(fsqrt(st((r1 * r1 + r0 * r0) + r2 * r2)));
    let max = st(ld(max_error_distance) * ld(inv_dt));
    // `max < length` false, a NaN included, keeps the rows.
    if max.partial_cmp(&length) != Some(std::cmp::Ordering::Less) {
        return rows;
    }
    let s = st(fsqrt(st(fsqrt(st(ld(max) / ld(length))))));
    let w = st(1.0 - ld(s));
    let (ca, cb) = (a.center_of_mass(), b.center_of_mass());
    let pa = [0, 1, 2].map(|k| st(ld(ca[k]) * ld(w) + ld(pa[k]) * ld(s)));
    let pb = [0, 1, 2].map(|k| st(ld(cb[k]) * ld(w) + ld(pb[k]) * ld(s)));
    let mut drawn = link_rows(a, b, pa, pb, inv_dt, virt);
    // `0xA241EB`–`0xA241FB`: each row's rhs is the first rows' times s.
    for (d, r) in drawn.iter_mut().zip(&rows) {
        d.rhs = st(ld(r.rhs) * ld(s));
    }
    drawn
}

/// An entry of a link's diagonal block (`0xA253B1`–`0xA2552B`), rows `r` and `c` over its bodies A and B:
/// per lane l = f32(lin_r·lin_c), qA, qB the angular rows' products, f32(f32(f32(mB·l) + f32(mA·l)) + f32(f32(IB·qB) +
/// f32(IA·qA))), then f32((s_y + s_x) + s_z).
fn diagonal_entry(a: &Accumulator, b: &Accumulator, r: &ChainRow, c: &ChainRow) -> f32 {
    let (ia, ib) = (&a.inv_inertia_and_mass, &b.inv_inertia_and_mass);
    let s = [0, 1, 2].map(|k| {
        let l = st(ld(r.lin[k]) * ld(c.lin[k]));
        let qa = st(ld(r.ang_a[k]) * ld(c.ang_a[k]));
        let qb = st(ld(r.ang_b[k]) * ld(c.ang_b[k]));
        let ma = st(ld(ia[3]) * ld(l));
        let mb = st(ld(l) * ld(ib[3]));
        let pa = st(ld(ia[k]) * ld(qa));
        let pb = st(ld(ib[k]) * ld(qb));
        ld(st(ld(st(ld(mb) + ld(ma))) + ld(st(ld(pb) + ld(pa)))))
    });
    st((s[1] + s[0]) + s[2])
}

/// An entry of the coupling of link i's row `c` (its B side) with link i+1's row `r` (its A side) through their
/// shared body (`0xA2563C`–`0xA25711`): per lane f32(f32(I·f32(angA_r·angB_c)) − f32(m·f32(lin_r·lin_c))), then
/// f32((s_y + s_x) + s_z).
fn coupling_entry(shared: &Accumulator, r: &ChainRow, c: &ChainRow) -> f32 {
    let i = &shared.inv_inertia_and_mass;
    let s = [0, 1, 2].map(|k| {
        let l = st(ld(r.lin[k]) * ld(c.lin[k]));
        let q = st(ld(r.ang_a[k]) * ld(c.ang_b[k]));
        let m = st(ld(i[3]) * ld(l));
        let p = st(ld(q) * ld(i[k]));
        ld(st(ld(p) - ld(m)))
    });
    st((s[1] + s[0]) + s[2])
}

/// `0x894400(out, A, B)`: out = A·B, column by column (A's columns `a`, B's `b`), each fourth float 0.
fn mat_mul(a: &[[f32; 4]; 3], b: &[[f32; 4]; 3]) -> [[f32; 4]; 3] {
    let cols: Axes = a.map(|c| [c[0], c[1], c[2]]);
    b.map(|c| {
        let v = rotate(&cols, [c[0], c[1], c[2]]);
        [v[0], v[1], v[2], 0.0]
    })
}

/// `0x8944F0` → `0x894140`: the inverse of the 3×3 `m` (columns) in place, by cofactors; a determinant at or under
/// [`DETERMINANT_FLOOR`] (not one that is unordered) is replaced by it. Each column's fourth float is f32(0·(1/det)).
fn invert(m: &mut [[f32; 4]; 3]) {
    let e = |c: usize, r: usize| ld(m[c][r]);
    let c0 = st(e(1, 1) * e(2, 2) - e(1, 2) * e(2, 1));
    let c1 = st(e(1, 2) * e(2, 0) - e(2, 2) * e(1, 0));
    let c2 = st(e(2, 1) * e(1, 0) - e(1, 1) * e(2, 0));
    let c4 = st(e(0, 2) * e(2, 1) - e(2, 2) * e(0, 1));
    let c5 = st(e(2, 2) * e(0, 0) - e(0, 2) * e(2, 0));
    let c6 = st(e(2, 0) * e(0, 1) - e(0, 0) * e(2, 1));
    let c8 = st(e(1, 2) * e(0, 1) - e(1, 1) * e(0, 2));
    let c9 = st(e(1, 0) * e(0, 2) - e(1, 2) * e(0, 0));
    let c10 = st(e(1, 1) * e(0, 0) - e(1, 0) * e(0, 1));
    let mut det = st((e(0, 0) * ld(c0) + ld(c1) * e(0, 1)) + e(0, 2) * ld(c2));
    if !(det > DETERMINANT_FLOOR || det.is_nan()) {
        det = DETERMINANT_FLOOR;
    }
    let inv = st(1.0 / ld(det));
    let w = st(0.0 * ld(inv));
    let f = |c: f32| st(ld(c) * ld(inv));
    *m = [[f(c0), f(c1), f(c2), w], [f(c4), f(c5), f(c6), w], [f(c8), f(c9), f(c10), w]];
}

/// buildJacobian `0x8E8EA0` of `chain` (instance `handle`) over its bodies: per link the pivots in the world and its
/// record (`0xA23D10`), then the 0x1B record with its factor (`0xA251F0`).
///
/// The factor, per link i (`0xA25350`–`0xA25AC4`): the diagonal block D (lower entries column by column, cfm added to
/// each diagonal after its column), the coupling K with link i+1 (0 for the last link); the block's coupling the
/// coupling before it transposed; D' = f32(D − C·L_prev) (`0xA25887`–`0xA25913`), each diagonal at least
/// [`DIAGONAL_FLOOR`] (`0xA2591C`–`0xA2598B`: an unordered one too); its inverse; the factor L = D'⁻¹·K.
pub fn build_chain(chain: &BallSocketChain, handle: usize, q: &QueryIn, bodies: &[ChainBody]) -> ChainSchema {
    let n = chain.links.len();
    let inv_dt = q.sub_inv_delta_time;
    let rows: Vec<[ChainRow; 3]> = (0..n)
        .map(|i| {
            let (a, b) = (&bodies[i], &bodies[i + 1]);
            let pa = to_world(a, chain.links[i].pivot_a);
            let pb = to_world(b, chain.links[i].pivot_b);
            // The query copy `0x8E8EA0` hands `0xA23D10` has `+0x1C` = the substep's 1/dt and `+0x20` = 1.0 (`0x3F800000`).
            link_record(a.accumulator, b.accumulator, pa, pb, chain.max_error_distance, inv_dt, 1.0)
        })
        .collect();
    let mut blocks = Vec::with_capacity(n);
    let mut prev_k = [[0.0f32; 3]; 3];
    let mut prev_l = [[0.0f32; 4]; 3];
    for i in 0..n {
        let (a, b) = (bodies[i].accumulator, bodies[i + 1].accumulator);
        let r = &rows[i];
        let mut d = [[0.0f32; 3]; 3];
        for c in 0..3 {
            for rr in c..3 {
                let x = diagonal_entry(a, b, &r[rr], &r[c]);
                d[c][rr] = x;
                d[rr][c] = x;
            }
            d[c][c] = st(ld(d[c][c]) + ld(chain.cfm));
        }
        let mut k = [[0.0f32; 3]; 3];
        if i + 1 < n {
            let next = &rows[i + 1];
            for (c, kc) in k.iter_mut().enumerate() {
                for (rr, x) in kc.iter_mut().enumerate() {
                    *x = coupling_entry(b, &next[rr], &r[c]);
                }
            }
        }
        let coupling = prev_k.map(|c| [c[0], c[1], c[2], 0.0]);
        let m = mat_mul(&coupling, &prev_l);
        let mut inverse = [0, 1, 2].map(|c| [st(ld(d[c][0]) - ld(m[c][0])), st(ld(d[c][1]) - ld(m[c][1])), st(ld(d[c][2]) - ld(m[c][2])), 0.0]);
        for (c, column) in inverse.iter_mut().enumerate() {
            let x = column[c];
            column[c] = if x > DIAGONAL_FLOOR { x } else { DIAGONAL_FLOOR };
        }
        invert(&mut inverse);
        let kt = [0, 1, 2].map(|j| [k[0][j], k[1][j], k[2][j], 0.0]);
        let factor = mat_mul(&inverse, &kt);
        blocks.push(ChainBlock { coupling, inverse, factor });
        prev_k = k;
        prev_l = factor;
    }
    ChainSchema { tau: chain.tau, damping: chain.damping, rows, blocks, accumulators: bodies.iter().map(|b| b.index).collect(), chain: handle }
}

/// f32(x − y) lane by lane over three lanes.
fn sub3(x: [f32; 4], y: [f32; 4]) -> V3 {
    [0, 1, 2].map(|k| st(ld(x[k]) - ld(y[k])))
}

/// M·v for a block's columns `m` ([`rotate`]'s order).
fn mat_vec(m: &[[f32; 4]; 3], v: V3) -> V3 {
    rotate(&m.map(|c| [c[0], c[1], c[2]]), v)
}

/// The solver's opcode 0x1B, `0xA269D0(si, temp, accumulators, schema, elemTemp)`: one solve of the whole chain.
///
/// Forward (`0xA26A58`–`0xA27996`), link by link: each row's b = f32(f32(tau·rhs) − f32((z_y + z_x) + z_z)), per lane
/// z = f32(f32(f32(s·f32(dampDivTau·tau))) + f32(damping·v)), v the row over the velocities less the sums and s the
/// row over the sums; y_i = D'_i⁻¹·f32(b − C_i·y_{i−1}). Back (`0xA27A17`–`0xA27F27`), from the last link: x_i =
/// f32(y_i − L_i·x_{i+1}), and each row's impulse applied to both bodies and added to its elemTemp.
pub fn solve_chain(si: &SolverInfo, c: &ChainSchema, acc: &mut [Accumulator], elem: &mut [f32]) {
    let n = c.rows.len();
    let tau = ld(c.tau);
    let mut y: Vec<V3> = Vec::with_capacity(n);
    let mut prev = [0.0f32; 3];
    for i in 0..n {
        let (a, b) = (&acc[c.accumulators[i]], &acc[c.accumulators[i + 1]]);
        let b_rows = c.rows[i].map(|row| {
            let dl = {
                let la = sub3(a.linear_velocity, a.sum_linear_velocity);
                let lb = sub3(b.linear_velocity, b.sum_linear_velocity);
                [0, 1, 2].map(|k| st(ld(la[k]) - ld(lb[k])))
            };
            let wa = sub3(a.angular_velocity, a.sum_angular_velocity());
            let wb = sub3(b.angular_velocity, b.sum_angular_velocity());
            let (sa, sb) = (a.sum_angular_velocity(), b.sum_angular_velocity());
            let sl = [0, 1, 2].map(|k| st(ld(a.sum_linear_velocity[k]) - ld(b.sum_linear_velocity[k])));
            let f = st(ld(si.inv_integrate_velocity_factor[0]) * tau);
            let z = [0, 1, 2].map(|k| {
                let pa = st(ld(row.ang_a[k]) * ld(wa[k]));
                let pb = st(ld(row.ang_b[k]) * ld(wb[k]));
                let pl = st(ld(row.lin[k]) * ld(dl[k]));
                let v = st(ld(st(ld(pb) + ld(pa))) + ld(pl));
                let qa = st(ld(row.ang_a[k]) * ld(sa[k]));
                let qb = st(ld(row.ang_b[k]) * ld(sb[k]));
                let ql = st(ld(row.lin[k]) * ld(sl[k]));
                let s = st(ld(st(ld(qb) + ld(qa))) + ld(ql));
                let u = st(ld(s) * ld(f));
                let w = st(ld(c.damping) * ld(v));
                ld(st(ld(u) + ld(w)))
            });
            let sum = st((z[1] + z[0]) + z[2]);
            st(tau * ld(row.rhs) - ld(sum))
        });
        let block = &c.blocks[i];
        let m = mat_vec(&block.coupling, prev);
        let r = [0, 1, 2].map(|k| st(ld(b_rows[k]) - ld(m[k])));
        prev = mat_vec(&block.inverse, r);
        y.push(prev);
    }
    let mut x = [0.0f32; 3];
    for i in (0..n).rev() {
        let m = mat_vec(&c.blocks[i].factor, x);
        x = [0, 1, 2].map(|k| st(ld(y[i][k]) - ld(m[k])));
        let (ia, ib) = (c.accumulators[i], c.accumulators[i + 1]);
        for (r, row) in c.rows[i].iter().enumerate() {
            let lambda = ld(x[r]);
            let (ma, mb) = (acc[ia].inv_inertia_and_mass, acc[ib].inv_inertia_and_mass);
            let ja = [0, 1, 2, 3].map(|k| st(ld(ma[k]) * lambda));
            let jb = [0, 1, 2, 3].map(|k| st(ld(mb[k]) * lambda));
            for k in 0..3 {
                let v = &mut acc[ia].linear_velocity[k];
                *v = st(ld(*v) + ld(st(ld(ja[3]) * ld(row.lin[k]))));
            }
            for k in 0..3 {
                let v = &mut acc[ib].linear_velocity[k];
                *v = st(ld(*v) - ld(st(ld(jb[3]) * ld(row.lin[k]))));
            }
            for (k, w) in acc[ia].angular_velocity.iter_mut().take(3).enumerate() {
                *w = st(ld(st(ld(row.ang_a[k]) * ld(ja[k]))) + ld(*w));
            }
            for (k, w) in acc[ib].angular_velocity.iter_mut().take(3).enumerate() {
                *w = st(ld(*w) + ld(st(ld(row.ang_b[k]) * ld(jb[k]))));
            }
            let e = &mut elem[3 * i + r];
            *e = st(ld(*e) + lambda);
        }
    }
}

/// The export's opcode 0x1B (`0xA3E368`–`0xA3E54C`): each of the 3n rows writes its pair, the impulse and
/// f32(f32(rhs·dt) − f32(Jsum·T4)) over the sums. The exe takes a row's accumulators from the offset table by the
/// row's number, not its link's (`0xA3E3B2`, `0xA3E3C0`: table[row], table[row + 1]): row 3i + r of link i reads the
/// bodies of entries 3i + r and 3i + r + 1. Past the n + 1 entries the exe reads whatever words follow the table in
/// its schema buffer as offsets (retail defect, catalogued); the port reads the fixed accumulator 0 there, the only
/// value it holds for an offset it does not have.
pub fn export_chain(c: &ChainSchema, acc: &[Accumulator], elem: &[f32], dt: f32, t4: f32, runtime: &mut [f32]) {
    if runtime.is_empty() {
        return;
    }
    let at = |k: usize| c.accumulators.get(k).copied().unwrap_or(0);
    for (i, rows) in c.rows.iter().enumerate() {
        for (r, row) in rows.iter().enumerate() {
            let n = 3 * i + r;
            let (a, b) = (&acc[at(n)], &acc[at(n + 1)]);
            let j = super::solver::jsum(a, b, Some(&row.lin), &row.ang_a, &row.ang_b);
            runtime[2 * n] = elem[n];
            runtime[2 * n + 1] = st(ld(st(ld(row.rhs) * ld(dt))) - ld(st(ld(j) * ld(t4))));
        }
    }
}

/// The exe's own bytes against this file's private items: `mercs2_probe fn-vectors` runs each exe function on the spec's
/// cases (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), and each test feeds the same inputs to the port's item and compares
/// every captured output bit for bit.
#[cfg(test)]
mod fn_vectors {
    use super::{invert, mat_mul};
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

    /// A 3-column matrix as the buffer holds it: column j's four floats at `0x10·j`.
    fn columns(bytes: &[u8]) -> [[f32; 4]; 3] {
        core::array::from_fn(|j| core::array::from_fn(|k| f32::from_bits(u32_at(bytes, 0x10 * j + 4 * k))))
    }

    /// A signalling single: exponent all ones, fraction not zero, top fraction bit clear.
    fn is_snan(w: u32) -> bool {
        (w & 0x7F80_0000) == 0x7F80_0000 && (w & 0x007F_FFFF) != 0 && (w & 0x0040_0000) == 0
    }

    /// The signalling-NaN rule (brief, "Signalling NaNs"): the harness keeps a signalling NaN's bits through `fld m32`, and
    /// the x87 quiets it at the load, as the port's `ld` does. On a row with a signalling-NaN input the top fraction bit
    /// of every NaN word is set on both sides before comparing; every other row compares bit for bit.
    fn quieted(w: u32) -> u32 {
        if (w & 0x7F80_0000) == 0x7F80_0000 && (w & 0x007F_FFFF) != 0 {
            w | 0x0040_0000
        } else {
            w
        }
    }

    /// The invalid-operation NaN (brief, "The NaN an invalid operation gives"): the exe's `0xFFC00000` and the arm64 port's
    /// `0x7FC00000` for the same invalid operation compare equal; nothing else is loosened.
    fn same_word(port: u32, exe: u32) -> bool {
        port == exe || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }

    /// Whether any word of a row's inputs is a signalling NaN.
    fn snan_row(inputs: &[Vec<u8>]) -> bool {
        inputs.iter().any(|bytes| bytes.chunks_exact(4).any(|w| is_snan(u32::from_le_bytes(w.try_into().expect("four bytes")))))
    }

    /// `0x894400` (cdecl, `out = A·B`, three columns): `mat_mul` of the port. Every returned row is compared on the twelve
    /// words of out, bit for bit (the signalling-NaN and invalid-operation rules as above).
    #[test]
    fn fn_894400_mat_mul() {
        let v = load(include_str!("../../tests/fn_vectors/894400.vec"), "0x00894400");
        let ok: Vec<_> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!((ok.len(), v.cases.len()), (289, 289), "every row returns");
        for c in ok {
            assert_eq!((c.inputs.len(), c.outputs.len()), (3, 1), "case {}: inputs o, a and b; output o", c.index);
            let got = mat_mul(&columns(&c.inputs[1]), &columns(&c.inputs[2]));
            let norm = |w: u32| if snan_row(&c.inputs[1..]) { quieted(w) } else { w };
            for (j, col) in got.iter().enumerate() {
                for (k, x) in col.iter().enumerate() {
                    let at = 0x10 * j + 4 * k;
                    let (port, exe) = (norm(x.to_bits()), norm(u32_at(&c.outputs[0], at)));
                    assert!(same_word(port, exe), "case {}: word {at:#x}: port {port:#010x}, exe {exe:#010x}", c.index);
                }
            }
        }
    }

    /// `0x894140` (thiscall, the 3×3 inverse in place by cofactors): `invert` of the port on the matrix's twelve words.
    #[test]
    fn fn_894140_invert() {
        let v = load(include_str!("../../tests/fn_vectors/894140.vec"), "0x00894140");
        let ok: Vec<_> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!((ok.len(), v.cases.len()), (241, 241), "every row returns");
        for c in ok {
            assert_eq!((c.inputs.len(), c.outputs.len()), (1, 1), "case {}: input and output are the matrix", c.index);
            let mut m = columns(&c.inputs[0]);
            invert(&mut m);
            let norm = |w: u32| if snan_row(&c.inputs) { quieted(w) } else { w };
            for (j, col) in m.iter().enumerate() {
                for (k, x) in col.iter().enumerate() {
                    let at = 0x10 * j + 4 * k;
                    let (port, exe) = (norm(x.to_bits()), norm(u32_at(&c.outputs[0], at)));
                    assert!(same_word(port, exe), "case {}: word {at:#x}: port {port:#010x}, exe {exe:#010x}", c.index);
                }
            }
        }
    }
}
