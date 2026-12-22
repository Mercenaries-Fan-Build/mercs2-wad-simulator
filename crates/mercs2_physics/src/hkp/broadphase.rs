//! The world's broadphase as the pc-v10 executable runs it: Havok's 16-bit three-axis sweep and
//! prune (`hkp3AxisSweep`, vtable `0xB5A964`, world `+0x54`), the pair bookkeeping after it
//! (removeDuplicates `FUN_008CD850`) and the deferred-pair order of the simulation's finish
//! (`FUN_008F7220`).
//!
//! Sources: the notes repo's [`docs/reverse_engineer/havok_contact/pair_order_and_broadphase.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/pair_order_and_broadphase.md)
//! §1–§3 with its listings and decomp extracts (`n6/d_*.s`, `n6/fns/`), and each function read again
//! at the addresses given: the factory `0x935630` → constructor `0x9347E0`, the world constructor's
//! 32-bit quantisation info `0x8D964E`..`0x8D9754` and slot `+0x68` `0x92F1E0`, the update
//! `FUN_009321A0` (slot `+0x2C`), the single add `FUN_009329E0` (slot `+0x14`) with `FUN_009304A0`,
//! `FUN_0092F360` and `FUN_0092FB40`, the batch add `FUN_00935790` (slot `+0x18`) with `FUN_009369E0`,
//! `FUN_0092F950` and `FUN_00934CF0`, the removal `FUN_00932D00` (slot `+0x1C`) with `FUN_0092FAE0` and
//! `FUN_0092F510`, the re-query `FUN_00930540` (slot `+0x44`), the pair writers `0x9302E0`, `0x930240`
//! (SecuROM split `0x930249` → `0x40A1F6`, the same code as `0x930290` after the rejoin), `0x930290`,
//! `0x930370`.
//!
//! A node (16 bytes) holds six u16 endpoint indices in the order `+0 minY, +2 minZ, +4 maxY, +6 maxZ,
//! +8 minX, +0xA maxX` and at `+0xC` the `hkpBroadPhaseHandle*`, whose id (`*handle`) is the node's
//! index. An endpoint (4 bytes) is `u16 value, u16 node`; min values are even and max values odd.
//! Node 0 is the constructor's sentinel, whose endpoints (0 and 0xFFFD) bracket every axis. The
//! handle is the caller's: `H` here, an opaque key the broadphase writes into pairs, with its id kept
//! by the broadphase.
//!
//! Markers (`+0xD0`/`+0xD8`, handle bit 0) are not ported: a constructor that would make one is a hard
//! error, so no marker branch is reachable.

use super::aabb::{quantize, Aabb32};
use super::shape::Vec4;
use super::sort::hoare_quicksort;
use super::x87::{fadd, fdiv, fmul, fsub, ld, st};
use std::collections::HashMap;
use std::hash::Hash;

/// `f64 [0xB58FC0]` = 2147352576.0: the world constructor's 32-bit scale numerator (`0x8D96AC`).
const AABB32_SCALE_NUMERATOR: f64 = 2_147_352_576.0;
/// `f64 [0xB58FB8]` = `0x3E00000040000000`: the world constructor's rounding term per unit of span
/// for the 32-bit high offset (`0x8D96F0`).
const AABB32_ROUNDING_BITS: u64 = 0x3E00_0000_4000_0000;
/// `f64 [0xB5A928]` = `0x3EF0004000000000` (1/65532): `0x92F1E0`'s rounding term per unit of span for
/// the 16-bit high offset (`0x92F292`).
const AABB16_ROUNDING_BITS: u64 = 0x3EF0_0040_0000_0000;
/// `f64 [0xB5A920]` = 65532.0: `0x92F1E0`'s 16-bit scale numerator (`0x92F308`).
const AABB16_SCALE_NUMERATOR: f64 = 65_532.0;
/// `f32 [0xCDCE80]` = 65532.0 (four lanes): the batch add's upper clamp (`0x935994`).
const BATCH_CLAMP: f32 = 65_532.0;
/// `f64 [0xB5A938]` = 65536.0: the batch add's bias, whose float bits >> 7 are the value (`0x935902`).
const BATCH_BIAS: f64 = 65_536.0;
/// The shift from the biased float's bits to the endpoint value (`shr eax, 7` at `0x935A1C`).
const BATCH_BITS_SHIFT: u32 = 7;
/// The constructor's bisection of `+0xDC` (`0x9348BF`..`0x9349BD`): f32 `[0xB11F50]` = 10.0 and f32
/// `[0xBEB8F8]` = 11.0 bracket it, 0x17 steps (`mov ecx, 0x17`), f64 `[0xBEA940]` = 0.5 halves, the
/// value 0xC splits (`cmp ax, 0xc`), and f64 `[0xBEB960]` = 11.0 is subtracted at the end.
const BIAS_LO: f32 = 10.0;
const BIAS_HI: f32 = 11.0;
const BIAS_STEPS: u32 = 0x17;
const BIAS_HALF: f64 = 0.5;
const BIAS_SPLIT: u16 = 0xC;
const BIAS_BASE: f64 = 11.0;
/// f64 `[0xBEAA68]` = 2⁻²³: the ray walk's bound below which an axis of the direction is no direction
/// (`0x933807`).
const WALK_FLAT: f64 = 1.0 / 8_388_608.0;
/// f32 `[0xBEAA5C]` = −2.0: the offset of an axis without direction, which puts its next crossing at
/// fraction 2.0 (`0x933970`).
const WALK_FLAT_OFFSET: f32 = -2.0;
/// f32 `[0xB59528]` = 2.0: the next crossing of an axis that reached the sentinel (`0x933AE5`).
const WALK_EXHAUSTED: f32 = 2.0;
/// The walk's per-node byte (`0x933130`): bits 0–2 the start's inside flags per axis, bits 4–6 the
/// ray's current ones (`0x11 << axis` toggled at the set-up, `0x10 << axis` along the ray); `0x77`
/// inside at the start, `>= 0x70` entered, and `0x88` the sentinel's (`0x933783`).
const WALK_INSIDE_AT_START: u8 = 0x77;
const WALK_ENTERED: u8 = 0x70;
const WALK_SENTINEL: u8 = 0x88;
/// The AABB walk's per-node byte (`0x933BE0`): bits 0–2 the swept box's overlap per axis (`1 << axis`),
/// `7` inside on all three; the sentinel node 0's byte is set to `8` after the start's scan
/// (`0x9344F3`), so a toggle of it reads above 8 on the trailing edge.
const AABB_WALK_INSIDE: u8 = 7;
const AABB_WALK_SENTINEL: u8 = 8;

/// The constructor's `+0xDC` (`0x9348BF`..`0x9349BD`, x87): with its own temporaries offset 0
/// (`+0x50`) and scale 1.0 (`+0x60`), 0x17 halvings of [10, 11] where mid = F((hi + lo)·0.5), the
/// value of x = F(F(0 + F(mid + 1))·1) is ((bits(F(x' + 65536)) >> 7) | 1) with x' clamped as
/// [`Broadphase::batch_value`] clamps, and lo = mid below 0xC, else hi = mid; then
/// F((hi + lo)·0.5 − 11), the last midpoint unrounded (`fadd; fmulp; fsub qword`). Both captures hold
/// the result, `0xBB800400`, at `0x1FFFFEDC`.
pub fn ctor_ray_bias() -> f32 {
    let (mut lo, mut hi) = (BIAS_LO, BIAS_HI);
    for _ in 0..BIAS_STEPS {
        let mid = st((ld(hi) + ld(lo)) * BIAS_HALF);
        let one = st(ld(mid) + 1.0);
        let mut x = st(ld(st(0.0 + ld(one))) * 1.0);
        if !(x < BATCH_CLAMP) {
            x = BATCH_CLAMP;
        }
        if !(0.0 < x) {
            x = 0.0;
        }
        let v = ((st(ld(x) + BATCH_BIAS).to_bits() >> BATCH_BITS_SHIFT) | 1) as u16;
        if v < BIAS_SPLIT {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    st((ld(hi) + ld(lo)) * BIAS_HALF - BIAS_BASE)
}
/// The sentinel node's max endpoint value on every axis (`mov word [esp+0x14], 0xfffd` at `0x934CA8`).
const SENTINEL_MAX: u16 = 0xFFFD;
/// The last endpoint of each of an AABB cache's arrays (`FUN_00935130`: the dword `0xFFFC`, value
/// 0xFFFC, node 0).
const CACHE_SENTINEL_MAX: u16 = 0xFFFC;
/// The uint32 → u16 endpoint shift (`shr r, 0xf`, `0x9321DE`..`0x932215`).
const UINT32_TO_16_SHIFT: u32 = 15;
/// The packed index-overlap mask of the X pass, the single add, the batch sweep, the re-query and
/// the removal (`test ecx, 0x80008000`, `0x9322A8`).
const PACKED_SIGN_BITS: u32 = 0x8000_8000;
/// The 16-bit index-overlap mask of the Y and Z passes (`test eax, 0x8000`, `0x93251E`).
const SIGN_BIT_16: u16 = 0x8000;
/// removeDuplicates' branch bound: the linear form below this many pairs in the smaller list (`cmp
/// edx, 0x20; jge` at `0x8CD86D`).
const REMOVE_DUPLICATES_LINEAR_LIMIT: usize = 0x20;
/// The count byte of a removeDuplicates map value (`and ebp, 0xff` at `0x8CDA6A`) and the index shift
/// (`shl eax, 8` at `0x8CD9F8`, `shr esi, 8` at `0x8CDA9A`).
const COUNT_MASK: u64 = 0xFF;
const INDEX_SHIFT: u32 = 8;

/// Node field indices, in the node's layout order.
const MIN_Y: usize = 0;
const MIN_Z: usize = 1;
const MAX_Y: usize = 2;
const MAX_Z: usize = 3;
const MIN_X: usize = 4;
const MAX_X: usize = 5;
/// The node field of axis a's min and max endpoint (the table at `0xCDCE94`: byte offsets 8, 0xA, 0,
/// 4, 2, 6 for X min, X max, Y min, Y max, Z min, Z max).
const FIELDS: [(usize, usize); 3] = [(MIN_X, MAX_X), (MIN_Y, MAX_Y), (MIN_Z, MAX_Z)];
const X: usize = 0;
const Y: usize = 1;
const Z: usize = 2;

/// The world AABB of the broadphase `0x1FFFFE00` (world `0x20007800` `+0x54`) at `+0x20` and `+0x30` in
/// both captures (`20261103_new-game-first-mission-start`, `20261021_chris-jacobs-flying-winch`;
/// `pair_order_and_broadphase.md` §1): (−4096, −1000, −4096) and (4096, 1000, 4096), w 0. The world
/// constructor copies them from its cinfo (`+0x30`, `+0x40`), which the game's setup `FUN_00413310`
/// fills; that write is not read, so they are the captured words.
pub const OPENING_LEVEL_WORLD_MIN_BITS: [u32; 4] = [0xC580_0000, 0xC47A_0000, 0xC580_0000, 0];
pub const OPENING_LEVEL_WORLD_MAX_BITS: [u32; 4] = [0x4580_0000, 0x447A_0000, 0x4580_0000, 0];

/// The 32-bit quantisation info the world constructor derives from its cinfo's broadphase AABB
/// (`0x8D964E`..`0x8D973B`, cinfo `+0x30` min, `+0x40` max), stored in the collision input
/// (`+0x20` offsetLow, `+0x30` offsetHigh, `+0x40` scale) and handed to the broadphase's slot `+0x68`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Aabb32Info {
    pub offset_low: Vec4,
    pub offset_high: Vec4,
    pub scale: Vec4,
}

impl Aabb32Info {
    /// span = f32(max − min) on four lanes; scale_k = f32(f32(1/span_k)·2147352576) (x, y, z);
    /// offsetLow = −min (`fchs`); offsetHigh_k = f32(f32(span_k·r) + offsetLow_k) with r = f64
    /// `[0xB58FB8]`; the w lanes the code computes (scale.w = f32(2147352576·0) at `0x8D96CE`, −min.w,
    /// the rounded sum) are then all 0 (`fldz; fst` at `0x8D973E`..`0x8D9746`).
    pub fn from_world_aabb(min: Vec4, max: Vec4) -> Aabb32Info {
        let span = [0, 1, 2, 3].map(|k| st(ld(max[k]) - ld(min[k])));
        let inv = [0, 1, 2].map(|k| st(1.0 / ld(span[k])));
        let mut scale = [0.0f32; 4];
        for k in 0..3 {
            scale[k] = st(ld(inv[k]) * AABB32_SCALE_NUMERATOR);
        }
        let mut offset_low = min.map(|v| -v);
        let r = f64::from_bits(AABB32_ROUNDING_BITS);
        let rounding = span.map(|s| st(ld(s) * r));
        let mut offset_high = [0, 1, 2, 3].map(|k| st(ld(rounding[k]) + ld(offset_low[k])));
        offset_low[3] = 0.0;
        offset_high[3] = 0.0;
        Aabb32Info { offset_low, offset_high, scale }
    }
}

/// One endpoint: its value and its node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Endpoint {
    pub value: u16,
    pub node: u16,
}

