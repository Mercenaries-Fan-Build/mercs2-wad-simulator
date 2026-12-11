//! `FUN_008EF520(collisionInput, entities, n)`: the post-integrate AABB update of each entity, which
//! writes the entity's `boundingVolumeData` (`+0x30`..`+0x4F`: the quantised current box and the
//! expansion that covers the step's sweep) and, for a body whose numChildShapeAabbs (u16 `+0x50`) is
//! nonzero, the child records at `+0x54` and their rank bytes; with the swept transforms of
//! `FUN_008CFDA0`.
//!
//! Sources: the notes repo's [`docs/reverse_engineer/havok_contact/s2/fork_aabb.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/s2/fork_aabb.md) A and
//! `step_and_integrate.md` §5, corrected by the listing transcription `aabb_update.md` (a symbolic x87
//! tracer over `0x8EF520`..`0x8F2196`; the child path `0x8EF6CB`..`0x8F09CB`, the entity record
//! `0x8F09F7`..`0x8F122F`, the rank tail `0x8F1226`..`0x8F1325`, the single-AABB path
//! `0x8F132A`..`0x8F2172`), and `FUN_008CFDA0` read in the asm (`0x8CFDB9`..`0x8D0026`, `0x8D0027`..`0x8D0510`, `0x8D04E5`).
//! The function holds no SecuROM split.
//!
//! Every x87 expression is evaluated by the rule of [`super::x87`]: an `f64` expression rounded to
//! `f32` at each store. A compare-and-store pair (`fcom; test ah, …; j…`) is written "keep a unless
//! b"; a NaN operand takes the branch the flags give it, as each formula says.

use super::input::CollisionInput;
use super::motion::{quat_to_matrix, Motion};
use super::shape::{inverse, motion_transform, rotate, transform_position, Aabb, ListShape, RootShape, Transform, Vec4};
use super::sort::hoare_quicksort;
use super::x87::{ld, st};

/// `f64 [0xBEA940]` = 0.5: the half tolerance (`0x8EF537`), the half extent and centre (`0x8EF717`),
/// and the lever's a²/2 (`0x8CFFFD`).
const HALF: f64 = 0.5;
/// `f32 [0xCDF690]` = 2147352576.0 (`0x4EFFFC00`, four lanes): the quantisation's upper clamp.
const AABB32_MAX: f32 = 2_147_352_576.0;
/// `f32 [0xB132F0]` = 0.0 (four lanes): the quantisation's lower clamp.
const AABB32_MIN: f32 = 0.0;
/// `f64 [0xB587C0]` = `0x3FD921FB60000000` (π/8, f32-exact): `FUN_008CFDA0`'s bound on deltaAngle.w
/// for one intermediate transform (`0x8CFFD7`).
const PI_OVER_8_BITS: u64 = 0x3FD9_21FB_6000_0000;
/// `f64 [0xB587B8]` = π/4 (`0x3FE921FB60000000`, f32-exact): the split between branch A and branch B
/// (`fcom` at `0x8D0029`, `jp 0x8D0268` at `0x8D0034`).
const PI_OVER_4_BITS: u64 = 0x3FE9_21FB_6000_0000;
/// `f32 [0xB587B0]` = `0x3F8A8C15`: the w lane of every branch-B intermediate transform, written over
/// the translation's w (`0x8D04B2`..`0x8D04B8`), after the rotate-subtract.
const BRANCH_B_W_BITS: u32 = 0x3F8A_8C15;
/// `f64 [0xBEAB60]` = 2.0: the step of the branch-B sample parameter `t` (`0x8D04BF`).
const BRANCH_B_STEP: f64 = 2.0;
/// `f64 [0xBEB478]` = 0.25 (with [`HALF`] it makes the branch-A lever's a²/8, `0x8D0238`..`0x8D023E`).
const BRANCH_A_LEVER_SCALE: f64 = 0.25;
/// `f64 [0xBEA968]` = 0.0, subtracted from T0's translation.w (`0x8CFFA1`).
const ZERO: f64 = 0.0;
/// The record a disabled child gets (`0x8EF66A`..`0x8EF685`): min = 0x7FFFFFFF on three lanes, every
/// other word 0.
const DISABLED_CHILD_MIN: u32 = 0x7FFF_FFFF;
/// The rank tail sorts by min.x below this count and ranks the first 0x100 records by index from it
/// (`cmp 0x100` at `0x8F1232`, the loop `0x8F130A`..`0x8F1323`); `FUN_00926900` places a cached record
/// by its rank below it and at its key position from it (`0x926973`), and sorts the list from it
/// (`0x926A22`).
pub(crate) const RANK_LIMIT: usize = 0x100;
/// The high byte of a `Q_hi(max.w)` word, which stays at `+0x1F` of a child record until the rank
/// write and at `+0x4F` of the entity record (`aabb_update.md` §1i, §2: the u32 store, then the
/// expansion bytes over the three bytes below it).
const MAX_W_HIGH_BYTE_SHIFT: u32 = 24;
/// The encode's thresholds (`cmp eax, 0x800` at `0x8F0966`, `cmp eax, 0x100` at `0x8F097E`).
const ENCODE_COARSE: i32 = 0x800;
const ENCODE_FINE: i32 = 0x100;

