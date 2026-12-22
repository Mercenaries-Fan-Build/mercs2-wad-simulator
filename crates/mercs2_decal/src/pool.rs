//! The decal **instance pool** + lifetime bookkeeping — the runtime the engine owns (code map §4).
//!
//! This is the recovered `CreateDecals` → `DecalsUpdate`/`DecalUnlock` runtime: spawn a projected
//! decal instance at a surface hit point, age it every frame, and free (`DecalUnlock`) it when its
//! lifetime elapses. The pool is **bounded** — decals are capped, so when full the spawn reuses the
//! **oldest** live instance (a projected-decal system never grows unbounded; `DecalUnlock` recycles).
//!
//! **Boundary (honest):**
//! - The exact **cap** is stripped/`confirm-live` (the `0x400`-byte alloc in §1 sizes the *table*
//!   object, not this pool). [`DEFAULT_POOL_CAP`] is a documented reimpl default, **not** a recovered
//!   number; the cap is a constructor argument so a loader/tuning can set the retail value.
//! - The exact **fade curve** is data-driven (`DecalsUpdate` is stripped). The reimpl fades linearly
//!   over the final [`FADE_FRACTION`] of each instance's lifetime — the standard aging discipline —
//!   and this is documented as a reimpl choice, not a recovered body.
//! - The projection **shader** (`PgDecalVP`/`PgDecal2FP` + `_pl`/`_sl`/… permutations, code map §2)
//!   is the render seam this crate hands off to — NOT implemented here. Each instance carries the
//!   projection *inputs* (position, surface normal, tangent, size, super flag) the draw pass consumes.

use mercs2_core::glam::{Mat4, Vec3};

use crate::table::DecalDef;

/// Documented reimpl default pool cap. **Not recovered** — the retail cap is `confirm-live`; supply it
/// via [`DecalPool::new`] when known. Chosen as a plausible projected-decal budget.
pub const DEFAULT_POOL_CAP: usize = 256;

/// Fraction of an instance's lifetime over which it fades out before expiry (the trailing window).
/// Reimpl choice — the exact `DecalsUpdate` fade curve is data/unrecovered.
pub const FADE_FRACTION: f32 = 0.25;

/// The mark budget of the exe (`FUN_004996D0`, HANDOVER_READS_6I section 2): the total size above which the oldest marks go.
pub const MARK_SIZE_BUDGET: f32 = 15000.0;
/// The total vertex count above which the oldest marks go (`0x3E800`).
pub const MARK_VERTEX_BUDGET: usize = 256_000;

/// A mark tied to a node of an object (`FUN_00499810` keeps the mark's corners in the struck node's own frame): the
/// object's guid, the node, and the mark's centre, facing and roll in that node's frame. Each step the pool puts
/// them through the node's current matrix ([`DecalPool::follow`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Anchor {
    pub guid: u32,
    pub node: u32,
    pub local_position: Vec3,
    pub local_normal: Vec3,
    pub local_tangent: Vec3,
    /// The mark's triangles in the node's frame (empty for a mark with no triangles).
    pub local_tris: Vec<MarkTri>,
}

/// One triangle of a mark: the model's own corners and the picture coordinate each carries (`FUN_0049718B` writes them into
/// the candidate record, `+0x10..+0x24`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MarkTri {
    pub pos: [Vec3; 3],
    pub uv: [[f32; 2]; 3],
}

/// A mark made of the struck model's triangles, drawn with the picture the matrix row names.
#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    /// The decal picture's name hash (a texture asset).
    pub picture: u32,
    pub tris: Vec<MarkTri>,
    /// The round's DamageKey (`FUN_0049718B`'s `[ebp+0x14]`), which picks the exe's mark list ([`second_mark_list`]).
    pub damage_key: u32,
}

/// The marks one list of the exe holds at most (`0x4996F7`: `SUB ECX,0x32`).
pub const MARK_LIST_CAP: usize = 50;

/// Which of the exe's two mark lists a DamageKey's marks go in (`0x4974E2`..`0x497528`): `0x16930AFE`, `0x5434C7ED`
/// (`0x9620FEB7` is rewritten to it at `0x49750F`), `0xB7F083AA` and `0xDC0A895F` go to the list at `0x153302C`
/// (`0x497585`), every other key to the one at `0x1533014`.
pub fn second_mark_list(damage_key: u32) -> bool {
    matches!(damage_key, 0x1693_0AFE | 0x5434_C7ED | 0x9620_FEB7 | 0xB7F0_83AA | 0xDC0A_895F)
}

