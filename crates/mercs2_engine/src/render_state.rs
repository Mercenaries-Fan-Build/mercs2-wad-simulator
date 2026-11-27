//! Per-object render state, the engine's per-segment draw gate, and the distance LOD and fade that
//! set it each frame
//! ([`distance_spec.md` §B](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/render_distance/distance_spec.md)).
//!
//! The retail gate lives in `FUN_004722a0` / `FUN_00472a50` (the second is the main pass; the first
//! is the blob-shadow pass). Per SEGM record, stride 4, in the array at `M+0x50` where
//! `M = *(OBJ+0x1e0)`:
//!
//! ```text
//! draw(seg) iff renderable[seg.seg_id] != 0                              // (1) geometry exists
//!             && (OBJ.view_state@0x352 & seg.lod_mask@+3) != 0           // (2) LOD-rung overlap
//!             && (seg.node@+0 < 0 || OBJ.node_enable@0x2a0[seg.node])    // (3) destruction SHOW/Hide
//! ```
//!
//! Clause (2) is an **ANY-bit** overlap (`& != 0`), verified in the live image. Clause (3) is the
//! destruction state machine's SHOW/Hide table. **They are orthogonal axes** — LOD rung × destruction
//! state — not the same mechanism, and clause (3) is what hides a wreck.
//!
//! `view_state` is recomputed every frame from the object's distance metric: the selector `0x477240`
//! (through island `0x45F3E3` to `0x47724E`) and its rung function `0x470740` ([`select`]), the metric
//! [`metric_box`] / [`metric_sphere`], the fade `0x477490` ([`fade`], [`record_alphas`]).
//!
//! See `docs/modernization/model_render_gate_spec.md`.

/// Per-object, per-frame render state. Lives on the ENTITY, never on the model — two instances of the
/// same model must be able to sit at different LOD rungs and different damage states.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RenderState {
    /// The LOD rung `n` this object is at (`B+0x354`).
    pub lod: u8,
    /// `OBJ+0x352`: the bitmask of rungs currently accepted. Clause (2).
    pub view_state: u8,
    /// `OBJ+0x2a0`: one byte per HIER node, written by the destruction state machine. Clause (3).
    /// Empty means "no table" — every node passes, matching a null pointer at `+0x2a0`.
    pub node_enable: Vec<bool>,
}

impl RenderState {
    /// An object with no destruction machine sitting at LOD rung 0 — the pristine close-up default.
    pub fn rung0(node_count: usize) -> RenderState {
        RenderState { lod: 0, view_state: 0x01, node_enable: vec![true; node_count] }
    }

    /// Clause (3): a segment's node must be enabled. A negative node means "no node" → always visible
    /// (`*psVar1 < 0 ||` in the decomp). An empty table means no table → always visible.
    pub fn node_visible(&self, node: i16) -> bool {
        if node < 0 || self.node_enable.is_empty() {
            return true;
        }
        // Out of range reads as visible rather than panicking: retail indexes unchecked, and a model
        // whose SEGM references a node past the table is a data bug, not a reason to drop geometry.
        self.node_enable.get(node as usize).copied().unwrap_or(true)
    }

    /// Clauses (2) AND (3) — the whole gate, minus clause (1) which is "the group exists at all".
    pub fn segment_visible(&self, lod_mask: u8, node: i16) -> bool {
        (self.view_state & lod_mask) != 0 && self.node_visible(node)
    }
}

/// `[0xB9854C]`: the rung function's ratio floor.
const RATIO_FLOOR: f32 = f32::from_bits(0x3E4C_CCCD);
/// `[0xBEA9BC]`: the box metric's seed, 65535.
const BOX_METRIC_SEED: f32 = 65535.0;

/// What `0x470740` and the selector write into an object's per-view block `B(v) = ro + 0x24·v`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewLod {
    /// `B+0x34C`: `1 << r`.
    pub this_rung: u16,
    /// `B+0x34E`: `1 << (r − 1)`, or 0 at the bottom rung.
    pub finer_rung: u16,
    /// `B+0x350`: `1 << (r + 1)`.
    pub coarser_rung: u16,
    /// `B+0x352`: the view state, the three terms or only `B+0x34C`.
    pub view_state: u16,
    /// `B+0x354`: the rung, sign-extended.
    pub rung: i8,
    /// `B+0x358`: how far into the rung the metric is (`x − 2^(r−1)`), 0 at the bottom rung.
    pub frac: f32,
}