/// One node: the six endpoint indices (`+0 minY, +2 minZ, +4 maxY, +6 maxZ, +8 minX, +0xA maxX`) and
/// the caller's handle (`+0xC`; `None` on the sentinel node 0, whose `+0xC` the constructor does not
/// write).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node<H> {
    pub index: [u16; 6],
    pub handle: Option<H>,
}

impl<H> Node<H> {
    /// The dword at `+0`: minY | minZ << 16.
    fn min_dword(&self) -> u32 {
        u32::from(self.index[MIN_Y]) | u32::from(self.index[MIN_Z]) << 16
    }

    /// The dword at `+4`: maxY | maxZ << 16.
    fn max_dword(&self) -> u32 {
        u32::from(self.index[MAX_Y]) | u32::from(self.index[MAX_Z]) << 16
    }
}

/// The packed Y/Z index test (`0x932298`..`0x9322AE`; `FUN_009329E0`, `FUN_00930540`, `FUN_00932D00`,
/// `FUN_00934CF0` the same): ((b.max − a.min) | (a.max − b.min)) on the dwords at `+4` and `+0`, 32-bit
/// subtractions whose low half borrows into the high half, & 0x80008000 = 0.
fn yz_overlap<H>(a: &Node<H>, b: &Node<H>) -> bool {
    (b.max_dword().wrapping_sub(a.min_dword()) | a.max_dword().wrapping_sub(b.min_dword())) & PACKED_SIGN_BITS == 0
}

/// The 16-bit index test of the Y pass (on Z and X, `0x9324EE`..`0x93251E`) and of the Z pass (on X
/// and Y, `0x932770`..`0x93279A`): the four u16 differences (b.max − a.min, a.max − b.min per axis),
/// ORed, & 0x8000 = 0.
fn index_overlap_16<H>(a: &Node<H>, b: &Node<H>, axes: [usize; 2]) -> bool {
    let mut d = 0u16;
    for axis in axes {
        let (lo, hi) = FIELDS[axis];
        d |= b.index[hi].wrapping_sub(a.index[lo]) | a.index[hi].wrapping_sub(b.index[lo]);
    }
    d & SIGN_BIT_16 == 0
}

/// The endpoint values an uint32 box gives (the update `0x9321D0`..`0x93223B`, the single add
/// `FUN_009329E0` decomp lines 34–52): lo = (min >> 15) & 0xFFFE; hi = max >> 15, + 1 unless it is
/// 0xFFFF, | 1. The values stay 32-bit in the update's compares; an endpoint keeps their low 16 bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Quantized {
    pub lo: [u32; 3],
    pub hi: [u32; 3],
}

impl Quantized {
    pub fn of(a: &Aabb32) -> Quantized {
        let hi = a.max.map(|m| {
            let v = m >> UINT32_TO_16_SHIFT;
            (if v != 0xFFFF { v + 1 } else { v }) | 1
        });
        Quantized { lo: a.min.map(|m| (m >> UINT32_TO_16_SHIFT) & 0xFFFE), hi }
    }
}

/// A float AABB as the batch add takes it (`hkAabb`: min, max).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FloatAabb {
    pub min: Vec4,
    pub max: Vec4,
}

/// `hkpBroadPhaseAabbCache` as `0x9361A0` fills it (`FUN_00935130`): three arrays
/// {ptr, size, capacity} after a 0x24-byte header, each the endpoints of the nodes the cache's box
/// overlaps between the sentinels {0, node 0} and {0xFFFC, node 0}.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AabbCache {
    pub axes: [Vec<Endpoint>; 3],
}

/// The world's broadphase handle (`hkpBroadPhaseHandle`, collidable `+0x14`): its type byte `+4` names
/// the owner kind the typed pair dispatch `FUN_008CD7A0` / `FUN_008CD810` routes by (1 an entity, 2 a
/// phantom; the sweep's border objects, type 3, are not ported) and the owner is reached through it
/// (collidable = handle + int8 `[handle + 5]`, owner = collidable + int8 `[collidable + 0x10]`); here the
/// owner's index in its store.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum BroadphaseHandle {
    /// Type 1: a rigid body, by its entity handle.
    Entity(usize),
    /// Type 2: a phantom, by its phantom handle.
    Phantom(usize),
}

impl BroadphaseHandle {
    /// The type byte `+4`.
    pub fn type_byte(self) -> u8 {
        match self {
            BroadphaseHandle::Entity(_) => 1,
            BroadphaseHandle::Phantom(_) => 2,
        }
    }
}

/// The pairs one broadphase operation emits, each (a, b) = (the operating object, the other), except
/// the batch add's (the earlier X-min, the later).
pub type Pairs<H> = Vec<(H, H)>;

/// `hkp3AxisSweep` with 16-bit endpoints.
#[derive(Clone, Debug)]
pub struct Broadphase<H> {
    /// `+0x20` / `+0x30` the world AABB.
    pub aabb_min: Vec4,
    pub aabb_max: Vec4,
    /// `+0x40` / `+0x50` the 16-bit offsets for min and max, `+0x60` the 16-bit scale.
    pub offset_low: Vec4,
    pub offset_high: Vec4,
    pub scale: Vec4,
    /// `+0x70` / `+0x80` / `+0x90` the 32-bit offsets and scale.
    pub offset_low32: Vec4,
    pub offset_high32: Vec4,
    pub scale32: Vec4,
    /// `+0xDC`: the constructor's bias of a ray's quantised start ([`ctor_ray_bias`]), which the ray
    /// walk subtracts from it ([`Self::cast_ray`], `0x93394F`). Slot `+0x68` does not touch it.
    pub ray_bias: f32,
    /// `+0xA0` the nodes.
    nodes: Vec<Node<H>>,
    /// `+0xAC`, `+0xB8`, `+0xC4` the X, Y and Z endpoint arrays.
    axes: [Vec<Endpoint>; 3],
    /// Each handle's id (`*handle`), its node index.
    ids: HashMap<H, u16>,
}

impl<H: Copy + Eq + Hash + Ord + std::fmt::Debug> Broadphase<H> {
    /// The world constructor's broadphase (`0x8D8E97`): the factory `0x935630` (0xE0 bytes) with the
    /// constructor `0x9347E0(min, max, numMarkers)`, then slot `+0x68` with the 32-bit info
    /// (`0x8D9749`..`0x8D9754`, [`Self::set_32bit_offset_and_scale`]).
    ///
    /// The constructor copies min and max to `+0x20`/`+0x30`; its marker count is 2^⌊log2 m⌋ − 1 with
    /// m = numMarkers, 1 when numMarkers is 0 (`0x934855`..`0x934889`; `+0xD0`); a nonzero count logs
    /// one `[unported]` line and builds without markers (the world builder asks for 0). It appends node 0 with minY = minZ = minX = 0 and pushes
    /// the endpoint {0, node 0} on each axis, then sets node 0's maxX, maxY, maxZ to the axes' counts
    /// (1) and pushes {0xFFFD, node 0} on each (`0x934A00`..`0x934CDD`). The constructor's own values at
    /// `+0x40`..`+0x6C` are overwritten by slot `+0x68`; the `+0xDC` its loop `0x93491C`..`0x934999`
    /// leaves ([`ctor_ray_bias`]) is not.
    pub fn new(world_min: Vec4, world_max: Vec4, num_markers: i32, info: &Aabb32Info) -> Broadphase<H> {
        let mut m = if num_markers == 0 { 1 } else { num_markers };
        let mut shift = -1i32;
        while m > 0 {
            m >>= 1;
            shift += 1;
        }
        let markers = if shift < 0 { -1 } else { (1i32 << shift) - 1 };
        if markers != 0 {
            eprintln!("[unported] 0x009347E0 hkp3AxisSweep: numMarkers {num_markers} makes {markers} markers (+0xD0); the marker nodes (0x934B35..0x934C6F) and every marker branch are not ported; built without markers");
        }
        let sentinel = Node { index: [0, 0, 1, 1, 0, 1], handle: None };
        let ends = vec![Endpoint { value: 0, node: 0 }, Endpoint { value: SENTINEL_MAX, node: 0 }];
        let mut bp = Broadphase {
            aabb_min: world_min,
            aabb_max: world_max,
            offset_low: [0.0; 4],
            offset_high: [0.0; 4],
            scale: [0.0; 4],
            offset_low32: [0.0; 4],
            offset_high32: [0.0; 4],
            scale32: [0.0; 4],
            ray_bias: ctor_ray_bias(),
            nodes: vec![sentinel],
            axes: [ends.clone(), ends.clone(), ends],
            ids: HashMap::new(),
        };
        bp.set_32bit_offset_and_scale(info);
        bp
    }

    /// The opening level's world broadphase: [`Self::new`] over the captured world AABB
    /// ([`OPENING_LEVEL_WORLD_MIN_BITS`], [`OPENING_LEVEL_WORLD_MAX_BITS`]) with its 32-bit info
    /// ([`Aabb32Info::from_world_aabb`]) and numMarkers 0. The cinfo's numMarkers is not read; the
    /// captured broadphase has no marker (`+0xD0` = 0), which 0 and 1 give.
    pub fn opening_level() -> Broadphase<H> {
        let (min, max) = (OPENING_LEVEL_WORLD_MIN_BITS.map(f32::from_bits), OPENING_LEVEL_WORLD_MAX_BITS.map(f32::from_bits));
        Broadphase::new(min, max, 0, &Aabb32Info::from_world_aabb(min, max))
    }

    /// Whether `handle` has a node.
    pub fn contains(&self, handle: H) -> bool {
        self.ids.contains_key(&handle)
    }

    /// Slot `+0x68` `0x92F1E0(offsetLow, offsetHigh, scale)`: `+0x70`, `+0x80`, `+0x90` = the three
    /// (four lanes); `+0x40` = offsetLow; span = f32(`+0x30` − `+0x20`) on four lanes; `+0x50` =
    /// f32(`+0x40` + f32(span·(1/65532))) (f64 `[0xB5A928]`) on four lanes; `+0x60` = f32(f32(1/span)·
    /// 65532) (x, y, z); the w lanes (`+0x6C` = f32(65532·0) at `0x92F32B`, the copies) are then 0
    /// (`+0x6C`, `+0x4C`, `+0x5C` at `0x92F330`..`0x92F336`).
    pub fn set_32bit_offset_and_scale(&mut self, info: &Aabb32Info) {
        self.offset_low32 = info.offset_low;
        self.offset_high32 = info.offset_high;
        self.scale32 = info.scale;
        self.offset_low = info.offset_low;
        // `0x92F266`..`0x92F289` (`FSUB`), `0x92F292`..`0x92F2BC` (`FMUL`), `0x92F2C7`..`0x92F2E5` (`FADD`), `0x92F2EC`..
        // `0x92F322` (`FDIVRP`, `FDIVR`, `FDIVP`, then `FMUL`): each a stored x87 operation, so a NaN keeps the larger
        // significand ([`fsub`] and the others).
        let span = [0, 1, 2, 3].map(|k| st(fsub(ld(self.aabb_max[k]), ld(self.aabb_min[k]))));
        let r = f64::from_bits(AABB16_ROUNDING_BITS);
        let rounding = span.map(|s| st(fmul(ld(s), r)));
        self.offset_high = [0, 1, 2, 3].map(|k| st(fadd(ld(self.offset_low[k]), ld(rounding[k]))));
        for (scale, s) in self.scale.iter_mut().zip(span).take(3) {
            *scale = st(fmul(ld(st(fdiv(1.0, ld(s)))), AABB16_SCALE_NUMERATOR));
        }
        self.scale[3] = 0.0;
        self.offset_low[3] = 0.0;
        self.offset_high[3] = 0.0;
    }

