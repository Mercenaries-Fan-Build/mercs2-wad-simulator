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
    } else if r > rung_count.wrapping_sub(1) {
        // `sub ecx, 1` at `0x47077F` wraps in 32 bits.
        rung_count.wrapping_sub(1)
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
/// [0x179C7E8]`, the record's word and the grid's scale.
pub fn wake_radius(word: u16, grid_scale: f32) -> f32 {
    f32::from(word) * grid_scale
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

// ── TINY stand-ins (render distance §C) ─────────────────────────────────────────────────────────

/// `[0xBEAA74]` 0.9999: the steady fade-range writer's threshold and the TINY slot rule's.
pub const FADE_FULL: f32 = f32::from_bits(0x3F7F_F972);

/// A TINY slot's states (`[0xB9B664]`, `[0xB92874]`, `[0xBA8990]`, `[0xB97744]`): intact shown,
/// intact hidden, ruin shown, ruin hidden. Registration starts every slot at intact hidden.
pub const TINY_INTACT_SHOWN: f32 = 1.0;
pub const TINY_INTACT_HIDDEN: f32 = 2.0;
pub const TINY_RUIN_SHOWN: f32 = 3.0;
pub const TINY_RUIN_HIDDEN: f32 = 4.0;

/// What the slot rule `FUN_0050FBA0` reads of a slot's world object.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TinySlotObject {
    /// The SceneObject's `+0x18` flags word and `+0x1A` byte; `None` without a SceneObject.
    pub scene_object: Option<(u16, u8)>,
    /// The fade copy `+0x28` of its RuntimeSceneObject's render object; `None` without one.
    pub fade_copy: Option<f32>,
    /// RuntimeHealth `+4`; `None` without a RuntimeHealth.
    pub runtime_health: Option<f32>,
    /// Health `+0`; `None` without a Health.
    pub health: Option<f32>,
}

/// `0x50FBB8`–`0x50FC39`: the slot is shown when its object is asleep (SceneObject `+0x18` bits
/// 12–13 clear) or its render object's fade copy is at most 0.9999 (`comiss; jb`: a NaN is not).
pub fn tiny_slot_shown(o: &TinySlotObject) -> bool {
    let asleep = matches!(o.scene_object, Some((flags, _)) if flags & 0x3000 == 0);
    asleep | o.fade_copy.is_some_and(|f| FADE_FULL >= f)
}

/// `0x50FC3D`–`0x50FC85`: ruined when RuntimeHealth `+4 ≤ 0`; without a RuntimeHealth, when the
/// SceneObject's `+0x1A` bit 0 is set; failing that, when Health `+0` is 0.0 (`ucomiss; jp`).
pub fn tiny_slot_ruined(o: &TinySlotObject) -> bool {
    match o.runtime_health {
        Some(h) => h <= 0.0,
        None => matches!(o.scene_object, Some((_, b)) if b & 1 != 0) || o.health.is_some_and(|h| h == 0.0),
    }
}

/// A TINY slot-state record of the registry `0x01535A68` (`+8` N, `+9` the drawn count, `+0x10` the
/// floats): the state of each slot of its container's list, and how many are shown.
#[derive(Clone, Debug, PartialEq)]
pub struct TinyRecord {
    /// `(N + 3) & !3` floats; the first N are the slots' states. The rest are the allocation's
    /// padding, which no vertex of a retail container names (`tiny_model_retail.rs`); they hold 0.0
    /// (retail leaves them as the heap had them).
    pub floats: Vec<f32>,
    /// `+9`: the slots in state 1 or 3, a u8.
    pub drawn: u8,
    n: usize,
}

impl TinyRecord {
    /// Registration (`0x50F260`): N slots at intact hidden, none drawn. Panics past N = 255 (`+8` is a
    /// u8).
    pub fn new(n: usize) -> TinyRecord {
        assert!(n <= 255, "a TINY record keeps N as a u8; {n} slots");
        let mut floats = vec![0.0; (n + 3) & !3];
        floats[..n].fill(TINY_INTACT_HIDDEN);
        TinyRecord { floats, drawn: 0, n }
    }

    /// N.
    pub fn len(&self) -> usize {
        self.n
    }

    pub fn is_empty(&self) -> bool {
        self.n == 0
    }

    /// `0x50F5E0`: show or hide slot `s`, keeping whether it is ruined. A slot already shown or
    /// hidden as asked is left alone. Returns the stand-in's visibility change (`0x50F9E0(key, on)`)
    /// when the drawn count rises to 1 (`Some(true)`) or falls to 0 (`Some(false)`).
    pub fn set_drawn(&mut self, s: usize, drawn: bool) -> Option<bool> {
        let f = self.floats[s];
        let shown = f == TINY_INTACT_SHOWN || f == TINY_RUIN_SHOWN;
        if shown == drawn {
            return None;
        }
        let ruined = !(f == TINY_INTACT_SHOWN || f == TINY_INTACT_HIDDEN);
        self.floats[s] = match (drawn, ruined) {
            (true, false) => TINY_INTACT_SHOWN,
            (true, true) => TINY_RUIN_SHOWN,
            (false, false) => TINY_INTACT_HIDDEN,
            (false, true) => TINY_RUIN_HIDDEN,
        };
        if drawn {
            self.drawn = self.drawn.wrapping_add(1);
            (self.drawn == 1).then_some(true)
        } else {
            self.drawn = self.drawn.wrapping_sub(1);
            (self.drawn == 0).then_some(false)
        }
    }

    /// `0x50F6B0`: mark slot `s` ruined or intact, keeping whether it is shown (1 or 3 stays shown).
    pub fn set_ruined(&mut self, s: usize, ruined: bool) {
        let f = self.floats[s];
        if !(f == TINY_INTACT_SHOWN || f == TINY_INTACT_HIDDEN) == ruined {
            return;
        }
        let shown = f == TINY_INTACT_SHOWN || f == TINY_RUIN_SHOWN;
        self.floats[s] = match (shown, ruined) {
            (true, false) => TINY_INTACT_SHOWN,
            (true, true) => TINY_RUIN_SHOWN,
            (false, false) => TINY_INTACT_HIDDEN,
            (false, true) => TINY_RUIN_HIDDEN,
        };
    }

    /// `FUN_0050FBA0`: slot `s` from its object, [`Self::set_drawn`] then [`Self::set_ruined`].
    pub fn eval(&mut self, s: usize, o: &TinySlotObject) -> Option<bool> {
        let notify = self.set_drawn(s, tiny_slot_shown(o));
        self.set_ruined(s, tiny_slot_ruined(o));
        notify
    }
}

/// The TINY registry `0x01535A68`: one [`TinyRecord`] per resident TINY container, keyed by the
/// container's name hash, with its slot list; and which (record, slot) each world object fills. The
/// registry has no per-record removal (only the whole-registry clear `0x50F880`), so a record outlives
/// its renderable.
#[derive(Default)]
pub struct TinyRegistry {
    records: std::collections::HashMap<u32, (Vec<u32>, TinyRecord)>,
    slots_of: std::collections::HashMap<u32, Vec<(u32, usize)>>,
    changed: std::collections::BTreeSet<u32>,
}

impl TinyRegistry {
    /// Whether container `key` has a record.
    pub fn contains(&self, key: u32) -> bool {
        self.records.contains_key(&key)
    }

    /// Register container `key` with its slot list (`0x50F260`): every slot at intact hidden, then
    /// [`TinyRecord::eval`] over slots `0..N` with what `object` says of each slot's GUID. An error for
    /// a key already registered or a list longer than 255.
    pub fn register(&mut self, key: u32, guids: Vec<u32>, object: impl Fn(u32) -> TinySlotObject) -> Result<(), String> {
        if self.records.contains_key(&key) {
            return Err(format!("TINY container 0x{key:08X} is already registered"));
        }
        if guids.len() > 255 {
            return Err(format!("TINY container 0x{key:08X}: {} slots; a record keeps N as a u8", guids.len()));
        }
        let mut record = TinyRecord::new(guids.len());
        for (s, &g) in guids.iter().enumerate() {
            record.eval(s, &object(g));
            self.slots_of.entry(g).or_default().push((key, s));
        }
        self.records.insert(key, (guids, record));
        self.changed.insert(key);
        Ok(())
    }

    /// `0x50F730(guid, drawn)`: [`TinyRecord::set_drawn`] on every slot `guid` fills.
    pub fn set_drawn(&mut self, guid: u32, drawn: bool) {
        for &(key, s) in self.slots_of.get(&guid).into_iter().flatten() {
            let (_, record) = self.records.get_mut(&key).expect("a slot names a registered record");
            let before = record.floats[s];
            record.set_drawn(s, drawn);
            if record.floats[s].to_bits() != before.to_bits() {
                self.changed.insert(key);
            }
        }
    }

    /// Every GUID a registered record has a slot for.
    pub fn guids(&self) -> Vec<u32> {
        self.slots_of.keys().copied().collect()
    }

    /// The record of container `key`.
    pub fn record(&self, key: u32) -> Option<&TinyRecord> {
        self.records.get(&key).map(|(_, r)| r)
    }

    /// `Graphics.InitTinyGeometry` (`0x5B0520` → `0x50FA50` → `0x649F60`): [`TinyRecord::eval`] over
    /// every slot of every record, from the states they hold (no reset to intact hidden).
    pub fn eval_all(&mut self, object: impl Fn(u32) -> TinySlotObject) {
        for (&key, (guids, record)) in &mut self.records {
            let before = record.floats.clone();
            for (s, &g) in guids.iter().enumerate() {
                record.eval(s, &object(g));
            }
            if record.floats.iter().map(|f| f.to_bits()).ne(before.iter().map(|f| f.to_bits())) {
                self.changed.insert(key);
            }
        }
    }

    /// The containers whose records changed since the last call.
    pub fn take_changed(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.changed).into_iter().collect()
    }
}