/// `0x470740`: the rung and the fraction from the metric, the slot's LOD factor `k` (`S+0xE70`) and
/// the model's rung count `M+0x7C`, minLOD `M+0x80` and LOD unit `M+0x84`. Scalar SSE f32.
pub fn rung(metric: f32, k: f32, rung_count: i32, min_lod: i32, unit: f32) -> (i8, f32) {
    let x = metric / (unit * k);
    // comiss x, 0.2; ja keeps x (a NaN takes the floor).
    let x = if x > RATIO_FLOOR { x } else { RATIO_FLOOR };
    // shr eax, 0x17; sub al, 0x7e: the exponent byte less 126, as a signed byte.
    let r = (((x.to_bits() >> 23) as u8).wrapping_sub(0x7E)) as i8 as i32;
    let r = if r < min_lod {
        min_lod
    } else if r > rung_count - 1 {
        rung_count - 1
    } else {
        r
    };
    // Stored to a byte and read back with movsx.
    let r = r as u8 as i8;
    if i32::from(r) == min_lod {
        return (r, 0.0);
    }
    // cvtsi2ss of 1 << (r − 1), 32-bit.
    let p = (1u32.wrapping_shl((i32::from(r) - 1) as u32)) as i32 as f32;
    (r, x - p)
}

/// The selector after the metric (`0x4773BB`–`0x477475`): the per-view block from the rung.
/// `spread` is the object's flag `ro+0x12` bit 9, a copy of the model's `M+0x18` bit 9 (INFO
/// header `+0x1C`, OR'd into `ro+0x10` by the ctor `0x472127`).
pub fn select(metric: f32, k: f32, rung_count: i32, min_lod: i32, unit: f32, spread: bool) -> ViewLod {
    let (r, frac) = rung(metric, k, rung_count, min_lod, unit);
    let sh = |n: i32| (1u32.wrapping_shl(n as u32)) as u16;
    let r32 = i32::from(r);
    let this_rung = sh(r32);
    let coarser_rung = sh(r32 + 1);
    let finer_rung = if r32 > min_lod { sh(r32 - 1) } else { 0 };
    let view_state = if spread { finer_rung | this_rung | coarser_rung } else { this_rung };
    ViewLod { this_rung, finer_rung, coarser_rung, view_state, rung: r, frac }
}

/// One D3DX row-by-column product as D3DX9_36 sums it: `(a0·b0 + a1·b1) + (a2·b2 + a3·b3)` in f32.
fn pdot(a: [f32; 4], b: [f32; 4]) -> f32 {
    let p = [a[0] * b[0], a[1] * b[1], a[2] * b[2], a[3] * b[3]];
    (p[0] + p[1]) + (p[2] + p[3])
}

/// `D3DXMatrixMultiply` (import `[0xB0562C]`) of two row-major matrices, pairwise sums.
fn d3dx_multiply(a: &[f32; 16], b: &[f32; 16]) -> [f32; 16] {
    let mut out = [0.0f32; 16];
    for i in 0..4 {
        for j in 0..4 {
            out[4 * i + j] = pdot([a[4 * i], a[4 * i + 1], a[4 * i + 2], a[4 * i + 3]], [b[j], b[4 + j], b[8 + j], b[12 + j]]);
        }
    }
    out
}

/// The box metric (`0x477352`–`0x477377`, `0x476D60`): the object's world matrix `ro+0x300` times the
/// slot's view `S+0xAA0` (both D3D row-major), then the smallest view-space z of the eight corners of
/// the object's box `ro+0x94..+0xA8` (`D3DXVec4Transform`, w = 1), seeded with 65535.
pub fn metric_box(world: &[f32; 16], view: &[f32; 16], lo: [f32; 3], hi: [f32; 3]) -> f32 {
    let m = d3dx_multiply(world, view);
    let mut best = BOX_METRIC_SEED;
    for x in [lo[0], hi[0]] {
        for y in [lo[1], hi[1]] {
            for z in [lo[2], hi[2]] {
                let d = pdot([x, y, z, 1.0], [m[2], m[6], m[10], m[14]]);
                // comiss z, best; ja keeps best.
                if !(d > best) {
                    best = d;
                }
            }
        }
    }
    best
}