/// The quantisation of one bound (`FUN_00926900` `0x92735B`..`0x9273D9`, the same block in
/// `FUN_008EF520` from `0x8F0155`, clamp at `0x8F01D4`): q = f32(scale·f32(x + offset)); q =
/// 2147352576 unless 2147352576 > q (`fcom; test ah, 0x41; je` keeps q only on greater, so NaN takes
/// 2147352576 and quantises to 0x7FFE0000); q = 0 unless q > 0 (`test ah, 5; jnp`); fistp under
/// round to nearest even.
pub(crate) fn quantize(x: f32, offset: f32, scale: f32) -> u32 {
    let m = st(ld(x) + ld(offset));
    let mut m = st(ld(scale) * ld(m));
    if !(AABB32_MAX > m) {
        m = AABB32_MAX;
    }
    if !(m > AABB32_MIN) {
        m = AABB32_MIN;
    }
    ld(m).round_ties_even() as u32
}

/// `Q_lo` (offset `+0x20`) or `Q_hi` (offset `+0x30`) of four lanes, w included, with scale `+0x40`.
fn quantize4(input: &CollisionInput, v: &Vec4, high: bool) -> [u32; 4] {
    let offset = if high { &input.aabb32_offset_high } else { &input.aabb32_offset_low };
    [0, 1, 2, 3].map(|k| quantize(v[k], offset[k], input.aabb32_scale[k]))
}

/// The expansion bytes of an `hkAabbUint32` (`+0x0C`..`+0x0F` and `+0x1C`..`+0x1E`): the swept box's
/// growth past the current box, per axis, as `byte << shift` quantisation units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Expansion {
    /// `+0x0C`..`+0x0E` expansionMin x, y, z.
    pub min: [u8; 3],
    /// `+0x0F` expansionShift.
    pub shift: u8,
    /// `+0x1C`..`+0x1E` expansionMax x, y, z.
    pub max: [u8; 3],
}

impl Expansion {
    /// The encode E (child `0x8F0908`..`0x8F09CB`, entity `0x8F116A`..`0x8F122F`, single
    /// `0x8F20B7`..`0x8F2172`): v = the OR of the six int32 differences, s = 0; while (int32)v ≥
    /// 0x800, v >>= 4 (logical) and s += 4; while (int32)v ≥ 0x100, v >>= 1 and s += 1; each byte is
    /// (u8)(d >> s), an arithmetic shift.
    fn encode(d_min: [i32; 3], d_max: [i32; 3]) -> Expansion {
        let mut v = (d_min[0] | d_min[1] | d_min[2] | d_max[0] | d_max[1] | d_max[2]) as u32;
        let mut s = 0u32;
        while v as i32 >= ENCODE_COARSE {
            v >>= 4;
            s += 4;
        }
        while v as i32 >= ENCODE_FINE {
            v >>= 1;
            s += 1;
        }
        Expansion { min: d_min.map(|d| (d >> s) as u8), shift: s as u8, max: d_max.map(|d| (d >> s) as u8) }
    }

    /// The bytes of a record whose current box is (min, max) and whose swept box quantises to
    /// (qs_min, qs_max): dMin = min − qsMin, dMax = qsMax − max (int32 `sub`).
    fn of(min: &[u32; 3], max: &[u32; 3], qs_min: &[u32; 4], qs_max: &[u32; 4]) -> Expansion {
        Expansion::encode([0, 1, 2].map(|k| min[k].wrapping_sub(qs_min[k]) as i32), [0, 1, 2].map(|k| qs_max[k].wrapping_sub(max[k]) as i32))
    }
}

/// A box in the broadphase's uint32 space: words 0..2 and 4..6 of an `hkAabbUint32`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Aabb32 {
    pub min: [u32; 3],
    pub max: [u32; 3],
}

/// One child record (`hkAabbUint32`, 0x20 bytes) at `entity + 0x54`: the quantised current box, its
/// expansion, and `+0x1F`, which the rank tail sets to the rank by min.x and which a record the tail
/// does not reach keeps as the high byte of its `Q_hi(max.w)` word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChildAabb32 {
    pub min: [u32; 3],
    pub max: [u32; 3],
    pub expansion: Expansion,
    pub sort_index: u8,
}

/// The entity's `boundingVolumeData` record `+0x30`..`+0x4F` as the exe lays it out: `+0x30` min[3],
/// `+0x3C` the expansion min bytes, `+0x3F` the shift, `+0x40` max[3], `+0x4C` the expansion max
/// bytes, `+0x4F` the byte `FUN_008EF520` leaves there (the high byte of `Q_hi(max.w)`, never written
/// separately: no store to `[ebx+0x4f]` in the listing).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntityAabb {
    pub min: [u32; 3],
    pub max: [u32; 3],
    pub expansion: Expansion,
    pub byte_4f: u8,
}

impl EntityAabb {
    /// The record from its eight words (`+0x30`..`+0x4F`, little-endian).
    pub fn from_words(w: [u32; 8]) -> EntityAabb {
        let (lo, hi) = (w[3].to_le_bytes(), w[7].to_le_bytes());
        EntityAabb { min: [w[0], w[1], w[2]], max: [w[4], w[5], w[6]], expansion: Expansion { min: [lo[0], lo[1], lo[2]], shift: lo[3], max: [hi[0], hi[1], hi[2]] }, byte_4f: hi[3] }
    }