    /// Slot `+0x3C` getExtents `0x92F690(min, max)`, in x87: min = −offsetLow (`+0x40`, `fchs` on four
    /// lanes); max_k = f32(f32(f32(1/scale_k)·65532) + min_k) for x, y, z (scale `+0x60`, f64 `[0xB5A920]`),
    /// and max.w = f32(65532 + min.w) (the `fadd` at `0x92F725` takes the constant still on the stack; the
    /// f32 `[0xB5A930]` stored there before is overwritten).
    pub fn extents(&self) -> (Vec4, Vec4) {
        let min = self.offset_low.map(|o| -o);
        let mut max = [0.0f32; 4];
        for k in 0..3 {
            let inv = st(1.0 / ld(self.scale[k]));
            max[k] = st(ld(st(ld(inv) * AABB16_SCALE_NUMERATOR)) + ld(min[k]));
        }
        max[3] = st(AABB16_SCALE_NUMERATOR + ld(min[3]));
        (min, max)
    }

    /// The nodes (`+0xA0`), node 0 the sentinel.
    pub fn nodes(&self) -> &[Node<H>] {
        &self.nodes
    }

    /// Axis a's endpoints (0 = X `+0xAC`, 1 = Y `+0xB8`, 2 = Z `+0xC4`).
    pub fn axis(&self, a: usize) -> &[Endpoint] {
        &self.axes[a]
    }

    /// A handle's id (`*handle`): its node's index.
    pub fn id(&self, handle: H) -> u16 {
        *self.ids.get(&handle).unwrap_or_else(|| panic!("broadphase handle {handle:?} has no node"))
    }

    /// The six endpoint values of a handle's node: X, Y, Z min and max.
    pub fn values(&self, handle: H) -> ([u16; 3], [u16; 3]) {
        let n = &self.nodes[usize::from(self.id(handle))];
        let lo = [0, 1, 2].map(|a| self.axes[a][usize::from(n.index[FIELDS[a].0])].value);
        let hi = [0, 1, 2].map(|a| self.axes[a][usize::from(n.index[FIELDS[a].1])].value);
        (lo, hi)
    }

    fn handle_of(&self, node: u16) -> H {
        self.nodes[usize::from(node)].handle.unwrap_or_else(|| panic!("broadphase node {node} (the sentinel) reached a pair"))
    }

    /// The u16 a new node or endpoint index needs; past it the exe's u16 fields wrap, which is not
    /// modelled.
    fn index16(n: usize, what: &str) -> u16 {
        u16::try_from(n).unwrap_or_else(|_| panic!("hkp3AxisSweep: {what} index {n} does not fit the u16 node fields"))
    }

    /// Slot `+0x2C` `FUN_009321A0(handles, aabbs, n, newPairs, delPairs)`, the step's update: the
    /// objects one at a time in array order, each with its uint32 box ([`Quantized::of`]), X then Y then
    /// Z, each axis by [`Self::update_axis`]. New and deleted pairs are (the object, the other).
    pub fn update(&mut self, objects: &[(H, Aabb32)]) -> (Pairs<H>, Pairs<H>) {
        let values: Vec<(H, Quantized)> = objects.iter().map(|(h, aabb)| (*h, Quantized::of(aabb))).collect();
        self.update_values(&values)
    }

    /// Slot `+0x28` `FUN_009317A0(handles, hkAabb*, n, newPairs, delPairs)`, the float update the phantoms'
    /// AABB set takes (`FUN_008FA060`, `n = 1`; the character pass's batch `FUN_004247C0`): the objects one at
    /// a time in array order (handles `+4`, boxes `+0x20`, `0x93217E`), each object's six endpoint values
    /// computed in its head `0x9317D4`..`0x931A0F` as the batch add computes them ([`Self::batch_value`] with
    /// offsets `+0x40` / `+0x50` and scale `+0x60`; min & 0xFFFE, max | 1, no "+1 unless 0xFFFF"), then the
    /// same per-axis loops as [`Self::update`] (`0x931A13`..`0x932176`, their compares on the 16-bit values
    /// widened to 32 bits).
    pub fn update_f32(&mut self, objects: &[(H, FloatAabb)]) -> (Pairs<H>, Pairs<H>) {
        let values: Vec<(H, Quantized)> = objects
            .iter()
            .map(|(h, aabb)| {
                let lo = [X, Y, Z].map(|a| u32::from(Self::batch_value(aabb.min[a], self.offset_low[a], self.scale[a]) & 0xFFFE));
                let hi = [X, Y, Z].map(|a| u32::from(Self::batch_value(aabb.max[a], self.offset_high[a], self.scale[a]) | 1));
                (*h, Quantized { lo, hi })
            })
            .collect();
        self.update_values(&values)
    }

    /// The per-axis loops of both updates over each object's endpoint values in array order: X then Y then Z,
    /// each axis by [`Self::update_axis`]. New and deleted pairs are (the object, the other).
    fn update_values(&mut self, objects: &[(H, Quantized)]) -> (Pairs<H>, Pairs<H>) {
        let (mut new, mut del) = (Vec::new(), Vec::new());
        for (h, q) in objects {
            let n = self.id(*h);
            for axis in [X, Y, Z] {
                self.update_axis(n, axis, q.lo[axis], q.hi[axis], &mut new, &mut del);
            }
        }
        (new, del)
    }

    /// Whether node n and node o overlap on the axes other than `axis`, by the test that axis's pass
    /// uses: X the packed Y/Z test (`0x932298`), Y the 16-bit test on Z and X (`0x9324EE`), Z on X and
    /// Y (`0x932770`).
    fn pass_overlap(&self, axis: usize, n: u16, o: u16) -> bool {
        let (a, b) = (&self.nodes[usize::from(n)], &self.nodes[usize::from(o)]);
        match axis {
            X => yz_overlap(a, b),
            Y => index_overlap_16(a, b, [Z, X]),
            _ => index_overlap_16(a, b, [X, Y]),
        }
    }

    /// One axis of [`Self::update`] for node n (`0x93225D`..`0x93241C` for X; Y from `0x9324BC`, Z
    /// from `0x932740`, the same loops), with strict compares (an equal value never moves an endpoint):
    /// 1. min down: while lo < value[p − 1], the endpoint below moves up one (`arr[p] = arr[p−1]`); an
    ///    even one is node O's min (O.min = p), an odd one its max (O.max = p) and, when n and O
    ///    overlap on the other axes, a new pair (n, O) (`0x9302E0` for X, `0x930240` for Y and Z);
    ///    the vacated slot takes n's node index; then n.min = p and the endpoint's value = lo.
    /// 2. max up: while value[q + 1] < hi, the endpoint above moves down one; even: O.min −= 1 and on
    ///    overlap a new pair; odd: O.max −= 1; n.max += the count.
    /// 3. max down: while hi < value[q − 1], the endpoint below moves up; even: O.min += 1 and on
    ///    overlap a deleted pair (n, O) (`0x930370` for X, `0x930290` for Y and Z); odd: O.max += 1;
    ///    n.max −= the count; the endpoint's value = hi.
    /// 4. min up: while value[p + 1] < lo, the endpoint above moves down; even: O.min −= 1; odd:
    ///    O.max −= 1 and on overlap a deleted pair; n.min += the count; the endpoint's value = lo.
    fn update_axis(&mut self, n: u16, axis: usize, lo: u32, hi: u32, new: &mut Pairs<H>, del: &mut Pairs<H>) {
        let (fmin, fmax) = FIELDS[axis];
        let ni = usize::from(n);
        // 1. min down.
        let mut p = usize::from(self.nodes[ni].index[fmin]);
        while lo < u32::from(self.axes[axis][p - 1].value) {
            let e = self.axes[axis][p - 1];
            self.axes[axis][p] = e;
            let p16 = p as u16;
            if e.value & 1 == 0 {
                self.nodes[usize::from(e.node)].index[fmin] = p16;
            } else {
                self.nodes[usize::from(e.node)].index[fmax] = p16;
                if self.pass_overlap(axis, n, e.node) {
                    new.push((self.handle_of(n), self.handle_of(e.node)));
                }
            }
            self.axes[axis][p - 1].node = n;
            p -= 1;
        }
        self.nodes[ni].index[fmin] = p as u16;
        self.axes[axis][p].value = lo as u16;
        // 2. max up.
        let mut q = usize::from(self.nodes[ni].index[fmax]);
        let mut count = 0u16;
        while u32::from(self.axes[axis][q + 1].value) < hi {
            if q + 2 == self.axes[axis].len() {
                panic!("FUN_009321A0: max {hi:#x} on axis {axis} passes the sentinel max {SENTINEL_MAX:#x}; the exe reads past the endpoint array");
            }
            let e = self.axes[axis][q + 1];
            self.axes[axis][q] = e;
            count = count.wrapping_add(1);
            self.axes[axis][q + 1].node = n;
            let o = usize::from(e.node);
            if e.value & 1 == 0 {
                self.nodes[o].index[fmin] = self.nodes[o].index[fmin].wrapping_sub(1);
                if self.pass_overlap(axis, n, e.node) {
                    new.push((self.handle_of(n), self.handle_of(e.node)));
                }
            } else {
                self.nodes[o].index[fmax] = self.nodes[o].index[fmax].wrapping_sub(1);
            }
            q += 1;
        }
        self.nodes[ni].index[fmax] = self.nodes[ni].index[fmax].wrapping_add(count);
        // 3. max down.
        let mut q = usize::from(self.nodes[ni].index[fmax]);
        let mut count = 0u16;
        while hi < u32::from(self.axes[axis][q - 1].value) {
            count = count.wrapping_sub(1);
            let e = self.axes[axis][q - 1];
            self.axes[axis][q] = e;
            self.axes[axis][q - 1].node = n;
            let o = usize::from(e.node);
            if e.value & 1 == 0 {
                self.nodes[o].index[fmin] = self.nodes[o].index[fmin].wrapping_add(1);
                if self.pass_overlap(axis, n, e.node) {
                    del.push((self.handle_of(n), self.handle_of(e.node)));
                }
            } else {
                self.nodes[o].index[fmax] = self.nodes[o].index[fmax].wrapping_add(1);
            }
            q -= 1;
        }
        self.nodes[ni].index[fmax] = self.nodes[ni].index[fmax].wrapping_add(count);
        self.axes[axis][q].value = hi as u16;
        // 4. min up.
        let mut p = usize::from(self.nodes[ni].index[fmin]);
        let mut count = 0u16;
        while u32::from(self.axes[axis][p + 1].value) < lo {
            count = count.wrapping_add(1);
            let e = self.axes[axis][p + 1];
            self.axes[axis][p] = e;
            self.axes[axis][p + 1].node = n;
            let o = usize::from(e.node);
            if e.value & 1 == 0 {
                self.nodes[o].index[fmin] = self.nodes[o].index[fmin].wrapping_sub(1);
            } else {
                self.nodes[o].index[fmax] = self.nodes[o].index[fmax].wrapping_sub(1);
                if self.pass_overlap(axis, n, e.node) {
                    del.push((self.handle_of(n), self.handle_of(e.node)));
                }
            }
            p += 1;
        }
        self.nodes[ni].index[fmin] = self.nodes[ni].index[fmin].wrapping_add(count);
        self.axes[axis][p].value = lo as u16;
    }

    /// `FUN_009304A0(axis, node, lo, hi, &minIndex, &maxIndex)`: two slots appended; from the last old
    /// endpoint down, every endpoint with value ≥ hi moves up two (`while hi <= v`), so the max lands
    /// before equal values; then every endpoint with value > lo moves up one, so the min lands after
    /// equal values. The endpoints' nodes' indices are not touched here ([`Self::renumber_after_insert`]).
    fn insert_endpoints(&mut self, axis: usize, node: u16, lo: u16, hi: u16) -> (u16, u16) {
        let arr = &mut self.axes[axis];
        let old = arr.len();
        arr.push(Endpoint { value: 0, node: 0 });
        arr.push(Endpoint { value: 0, node: 0 });
        let mut j = old - 1;
        while hi <= arr[j].value {
            arr[j + 2] = arr[j];
            j -= 1;
        }
        arr[j + 2] = Endpoint { value: hi, node };
        let max_index = Self::index16(j + 2, "endpoint");
        while lo < arr[j].value {
            arr[j + 1] = arr[j];
            j -= 1;
        }
        arr[j + 1] = Endpoint { value: lo, node };
        (Self::index16(j + 1, "endpoint"), max_index)
    }