/// One live projected-decal instance — the projection inputs + its aging state.
///
/// Position/normal/tangent/size are the **render seam** inputs the (unimplemented here) decal draw
/// pass projects with; `age`/`lifetime`/`super_decal` are the runtime bookkeeping this pool owns.
#[derive(Clone, Debug, PartialEq)]
pub struct DecalInstance {
    /// Material row key (`DecalDef::key`) this instance draws with.
    pub def_key: u32,
    /// World-space projection centre (the surface hit point).
    pub position: Vec3,
    /// Surface normal — the projection axis (the decal projects along `-normal` onto the surface).
    pub normal: Vec3,
    /// Tangent — the decal's orientation (roll) about the normal.
    pub tangent: Vec3,
    /// Projection footprint size in world units (from the def, per-instance so it can be jittered).
    pub size: f32,
    /// Seconds this instance has been alive.
    pub age: f32,
    /// Total lifetime in seconds; `<= 0` = permanent (never ages out; only pool reuse evicts it).
    pub lifetime: f32,
    /// `EnableSuperDecal` higher-coverage variant (from the def) — selects the `_super` shader.
    pub super_decal: bool,
    /// The object and model node the mark sits on, and the mark in that node's frame; `None` = the mark
    /// belongs to the world (ground, a blast).
    pub anchor: Option<Anchor>,
    /// The model's own triangles and picture, for a mark the surface search made; `None` for a quad.
    pub mark: Option<Mark>,
    /// Monotonic spawn sequence — the tie-breaker used to evict the oldest instance when the pool is
    /// full. Lower = older.
    seq: u64,
    /// Slot occupancy. A freed slot (`DecalUnlock`) is reused before evicting a live one.
    alive: bool,
}

impl DecalInstance {
    /// Alpha (opacity) `[0, 1]` for this instance from its aging — `1.0` until the trailing
    /// [`FADE_FRACTION`] of its lifetime, then linear to `0.0` at expiry. Permanent decals
    /// (`lifetime <= 0`) never fade. This is the value the render seam multiplies the decal by.
    pub fn alpha(&self) -> f32 {
        if self.lifetime <= 0.0 {
            return 1.0;
        }
        let remaining = (self.lifetime - self.age).max(0.0);
        let fade_window = self.lifetime * FADE_FRACTION;
        if fade_window <= 0.0 || remaining >= fade_window {
            1.0
        } else {
            remaining / fade_window
        }
    }

    /// Whether this instance is occupied (live).
    pub fn is_alive(&self) -> bool {
        self.alive
    }
}

/// The bounded projected-decal instance pool — `CreateDecals`/`DecalsUpdate`/`DecalUnlock` runtime.
///
/// Fixed-capacity slot array. A spawn prefers a free slot; when all slots are live it evicts the
/// **oldest** (lowest spawn sequence) — the recovered "decals are capped, recycle" discipline.
#[derive(Clone, Debug)]
pub struct DecalPool {
    slots: Vec<DecalInstance>,
    cap: usize,
    /// Next spawn sequence number (monotonic).
    next_seq: u64,
}

impl Default for DecalPool {
    fn default() -> Self {
        DecalPool::new(DEFAULT_POOL_CAP)
    }
}

impl DecalPool {
    /// A pool bounded at `cap` instances. `cap` is the (data-driven) budget — the retail value is
    /// `confirm-live`; [`DEFAULT_POOL_CAP`] is the reimpl default.
    pub fn new(cap: usize) -> Self {
        DecalPool { slots: Vec::new(), cap: cap.max(1), next_seq: 0 }
    }

    /// `CreateDecals` — spawn a projected decal from a table `def` at a surface hit. `position` is the
    /// hit point, `normal` the surface normal (projection axis), `tangent` the roll orientation. Pulls
    /// size / lifetime / super flag from the def. Returns the slot index of the new instance.
    ///
    /// Reuse policy: fills a free slot if any; else, once at capacity, evicts the oldest live instance
    /// (the recovered bounded-pool recycle).
    pub fn spawn(&mut self, def: &DecalDef, position: Vec3, normal: Vec3, tangent: Vec3) -> usize {
        self.spawn_marked(def, position, normal, tangent, def.size, None)
    }