/// The sphere metric (`0x4772C4`–`0x477347`), for an object with `ro+0x12` bit 13 (a tree entity,
/// set only at `0x4A3058`): the f32 distance from the eye `rec+0x40` to `ro+0x330`, summed
/// `(dz² + dy²) + dx²`, the root taken by x87 `fsqrt` and stored as f32.
pub fn metric_sphere(eye: [f32; 3], pos: [f32; 3]) -> f32 {
    let d = [eye[0] - pos[0], eye[1] - pos[1], eye[2] - pos[2]];
    let s = (d[2] * d[2] + d[1] * d[1]) + d[0] * d[0];
    (f64::from(s).sqrt()) as f32
}

/// The comiss ladder of `0x477490` / `0x472A50`: `0 > v` → 0, `v > 1` → 1, else `v` (a NaN stays).
fn clamp01(v: f32) -> f32 {
    if 0.0 > v {
        0.0
    } else if v > 1.0 {
        1.0
    } else {
        v
    }
}

/// The distance fade `B+0x364` (`0x477537`–`0x47756D`): `t = (metric − ro+0x1B0) / ro+0x1B4`; with
/// `ro+0x10` bit 7 (`smooth`) `clamp(1 − t)`, without it 0 when `1 > 1 − t`, else 1.
pub fn fade(metric: f32, start: f32, range: f32, smooth: bool) -> f32 {
    let t = (metric - start) / range;
    let v = 1.0 - t;
    if smooth {
        clamp01(v)
    } else if 1.0 > v {
        0.0
    } else {
        1.0
    }
}

/// The alphas of the three instance-alpha records of a view (`0x4774C3`–`0x477763`): `a = clamp(frac ·
/// M+0x88)`, `b = clamp((1 − frac) · M+0x88)`; the record `B+0x35E` (rows only at rung r+1) gets
/// `(1 − b) · ro+0x19C · fade`, `B+0x35C` (rows only at rung r−1) `(1 − a) · ro+0x19C · fade`, and
/// `B+0x360` (every other row) `ro+0x19C · fade`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RecordAlphas {
    pub coarser: f32,
    pub finer: f32,
    pub shared: f32,
}

pub fn record_alphas(frac: f32, sharpness: f32, alpha: f32, fade: f32) -> RecordAlphas {
    let a = clamp01(frac * sharpness);
    let b = clamp01((1.0 - frac) * sharpness);
    RecordAlphas { coarser: ((1.0 - b) * alpha) * fade, finer: ((1.0 - a) * alpha) * fade, shared: alpha * fade }
}

/// The records, in the order the shader's `overlay.yzw` holds their alphas.
pub const RECORD_SHARED: u32 = 0;
pub const RECORD_FINER: u32 = 1;
pub const RECORD_COARSER: u32 = 2;

impl RecordAlphas {
    /// The alphas as `[shared, finer, coarser]`.
    pub fn array(&self) -> [f32; 3] {
        [self.shared, self.finer, self.coarser]
    }
}

/// Which record a SEGM row draws with (`0x477860`): its mask against the view state is only rung
/// r+1 → the coarser record; only rung r−1 (when there is one) → the finer record; else the shared.
pub fn row_record(lod: &ViewLod, lod_mask: u8) -> u32 {
    let mm = lod.view_state & u16::from(lod_mask);
    if mm == lod.coarser_rung {
        RECORD_COARSER
    } else if lod.finer_rung != 0 && mm == lod.finer_rung {
        RECORD_FINER
    } else {
        RECORD_SHARED
    }
}

/// `[0xBB3B5C]` 0.85 and `[0xDFDCB4]` 0.98: where an object's fade starts and ends, as fractions of
/// its wake radius less its radius.
const FADE_START: f32 = f32::from_bits(0x3F59_999A);
const FADE_END: f32 = f32::from_bits(0x3F7A_E148);