    /// `FUN_0092F360(nodes, n, new)`: every node below n has each index k of axis a increased by 1 when
    /// k ≥ the new min index and by 1 more when k ≥ the new max index − 1 (`(u16(newMin − 1) − k) >> 31`
    /// and `(u16(newMax − 2) − k) >> 31`, 32-bit).
    fn renumber_after_insert(&mut self, n: usize) {
        let new = self.nodes[n].index;
        for node in &mut self.nodes[..n] {
            for (fmin, fmax) in FIELDS {
                for f in [fmin, fmax] {
                    let k = u32::from(node.index[f]);
                    let a = (u32::from(new[fmin].wrapping_sub(1)).wrapping_sub(k) >> 31) as u16;
                    let b = (u32::from(new[fmax].wrapping_sub(2)).wrapping_sub(k) >> 31) as u16;
                    node.index[f] = node.index[f].wrapping_add(a).wrapping_add(b);
                }
            }
        }
    }

    /// `FUN_0092FB40(count, minXValue, node, index, bits)` without markers: the bit of every node whose
    /// X interval overlaps node n's by index. The X endpoints from index 1 below n's min toggle their
    /// node's bit (a node with both endpoints there toggles twice); then every min endpoint strictly
    /// between n's min and max toggles its node's bit. Node 0's endpoints and n's own are not visited.
    fn x_overlap_bits(&self, n: u16) -> Vec<bool> {
        let node = &self.nodes[usize::from(n)];
        let (min_x, max_x) = (usize::from(node.index[MIN_X]), usize::from(node.index[MAX_X]));
        let mut bits = vec![false; self.nodes.len()];
        let arr = &self.axes[X];
        for e in &arr[1..min_x] {
            bits[usize::from(e.node)] ^= true;
        }
        for e in &arr[min_x + 1..max_x] {
            if e.value & 1 == 0 {
                bits[usize::from(e.node)] ^= true;
            }
        }
        bits
    }

    /// The pairs (h, other) of every set bit in ascending node index whose node overlaps n in Y/Z
    /// ([`yz_overlap`]) (`FUN_009329E0` decomp lines 191–222, `FUN_00930540` lines 45–56,
    /// `FUN_00932D00` lines 60–108; the bitfield walked dword by dword, a zero low byte skipping 8).
    fn pairs_from_bits(&self, h: H, n: u16, bits: &[bool]) -> Pairs<H> {
        let node = &self.nodes[usize::from(n)];
        let mut out = Vec::new();
        for (i, &set) in bits.iter().enumerate() {
            if set && yz_overlap(&self.nodes[i], node) {
                out.push((h, self.handle_of(i as u16)));
            }
        }
        out
    }

    /// Slot `+0x14` `FUN_009329E0(handle, hkAabbUint32*, newPairs)`, the single add: the node appended
    /// at n = the old count; its endpoints inserted on X, Y and Z by [`Self::insert_endpoints`] with the
    /// unexpanded box's values ([`Quantized::of`], truncated to u16 as the call's `ushort` arguments);
    /// the older nodes renumbered ([`Self::renumber_after_insert`]); the handle stored at `+0xC` and its
    /// id = n; then the pairs (new, other) of [`Self::x_overlap_bits`] in ascending node index.
    pub fn add(&mut self, handle: H, aabb: &Aabb32) -> Pairs<H> {
        if self.ids.contains_key(&handle) {
            panic!("broadphase handle {handle:?} is already in the broadphase");
        }
        let q = Quantized::of(aabb);
        let n = self.nodes.len();
        let n16 = Self::index16(n, "node");
        self.nodes.push(Node { index: [0; 6], handle: None });
        for axis in [X, Y, Z] {
            let (lo, hi) = self.insert_endpoints(axis, n16, q.lo[axis] as u16, q.hi[axis] as u16);
            let (fmin, fmax) = FIELDS[axis];
            self.nodes[n].index[fmin] = lo;
            self.nodes[n].index[fmax] = hi;
        }
        self.renumber_after_insert(n);
        self.nodes[n].handle = Some(handle);
        self.ids.insert(handle, n16);
        let bits = self.x_overlap_bits(n16);
        self.pairs_from_bits(handle, n16, &bits)
    }

    /// Slot `+0x10` `FUN_0092FD00(handle, hkAabb*, newPairs)`, the float add the world's phantom add takes
    /// (`FUN_006AF880`): each bound's uint32 word by the AABB update's quantisation ([`quantize`]: offsets
    /// `+0x70` min / `+0x80` max, scale `+0x90`, clamps `[0xCDF690]` and `[0xB132F0]`, fistp to nearest even),
    /// then the single add `+0x14` ([`Self::add`]) with that box. The code converts the w lanes too; the single
    /// add reads only words 0..2 and 4..6 (`0x9329ED`..`0x932A34`).
    pub fn add_f32(&mut self, handle: H, aabb: &FloatAabb) -> Pairs<H> {
        let a32 = Aabb32 {
            min: [X, Y, Z].map(|a| quantize(aabb.min[a], self.offset_low32[a], self.scale32[a])),
            max: [X, Y, Z].map(|a| quantize(aabb.max[a], self.offset_high32[a], self.scale32[a])),
        };
        self.add(handle, &a32)
    }

    /// Slot `+0x44` `FUN_00930540(handle, pairs)`, the re-query: the pairs (handle, other) of
    /// [`Self::x_overlap_bits`] in ascending node index; nothing moves.
    pub fn requery(&self, handle: H) -> Pairs<H> {
        let n = self.id(handle);
        let bits = self.x_overlap_bits(n);
        self.pairs_from_bits(handle, n, &bits)
    }

    /// Slot `+0x1C` `FUN_00932D00(handle, delPairs)`, the removal: the pairs (removed, other) of
    /// [`Self::x_overlap_bits`] in ascending node index; the node's two endpoints removed from each
    /// axis (`FUN_0092FAE0`: the endpoints between them move down one, those above the max down two);
    /// every node's indices renumbered (`FUN_0092F510`: k −= (k > min) + (k > max) per axis, the removed
    /// node's indices read first); then, when the node is not the last, the last node moves into its
    /// slot, its six endpoints take the slot's index as their node and its handle's id becomes the slot
    /// (decomp lines 102–117); the count drops by one.
    pub fn remove(&mut self, handle: H) -> Pairs<H> {
        let n = self.id(handle);
        let ni = usize::from(n);
        let bits = self.x_overlap_bits(n);
        let del = self.pairs_from_bits(handle, n, &bits);
        let removed = self.nodes[ni].index;
        for (axis, (fmin, fmax)) in FIELDS.iter().enumerate() {
            let arr = &mut self.axes[axis];
            arr.remove(usize::from(removed[*fmax]));
            arr.remove(usize::from(removed[*fmin]));
        }
        for node in &mut self.nodes {
            for (fmin, fmax) in FIELDS {
                for f in [fmin, fmax] {
                    let k = node.index[f];
                    node.index[f] = k - u16::from(k > removed[fmin]) - u16::from(k > removed[fmax]);
                }
            }
        }
        self.ids.remove(&handle);
        let last = self.nodes.len() - 1;
        if ni < last {
            self.nodes.swap_remove(ni);
            let moved = self.nodes[ni].clone();
            for (axis, (fmin, fmax)) in FIELDS.iter().enumerate() {
                self.axes[axis][usize::from(moved.index[*fmin])].node = n;
                self.axes[axis][usize::from(moved.index[*fmax])].node = n;
            }
            let h = moved.handle.unwrap_or_else(|| panic!("broadphase: the sentinel node moved"));
            self.ids.insert(h, n);
        } else {
            self.nodes.pop();
        }
        del
    }

    /// The batch add's value of one float bound (`0x935952`..`0x935B4F`): q = f32(f32(x + offset)·
    /// scale); q = 65532 unless q < 65532 (`fcom; test ah, 0x41`, NaN takes 65532); q = 0 unless 0 < q
    /// (`test ah, 5; jnp`); the value is the low 16 bits of bits(f32(q + 65536.0)) >> 7.
    fn batch_value(x: f32, offset: f32, scale: f32) -> u16 {
        let mut q = st(ld(st(ld(x) + ld(offset))) * ld(scale));
        if !(q < BATCH_CLAMP) {
            q = BATCH_CLAMP;
        }
        if !(0.0 < q) {
            q = 0.0;
        }
        (st(ld(q) + BATCH_BIAS).to_bits() >> BATCH_BITS_SHIFT) as u16
    }

    /// Slot `+0x54` `0x933130(castInput, collectors, stride)`, the ray walk of `hkpWorldRayCaster`
    /// (`0x6B2890`): every node a segment from `from` to each of `tos` enters, in the order the ray
    /// reaches them, handed to `per_handle(handle, cast)` (the collector's slot `+4`, `0x6B26D0` in the
    /// game), which returns the collector's earlyOut; the walk of a cast stops when the next crossing
    /// lies past it. The notes repo's
    /// [`havok_contact/n12_world_raycast/README.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n12_world_raycast/README.md)
    /// §5.
    ///
    /// - Set-up (`0x933130`..`0x933423`): the start's value per axis ([`Self::batch_value`] with
    ///   `+0x40`, `+0x60`); the first endpoint above it per axis; a node is inside on an axis when its
    ///   min endpoint lies before that one and its max endpoint at or after it.
    /// - Every node inside on all three axes, in ascending node order, is handed to every cast
    ///   (`0x93343C`..`0x933771`); each cast's earlyOut starts at 1.0 and keeps the returned value
    ///   unless that is above it (`fcom; test ah, 0x41; jne`).
    /// - Per cast (`0x933800`..`0x933B84`), per axis: a = F(F(to − from)·scale); b = F((off + from)·
    ///   scale) and c = F((to + off)·scale), each unrounded before its product; when b·2⁻²³ > |a| or
    ///   c·2⁻²³ > |a| the axis has no direction (1/a = 0, offset −2.0), else 1/a = F(1/a), the step is
    ///   back one endpoint when a < 0 (and the start moves back one), and the offset is
    ///   F(F(1/a)·F(b − `+0xDC`)). A crossing's fraction is F(value·(1/a) − offset).
    /// - The axis of the least fraction is crossed next, a tie going to the higher axis; the cast ends
    ///   when its earlyOut is below that fraction (`fcompp; test ah, 5; jnp`; unordered goes on). Each
    ///   endpoint of equal value at the crossing toggles its node's flag; a node whose flags then show
    ///   all three axes entered is handed over, the sentinel ends the axis (fraction 2.0).
    /// - Between casts the ray flags are reset to the start's (`0x933B42`..`0x933B6D`).
    ///
    /// With `cache` ([`Self::aabb_cache`], the castInput's `+0x1C`) the walk runs on the cache's three
    /// endpoint arrays instead of the sweep's: the same nodes, in the order the cache's sort left equal
    /// values in, which can differ from the sweep's. Gate G3 of the notes page ran the exe's walk with
    /// and without the cache: on 12 of its 400 mid-mission rows the two visit the same nodes in another
    /// order. Gate G2 (`world_cast_gate_n12`) replays the exe's cached walks: on 14 of its 400
    /// mid-mission cached rows the cache's order differs from the sweep's, and the port follows it.
    ///
    /// The exe also skips a handle whose bit 0 is set (a marker, `test byte [handle], 1`); markers
    /// are refused at construction here ([`Self::new`]), so no node is one.
    pub fn cast_ray(&self, from: Vec4, tos: &[Vec4], cache: Option<&AabbCache>, per_handle: &mut dyn FnMut(H, usize) -> f32) {
        // castInput+0x1C: the cache's three axes replace the sweep's (0x933312..0x93331F).
        let axes = cache.map_or(&self.axes, |c| &c.axes);
        let v = [X, Y, Z].map(|a| u32::from(Self::batch_value(from[a], self.offset_low[a], self.scale[a])));
        // The first endpoint above the start's value per axis; the walk toward it from either end
        // of the array toggles the same nodes' flags (0x933330..0x933404).
        let pos: [usize; 3] = [X, Y, Z].map(|a| {
            axes[a].iter().position(|p| u32::from(p.value) > v[a]).unwrap_or_else(|| panic!("hkp3AxisSweep 0x933130: no endpoint above {} on axis {a} (the last sentinel is {})", v[a], axes[a].last().map_or(0, |p| p.value)))
        });
        let mut start = vec![0u8; self.nodes.len()];
        for a in [X, Y, Z] {
            for p in &axes[a][1..pos[a]] {
                start[usize::from(p.node)] ^= 0x11 << a;
            }
        }
        let keep = |f: f32, hf: f32| if f > hf { hf } else { f };
        let mut hf = vec![1.0f32; tos.len()];
        for (n, b) in start.iter().enumerate() {
            if *b == WALK_INSIDE_AT_START {
                let h = self.handle_of(n as u16);
                for (i, e) in hf.iter_mut().enumerate() {
                    *e = keep(per_handle(h, i), *e);
                }
            }
        }
        start[0] = WALK_SENTINEL;
        let mut bits = start.clone();
        for (i, to) in tos.iter().enumerate() {
            let mut hf_i = hf[i];
            let mut p = pos;
            let mut inv = [0.0f32; 3];
            let mut off = [0.0f32; 3];
            let mut back = [false; 3];
            for a in [X, Y, Z] {
                let dir = st(ld(to[a]) - ld(from[a]));
                let q = st(ld(dir) * ld(self.scale[a]));
                let mag = st(ld(q).abs());
                let b = st((ld(self.offset_low[a]) + ld(from[a])) * ld(self.scale[a]));
                let c = st((ld(to[a]) + ld(self.offset_low[a])) * ld(self.scale[a]));
                if ld(b) * WALK_FLAT > ld(mag) || ld(c) * WALK_FLAT > ld(mag) {
                    inv[a] = 0.0;
                    off[a] = WALK_FLAT_OFFSET;
                } else {
                    inv[a] = st(1.0 / ld(q));
                    if ld(q) < 0.0 {
                        back[a] = true;
                        p[a] -= 1;
                    }
                    off[a] = st(ld(inv[a]) * ld(st(ld(b) - ld(self.ray_bias))));
                }
            }
            let fraction = |a: usize, p: usize| st(f64::from(axes[a][p].value) * ld(inv[a]) - ld(off[a]));
            let mut t = [X, Y, Z].map(|a| fraction(a, p[a]));
            loop {
                let m = if !(t[1] > t[0]) {
                    if !(t[2] > t[1]) { Z } else { Y }
                } else if !(t[2] > t[0]) {
                    Z
                } else {
                    X
                };
                if hf_i < t[m] {
                    break;
                }
                let flag = 0x10u8 << m;
                loop {
                    let ep = axes[m][p[m]];
                    let n = usize::from(ep.node);
                    bits[n] ^= flag;
                    if bits[n] >= WALK_ENTERED {
                        if n == 0 {
                            t[m] = WALK_EXHAUSTED;
                            break;
                        }
                        hf_i = keep(per_handle(self.handle_of(ep.node), i), hf_i);
                    }
                    p[m] = if back[m] { p[m] - 1 } else { p[m] + 1 };
                    if axes[m][p[m]].value != ep.value {
                        t[m] = fraction(m, p[m]);
                        break;
                    }
                }
            }
            if i + 1 < tos.len() {
                for b in bits.iter_mut() {
                    *b = (*b & 0x0F) | ((*b & 0x0F) << 4);
                }
            }
        }
    }