    /// [`Self::spawn`] for a mark of the model's own triangles: `size` is the footprint the picture's row gives.
    pub fn spawn_marked(&mut self, def: &DecalDef, position: Vec3, normal: Vec3, tangent: Vec3, size: f32, mark: Option<Mark>) -> usize {
        let seq = self.next_seq;
        self.next_seq += 1;
        let is_mark = mark.is_some();
        let inst = DecalInstance {
            def_key: def.key,
            position,
            normal,
            tangent,
            size,
            age: 0.0,
            // A mark has no timer: the exe removes marks by budget only ([`MARK_SIZE_BUDGET`], [`MARK_VERTEX_BUDGET`]).
            lifetime: if is_mark { 0.0 } else { def.lifetime },
            super_decal: def.super_decal,
            anchor: None,
            mark,
            seq,
            alive: true,
        };

        // Prefer a free (previously unlocked) slot.
        if let Some(idx) = self.slots.iter().position(|s| !s.alive) {
            self.slots[idx] = inst;
            if is_mark {
                self.enforce_mark_budget(idx);
            }
            return idx;
        }
        // A mark grows the pool; the budget, not the cap, bounds it.
        if is_mark {
            self.slots.push(inst);
            let idx = self.slots.len() - 1;
            self.enforce_mark_budget(idx);
            return idx;
        }
        // Grow until the cap.
        if self.slots.len() < self.cap {
            self.slots.push(inst);
            return self.slots.len() - 1;
        }
        // Full → evict the oldest live instance (lowest seq).
        let idx = self
            .slots
            .iter()
            .enumerate()
            .min_by_key(|(_, s)| s.seq)
            .map(|(i, _)| i)
            .unwrap_or(0);
        self.slots[idx] = inst;
        idx
    }

    /// `0x4996D0` on the list the mark `keep` was made into (the exe trims each of its two lists, `0x498178` and `0x4981A0`):
    /// free the oldest marks of the list (never `keep`, the one just made) while it holds more than [`MARK_LIST_CAP`]
    /// (`0x4996F7`..`0x499703`), then while the list's total size or total vertex count is over budget.
    fn enforce_mark_budget(&mut self, keep: usize) {
        let Some(list) = self.slots[keep].mark.as_ref().map(|m| second_mark_list(m.damage_key)) else { return };
        let in_list = |s: &DecalInstance| s.alive && s.mark.as_ref().is_some_and(|m| second_mark_list(m.damage_key) == list);
        loop {
            let (mut size, mut verts, mut count) = (0.0f32, 0usize, 0usize);
            for s in self.slots.iter().filter(|s| in_list(s)) {
                if let Some(m) = &s.mark {
                    size += s.size;
                    verts += 3 * m.tris.len();
                    count += 1;
                }
            }
            // The free loop `0x499740` keeps going while the remaining size is at least the budget (COMISS then JNC,
            // `0x499740`..`0x499743`: total - budget >= freed) or the remaining vertices at least the budget (CMP then
            // JG, `0x499745`..`0x499747`: freed <= total - budget), so equality frees one more.
            if count <= MARK_LIST_CAP && size < MARK_SIZE_BUDGET && verts < MARK_VERTEX_BUDGET {
                return;
            }
            let oldest = self.slots.iter().enumerate().filter(|(i, s)| in_list(s) && *i != keep).min_by_key(|(_, s)| s.seq).map(|(i, _)| i);
            match oldest {
                Some(i) => self.slots[i].alive = false,
                None => return,
            }
        }
    }

    /// Tie slot `idx`'s mark to `guid`'s `node`, whose world matrix is `node_world` now: the mark's world centre, facing
    /// and roll are taken into the node's frame. A slot that is not live is left alone.
    pub fn anchor(&mut self, idx: usize, guid: u32, node: u32, node_world: Mat4) {
        let Some(s) = self.slots.get_mut(idx).filter(|s| s.alive) else { return };
        let inv = node_world.inverse();
        let local_tris = s.mark.as_ref().map_or_else(Vec::new, |m| {
            m.tris.iter().map(|t| MarkTri { pos: t.pos.map(|p| inv.transform_point3(p)), uv: t.uv }).collect()
        });
        s.anchor = Some(Anchor {
            local_tris,
            guid,
            node,
            local_position: inv.transform_point3(s.position),
            local_normal: inv.transform_vector3(s.normal),
            local_tangent: inv.transform_vector3(s.tangent),
        });
    }