/// The value `PgMeshTinyVP` / `PgMeshTinyVP_Ruin` (shader3.bin records 391/392) read for a vertex
/// whose `POSITION.w` is `w`, from `ObjectIDScaleArray` `regs` (four floats per register): register
/// `trunc(w/4)`, component `trunc(frac(w/4)·4)`; component 0 reads `.x`, the others
/// `lrp(|c−1|, lrp(|c−2|, .w, .z), .y)`, so component 3 reads `2·.w − .y`, not `.w`. D3D9 `lrp` is
/// `t·(a − b) + b`.
pub fn tiny_vertex_value(regs: &[f32], w: f32) -> f32 {
    let trunc = |x: f32| {
        let fr = x - x.floor();
        let fl = x - fr;
        let neg = if x < -x { 1.0 } else { 0.0 };
        let pos = if -fr < fr { 1.0 } else { 0.0 };
        neg * pos + fl
    };
    let i = trunc(0.25 * w);
    let sign = if 4.0 * w >= -4.0 * w { 4.0 } else { -4.0 };
    let q = (1.0 / sign) * w;
    let c = trunc(sign * (q - q.floor()));
    // `mova` rounds to the nearest integer.
    let base = 4 * (i.round() as i64) as usize;
    let r = &regs[base..base + 4];
    if c != 0.0 {
        let (y, z) = (c - 1.0, c - 2.0);
        let inner = z.abs() * (r[3] - r[2]) + r[2];
        y.abs() * (inner - r[1]) + r[1]
    } else {
        r[0]
    }
}