    /// Slot `+0x64` `0x933BE0(castInput, collector)`, the AABB walk of `hkpWorldLinearCaster` (`0x416810`):
    /// every node a box of half extents `half` swept from centre `from` to centre `to` overlaps, in the
    /// order the sweep reaches them, handed to `per_handle(handle)` (the collector's slot `+4` with cast
    /// index 0, `0x8BF1B0` in the game), which returns the collector's earlyOut. The notes repo's
    /// [`havok_contact/n12_world_raycast/README.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n12_world_raycast/README.md)
    /// §16.11.
    ///
    /// - The start box (`0x933BF0`..`0x933C45`, x87): min = F(from − half), max = F(from + half); their
    ///   values lo and hi per axis are [`Self::batch_value`] with the low offset `+0x40` for BOTH
    ///   (`0x933C4D`, `0x933DAA`; `+0x50` is not read), without the `& 0xFFFE` / `| 1` of
    ///   [`Self::box_overlap`].
    /// - Per axis (`0x933F87`..`0x934107`): when lo is below the middle endpoint's value the walk goes up
    ///   from endpoint 1, every endpoint at or below lo toggling its node's bit, then every min endpoint
    ///   (even value) at or below hi; else down from the endpoint before the last, every endpoint above
    ///   hi, then every max endpoint (odd) above lo. PLo is the first endpoint above lo, PHi the first
    ///   above hi.
    /// - Every node whose byte is 7, in ascending node order, is handed over (`0x934150`..`0x93425E`);
    ///   the earlyOut hf starts at 1.0 and keeps the returned value unless that is above it (`fcom; test
    ///   ah, 0x41; je`); then node 0's byte is 8.
    /// - Per axis (`0x9342BE`..`0x934440`): a = F(F(to − from)·scale). The axis goes up when 0 < a (zero
    ///   and NaN go down, unlike [`Self::cast_ray`]): the trailing edge is the box's min from PLo, the
    ///   leading edge its max from PHi; going down, the trailing edge is the max from PHi − 1, the
    ///   leading edge the min from PLo − 1. b = F((off + trailing)·scale), c = F((off + to)·scale), both
    ///   unrounded before the product; when b·2⁻²³ > |a| or c·2⁻²³ > |a| the axis has no direction (1/a =
    ///   0, both offsets −2.0), else 1/a = F(1/a), the trailing offset F(F(b − `+0xDC`)·(1/a)) and the
    ///   leading one the same of F((leading + off)·scale).
    /// - Crossings (`0x93446A`..`0x934543`): F(value·(1/a) − offset) per edge and axis; each edge's next
    ///   axis is the least crossing, a tie going to the higher axis (`0x936980`).
    /// - The loop (`0x9345C4`..`0x9347A9`) takes the trailing edge when its crossing is at or below the
    ///   leading edge's (or unordered), else the leading edge; it ends when hf is below that crossing
    ///   (`fcompp; test ah, 5; jnp`). Each endpoint of equal value at the crossing toggles its node's bit
    ///   when its parity differs from the edge's (`((value & 1) ^ flag) << axis`, the trailing edge's flag
    ///   0 going up and 1 down, the leading edge's the reverse). On the leading edge a node whose byte is
    ///   then 7 or more is handed over, the sentinel node ending that axis (crossing 2.0); on the
    ///   trailing edge a byte above 8 (the sentinel) ends the axis.
    ///
    /// The castInput's AABB cache (`+0x30`) is NULL on every route the port takes (`0x414BD0` pushes 0 at
    /// `0x414E48`, so `0x415390` passes ESI = 0 at `0x415367`), so the walk runs on the sweep's arrays. The
    /// exe also skips a handle whose bit 0 is set (a marker), which no node is here ([`Self::new`]). A
    /// cursor that would leave an endpoint array, and a walk that cannot end (hf NaN with every axis at
    /// the sentinel), are errors.
    pub fn cast_aabb(&self, from: Vec4, to: Vec4, half: Vec4, per_handle: &mut dyn FnMut(H) -> f32) -> Result<(), String> {
        let axes = &self.axes;
        let box_min = [X, Y, Z].map(|a| st(ld(from[a]) - ld(half[a])));
        let box_max = [X, Y, Z].map(|a| st(ld(from[a]) + ld(half[a])));
        let lo = [X, Y, Z].map(|a| Self::batch_value(box_min[a], self.offset_low[a], self.scale[a]));
        let hi = [X, Y, Z].map(|a| Self::batch_value(box_max[a], self.offset_low[a], self.scale[a]));
        let mut flags = vec![0u8; self.nodes.len()];
        let mut p_lo = [0usize; 3];
        let mut p_hi = [0usize; 3];
        for a in [X, Y, Z] {
            let e = &axes[a];
            let n = e.len();
            let bit = 1u8 << a;
            let at = |i: usize| e.get(i).map(|p| (p.value, usize::from(p.node))).ok_or_else(|| format!("hkp3AxisSweep 0x933F87: the start's walk on axis {a} leaves its {n} endpoints"));
            if lo[a] < e[n >> 1].value {
                let mut i = 1;
                while at(i)?.0 <= lo[a] {
                    flags[at(i)?.1] ^= bit;
                    i += 1;
                }
                p_lo[a] = i;
                while at(i)?.0 <= hi[a] {
                    if at(i)?.0 & 1 == 0 {
                        flags[at(i)?.1] ^= bit;
                    }
                    i += 1;
                }
                p_hi[a] = i;
            } else {
                let mut i = n - 2;
                while at(i)?.0 > hi[a] {
                    flags[at(i)?.1] ^= bit;
                    i = i.checked_sub(1).ok_or_else(|| format!("hkp3AxisSweep 0x934063: the start's walk on axis {a} leaves its endpoints below 0"))?;
                }
                p_hi[a] = i + 1;
                while at(i)?.0 > lo[a] {
                    if at(i)?.0 & 1 == 1 {
                        flags[at(i)?.1] ^= bit;
                    }
                    i = i.checked_sub(1).ok_or_else(|| format!("hkp3AxisSweep 0x9340D0: the start's walk on axis {a} leaves its endpoints below 0"))?;
                }
                p_lo[a] = i + 1;
            }
        }
        let keep = |f: f32, hf: f32| if f > hf { hf } else { f };
        let mut hf = 1.0f32;
        for n in 0..flags.len() {
            if flags[n] == AABB_WALK_INSIDE {
                hf = keep(per_handle(self.handle_of(n as u16)), hf);
            }
        }
        flags[0] = AABB_WALK_SENTINEL;
        let mut inv = [0.0f32; 3];
        let mut off_trail = [0.0f32; 3];
        let mut off_lead = [0.0f32; 3];
        let mut up = [true; 3];
        let mut cur_trail = [0usize; 3];
        let mut cur_lead = [0usize; 3];
        for a in [X, Y, Z] {
            let d = st(ld(to[a]) - ld(from[a]));
            let q = st(ld(d) * ld(self.scale[a]));
            let mag = st(ld(q).abs());
            up[a] = 0.0 < q;
            let (trailing, leading) = if up[a] { (box_min[a], box_max[a]) } else { (box_max[a], box_min[a]) };
            if up[a] {
                cur_trail[a] = p_lo[a];
                cur_lead[a] = p_hi[a];
            } else {
                cur_trail[a] = p_hi[a].checked_sub(1).ok_or("hkp3AxisSweep 0x934356: PHi is endpoint 0")?;
                cur_lead[a] = p_lo[a].checked_sub(1).ok_or("hkp3AxisSweep 0x934356: PLo is endpoint 0")?;
            }
            let b = st((ld(self.offset_low[a]) + ld(trailing)) * ld(self.scale[a]));
            let c = st((ld(self.offset_low[a]) + ld(to[a])) * ld(self.scale[a]));
            if ld(b) * WALK_FLAT > ld(mag) || ld(c) * WALK_FLAT > ld(mag) {
                inv[a] = 0.0;
                off_trail[a] = WALK_FLAT_OFFSET;
                off_lead[a] = WALK_FLAT_OFFSET;
            } else {
                inv[a] = st(1.0 / ld(q));
                off_trail[a] = st(ld(st(ld(b) - ld(self.ray_bias))) * ld(inv[a]));
                let l = st((ld(leading) + ld(self.offset_low[a])) * ld(self.scale[a]));
                off_lead[a] = st(ld(st(ld(l) - ld(self.ray_bias))) * ld(inv[a]));
            }
        }
        let value = |a: usize, i: usize| axes[a].get(i).copied().ok_or_else(|| format!("hkp3AxisSweep 0x934600: the walk on axis {a} leaves its {} endpoints", axes[a].len()));
        let crossing = |a: usize, v: u16, off: &[f32; 3]| st(f64::from(v) * ld(inv[a]) - ld(off[a]));
        let argmin = |t: &[f32; 3]| {
            if !(t[1] > t[0]) {
                if !(t[2] > t[1]) { Z } else { Y }
            } else if !(t[2] > t[0]) {
                Z
            } else {
                X
            }
        };
        let mut t_trail = [0.0f32; 3];
        let mut t_lead = [0.0f32; 3];
        for a in [X, Y, Z] {
            t_trail[a] = crossing(a, value(a, cur_trail[a])?.value, &off_trail);
            t_lead[a] = crossing(a, value(a, cur_lead[a])?.value, &off_lead);
        }
        let mut ax_trail = argmin(&t_trail);
        let mut ax_lead = argmin(&t_lead);
        let step = |a: usize, i: usize, up: bool| if up { i.checked_add(1) } else { i.checked_sub(1) }.ok_or_else(|| format!("hkp3AxisSweep 0x934671: the walk on axis {a} leaves its endpoints below 0"));
        loop {
            let trailing = !(t_trail[ax_trail] > t_lead[ax_lead]);
            let t = if trailing { t_trail[ax_trail] } else { t_lead[ax_lead] };
            if hf < t {
                return Ok(());
            }
            if t_trail.iter().chain(t_lead.iter()).all(|&x| x == WALK_EXHAUSTED) && !(hf < WALK_EXHAUSTED) {
                return Err(format!("hkp3AxisSweep 0x9345C4: every axis is at the sentinel and the earlyOut {hf} is not below it, so the walk does not end"));
            }
            if trailing {
                let a = ax_trail;
                let flag = u8::from(!up[a]);
                let mut ended = false;
                loop {
                    let ep = value(a, cur_trail[a])?;
                    let n = usize::from(ep.node);
                    flags[n] ^= ((ep.value as u8 & 1) ^ flag) << a;
                    if flags[n] > AABB_WALK_SENTINEL {
                        ended = true;
                        break;
                    }
                    cur_trail[a] = step(a, cur_trail[a], up[a])?;
                    if value(a, cur_trail[a])?.value != ep.value {
                        break;
                    }
                }
                t_trail[a] = if ended { WALK_EXHAUSTED } else { crossing(a, value(a, cur_trail[a])?.value, &off_trail) };
                ax_trail = argmin(&t_trail);
            } else {
                let a = ax_lead;
                let flag = u8::from(up[a]);
                let mut ended = false;
                loop {
                    let ep = value(a, cur_lead[a])?;
                    let n = usize::from(ep.node);
                    let toggle = ((ep.value as u8 & 1) ^ flag) << a;
                    flags[n] ^= toggle;
                    if flags[n] >= AABB_WALK_INSIDE && toggle != 0 {
                        if n == 0 {
                            ended = true;
                            break;
                        }
                        hf = keep(per_handle(self.handle_of(ep.node)), hf);
                    }
                    cur_lead[a] = step(a, cur_lead[a], up[a])?;
                    if value(a, cur_lead[a])?.value != ep.value {
                        break;
                    }
                }
                t_lead[a] = if ended { WALK_EXHAUSTED } else { crossing(a, value(a, cur_lead[a])?.value, &off_lead) };
                ax_lead = argmin(&t_lead);
            }
        }
    }