    /// The eight words `+0x30`..`+0x4F`.
    pub fn words(&self) -> [u32; 8] {
        let e = &self.expansion;
        let lo = u32::from_le_bytes([e.min[0], e.min[1], e.min[2], e.shift]);
        let hi = u32::from_le_bytes([e.max[0], e.max[1], e.max[2], self.byte_4f]);
        [self.min[0], self.min[1], self.min[2], lo, self.max[0], self.max[1], self.max[2], hi]
    }

    /// The batch add's invalidation (`FUN_008DA450`: `[e+0x30] = 1` at `0x8DA78C`, `[e+0x40] = 0` at
    /// `0x8DA793`); the other words keep their values.
    pub fn invalidate(&mut self) {
        self.min[0] = 1;
        self.max[0] = 0;
    }

    /// The broadphase job's test before it reads the record (`FUN_0092CB25` decomp line 117,
    /// `0x92CCBB`): max.x < min.x (unsigned) runs `FUN_008EF520` on the entity first.
    pub fn needs_update(&self) -> bool {
        self.max[0] < self.min[0]
    }

    /// The box the step's broadphase update takes (`FUN_0092CB25` decomp lines 120–134): min_k −
    /// (expansionMin_k << shift) and (expansionMax_k << shift) + max_k as uint32 (wrapping), the shift
    /// masked by 31 (`shl r, cl`).
    pub fn expanded(&self) -> Aabb32 {
        let s = u32::from(self.expansion.shift) & 31;
        Aabb32 {
            min: [0, 1, 2].map(|k| self.min[k].wrapping_sub(u32::from(self.expansion.min[k]) << s)),
            max: [0, 1, 2].map(|k| (u32::from(self.expansion.max[k]) << s).wrapping_add(self.max[k])),
        }
    }

    /// The box the single add takes (`FUN_009329E0` reads words 0..2 and 4..6 only).
    pub fn unexpanded(&self) -> Aabb32 {
        Aabb32 { min: self.min, max: self.max }
    }
}

/// What `FUN_008EF520` writes for one entity: its record, and on the child path the child records.
#[derive(Clone, Debug, PartialEq)]
pub struct AabbUpdate {
    pub entity: EntityAabb,
    /// The child records (`+0x54`) the child path writes; `None` on the single-AABB path, which
    /// writes none.
    pub children: Option<Vec<ChildAabb32>>,
}

/// `FUN_008CFDA0(motionState, buf)`'s output for the swept box: T0 (`buf + 0x120`), T1⁻¹
/// (`buf + 0x160`) and the intermediate transforms (`buf + 0x10`, count `buf + 0x110`), each with its
/// lever scale in the translation's w lane.
#[derive(Clone, Debug, PartialEq)]
pub struct SweptTransforms {
    pub t0: Transform,
    pub t1_inverse: Transform,
    pub intermediate: Vec<Transform>,
}

/// `FUN_008CFDA0(ms, buf)` (`0x8CFDA0`..`0x8D0026`, `0x8D04E5`), ms = the motion state (motion
/// `+0x10`). The SecuROM split at `0x8CFDB3` runs the stolen instructions; `FUN_008931E0` at
/// `0x8CFDBB` writes T1⁻¹ = the rigid inverse of the motion state's transform ([`inverse`]; fork_aabb
/// A.2 table, P by emulation).
///
/// T0 (`0x8CFDC0`..`0x8CFFA7`): t = f32((com0.w − com0.w)·com1.w) (`fsubr st0, st0`), u = f32(1 − t);
/// q_i = f32(rot0_i·u + rot1_i·t) on four lanes; n² = f32(((q.x² + q.y²) + q.z²) + q.w²); inv = 0 when
/// n² = 0 (`fucom; test ah, 0x44; jnp`), else f32(1 / f32(√n²)) (`_CIsqrt` `0x9EE730`); q_i =
/// f32(q_i·inv); the rotation of T0 from q (`0x88D070`, [`quat_to_matrix`]); T0.t_r = f32(com0_r·u +
/// t·com1_r) (r = x, y, z), T0.t.w = f32(u·com0.w + t·com1.w); then T0.t_r = f32(T0.t_r − R0·comLocal)
/// with R0·comLocal rounded per lane ([`rotate`]'s grouping), T0.t.w = f32(T0.t.w − 0.0).
///
/// Then (`0x8CFFAA`..): no intermediate transform when 0 = com1.w (`fcom; test ah, 0x44; jnp`, ordered
/// equal). Otherwise a = f32 deltaAngle.w (ms `+0x9C`); when π/8 < a or a is NaN (`fld qword
/// [0xB587C0]; fcom st1; test ah, 1; jne 0x8D0027`) the multi-transform branch [`multi_transforms`];
/// else one transform (`0x8CFFE6`..`0x8D0016`): T0's copy (`FUN_0041DE00`) with translation.w =
/// f32(1 / f32(1 − (a·a)·0.5)).
pub fn swept_transforms(m: &Motion) -> SweptTransforms {
    let t1_inverse = inverse(&motion_transform(m));
    let t = st((ld(m.com0[3]) - ld(m.com0[3])) * ld(m.com1[3]));
    let u = st(1.0 - ld(t));
    let t0 = interpolated(m, t, u);
    let mut intermediate = Vec::new();
    if !(0.0 == m.com1[3]) {
        let a = m.delta_angle[3];
        if f64::from_bits(PI_OVER_8_BITS) < ld(a) || a.is_nan() {
            multi_transforms(m, a, &mut intermediate);
        } else {
            let mut tr = t0;
            tr[15] = st(1.0 / ld(st(1.0 - (ld(a) * ld(a)) * HALF)));
            intermediate.push(tr);
        }
    }
    SweptTransforms { t0, t1_inverse, intermediate }
}