/// Whether a vertex survives the TINY vertex shader: its value less the shader's constant (1 for
/// `PgMeshTinyVP`, 3 for `PgMeshTinyVP_Ruin`, `def c228`) is 0 (`sge -|v|, |v|`); otherwise its
/// world position is multiplied by 0.
pub fn tiny_vertex_kept(value: f32, ruin: bool) -> bool {
    let v = value - if ruin { TINY_RUIN_SHOWN } else { TINY_INTACT_SHOWN };
    -v.abs() >= v.abs()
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
    fn an_instance_alpha_scales_every_record_alpha() {
        // The object's `+0x19C` is the alpha the three record alphas scale by (`record_alphas`): a fade at
        // 0.25 draws each record at a quarter of what it draws at 1.0, and 0 draws none.
        let (frac, sharpness, fade) = (0.3, 2.0, 0.8);
        let whole = record_alphas(frac, sharpness, 1.0, fade).array();
        let quarter = record_alphas(frac, sharpness, 0.25, fade).array();
        for (q, w) in quarter.iter().zip(whole.iter()) {
            assert!((q - 0.25 * w).abs() < 1e-6, "{q} vs {}", 0.25 * w);
        }
        assert_eq!(record_alphas(frac, sharpness, 0.0, fade).array(), [0.0, 0.0, 0.0]);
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

    /// The registry's events reach every slot of a GUID and report the records they change; a GUID in
    /// two lists changes both. Re-running the rule (`InitTinyGeometry`) starts from the held states.
    #[test]
    fn the_tiny_registry_routes_events_by_guid() {
        let asleep = TinySlotObject { scene_object: Some((0, 0)), fade_copy: None, runtime_health: None, health: Some(100.0) };
        let awake_faded_in = TinySlotObject { scene_object: Some((0x2000, 0)), fade_copy: Some(1.0), runtime_health: None, health: Some(100.0) };
        let mut reg = TinyRegistry::default();
        reg.register(0xA, vec![1, 2], |_| asleep).unwrap();
        reg.register(0xB, vec![2, 3], |_| asleep).unwrap();
        assert!(reg.register(0xA, vec![], |_| asleep).is_err(), "a container registers once");
        assert_eq!(reg.take_changed(), vec![0xA, 0xB]);
        assert_eq!(reg.record(0xA).unwrap().floats[..2], [TINY_INTACT_SHOWN; 2]);
        reg.set_drawn(2, false);
        assert_eq!(reg.take_changed(), vec![0xA, 0xB]);
        assert_eq!((reg.record(0xA).unwrap().floats[1], reg.record(0xB).unwrap().floats[0]), (TINY_INTACT_HIDDEN, TINY_INTACT_HIDDEN));
        assert_eq!((reg.record(0xA).unwrap().drawn, reg.record(0xB).unwrap().drawn), (1, 1));
        reg.set_drawn(2, false);
        assert!(reg.take_changed().is_empty(), "an unchanged slot changes no record");
        reg.eval_all(|g| if g == 3 { awake_faded_in } else { asleep });
        assert_eq!(reg.record(0xB).unwrap().floats[..2], [TINY_INTACT_SHOWN, TINY_INTACT_HIDDEN]);
        assert_eq!(reg.record(0xB).unwrap().drawn, 1);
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