    /// Slot `+0x60` `0x9361A0(aabb, cache)` with its builder `FUN_00935130`: the cache of the nodes
    /// whose box overlaps `aabb` (the size slot `+0x58` `0x9300A0` is (nodes − markers)·24 + 0x24 bytes,
    /// which the vectors here replace).
    ///
    /// - The box's values: lo = [`Self::batch_value`](min, `+0x40`) & 0xFFFE, hi =
    ///   [`Self::batch_value`](max, `+0x50`) | 1 (`0x93626B`..`0x9364AC`, the batch add's rule).
    /// - X (`0x936596`..`0x9365FB`): every endpoint below lo toggles its node, then every min endpoint
    ///   (even value) below hi does: a node is kept when its X range reaches [lo, hi).
    /// - Y and Z (`0x9365FD`..`0x9366BB`): the first endpoint at or above lo and above hi − 1 on each
    ///   axis (`0x92F750`, a lower bound from endpoint 1, bisecting while more than 16 remain), and a
    ///   kept node must pass [`yz_overlap`] against {those two indices, the second less one}
    ///   (`0x936700`..`0x9367C6`); in ascending node order (the bit words, `0x9366E0`..`0x936804`).
    /// - `FUN_00935130`: per axis {0, node 0}, then each kept node's min and max endpoint in that order,
    ///   the 2n quick-sorted by value (`FUN_009369E0`, [`hoare_quicksort`]), then {0xFFFC, node 0}.
    pub fn aabb_cache(&self, min: Vec4, max: Vec4) -> AabbCache {
        let overlap = self.box_overlap(min, max);
        let listed: Vec<usize> = (1..self.nodes.len()).filter(|&n| overlap(n)).collect();
        let axes = [X, Y, Z].map(|a| {
            let (fmin, fmax) = FIELDS[a];
            let mut e = vec![Endpoint { value: 0, node: 0 }];
            for &n in &listed {
                let node = &self.nodes[n];
                e.push(self.axes[a][usize::from(node.index[fmin])]);
                e.push(self.axes[a][usize::from(node.index[fmax])]);
            }
            if e.len() - 1 > 1 {
                let k = e.len() - 1;
                hoare_quicksort(&mut e[1..], &|a: &Endpoint, b: &Endpoint| a.value < b.value, 0, k as i32 - 1);
            }
            e.push(Endpoint { value: CACHE_SENTINEL_MAX, node: 0 });
            e
        });
        AabbCache { axes }
    }

    /// The node test the cache's builder `0x9361A0` and the box query `0x930780` both run on a box: the
    /// values lo = [`Self::batch_value`](min, `+0x40`) & 0xFFFE and hi = [`Self::batch_value`](max,
    /// `+0x50`) | 1; the X toggles from endpoint 1 (every endpoint below lo, then every min endpoint, an
    /// even value, below hi); the Y and Z lower bounds `0x92F750` of lo and hi; then node n passes when its
    /// X bit is set and it passes [`yz_overlap`] against {the two lo bounds, the two hi bounds less one}.
    fn box_overlap(&self, min: Vec4, max: Vec4) -> impl Fn(usize) -> bool + '_ {
        let lo = [X, Y, Z].map(|a| u32::from(Self::batch_value(min[a], self.offset_low[a], self.scale[a]) & 0xFFFE));
        let hi = [X, Y, Z].map(|a| u32::from(Self::batch_value(max[a], self.offset_high[a], self.scale[a]) | 1));
        let mut kept = vec![false; self.nodes.len()];
        let ex = &self.axes[X];
        let mut j = 1;
        while u32::from(ex[j].value) < lo[X] {
            kept[usize::from(ex[j].node)] ^= true;
            j += 1;
        }
        while u32::from(ex[j].value) < hi[X] {
            if ex[j].value & 1 == 0 {
                kept[usize::from(ex[j].node)] ^= true;
            }
            j += 1;
        }
        let lower_bound = |a: usize, v: u32| -> u32 {
            let e = &self.axes[a];
            let first = 1 + e[1..].iter().position(|p| u32::from(p.value) >= v).unwrap_or_else(|| panic!("hkp3AxisSweep 0x92F750: no endpoint at or above {v} on axis {a}"));
            first as u32
        };
        let box_min = lower_bound(Y, lo[Y]) | lower_bound(Z, lo[Z]) << 16;
        let box_max = (lower_bound(Y, hi[Y]) - 1) | (lower_bound(Z, hi[Z]) - 1) << 16;
        move |n: usize| {
            let node = &self.nodes[n];
            kept[n] && (node.max_dword().wrapping_sub(box_min) | box_max.wrapping_sub(node.min_dword())) & PACKED_SIGN_BITS == 0
        }
    }

    /// Slot `+0x40` `0x930780(aabb, out)`, querySingleAabb: the handles of the nodes whose box overlaps
    /// `aabb`, by the same test as [`Self::aabb_cache`]'s ([`Self::box_overlap`],
    /// `0x930811`..`0x930C47`), appended in ascending node index (the bit words in order, each word's bits
    /// from bit 0, `0x930C60`..`0x930DFF`), unsorted. The exe also skips a handle whose bit 0 is set (a
    /// marker, `test bl, 1`), which no node is here ([`Self::new`] refuses markers). Its report walks the
    /// sentinel node 0's bit too, which the X toggles set when hi passes the end sentinel's 0xFFFC; node 0's
    /// handle word `+0xC` is not written by the constructor, so a box that reports it is an error.
    pub fn query_aabb(&self, min: Vec4, max: Vec4) -> Result<Vec<H>, String> {
        let overlap = self.box_overlap(min, max);
        if overlap(0) {
            return Err("hkp3AxisSweep 0x930780: the box reports the sentinel node 0, whose handle word +0xC the constructor leaves unwritten".to_string());
        }
        Ok((1..self.nodes.len()).filter(|&n| overlap(n)).map(|n| self.handle_of(n as u16)).collect())
    }

    /// Slot `+0x18` `FUN_00935790(handles, aabbs, newPairs)`, the batch add (nothing when `aabbs` is
    /// empty, decomp line 76): each object's values min = value(min, `+0x40`) & 0xFFFE and max =
    /// value(max, `+0x50`) | 1 with scale `+0x60` ([`Self::batch_value`], X, Y, Z), then
    /// [`Self::insert_batch`].
    pub fn add_batch(&mut self, objects: &[(H, FloatAabb)]) -> Pairs<H> {
        let values: Vec<(H, [u16; 3], [u16; 3])> = objects
            .iter()
            .map(|(h, aabb)| {
                let lo = [X, Y, Z].map(|a| Self::batch_value(aabb.min[a], self.offset_low[a], self.scale[a]) & 0xFFFE);
                let hi = [X, Y, Z].map(|a| Self::batch_value(aabb.max[a], self.offset_high[a], self.scale[a]) | 1);
                (*h, lo, hi)
            })
            .collect();
        self.insert_batch(&values)
    }

    /// The rest of `FUN_00935790` from the objects' endpoint values: the nodes appended in array order
    /// with ids n0, n0 + 1, …; each object's two endpoints written at the end of each axis; each axis's
    /// new endpoints quick-sorted by value when there are more than one (`FUN_009369E0`,
    /// [`hoare_quicksort`]) and merged into the axis ([`Self::merge`]); then the X sweep
    /// ([`Self::sweep_new`]) over the bits of the new nodes.
    pub(crate) fn insert_batch(&mut self, objects: &[(H, [u16; 3], [u16; 3])]) -> Pairs<H> {
        if objects.is_empty() {
            return Vec::new();
        }
        let n0 = self.nodes.len();
        let old_counts = [0, 1, 2].map(|a| self.axes[a].len());
        for (i, (h, lo, hi)) in objects.iter().enumerate() {
            if self.ids.contains_key(h) {
                panic!("broadphase handle {h:?} is already in the broadphase");
            }
            let id = Self::index16(n0 + i, "node");
            self.nodes.push(Node { index: [0; 6], handle: Some(*h) });
            self.ids.insert(*h, id);
            for axis in [X, Y, Z] {
                self.axes[axis].push(Endpoint { value: lo[axis], node: id });
                self.axes[axis].push(Endpoint { value: hi[axis], node: id });
            }
        }
        let k = 2 * objects.len();
        for axis in [X, Y, Z] {
            if k > 1 {
                let c = old_counts[axis];
                hoare_quicksort(&mut self.axes[axis][c..], &|a: &Endpoint, b: &Endpoint| a.value < b.value, 0, k as i32 - 1);
            }
            self.merge(axis, old_counts[axis]);
        }
        let mut bits = vec![false; self.nodes.len()];
        for b in &mut bits[n0..] {
            *b = true;
        }
        self.sweep_new(&bits)
    }

    /// `FUN_0092F950(nodes, oldCount, newCount, axis, temp)`: the old endpoints copied aside; from index
    /// 1, the old endpoints below the first new one (strictly) stay where they are; then each new
    /// endpoint in order is preceded by every remaining old one whose value is strictly below it, so a
    /// new endpoint lands before equal old ones; when the old run reaches its last endpoint (the
    /// sentinel max) the remaining new ones follow, then the rest of the old ones. Every endpoint
    /// written sets its node's index for that axis and min/max by its value's parity.
    fn merge(&mut self, axis: usize, old_count: usize) {
        let old: Vec<Endpoint> = self.axes[axis][..old_count].to_vec();
        let new: Vec<Endpoint> = self.axes[axis][old_count..].to_vec();
        let last_old = old_count - 1;
        let mut k = 1;
        while old[k].value < new[0].value {
            k += 1;
        }
        let mut w = k;
        let mut ni = 0;
        let put = |bp: &mut Broadphase<H>, w: usize, e: Endpoint| {
            bp.axes[axis][w] = e;
            let f = if e.value & 1 == 0 { FIELDS[axis].0 } else { FIELDS[axis].1 };
            bp.nodes[usize::from(e.node)].index[f] = Self::index16(w, "endpoint");
        };
        if k < last_old {
            'outer: while ni < new.len() {
                while old[k].value < new[ni].value {
                    put(self, w, old[k]);
                    k += 1;
                    w += 1;
                    if last_old <= k {
                        break 'outer;
                    }
                }
                put(self, w, new[ni]);
                w += 1;
                ni += 1;
            }
        }
        while ni < new.len() {
            put(self, w, new[ni]);
            w += 1;
            ni += 1;
        }
        while k <= last_old {
            put(self, w, old[k]);
            k += 1;
            w += 1;
        }
    }

    /// `FUN_00934CF0(newBits, newPairs, 1)`: one ascending pass over the X endpoints from index 1 to
    /// the one before the last, with the lists activeNew and activeOld. At a min endpoint of node n:
    /// a pair (m, n) for every m of activeNew in list order that overlaps n in Y/Z; then an old n joins
    /// activeOld, a new n first pairs (m, n) with every overlapping m of activeOld in list order and
    /// joins activeNew. At a max endpoint n leaves its list: its first occurrence takes the list's last
    /// entry (decomp lines 497–515). Old–old pairs are not emitted.
    fn sweep_new(&self, bits: &[bool]) -> Pairs<H> {
        let arr = &self.axes[X];
        let (mut active_new, mut active_old): (Vec<u16>, Vec<u16>) = (Vec::new(), Vec::new());
        let mut out = Vec::new();
        for e in &arr[1..arr.len() - 1] {
            let n = e.node;
            let is_new = bits[usize::from(n)];
            if e.value & 1 == 0 {
                let node = &self.nodes[usize::from(n)];
                for &m in &active_new {
                    if yz_overlap(&self.nodes[usize::from(m)], node) {
                        out.push((self.handle_of(m), self.handle_of(n)));
                    }
                }
                if !is_new {
                    active_old.push(n);
                } else {
                    for &m in &active_old {
                        if yz_overlap(&self.nodes[usize::from(m)], node) {
                            out.push((self.handle_of(m), self.handle_of(n)));
                        }
                    }
                    active_new.push(n);
                }
            } else {
                let list = if is_new { &mut active_new } else { &mut active_old };
                let i = list.iter().position(|&m| m == n).unwrap_or_else(|| panic!("FUN_00934CF0: node {n}'s max endpoint without its min in the active list (the exe writes index -1)"));
                list.swap_remove(i);
            }
        }
        out
    }
}