/// The transform at parameter `t` with `u = f32(1 − t)` (T0's block, `0x8CFDC0`..`0x8CFFA7`, and the
/// same block at each intermediate's parameter): the rotation from the normalised slerp-free
/// quaternion `rot0·u + rot1·t` (`0x88D070`, [`quat_to_matrix`]); the translation `com0·u + com1·t` on
/// xyz and w; then xyz −= R·comLocal ([`rotate`]'s grouping) and w −= 0.0.
fn interpolated(m: &Motion, t: f32, u: f32) -> Transform {
    let mut q = [0, 1, 2, 3].map(|k| st(ld(m.rot0[k]) * ld(u) + ld(m.rot1[k]) * ld(t)));
    let ql = q.map(ld);
    let n2 = st(((ql[0] * ql[0] + ql[1] * ql[1]) + ql[2] * ql[2]) + ql[3] * ql[3]);
    let inv = if n2 == 0.0 { 0.0 } else { st(1.0 / ld(st(ld(n2).sqrt()))) };
    for v in &mut q {
        *v = st(ld(*v) * ld(inv));
    }
    let r = quat_to_matrix(q);
    let mut tr: Transform = [0.0; 16];
    for c in 0..3 {
        tr[4 * c..4 * c + 4].copy_from_slice(&r[c]);
    }
    for k in 0..3 {
        tr[12 + k] = st(ld(m.com0[k]) * ld(u) + ld(t) * ld(m.com1[k]));
    }
    tr[15] = st(ld(u) * ld(m.com0[3]) + ld(t) * ld(m.com1[3]));
    let rc = rotate(&tr, &[m.com_local[0], m.com_local[1], m.com_local[2]]);
    for k in 0..3 {
        tr[12 + k] = st(ld(tr[12 + k]) - ld(rc[k]));
    }
    tr[15] = st(ld(tr[15]) - ZERO);
    tr
}

/// The multi-transform branch past π/8 (`0x8D0027`). NaN: `0x8D0268` takes the branch-B path, its
/// `fcomp` is unordered and jumps to `0x8D04F8`, which returns with count 0: no intermediate. a ≤ π/4
/// (`0x8D0034` no jump): branch A, one intermediate ([`midpoint_transform`]). a > π/4: branch B
/// (`0x8D0268`), N samples ([`sample_transforms`]).
fn multi_transforms(m: &Motion, a: f32, out: &mut Vec<Transform>) {
    if a.is_nan() {
        return;
    }
    if ld(a) <= f64::from_bits(PI_OVER_4_BITS) {
        out.push(midpoint_transform(m, a));
    } else {
        sample_transforms(m, a, out);
    }
}

/// Branch A (`0x8D003A`..`0x8D0257`): one intermediate at the midpoint parameter S = f32((X − com0.w)
/// · com1.w) with X = f32(dt·0.5 + com0.w), dt = f32(1 / com1.w) (`0x8CFFBA`..`0x8CFFC5`, `0x8D0041`..
/// `0x8D005C`); U = f32(1 − S); the block of [`interpolated`] at (S, U); its w lane is the lever
/// f32(1 / f32(1 − (a·a)·0.25·0.5)) (`0x8D0232`..`0x8D0254`).
fn midpoint_transform(m: &Motion, a: f32) -> Transform {
    let dt = st(1.0 / ld(m.com1[3]));
    let x = st(ld(dt) * HALF + ld(m.com0[3]));
    let s = st((ld(x) - ld(m.com0[3])) * ld(m.com1[3]));
    let u = st(1.0 - ld(s));
    let mut tr = interpolated(m, s, u);
    tr[15] = st(1.0 / ld(st(1.0 - (ld(a) * ld(a)) * BRANCH_A_LEVER_SCALE * HALF)));
    tr
}