    /// Put every anchored mark where its node is now: `frame(guid, node)` answers the node's world matrix. A mark whose
    /// object answers `Ok(None)` (the object or node is gone) is freed with it; an `Err` keeps the mark where it was and is
    /// returned, with the number of marks freed.
    pub fn follow(&mut self, frame: &mut dyn FnMut(u32, u32) -> Result<Option<Mat4>, String>) -> (usize, Vec<String>) {
        let (mut freed, mut errors) = (0, Vec::new());
        for s in self.slots.iter_mut().filter(|s| s.alive) {
            let Some(a) = s.anchor.as_ref() else { continue };
            match frame(a.guid, a.node) {
                Ok(Some(m)) => {
                    s.position = m.transform_point3(a.local_position);
                    s.normal = m.transform_vector3(a.local_normal);
                    s.tangent = m.transform_vector3(a.local_tangent);
                    if let Some(mark) = s.mark.as_mut() {
                        for (t, l) in mark.tris.iter_mut().zip(&a.local_tris) {
                            t.pos = l.pos.map(|p| m.transform_point3(p));
                        }
                    }
                }
                Ok(None) => {
                    s.alive = false;
                    freed += 1;
                }
                Err(e) => errors.push(e),
            }
        }
        (freed, errors)
    }

    /// `DecalsUpdate` — age every live instance by `dt` and `DecalUnlock` (free) any whose lifetime
    /// elapsed. Permanent instances (`lifetime <= 0`) never age out. Returns how many were freed.
    pub fn update(&mut self, dt: f32) -> usize {
        let mut freed = 0;
        for s in self.slots.iter_mut() {
            if !s.alive {
                continue;
            }
            s.age += dt;
            if s.lifetime > 0.0 && s.age >= s.lifetime {
                s.alive = false;
                freed += 1;
            }
        }
        freed
    }

    /// Number of live instances.
    pub fn live_count(&self) -> usize {
        self.slots.iter().filter(|s| s.alive).count()
    }

    /// The configured capacity.
    pub fn capacity(&self) -> usize {
        self.cap
    }

    /// Iterate the live instances (the render seam draws these).
    pub fn iter_live(&self) -> impl Iterator<Item = &DecalInstance> {
        self.slots.iter().filter(|s| s.alive)
    }