#[cfg(test)]
impl<H: Copy + Eq + Hash + Ord + std::fmt::Debug> Broadphase<H> {
    /// A broadphase in a captured state, for the gates: the fields `+0x20`..`+0x9C` as eight four-lane words
    /// rows (`+0x20` world min, `+0x30` world max, `+0x40`, `+0x50`, `+0x60`, `+0x70`, `+0x80`, `+0x90`), the
    /// nodes (node 0 the sentinel, without a handle) and the three endpoint arrays; each handle's id is its
    /// node's index.
    pub(crate) fn from_parts(fields: [[u32; 4]; 8], nodes: Vec<Node<H>>, axes: [Vec<Endpoint>; 3]) -> Broadphase<H> {
        let v = |k: usize| fields[k].map(f32::from_bits);
        let mut ids = HashMap::new();
        for (i, n) in nodes.iter().enumerate() {
            if let Some(h) = n.handle {
                ids.insert(h, Self::index16(i, "node"));
            }
        }
        Broadphase {
            aabb_min: v(0),
            aabb_max: v(1),
            offset_low: v(2),
            offset_high: v(3),
            scale: v(4),
            offset_low32: v(5),
            offset_high32: v(6),
            scale32: v(7),
            // `+0xDC`: the constructor's, which the captures hold
            // (`world_cast_gate_n12::the_constructors_ray_bias_is_the_captured_word`).
            ray_bias: ctor_ray_bias(),
            nodes,
            axes,
            ids,
        }
    }
}

/// removeDuplicates `FUN_008CD850(newPairs, delPairs)` (`n6/d_8cd850.s`; the body behind the SecuROM
/// split at `0x8CD88A` is `0x8CD890`..`0x8CD95B`, whose stolen instruction is `xor ecx, ecx` and which
/// resumes at `0x8CD892`). Equal pairs are equal as (a, b) or as (b, a). No path reorders a pair or
/// swaps a and b.
///
/// When the shorter list holds fewer than 32 pairs (`0x8CD86D`): each del pair in order cancels the
/// first equal new pair, which is removed with the rest shifted down, and is dropped; an unmatched del
/// pair is kept, the kept ones compacted in order. Duplicate new pairs survive.
///
/// Otherwise (`0x8CD95C`..`0x8CDB45`) a map keyed by (min(a, b), max(a, b)): each new pair i in order,
/// when its key is in the map, adds 1 to the 64-bit value (`add; adc`) and is zeroed; else it inserts
/// (i << 8) | 1. Each del pair in order, when its key is in the map: a count byte above 1 is
/// decremented (64-bit); else the key is removed and new pair (value_lo >> 8) zeroed; the del pair is
/// dropped; an unmatched one is kept. Then the new pairs not zeroed are compacted in order.
pub fn remove_duplicates<H: Copy + Eq + Hash + Ord>(new: &mut Vec<(H, H)>, del: &mut Vec<(H, H)>) {
    let equal = |p: &(H, H), q: &(H, H)| (p.0 == q.0 && p.1 == q.1) || (p.1 == q.0 && p.0 == q.1);
    if new.len().min(del.len()) < REMOVE_DUPLICATES_LINEAR_LIMIT {
        let mut kept = Vec::new();
        for d in del.iter() {
            match new.iter().position(|p| equal(p, d)) {
                Some(k) => {
                    new.remove(k);
                }
                None => kept.push(*d),
            }
        }
        *del = kept;
        return;
    }
    let key = |p: &(H, H)| if p.0 <= p.1 { (p.0, p.1) } else { (p.1, p.0) };
    let mut map: HashMap<(H, H), u64> = HashMap::new();
    let mut zeroed = vec![false; new.len()];
    for (i, p) in new.iter().enumerate() {
        match map.get_mut(&key(p)) {
            Some(v) => {
                *v = v.wrapping_add(1);
                zeroed[i] = true;
            }
            None => {
                let value = i64::from(((i as i32) << INDEX_SHIFT) | 1) as u64;
                map.insert(key(p), value);
            }
        }
    }
    let mut kept = Vec::new();
    for d in del.iter() {
        let k = key(d);
        match map.get(&k).copied() {
            None => kept.push(*d),
            Some(v) if v & COUNT_MASK > 1 => {
                map.insert(k, v.wrapping_sub(1));
            }
            Some(v) => {
                map.remove(&k);
                let index = ((v as u32) >> INDEX_SHIFT) as usize;
                *zeroed.get_mut(index).unwrap_or_else(|| panic!("FUN_008CD850: map value {v:#x} names new pair {index} past the {} new pairs", new.len())) = true;
            }
        }
    }
    *del = kept;
    let mut i = 0;
    new.retain(|_| {
        let keep = !zeroed[i];
        i += 1;
        keep
    });
}

/// `FUN_008F7220(pairs)`, the deferral finish's order of one list: each pair swapped to (lower uid,
/// higher uid) when uid(a) > uid(b) (signed, entity `+0xC0`; `0x8F7275`..`0x8F7282`), then, with more
/// than one pair, `FUN_008F8360(pairs, 0, n − 1, 0x8F6AF0)` ([`hoare_quicksort`]) with the comparator
/// `0x8F6AF0`: p < q when uid(p.a) < uid(q.a), or the uids of a are equal and uid(p.b) < uid(q.b).
pub fn sort_deferred_pairs<H: Copy>(pairs: &mut [(H, H)], uid: impl Fn(H) -> i32) {
    for p in pairs.iter_mut() {
        if uid(p.1) < uid(p.0) {
            *p = (p.1, p.0);
        }
    }
    if pairs.len() > 1 {
        let less = |p: &(H, H), q: &(H, H)| {
            let (pa, qa) = (uid(p.0), uid(q.0));
            pa < qa || (pa == qa && uid(p.1) < uid(q.1))
        };
        let hi = pairs.len() as i32 - 1;
        hoare_quicksort(pairs, &less, 0, hi);
    }
}

/// The simulation finish's treatment of the deferred lists (`FUN_008F7B60` `0x8F7C43`..`0x8F7C8B`):
/// removeDuplicates(adds `sim + 0x6C`, removes `sim + 0xA8`), then [`sort_deferred_pairs`] on the adds
/// and on the removes. The finish then creates the adds' agents in order and applies the removes.
pub fn finish_deferred<H: Copy + Eq + Hash + Ord>(adds: &mut Vec<(H, H)>, removes: &mut Vec<(H, H)>, uid: impl Fn(H) -> i32) {
    remove_duplicates(adds, removes);
    sort_deferred_pairs(adds, &uid);
    sort_deferred_pairs(removes, &uid);
}