/// Branch B (`0x8D0268`..`0x8D04DC`): R' = f32((a + π/8) / (π/8)) (`0x8D0268`..`0x8D0276`), D = f32(1 /
/// R') (`0x8D0278`..`0x8D0282`). The sample parameter t starts at f32 1.0 (`0x8D0286`) and steps by
/// [`BRANCH_B_STEP`] (`0x8D04BF`); each sample k writes intermediate k (`0x8D02C5`, `buf + 0x10 + 0x40·k`,
/// count `buf + 0x110` = k + 1): X = f32((D·t)·dt + com0.w), S = f32((X − com0.w)·com1.w), U = f32(1 −
/// S), the block of [`interpolated`] at (S, U), and its w lane overwritten by [`BRANCH_B_W_BITS`]
/// (`0x8D04B2`). The loop continues while the next t is below R' (`0x8D04C9`..`0x8D04D6`, an f64
/// compare), so the first sample always runs.
fn sample_transforms(m: &Motion, a: f32, out: &mut Vec<Transform>) {
    let dt = st(1.0 / ld(m.com1[3]));
    let r = st((ld(a) + f64::from_bits(PI_OVER_8_BITS)) / f64::from_bits(PI_OVER_8_BITS));
    let d = st(1.0 / ld(r));
    let r_f64 = ld(r);
    let c0w = m.com0[3];
    let mut t = st(1.0);
    loop {
        let x = st(ld(d) * ld(t) * ld(dt) + ld(c0w));
        let s = st((ld(x) - ld(c0w)) * ld(m.com1[3]));
        let u = st(1.0 - ld(s));
        let mut tr = interpolated(m, s, u);
        tr[15] = f32::from_bits(BRANCH_B_W_BITS);
        out.push(tr);
        let next = st(ld(t) + BRANCH_B_STEP);
        if ld(next).partial_cmp(&r_f64) != Some(std::cmp::Ordering::Less) {
            break;
        }
        t = next;
    }
}

/// A compare-and-store: `a` when `keep`, else `alt`.
fn keep_if(keep: bool, a: f32, alt: f32) -> f32 {
    if keep {
        a
    } else {
        alt
    }
}

/// The swept box of one child (`aabb_update.md` §1a–§1g, `0x8EF6CB`..`0x8EFF45`) from its current box,
/// the swept transforms and the motion.
///
/// - 1a: e = f32(f32(max − min)·0.5), c = f32(min·0.5 + max·0.5) on four lanes; minC = maxC = c.
/// - 1b, 1c: cl = T1⁻¹·c, c0 = T0·cl ([`transform_position`]'s rounding: the first sum of each row is
///   one commutative add, so its operand order does not matter).
/// - 1d: minC.x keeps c.x unless c0.x is not > c.x; minC.y/z keep unless c0 is not > them; minC.w
///   keeps unless 0 is not > it (then 0); maxC.x keeps unless c.x is not > c0.x; maxC.y keeps unless
///   c0.y is not < it; maxC.z unless it is not > c0.z; maxC.w keeps unless 0 is not < it.
/// - 1e, per intermediate transform: d = f32(cl − comLocal), p = f32(f32(s·d) + comLocal) with s its
///   lever, pw = T·p; minC_r keeps unless pw_r is not > it, maxC_r keeps unless it is not > pw_r
///   (r = x, y, z); the w lanes as in 1d.
/// - 1f: L = f32(√f32((e.x² + e.y²) + e.z²)); e_i = f32(e_i + a·L) (a·L unrounded, a = deltaAngle.w);
///   e_i = L when e_i > L (equal and NaN keep e_i), four lanes.
/// - 1g: t = f32(minC − e), u = f32(e + maxC); sMin = min when t > min, else t; sMax = max when u <
///   max, else u.
fn child_swept_box(aabb: &Aabb, sw: &SweptTransforms, m: &Motion) -> (Vec4, Vec4) {
    let (min, max) = (&aabb.min, &aabb.max);
    let mut e = [0, 1, 2, 3].map(|k| st(ld(st(ld(max[k]) - ld(min[k]))) * HALF));
    let c = [0, 1, 2, 3].map(|k| st(ld(min[k]) * HALF + ld(max[k]) * HALF));
    let (mut min_c, mut max_c) = (c, c);
    let cl = transform_position(&sw.t1_inverse, &c);
    let c0 = transform_position(&sw.t0, &cl);
    min_c[0] = keep_if(c0[0] > c[0], min_c[0], c0[0]);
    min_c[1] = keep_if(c0[1] > min_c[1], min_c[1], c0[1]);
    min_c[2] = keep_if(c0[2] > min_c[2], min_c[2], c0[2]);
    min_c[3] = keep_if(0.0 > min_c[3], min_c[3], 0.0);
    max_c[0] = keep_if(c[0] > c0[0], max_c[0], c0[0]);
    max_c[1] = keep_if(c0[1] < max_c[1], max_c[1], c0[1]);
    max_c[2] = keep_if(max_c[2] > c0[2], max_c[2], c0[2]);
    max_c[3] = keep_if(0.0 < max_c[3], max_c[3], 0.0);
    for tr in &sw.intermediate {
        let d = [0, 1, 2].map(|k| st(ld(cl[k]) - ld(m.com_local[k])));
        let s = ld(tr[15]);
        let p = [0, 1, 2].map(|k| st(ld(st(s * ld(d[k]))) + ld(m.com_local[k])));
        let pw = transform_position(tr, &[p[0], p[1], p[2], 0.0]);
        for k in 0..3 {
            min_c[k] = keep_if(pw[k] > min_c[k], min_c[k], pw[k]);
        }
        min_c[3] = keep_if(0.0 > min_c[3], min_c[3], 0.0);
        for k in 0..3 {
            max_c[k] = keep_if(max_c[k] > pw[k], max_c[k], pw[k]);
        }
        max_c[3] = keep_if(0.0 < max_c[3], max_c[3], 0.0);
    }
    let (ex, ey, ez) = (ld(e[0]), ld(e[1]), ld(e[2]));
    let l = st(ld(st((ex * ex + ey * ey) + ez * ez)).sqrt());
    let al = ld(m.delta_angle[3]) * ld(l);
    for v in e.iter_mut().take(3) {
        *v = st(ld(*v) + al);
    }
    e[3] = st(al + ld(e[3]));
    for v in &mut e {
        *v = keep_if(!(*v > l), *v, l);
    }
    let t = [0, 1, 2, 3].map(|k| st(ld(min_c[k]) - ld(e[k])));
    let u = [0, 1, 2, 3].map(|k| st(ld(e[k]) + ld(max_c[k])));
    let s_min = [0, 1, 2, 3].map(|k| keep_if(!(t[k] > min[k]), t[k], min[k]));
    let s_max = [0, 1, 2, 3].map(|k| keep_if(!(u[k] < max[k]), u[k], max[k]));
    (s_min, s_max)
}