/// The fade range `ro+0x1B0` / `ro+0x1B4` from `first` (the wake radius, or what `FUN_00665DC0` gives
/// at realisation) and the object's radius `ro+0x90`: `D = first − radius`, start `f32(D · 0.85)`,
/// range `f32(f32(D · 0.98) − start)` (`0x466AC7`–`0x466B03`, `0x669854`–`0x66989A`).
pub fn fade_range(first: f32, radius: f32) -> (f32, f32) {
    let d = first - radius;
    let start = d * FADE_START;
    (start, d * FADE_END - start)
}

/// The wake radius `FUN_00466A00` / `FUN_00665DC0` read: `f32(u16 RuntimeSceneObject+0x22) ·
/// [0x179C7E8]`, the grid row's r14 and the grid's scale.
pub fn wake_radius(r14: u16, grid_scale: f32) -> f32 {
    f32::from(r14) * grid_scale
}

/// `FUN_00665DC0` for an object whose SceneObject `+0x1B` bit 6 is set (the Transform reader sets
/// it for placed entities): the smallest 3D distance from the object to an active hibernation viewer,
/// seeded with 65536 (`[0xBEB400]`), clamped to `[0.5·R, R]`; without the flag, `R`.
pub fn realisation_radius(wake: f32, placed: bool, nearest_viewer: f32) -> f32 {
    if !placed {
        return wake;
    }
    let half = wake * 0.5;
    let d = if nearest_viewer < 65536.0 { nearest_viewer } else { 65536.0 };
    if d < half {
        half
    } else if d > wake {
        wake
    } else {
        d
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gate_is_any_bit_not_all_bits() {
        // The decomp is `(view_state & mask) != 0`. A mask-0x03 segment (present at rungs 0 and 1)
        // DOES draw at rung 0. The "all-bits" reading would drop it.
        let rs = RenderState::rung0(0);
        assert!(rs.segment_visible(0x03, -1));
        assert!(rs.segment_visible(0x01, -1));
        assert!(rs.segment_visible(0x7F, -1), "present-at-every-rung segments always draw");
        assert!(!rs.segment_visible(0x02, -1), "rung-1-only segment is absent at rung 0");
        assert!(!rs.segment_visible(0x70, -1), "rungs 4-6 only");
    }

    #[test]
    fn a_zero_mask_overlaps_nothing_and_never_draws() {
        let rs = RenderState::rung0(0);
        assert!(!rs.segment_visible(0x00, -1));
    }

    #[test]
    fn negative_node_is_always_visible_even_when_disabled_neighbours_are_not() {
        let rs = RenderState { lod: 0, view_state: 0x01, node_enable: vec![false, false] };
        assert!(rs.segment_visible(0x01, -1), "node < 0 skips clause 3");
        assert!(!rs.segment_visible(0x01, 0), "node 0 is disabled");
    }

    #[test]
    fn clause_3_hides_the_wreck_independently_of_lod() {
        let mut rs = RenderState { lod: 0, view_state: 0x7F, node_enable: vec![true, false] };
        assert!(rs.segment_visible(0x7F, 0), "body: node enabled");
        assert!(!rs.segment_visible(0x7F, 1), "wreck: node disabled, at every rung");
        rs.view_state = select(250.0, 0.672015, 7, 0, 60.0, false).view_state as u8;
        assert_eq!(rs.view_state, 0x08);
        assert!(!rs.segment_visible(0x08, 1), "still hidden three rungs out");
    }

    /// The spec's example (§B.3): unit 60, k 0.672015 — rung 3 from 161.3 m, the NG rocks at 246.67 m
    /// select rung 3 with the spread 0x1C.
    #[test]
    fn the_rung_doubles_with_the_metric() {
        let k = f32::from_bits(0x3F2C_092D);
        assert_eq!(select(246.67, k, 7, 0, 60.0, true).view_state, 0x1C);
        assert_eq!(select(30.0, k, 7, 0, 60.0, true).rung, 0);
        assert_eq!(select(30.0, k, 7, 2, 60.0, true).rung, 2, "minLOD clamps up");
        assert_eq!(select(1.0e6, k, 4, 0, 60.0, false).rung, 3, "the top rung is M+0x7C − 1");
        assert_eq!(select(f32::NAN, k, 7, 1, 60.0, false).rung, 1, "a NaN takes the 0.2 floor, then minLOD");
    }
}