    /// Free every instance (e.g. on world unload).
    pub fn clear(&mut self) {
        self.slots.clear();
        self.next_seq = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn def(key: u32, lifetime: f32) -> DecalDef {
        DecalDef { lifetime, ..DecalDef::placeholder(key) }
    }

    /// A mark of the model's own triangles goes with its node: put through a node matrix that has moved 20 m, its corners move
    /// with it and keep their picture coordinates; the picture stays.
    #[test]
    fn a_mark_of_triangles_follows_its_nodes_matrix() {
        let mut pool = DecalPool::new(4);
        let tri = MarkTri { pos: [Vec3::new(0.0, 0.0, 0.0), Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0)], uv: [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]] };
        let mark = Mark { picture: 0xA58E_EC4D, tris: vec![tri], damage_key: 0 };
        let idx = pool.spawn_marked(&def(1, 0.0), Vec3::ZERO, Vec3::Z, Vec3::X, 0.08, Some(mark));
        pool.anchor(idx, 7, 9, Mat4::IDENTITY);
        let moved = Mat4::from_translation(Vec3::new(20.0, 0.0, 0.0));
        let (freed, errors) = pool.follow(&mut |g, n| Ok((g == 7 && n == 9).then_some(moved)));
        assert_eq!((freed, errors.len()), (0, 0));
        let inst = pool.iter_live().next().unwrap();
        let m = inst.mark.as_ref().unwrap();
        assert_eq!(m.picture, 0xA58E_EC4D);
        assert_eq!(m.tris[0].pos[1], Vec3::new(21.0, 0.0, 0.0));
        assert_eq!(m.tris[0].uv, tri.uv);
        assert_eq!(inst.size, 0.08, "the footprint is the row's, not the table def's");
    }

    /// A mark never ages out; over the vertex budget the oldest marks go, the newest stays.
    #[test]
    fn marks_have_no_timer_and_the_oldest_go_over_the_vertex_budget() {
        let mut pool = DecalPool::new(4);
        let tri = MarkTri { pos: [Vec3::ZERO, Vec3::X, Vec3::Y], uv: [[0.0; 2]; 3] };
        let big = |n: usize| Mark { picture: 1, tris: vec![tri; n], damage_key: 0 };
        let a = pool.spawn_marked(&def(1, 2.0), Vec3::ZERO, Vec3::Z, Vec3::X, 0.08, Some(big(40_000)));
        assert_eq!(pool.update(1000.0), 0, "a mark has no lifetime");
        let b = pool.spawn_marked(&def(1, 2.0), Vec3::ZERO, Vec3::Z, Vec3::X, 0.08, Some(big(40_000)));
        let c = pool.spawn_marked(&def(1, 2.0), Vec3::ZERO, Vec3::Z, Vec3::X, 0.08, Some(big(10_000)));
        assert_eq!(pool.live_count(), 2, "120000 + 120000 + 30000 vertices is over 256000: the oldest went");
        let _ = (a, b, c);
        let mut live: Vec<usize> = pool.iter_live().map(|s| s.mark.as_ref().map_or(0, |m| m.tris.len())).collect();
        live.sort_unstable();
        assert_eq!(live, vec![10_000, 40_000], "the first 40000-triangle mark is the one that went");
    }

    /// `0x499740`..`0x499747` free while the remaining size is >= 15000 or the remaining vertices >= 256000: a list at exactly
    /// 15000 loses its oldest mark, one at 14999 keeps both; the vertex count is a multiple of 3, so 255999 keeps and 256002 frees.
    #[test]
    fn the_budgets_free_at_equality() {
        let tri = MarkTri { pos: [Vec3::ZERO, Vec3::X, Vec3::Y], uv: [[0.0; 2]; 3] };
        let marks = |n: usize| Mark { picture: 1, tris: vec![tri; n], damage_key: 0 };
        let live_after = |first: (f32, usize), second: (f32, usize)| {
            let mut pool = DecalPool::new(4);
            pool.spawn_marked(&def(1, 0.0), Vec3::ZERO, Vec3::Z, Vec3::X, first.0, Some(marks(first.1)));
            pool.spawn_marked(&def(1, 0.0), Vec3::ZERO, Vec3::Z, Vec3::X, second.0, Some(marks(second.1)));
            pool.live_count()
        };
        assert_eq!(live_after((7500.0, 1), (7500.0, 1)), 1, "size 15000 is not under budget");
        assert_eq!(live_after((7499.0, 1), (7500.0, 1)), 2, "size 14999 is");
        assert_eq!(live_after((1.0, 42_666), (1.0, 42_667)), 2, "255999 vertices are under budget");
        assert_eq!(live_after((1.0, 42_667), (1.0, 42_667)), 1, "256002 vertices are not");
    }

    /// `0x4996D0` first frees a list's oldest marks while it holds more than 50 (`0x4996F7`..`0x499703`), whatever the budget;
    /// the two lists (`0x498178`, `0x4981A0`; the DamageKey picks one, `0x4974E2`..`0x497528`) are counted apart.
    #[test]
    fn a_mark_list_keeps_fifty_marks_and_the_two_lists_are_counted_apart() {
        let tri = MarkTri { pos: [Vec3::ZERO, Vec3::X, Vec3::Y], uv: [[0.0; 2]; 3] };
        let one = |key: u32| Mark { picture: 1, tris: vec![tri], damage_key: key };
        let mut pool = DecalPool::new(4);
        for _ in 0..60 {
            pool.spawn_marked(&def(1, 0.0), Vec3::ZERO, Vec3::Z, Vec3::X, 0.08, Some(one(0x1234_5678)));
        }
        assert_eq!(pool.live_count(), MARK_LIST_CAP, "the 51st mark of a list takes the oldest with it");
        let mut seqs: Vec<u64> = pool.iter_live().map(|s| s.seq).collect();
        seqs.sort_unstable();
        assert_eq!(seqs, (10..60).collect::<Vec<u64>>(), "the oldest ten went");
        for _ in 0..30 {
            pool.spawn_marked(&def(1, 0.0), Vec3::ZERO, Vec3::Z, Vec3::X, 0.08, Some(one(0x5434_C7ED)));
        }
        assert_eq!(pool.live_count(), MARK_LIST_CAP + 30, "the second list has its own count of 50");
        assert!(second_mark_list(0x9620_FEB7) && second_mark_list(0xB7F0_83AA) && second_mark_list(0xDC0A_895F) && second_mark_list(0x1693_0AFE));
        assert!(!second_mark_list(0) && !second_mark_list(0x1234_5678));
    }

    #[test]
    fn spawn_records_projection_inputs_from_def() {
        let mut pool = DecalPool::new(8);
        let d = DecalDef { size: 2.5, super_decal: true, ..def(0xABCD, 10.0) };
        let idx = pool.spawn(&d, Vec3::new(1.0, 2.0, 3.0), Vec3::Y, Vec3::X);
        let inst = pool.iter_live().next().unwrap();
        assert_eq!(idx, 0);
        assert_eq!(inst.def_key, 0xABCD);
        assert_eq!(inst.position, Vec3::new(1.0, 2.0, 3.0));
        assert_eq!(inst.size, 2.5);
        assert_eq!(inst.lifetime, 10.0);
        assert!(inst.super_decal);
    }

    #[test]
    fn instances_age_out_and_are_freed() {
        let mut pool = DecalPool::new(8);
        pool.spawn(&def(1, 1.0), Vec3::ZERO, Vec3::Y, Vec3::X);
        assert_eq!(pool.live_count(), 1);
        assert_eq!(pool.update(0.5), 0, "still within lifetime");
        assert_eq!(pool.live_count(), 1);
        assert_eq!(pool.update(0.6), 1, "crossed lifetime → freed (DecalUnlock)");
        assert_eq!(pool.live_count(), 0);
    }

    #[test]
    fn permanent_decal_never_ages_out() {
        let mut pool = DecalPool::new(8);
        pool.spawn(&def(1, 0.0), Vec3::ZERO, Vec3::Y, Vec3::X); // lifetime <= 0 = permanent
        pool.update(1000.0);
        assert_eq!(pool.live_count(), 1);
        assert_eq!(pool.iter_live().next().unwrap().alpha(), 1.0);
    }

    #[test]
    fn freed_slot_is_reused_before_growing() {
        let mut pool = DecalPool::new(8);
        pool.spawn(&def(1, 1.0), Vec3::ZERO, Vec3::Y, Vec3::X);
        pool.update(2.0); // frees slot 0
        let idx = pool.spawn(&def(2, 1.0), Vec3::ONE, Vec3::Y, Vec3::X);
        assert_eq!(idx, 0, "reuses the freed slot, does not grow");
        assert_eq!(pool.live_count(), 1);
    }

    #[test]
    fn full_pool_evicts_oldest() {
        let mut pool = DecalPool::new(2);
        pool.spawn(&def(1, 100.0), Vec3::ZERO, Vec3::Y, Vec3::X); // seq 0 (oldest)
        pool.spawn(&def(2, 100.0), Vec3::ONE, Vec3::Y, Vec3::X); // seq 1
        assert_eq!(pool.live_count(), 2);
        // Pool full → the third spawn evicts the oldest (def_key 1).
        pool.spawn(&def(3, 100.0), Vec3::X, Vec3::Y, Vec3::X); // seq 2
        assert_eq!(pool.live_count(), 2, "cap holds at 2");
        let keys: Vec<u32> = pool.iter_live().map(|i| i.def_key).collect();
        assert!(!keys.contains(&1), "oldest (key 1) was recycled");
        assert!(keys.contains(&2) && keys.contains(&3));
    }

    #[test]
    fn alpha_fades_linearly_over_the_trailing_window() {
        let mut pool = DecalPool::new(4);
        pool.spawn(&def(1, 10.0), Vec3::ZERO, Vec3::Y, Vec3::X); // fade window = last 2.5s
        // t=7 (remaining 3.0 > 2.5 window) → full opacity.
        pool.update(7.0);
        assert_eq!(pool.iter_live().next().unwrap().alpha(), 1.0);
        // t=8.75 (remaining 1.25 = half the 2.5 window) → ~0.5.
        pool.update(1.75);
        let a = pool.iter_live().next().unwrap().alpha();
        assert!((a - 0.5).abs() < 1e-5, "half-faded, got {a}");
    }

    /// A mark on a node follows that node's matrix: tied while the car is at the origin, then the car is moved 20 m
    /// and turned a quarter turn; the mark is at the same place on the car, and in the air nowhere.
    #[test]
    fn an_anchored_mark_follows_its_nodes_matrix() {
        let mut pool = DecalPool::new(4);
        let car0 = Mat4::from_translation(Vec3::new(0.0, 0.0, 0.0));
        let idx = pool.spawn(&def(1, 100.0), Vec3::new(1.0, 0.5, 0.0), Vec3::X, Vec3::Y);
        pool.anchor(idx, 0x4000_000E, 7, car0);
        let car1 = Mat4::from_translation(Vec3::new(20.0, 0.0, 0.0)) * Mat4::from_rotation_y(std::f32::consts::FRAC_PI_2);
        let (freed, errors) = pool.follow(&mut |g, n| Ok((g == 0x4000_000E && n == 7).then_some(car1)));
        assert_eq!((freed, errors.len()), (0, 0));
        let m = pool.iter_live().next().unwrap();
        let want = car1.transform_point3(Vec3::new(1.0, 0.5, 0.0));
        assert!((m.position - want).length() < 1e-5, "mark at {:?}, want {want:?}", m.position);
        assert!((m.normal - car1.transform_vector3(Vec3::X)).length() < 1e-5, "its facing turns with the car");
    }

    /// A mark whose object is gone is freed with it; a failed read keeps the mark where it was; a mark with no anchor
    /// stays where the world put it.
    #[test]
    fn a_mark_goes_with_its_object_and_a_world_mark_stays() {
        let mut pool = DecalPool::new(4);
        let on = pool.spawn(&def(1, 100.0), Vec3::ONE, Vec3::Y, Vec3::X);
        pool.anchor(on, 1, 0, Mat4::IDENTITY);
        pool.spawn(&def(2, 100.0), Vec3::new(9.0, 0.0, 0.0), Vec3::Y, Vec3::X);
        let (freed, errors) = pool.follow(&mut |_, _| Err("no frame".to_string()));
        assert_eq!((freed, errors.len(), pool.live_count()), (0, 1, 2));
        let (freed, _) = pool.follow(&mut |_, _| Ok(None));
        assert_eq!((freed, pool.live_count()), (1, 1));
        assert_eq!(pool.iter_live().next().unwrap().position, Vec3::new(9.0, 0.0, 0.0));
    }

    /// The step's work for 100 marks on moving nodes: every one is put through its node's matrix. The time of the whole pass
    /// is printed (`--nocapture`); it holds every mark's pose as the matrix gives it.
    #[test]
    fn a_hundred_anchored_marks_follow_in_one_pass() {
        let mut pool = DecalPool::new(128);
        for i in 0..100 {
            let idx = pool.spawn(&def(i, 100.0), Vec3::new(i as f32, 1.0, 0.0), Vec3::Z, Vec3::Y);
            pool.anchor(idx, 1 + i % 4, 0, Mat4::IDENTITY);
        }
        let m = Mat4::from_translation(Vec3::new(5.0, 0.0, 0.0));
        let t = std::time::Instant::now();
        let (freed, errors) = pool.follow(&mut |_, _| Ok(Some(m)));
        println!("follow of 100 marks: {:?}", t.elapsed());
        assert_eq!((freed, errors.len(), pool.live_count()), (0, 0, 100));
        for (i, inst) in pool.iter_live().enumerate() {
            assert_eq!(inst.position, Vec3::new(i as f32 + 5.0, 1.0, 0.0));
        }
    }

    #[test]
    fn capacity_reported() {
        assert_eq!(DecalPool::new(64).capacity(), 64);
        assert_eq!(DecalPool::default().capacity(), DEFAULT_POOL_CAP);
    }
}