/// The single-AABB path's swept box (`aabb_update.md` §4, `0x8F1346`..`0x8F1898`), four lanes: k =
/// f32(a·r) (a = deltaAngle.w, r = objectRadius); A = f32(min − k), B = f32(k + max); rr = f32(r +
/// halfTol); P = f32(rr + com1), N = f32(com1 − rr); A keeps unless N is not < A (then N); sMin.x = A.x
/// when A.x < min.x, else min.x; sMin_i = A_i when min_i > A_i, else min_i (y, z, w); B = B when P > B,
/// else P; sMax = B when B > max, else max; d = f32(com0 − com1); dn.x = 0 when 0 < d.x, else d.x;
/// dn_i = 0 when d_i > 0, else d_i; dp = 0 when 0 > d, else d; sMin = f32(dn + sMin), sMax = f32(sMax +
/// dp).
fn single_swept_box(aabb: &Aabb, m: &Motion, half_tol: f32) -> (Vec4, Vec4) {
    let (min, max) = (&aabb.min, &aabb.max);
    let k = st(ld(m.delta_angle[3]) * ld(m.object_radius));
    let a = [0, 1, 2, 3].map(|i| st(ld(min[i]) - ld(k)));
    let b = [0, 1, 2, 3].map(|i| st(ld(k) + ld(max[i])));
    let rr = st(ld(m.object_radius) + ld(half_tol));
    let p = [0, 1, 2, 3].map(|i| st(ld(rr) + ld(m.com1[i])));
    let n = [0, 1, 2, 3].map(|i| st(ld(m.com1[i]) - ld(rr)));
    let a = [0, 1, 2, 3].map(|i| keep_if(n[i] < a[i], a[i], n[i]));
    let mut s_min = [0.0f32; 4];
    s_min[0] = keep_if(a[0] < min[0], a[0], min[0]);
    for i in 1..4 {
        s_min[i] = keep_if(min[i] > a[i], a[i], min[i]);
    }
    let b = [0, 1, 2, 3].map(|i| keep_if(p[i] > b[i], b[i], p[i]));
    let mut s_max = [0, 1, 2, 3].map(|i| keep_if(b[i] > max[i], b[i], max[i]));
    let d = [0, 1, 2, 3].map(|i| st(ld(m.com0[i]) - ld(m.com1[i])));
    let mut dn = [0.0f32; 4];
    dn[0] = keep_if(!(0.0 < d[0]), d[0], 0.0);
    for i in 1..4 {
        dn[i] = keep_if(!(d[i] > 0.0), d[i], 0.0);
    }
    let dp = d.map(|v| keep_if(!(0.0 > v), v, 0.0));
    for i in 0..4 {
        s_min[i] = st(ld(dn[i]) + ld(s_min[i]));
        s_max[i] = st(ld(s_max[i]) + ld(dp[i]));
    }
    (s_min, s_max)
}

/// The record `FUN_008EF520` writes from a current box and a swept box: min/max = Q_lo/Q_hi of the
/// current box on three lanes, the expansion from Q_lo/Q_hi of the swept box, and the high byte of
/// Q_hi(current max.w).
fn record(input: &CollisionInput, cur_min: &Vec4, cur_max: &Vec4, s_min: &Vec4, s_max: &Vec4) -> ([u32; 3], [u32; 3], Expansion, u8) {
    let (lo, hi) = (quantize4(input, cur_min, false), quantize4(input, cur_max, true));
    let (qs_min, qs_max) = (quantize4(input, s_min, false), quantize4(input, s_max, true));
    let (min, max) = ([lo[0], lo[1], lo[2]], [hi[0], hi[1], hi[2]]);
    (min, max, Expansion::of(&min, &max, &qs_min, &qs_max), (hi[3] >> MAX_W_HIGH_BYTE_SHIFT) as u8)
}

/// The child loop's state (`0x8EF5A3`..`0x8F09F1`): the inputs every key reads and the current and
/// swept unions, seeded with com1 on four lanes (`[esp+0x1A0..]`, `rep movsd` to `[esp+0x1D0..]`).
struct ChildLoop<'a> {
    input: &'a CollisionInput,
    transform: Transform,
    half_tol: f32,
    swept: SweptTransforms,
    motion: &'a Motion,
    cur: (Vec4, Vec4),
    swp: (Vec4, Vec4),
}