/// Lane p2_physics_5: the exe's own bytes (`tests/fn_vectors/<va>.vec`) against the port's private items of this file.
#[cfg(test)]
mod fn_vectors_p2_physics_5 {
    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};

    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    fn half(b: &[u8], off: usize) -> u16 {
        u16::from_le_bytes([b[off], b[off + 1]])
    }

    /// `0x9304A0` (`FUN_009304a0`), `Broadphase::insert_endpoints`: the object's array (`+0` data, `+4` count) holds the
    /// endpoints `{u16 value, u16 node}` from element 0 (the sentinel) up. The exe appends two endpoints of one node, the
    /// hi value's first (`while hi <= value` moves the old elements up two), then the lo value's (`while lo < value` moves
    /// them up one); the outputs are the lo endpoint's index then the hi endpoint's. The port's item is
    /// `Broadphase::insert_endpoints` (`broadphase.rs:39`), which runs the same two loops on the axis array. The
    /// capacity-growth call `0x88CEA0` is not run (the spec's capacity is never below count + 2). Every element and both
    /// indices are compared bit for bit.
    #[test]
    fn fn_009304a0_insert_endpoints() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/009304a0.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x009304a0"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert_eq!(v.cases.len(), 303);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let this = &c.inputs[0];
            let count = word(this, 4) as usize;
            let node = word(&c.inputs[2], 0) as u16;
            let lo = word(&c.inputs[3], 0) as u16;
            let hi = word(&c.inputs[4], 0) as u16;
            let mut bp = Broadphase::<usize>::new([0.0; 4], [1.0; 4], 0, &Aabb32Info::from_world_aabb([0.0; 4], [1.0; 4]));
            bp.axes[0] = (0..count).map(|i| Endpoint { value: half(this, 0x10 + 4 * i), node: half(this, 0x12 + 4 * i) }).collect();
            let (got_lo, got_hi) = bp.insert_endpoints(0, node, lo, hi);
            let out = &c.outputs[0];
            assert_eq!(word(out, 4) as usize, count + 2, "case {} the exe's count is count + 2", c.index);
            let exe: Vec<(u16, u16)> = (0..count + 2).map(|i| (half(out, 0x10 + 4 * i), half(out, 0x12 + 4 * i))).collect();
            let got: Vec<(u16, u16)> = bp.axes[0].iter().map(|e| (e.value, e.node)).collect();
            assert_eq!(got, exe, "case {} the endpoints after the insert (count {count}, lo {lo}, hi {hi})", c.index);
            assert_eq!(got_lo, half(&c.outputs[1], 0), "case {} the lo endpoint's index", c.index);
            assert_eq!(got_hi, half(&c.outputs[2], 0), "case {} the hi endpoint's index", c.index);
        }
    }

    /// `0x9304A0` again with the growth branch run (review, p2_physics_5): the spec `009304a0_grow.yaml` gives the array a
    /// capacity of 4..14 (the bit-31 "not owned" flag set) and a count of 3..12, so `count + 2 > capacity` takes the call
    /// `0x88CEA0` (TlsGetValue, the bump allocator, memcpy) and the new array is at `[this+0]` afterwards. The test reads the
    /// exe's elements from where its data pointer points (the object's own array, or the bump block `0x0C000000` captured
    /// in the fourth output) and compares them, the count and both indices with the port's `insert_endpoints` on the same
    /// input; the port's array is a `Vec` and has no capacity word, so the capacity (`+0x8`) is not compared.
    #[test]
    fn fn_009304a0_insert_endpoints_grow_branch() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/009304a0_grow.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x009304a0"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert_eq!(v.cases.len(), 302);
        let (mut grew, mut stayed) = (0, 0);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let this = &c.inputs[0];
            let count = word(this, 4) as usize;
            let cap = word(this, 8) & 0x3FFF_FFFF;
            let node = word(&c.inputs[2], 0) as u16;
            let lo = word(&c.inputs[3], 0) as u16;
            let hi = word(&c.inputs[4], 0) as u16;
            let mut bp = Broadphase::<usize>::new([0.0; 4], [1.0; 4], 0, &Aabb32Info::from_world_aabb([0.0; 4], [1.0; 4]));
            bp.axes[0] = (0..count).map(|i| Endpoint { value: half(this, 0x10 + 4 * i), node: half(this, 0x12 + 4 * i) }).collect();
            let (got_lo, got_hi) = bp.insert_endpoints(0, node, lo, hi);
            let out = &c.outputs[0];
            let data = word(out, 0);
            let block: &[u8] = if data == 0x0C00_0000 {
                grew += 1;
                assert!((cap as usize) < count + 2, "case {} the exe grew with capacity {cap} and count {count}", c.index);
                &c.outputs[3]
            } else {
                stayed += 1;
                assert!(cap as usize >= count + 2, "case {} the exe did not grow with capacity {cap} and count {count}", c.index);
                assert_eq!(data, 0x0E00_0110, "case {} the data pointer stays inside the object", c.index);
                &out[0x10..]
            };
            assert_eq!(word(out, 4) as usize, count + 2, "case {} the exe's count is count + 2", c.index);
            let exe: Vec<(u16, u16)> = (0..count + 2).map(|i| (half(block, 4 * i), half(block, 4 * i + 2))).collect();
            let got: Vec<(u16, u16)> = bp.axes[0].iter().map(|e| (e.value, e.node)).collect();
            assert_eq!(got, exe, "case {} the endpoints after the insert (count {count}, capacity {cap}, lo {lo}, hi {hi})", c.index);
            assert_eq!(got_lo, half(&c.outputs[1], 0), "case {} the lo endpoint's index", c.index);
            assert_eq!(got_hi, half(&c.outputs[2], 0), "case {} the hi endpoint's index", c.index);
        }
        assert!(grew > 0 && stayed > 0, "both branches are reached: grew {grew}, stayed {stayed}");
    }

    /// `0x935630` (`FUN_00935630`) with the constructor `0x9347E0` it calls, against `Broadphase::new` (review, p2_physics_5).
    /// The exe's factory allocates the 0xE0-byte object through TlsGetValue and the bump allocator `0x88CB70`, the constructor
    /// fills it, and `0x88CEA0` allocates the arrays (all run from the image: `00935630.yaml`, numMarkers 0 or 1, for which
    /// neither `0x88CF20` nor `0x88CD90` is reached). Compared with the port: the AABB (`+0x20`, `+0x30`, four lanes each),
    /// the ray bias `+0xDC`, the markers `+0xD0`, the node count and node 0's six index words, and each axis's count and
    /// its two endpoints. NOT compared: `+0x40`..`+0x9F` (the port's `new` then runs the 32-bit info, the world
    /// constructor's slot `+0x68` call at `0x8D9754`, which overwrites them; the constructor's own words there are zeros),
    /// the vtable and tag words, and the arrays' capacities (the port's arrays are `Vec`s).
    #[test]
    fn fn_00935630_factory_and_constructor_without_the_32bit_slots() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/00935630.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x00935630"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert_eq!(v.cases.len(), 22);
        let vec4 = |b: &[u8]| -> [f32; 4] { [0, 4, 8, 12].map(|o| f32::from_bits(word(b, o))) };
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let (min, max, markers) = (vec4(&c.inputs[0]), vec4(&c.inputs[1]), word(&c.inputs[2], 0) as i32);
            let bp = Broadphase::<usize>::new(min, max, markers, &Aabb32Info::from_world_aabb(min, max));
            let obj = &c.outputs[1];
            assert_eq!(c.outputs[0], [0, 0, 0, 0x0C], "case {} the factory returns the first bump block", c.index);
            assert_eq!(bp.aabb_min.map(f32::to_bits), [0, 4, 8, 12].map(|o| word(obj, 0x20 + o)), "case {} min +0x20", c.index);
            assert_eq!(bp.aabb_max.map(f32::to_bits), [0, 4, 8, 12].map(|o| word(obj, 0x30 + o)), "case {} max +0x30", c.index);
            assert_eq!(bp.ray_bias.to_bits(), word(obj, 0xDC), "case {} the ray bias +0xDC", c.index);
            assert_eq!(word(obj, 0xD0), 0, "case {} the markers +0xD0", c.index);
            assert_eq!(bp.nodes().len(), word(obj, 0xA4) as usize, "case {} the node count +0xA4", c.index);
            let node0: [u16; 6] = [0, 1, 2, 3, 4, 5].map(|j| half(&c.outputs[2], 2 * j));
            assert_eq!(bp.nodes()[0].index, node0, "case {} node 0's index words", c.index);
            for (axis, (count_at, block)) in [(0xB0, 3), (0xBC, 4), (0xC8, 5)].into_iter().enumerate() {
                assert_eq!(bp.axis(axis).len(), word(obj, count_at) as usize, "case {} axis {axis} endpoint count", c.index);
                let exe: Vec<(u16, u16)> = (0..2).map(|i| (half(&c.outputs[block], 4 * i), half(&c.outputs[block], 4 * i + 2))).collect();
                let got: Vec<(u16, u16)> = bp.axis(axis).iter().map(|e| (e.value, e.node)).collect();
                assert_eq!(got, exe, "case {} axis {axis} endpoints", c.index);
            }
        }
    }

    /// `0x92F360` (`FUN_0092f360`), `Broadphase::renumber_after_insert`: every node below n (the first n of the nodes) has
    /// each of its six axis indices raised by the new node's pair: `(new_min - 1 - k) >> 31` and `(new_max - 2 - k) >> 31`,
    /// 32-bit logical shifts, with the 16-bit decrements as the code does them. The port's word j is the exe's word at
    /// byte 2j (MIN_Y, MIN_Z, MAX_Y, MAX_Z, MIN_X, MAX_X). The port's item is `Broadphase::renumber_after_insert`
    /// (`broadphase.rs:621`), which reads the new node as `nodes[n]`; the spec's new node is that record. Every node word
    /// of the nodes below n is compared bit for bit.
    #[test]
    fn fn_0092f360_renumber_after_insert() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/0092f360.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x0092f360"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert_eq!(v.cases.len(), 305);
        let node_words = |b: &[u8], k: usize| -> [u16; 6] { [0, 1, 2, 3, 4, 5].map(|j| half(b, 16 * k + 2 * j)) };
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let n = word(&c.inputs[1], 0) as usize;
            let mut bp = Broadphase::<usize>::new([0.0; 4], [1.0; 4], 0, &Aabb32Info::from_world_aabb([0.0; 4], [1.0; 4]));
            bp.nodes = (0..n)
                .map(|k| Node { index: node_words(&c.inputs[0], k), handle: None })
                .chain(std::iter::once(Node { index: node_words(&c.inputs[2], 0), handle: None }))
                .collect();
            bp.renumber_after_insert(n);
            for k in 0..n {
                assert_eq!(bp.nodes[k].index, node_words(&c.outputs[0], k), "case {} node {k} after the renumber (n {n})", c.index);
            }
        }
    }

    /// `0x92F950` (`FUN_0092f950`), `Broadphase::merge`: the old endpoints (the first `old_count` of the axis) and the new
    /// ones (the rest) become one sorted run: old ones strictly below the first new value stay, each new one lands before
    /// the remaining old ones that are strictly below it, the rest follow; each endpoint written sets its node's index
    /// word for its value's parity and axis. The spec's old count is 8 with the sentinel max at index 7 (the walk's stop).
    /// The port's item is `Broadphase::merge` (`broadphase.rs:1242`). Every endpoint and every node word of nodes 0..7
    /// is compared bit for bit.
    #[test]
    fn fn_0092f950_merge() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/0092f950.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x0092f950"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert_eq!(v.cases.len(), 305);
        let node_words = |b: &[u8], k: usize| -> [u16; 6] { [0, 1, 2, 3, 4, 5].map(|j| half(b, 16 * k + 2 * j)) };
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let this = &c.inputs[0];
            let old_count = word(&c.inputs[2], 0) as usize;
            let new_count = word(&c.inputs[3], 0) as usize;
            let axis = word(&c.inputs[4], 0) as usize;
            let mut bp = Broadphase::<usize>::new([0.0; 4], [1.0; 4], 0, &Aabb32Info::from_world_aabb([0.0; 4], [1.0; 4]));
            bp.nodes = (0..8).map(|k| Node { index: node_words(&c.inputs[1], k), handle: None }).collect();
            bp.axes[axis] = (0..old_count + new_count)
                .map(|i| Endpoint { value: half(this, 0x10 + 4 * i), node: half(this, 0x12 + 4 * i) })
                .collect();
            bp.merge(axis, old_count);
            let out = &c.outputs[0];
            let exe: Vec<(u16, u16)> = (0..old_count + new_count).map(|i| (half(out, 0x10 + 4 * i), half(out, 0x12 + 4 * i))).collect();
            let got: Vec<(u16, u16)> = bp.axes[axis].iter().map(|e| (e.value, e.node)).collect();
            assert_eq!(got, exe, "case {} the axis after the merge (old {old_count}, new {new_count}, axis {axis})", c.index);
            for k in 0..8 {
                assert_eq!(bp.nodes[k].index, node_words(&c.outputs[1], k), "case {} node {k} after the merge", c.index);
            }
        }
    }
}

#[cfg(test)]
mod fn_vectors {
    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// The image the vectors were recorded from (`game-files/canonical/dumps/mercs2_unpacked.exe`).
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// `0x92FB40` (x_overlap_bits, `Broadphase::x_overlap_bits`): the exe's no-marker path. The exe's bitfield
    /// (the 16-byte block the spec gives, zeroed first) is compared with the port's bits for nodes 0..6 and with zero for
    /// the rest of the block; every returned row is compared. The exe's marker branch (this +0xD0 != 0) is not run: the one
    /// world creator (`0x413310`, from `0x402E9A`) builds the cinfo with the default constructor `0x8E2DA0`, which writes
    /// cinfo +0x6C (numMarkers) = 0 at `0x8E2E07` and nothing changes it before `0x8D8C70` hands it to the broadphase
    /// factory (`0x935630` -> `0x9347E0`), whose marker count for numMarkers 0 is 2^0 - 1 = 0 (`0x934855`..`0x934889`,
    /// `0x934B16`..`0x934B27` store it at +0xD0). The other caller of the world constructor, `0x9537C0`, has no reference
    /// to it in the image. The node is the port's node 1, whose X endpoint indices are the
    /// node's min and max; the endpoint array is the spec's eight entries (value at +0, node at +2).
    #[test]
    fn fn_0092fb40_x_overlap_bits() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/92fb40.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x0092fb40"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        let ok: Vec<_> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!((ok.len(), v.cases.len()), (42, 42), "every row returns");
        let word = |b: &[u8], at: usize| u32::from_le_bytes(b[at..at + 4].try_into().expect("four bytes"));
        let (mut with_bits, mut without_bits) = (0, 0);
        for c in ok {
            // The inputs in declaration order: this, count, min_value, node, excluded, bits (the out buffer), endpoints.
            assert_eq!(c.inputs.len(), 7, "case {}: the spec's seven arguments", c.index);
            let (node, endpoints) = (&c.inputs[3], &c.inputs[6]);
            assert_eq!(word(&c.inputs[1], 0), 6, "case {}: the count the exe was run with", c.index);
            let node_word = word(node, 8);
            let (min, max) = ((node_word & 0xFFFF) as u16, (node_word >> 16) as u16);
            let mut index = [0u16; 6];
            index[MIN_X] = min;
            index[MAX_X] = max;
            let nodes: Vec<Node<u32>> = (0..6).map(|i| Node { index: if i == 1 { index } else { [0; 6] }, handle: None }).collect();
            let entries: Vec<Endpoint> = (0..8).map(|k| Endpoint { value: word(endpoints, 4 * k) as u16, node: (word(endpoints, 4 * k) >> 16) as u16 }).collect();
            let bp = Broadphase::<u32>::from_parts([[0; 4]; 8], nodes, [entries, Vec::new(), Vec::new()]);
            let port = bp.x_overlap_bits(1);
            let out = &c.outputs[0];
            let mut any = false;
            for i in 0..128 {
                let exe_bit = (word(out, 4 * (i / 32)) >> (i % 32)) & 1 == 1;
                let port_bit = port.get(i).copied().unwrap_or(false);
                assert_eq!(port_bit, exe_bit, "case {}: the bit of node {i} (min {min}, max {max})", c.index);
                any |= exe_bit;
            }
            if any {
                with_bits += 1;
            } else {
                without_bits += 1;
            }
        }
        assert!(with_bits > 0 && without_bits > 0, "rows with set bits ({with_bits}) and without ({without_bits}) both occur");
    }
}