impl ChildLoop<'_> {
    /// One key (`0x8EF650`..`0x8F09F1`): a disabled child's record (the unions untouched); an enabled
    /// child's current box, swept box, the unions (`0x8EFF4C`..`0x8F0153`, four lanes: cur.min keeps
    /// unless aabb.min is not > it, cur.max keeps unless it is not > aabb.max, swp.min.x keeps unless
    /// it is not < sMin.x, swp.min_i keeps unless sMin_i is not > it (y, z, w), swp.max keeps unless
    /// sMax is not < it) and its record.
    fn child(&mut self, list: &ListShape, key: u32) -> ChildAabb32 {
        if !list.is_child_enabled(key) {
            return ChildAabb32 { min: [DISABLED_CHILD_MIN; 3], max: [0; 3], expansion: Expansion { min: [0; 3], shift: 0, max: [0; 3] }, sort_index: 0 };
        }
        let aabb = list.child(key).shape.get_aabb(&self.transform, self.half_tol);
        let (s_min, s_max) = child_swept_box(&aabb, &self.swept, self.motion);
        let (cur, swp) = (&mut self.cur, &mut self.swp);
        for k in 0..4 {
            cur.0[k] = keep_if(aabb.min[k] > cur.0[k], cur.0[k], aabb.min[k]);
            cur.1[k] = keep_if(cur.1[k] > aabb.max[k], cur.1[k], aabb.max[k]);
        }
        swp.0[0] = keep_if(swp.0[0] < s_min[0], swp.0[0], s_min[0]);
        for k in 1..4 {
            swp.0[k] = keep_if(s_min[k] > swp.0[k], swp.0[k], s_min[k]);
        }
        for k in 0..4 {
            swp.1[k] = keep_if(s_max[k] < swp.1[k], swp.1[k], s_max[k]);
        }
        let (min, max, expansion, high) = record(self.input, &aabb.min, &aabb.max, &s_min, &s_max);
        ChildAabb32 { min, max, expansion, sort_index: high }
    }
}

/// `FUN_008EF520` for one entity: its collidable's root shape (`+0x10`), numChildShapeAabbs (u16
/// `+0x50`) and the motion after its integration. halfTol = f32(tolerance·0.5) (`0x8EF52C`..`0x8EF54A`).
///
/// **n = 0, the single-AABB path** (`0x8F132A`..`0x8F2172`): the shape's getAabb (vtable `+0x1C`) at
/// the motion state's transform with halfTol; the swept box of [`single_swept_box`]; the entity record
/// of the current box with the expansion of the swept box. No child record is written.
///
/// **n ≠ 0, the child path** (`0x8EF579`..`0x8F1325`): the shape's container (`+0x14`; a list's), the
/// swept transforms ([`swept_transforms`]), then for each key in container order [`ChildLoop::child`];
/// after the loop the entity record from the unions (`0x8F09F7`..`0x8F122F`), then the rank tail over
/// n records (`0x8F1226`..`0x8F1325`): n ≥ 0x100 ranks the first 0x100 by index; otherwise the {min.x,
/// index} pairs of the first n, sorted by `FUN_008F21A0` (unsigned key, [`hoare_quicksort`]) when
/// n > 1, rank each record by its position.
///
/// Hard errors: a convex root with n ≠ 0 (no container at vtable `+0x14`); n past the records the
/// child loop wrote (the rest of the array at `+0x54` is not modelled).
pub fn update_aabb(input: &CollisionInput, shape: &RootShape, num_child_shape_aabbs: u16, motion: &Motion) -> AabbUpdate {
    let half_tol = st(ld(input.tolerance) * HALF);
    let transform = motion_transform(motion);
    let n = usize::from(num_child_shape_aabbs);
    if n == 0 {
        let aabb = shape.get_aabb(&transform, half_tol);
        let (s_min, s_max) = single_swept_box(&aabb, motion, half_tol);
        let (min, max, expansion, byte_4f) = record(input, &aabb.min, &aabb.max, &s_min, &s_max);
        return AabbUpdate { entity: EntityAabb { min, max, expansion, byte_4f }, children: None };
    }
    let list = match shape {
        RootShape::List(l) => l,
        RootShape::Convex(c) => panic!("FUN_008EF520: a {} root with numChildShapeAabbs = {n} takes the child path over a shape that is no container (vtable +0x14)", c.class_name()),
    };
    let mut lp = ChildLoop { input, transform, half_tol, swept: swept_transforms(motion), motion, cur: (motion.com1, motion.com1), swp: (motion.com1, motion.com1) };
    let mut records = Vec::new();
    let mut key = list.first_key();
    while key != u32::MAX {
        records.push(lp.child(list, key));
        key = list.next_key(key);
    }
    let (min, max, expansion, byte_4f) = record(input, &lp.cur.0, &lp.cur.1, &lp.swp.0, &lp.swp.1);
    if n > records.len() {
        panic!("FUN_008EF520: the rank tail reads numChildShapeAabbs = {n} records, but the child loop wrote {} this step; the rest of the array is not modelled", records.len());
    }
    if n >= RANK_LIMIT {
        for (i, r) in records[..RANK_LIMIT].iter_mut().enumerate() {
            r.sort_index = i as u8;
        }
    } else {
        let mut pairs: Vec<(u32, usize)> = records[..n].iter().enumerate().map(|(i, r)| (r.min[0], i)).collect();
        if n > 1 {
            hoare_quicksort(&mut pairs, &|a: &(u32, usize), b: &(u32, usize)| a.0 < b.0, 0, n as i32 - 1);
        }
        for (rank, &(_, i)) in pairs.iter().enumerate() {
            records[i].sort_index = rank as u8;
        }
    }
    AabbUpdate { entity: EntityAabb { min, max, expansion, byte_4f }, children: Some(records) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hkp::shape::{Convex, SphereShape};

    fn input() -> CollisionInput {
        CollisionInput::opening_level()
    }

    fn resting(position: [f32; 4]) -> Motion {
        let mut m = Motion::new(position, [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2);
        m.object_radius = 0.25;
        m
    }

    /// The record's words round-trip; the batch add's invalidation writes only words 0 and 4 and makes
    /// the broadphase job recompute; the expanded box of the captured boat record (`0x1EBB8030`, shift
    /// 7, bytes 0x22/0xA0/0x22 and 0x22/0x8A/0x22) is min − (b << 7) and max + (b << 7).
    #[test]
    fn the_entity_record_words_invalidation_and_expansion() {
        let w = [0x24EF5C40, 0x3DA0A6C0, 0x603AC500, 0x0722A022, 0x25178E00, 0x3DD12980, 0x60686A80, 0x00228A22];
        let mut e = EntityAabb::from_words(w);
        assert_eq!(e.words(), w);
        assert!(!e.needs_update());
        let x = e.expanded();
        assert_eq!(x.min, [0x24EF5C40 - (0x22 << 7), 0x3DA0A6C0 - (0xA0 << 7), 0x603AC500 - (0x22 << 7)]);
        assert_eq!(x.max, [0x25178E00 + (0x22 << 7), 0x3DD12980 + (0x8A << 7), 0x60686A80 + (0x22 << 7)]);
        e.invalidate();
        assert_eq!(e.words(), [1, 0x3DA0A6C0, 0x603AC500, 0x0722A022, 0, 0x3DD12980, 0x60686A80, 0x00228A22]);
        assert!(e.needs_update());
    }

    /// A resting body (com0 = com1, deltaAngle 0) on the single-AABB path: the swept box is the current
    /// box (objectRadius + halfTol inside it, no motion), so every expansion byte and the shift are 0;
    /// the record is the quantised getAabb and no child record is written. Spec property, no retail
    /// gate (the captured single-AABB bodies' inputs are not held).
    #[test]
    fn a_resting_convex_body_has_no_expansion() {
        let shape = RootShape::Convex(Convex::Sphere(SphereShape { radius: 0.5 }));
        let m = resting([10.0, 2.0, -3.0, 0.0]);
        let u = update_aabb(&input(), &shape, 0, &m);
        assert!(u.children.is_none());
        assert_eq!(u.entity.expansion, Expansion { min: [0; 3], shift: 0, max: [0; 3] });
        let aabb = shape.get_aabb(&motion_transform(&m), st(ld(input().tolerance) * HALF));
        let i = input();
        assert_eq!(u.entity.min, [0, 1, 2].map(|k| quantize(aabb.min[k], i.aabb32_offset_low[k], i.aabb32_scale[k])));
        assert_eq!(u.entity.max, [0, 1, 2].map(|k| quantize(aabb.max[k], i.aabb32_offset_high[k], i.aabb32_scale[k])));
    }

    /// `FUN_008CFDA0`: no intermediate transform when com1.w (invDt) is 0; one with the lever
    /// f32(1 / f32(1 − a²/2)) up to a = π/8 inclusive (the f64 at `0xB587C0` is f32-exact, bits
    /// `0x3EC90FDB`, and equality takes one transform).
    #[test]
    fn the_swept_transform_count_follows_inv_dt_and_the_angle() {
        let mut m = resting([0.0; 4]);
        assert!(swept_transforms(&m).intermediate.is_empty());
        m.com1[3] = 60.0;
        m.delta_angle[3] = f32::from_bits(0x3EC9_0FDB);
        let sw = swept_transforms(&m);
        assert_eq!(sw.intermediate.len(), 1);
        let a = ld(m.delta_angle[3]);
        assert_eq!(sw.intermediate[0][15].to_bits(), st(1.0 / ld(st(1.0 - (a * a) * HALF))).to_bits());
    }

    /// Past π/8 the multi-transform branch (`0x8D0027`): the crash value 0x3f0005d9 (a ≤ π/4) takes
    /// branch A, one intermediate; a = 1.0 (> π/4) takes branch B with two samples (t = 1 and t = 3 <
    /// R' = 3.547); NaN writes none (`0x8D0294` → `0x8D04F8`, count 0). Bit-exact rows: the gate in
    /// `aabb_gate`.
    #[test]
    fn the_multi_transform_branch_counts() {
        let mut m = resting([0.0; 4]);
        m.com1[3] = 60.0;
        m.delta_angle[3] = f32::from_bits(0x3F00_05D9);
        assert_eq!(swept_transforms(&m).intermediate.len(), 1);
        m.delta_angle[3] = 1.0;
        assert_eq!(swept_transforms(&m).intermediate.len(), 2);
        m.delta_angle[3] = f32::NAN;
        assert!(swept_transforms(&m).intermediate.is_empty());
    }
}
