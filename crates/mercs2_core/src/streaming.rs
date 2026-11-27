//! The population region cache's decision core (PgSysPopulation CacheIn/CacheOut).
//!
//! PURE data + logic: given the player position it decides per tick which population regions are
//! cached, emitting a [`RegionCacheDiff`] the engine executes. Each placed entity's wake/sleep is the
//! hibernation grid's ([`crate::hibernation`]), and an asset's blocks are requested per asset rung
//! (`FUN_00875760`), neither by this module. There is NO wgpu, no file I/O and no asset knowledge
//! here.
//!
//! Coordinates are native game space (left-handed, +Y up); proximity is measured in world metres.

use std::collections::{HashMap, HashSet};

/// An axis-aligned box on the ground plane (XZ), native game metres. Used for a region's spatial
/// extent; proximity is horizontal (Y ignored — matches `WorldIndex::Aabb::overlaps_xz`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Extent2 {
    pub min: [f32; 2],
    pub max: [f32; 2],
}

impl Extent2 {
    pub fn new(minx: f32, minz: f32, maxx: f32, maxz: f32) -> Extent2 {
        Extent2 { min: [minx, minz], max: [maxx, maxz] }
    }

    pub fn from_center_half(cx: f32, cz: f32, half: f32) -> Extent2 {
        Extent2 { min: [cx - half, cz - half], max: [cx + half, cz + half] }
    }

    /// Horizontal distance from `(x, z)` to the box (0 when the point is inside/on it).
    pub fn dist_xz(&self, x: f32, z: f32) -> f32 {
        let dx = (self.min[0] - x).max(0.0).max(x - self.max[0]);
        let dz = (self.min[1] - z).max(0.0).max(z - self.max[1]);
        (dx * dx + dz * dz).sqrt()
    }
}

/// The streaming decision manager: owns the population region cache and turns a player position into
/// a [`RegionCacheDiff`] each tick. Pure — no wgpu, no I/O.
pub struct StreamingManager {
    /// Region cache (PgSysPopulation CacheIn/CacheOut, row 9) — a coarser decision layer than
    /// per-object hibernation: caches a whole region's population lump in/out by region containment.
    region_cache: RegionCache,
}

impl Default for StreamingManager {
    fn default() -> Self {
        StreamingManager::new()
    }
}

impl StreamingManager {
    pub fn new() -> StreamingManager {
        StreamingManager { region_cache: RegionCache::new(RegionCacheConfig::default()) }
    }

    // ---- region cache (PgSysPopulation CacheIn/CacheOut, row 9) ----

    /// Register a cacheable population region.
    pub fn add_region(&mut self, r: RegionUnit) {
        self.region_cache.add_region(r);
    }
    /// Compute + apply the per-tick region-cache decision for `player` (the engine's PgSysPopulation
    /// cache-in/out pump).
    pub fn update_regions(&mut self, player: [f32; 3]) -> RegionCacheDiff {
        self.region_cache.update(player)
    }
    /// Explicitly clear a region (engine `msg==7` reset).
    pub fn clear_region(&mut self, key: u32) -> RegionCacheDiff {
        self.region_cache.clear_region(key)
    }
    /// The density-driving region containing `player` (engine `FUN_004d60e0`).
    pub fn active_density_region(&self, player: [f32; 3]) -> Option<u32> {
        self.region_cache.active_density_region(player)
    }
    pub fn region_count(&self) -> usize {
        self.region_cache.region_count()
    }
    pub fn cached_region_count(&self) -> usize {
        self.region_cache.cached_count()
    }
    pub fn is_region_cached(&self, key: u32) -> bool {
        self.region_cache.is_cached(key)
    }
    /// Immutable access to the region cache (kept-ring inspection, etc.).
    pub fn region_cache(&self) -> &RegionCache {
        &self.region_cache
    }
}

// ===========================================================================================
//  Region cache (PgSysPopulation CacheIn / CacheOut) — row 9
//  population_spawner_code_map §5 (pump `FUN_005017b0`, drain `FUN_00502fc0`, region `FUN_004d60e0`)
// ===========================================================================================

/// One region-cache operation the executor applies. The `CacheOut`/`Clear` discriminants mirror the
/// engine's cache-message switch in the CacheOut pump `FUN_005017b0` (`msg==3` / `msg==7`); `CacheIn`
/// is the separate one-lump/tick kept-list drain `FUN_00502fc0`.
///
/// CONFIRM-LIVE: the pump also handles a third message type `0xB` (`msg != 0xB` is the skip guard),
/// but that body was not read from the decomp — it is a further cache-side event with no
/// proximity-derived trigger here, so this decision core does not emit it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegionCacheOp {
    /// Kept-list drain (`FUN_00502fc0`): (re-)instantiate a region's population lump. `warm` = the
    /// region was still in the kept ring, i.e. a cheap re-cache vs a cold first cache-in.
    CacheIn { region: u32, warm: bool },
    /// Pump `msg==3` — stream-out apply: despawn the region's lump and retain a kept-population
    /// record (the region key is pushed into the kept ring).
    CacheOut(u32),
    /// Pump `msg==7` — clear driver-data + faction cleanup: full region reset (dropped from the
    /// cache AND the kept ring). Emitted only by an explicit [`RegionCache::clear_region`].
    Clear(u32),
}

impl RegionCacheOp {
    /// The engine cache-message discriminant this op corresponds to in the `FUN_005017b0` switch.
    /// `CacheIn` runs through the separate `FUN_00502fc0` drain (no 3/7/0xB code) → `None`.
    pub fn msg_type(&self) -> Option<u8> {
        match self {
            RegionCacheOp::CacheOut(_) => Some(3),
            RegionCacheOp::Clear(_) => Some(7),
            RegionCacheOp::CacheIn { .. } => None,
        }
    }
}

/// A cacheable population region — a rectangular containment area (engine `FUN_004d60e0` is a
/// rect-containment test) that owns an ambient-population "lump" streamed in/out as a unit.
#[derive(Debug, Clone, Copy)]
pub struct RegionUnit {
    pub key: u32,
    /// Rectangular region extent on the ground plane (`FUN_004d60e0` min/max `[+0x10,+0x18]×
    /// [+0x14,+0x1c]`).
    pub extent: Extent2,
    /// Priority gate (`FUN_004d60e0` `+0x38`): on overlap the higher-priority region wins the
    /// density selection; ties break by the deeper edge-margin (best-fit).
    pub priority: i32,
    /// Horizontal distance at/under which the region caches IN (0 = player inside the rect).
    pub cache_in: f32,
    /// Horizontal distance past which the region caches OUT. `>= cache_in` gives a hysteresis band so
    /// a player loitering on the boundary does not thrash cache in/out.
    pub cache_out: f32,
}

/// Tunables for the region cache.
#[derive(Debug, Clone, Copy)]
pub struct RegionCacheConfig {
    /// CacheIn drain budget = region lumps admitted per tick. The engine drains **one lump/tick**
    /// (`FUN_00502fc0`); nearest-first, the rest wait for later ticks.
    pub cache_in_budget: usize,
    /// Kept-population ring capacity. CONFIRM-LIVE (population_spawner_code_map §5): the PC build
    /// drains an **8-slot** ring (`DAT_00ed55d4`, cursor `& 7`) while the Xbox build keeps **64** —
    /// the discrepancy is an open confirm-live item; this uses the PC value.
    pub kept_ring: usize,
}

impl Default for RegionCacheConfig {
    fn default() -> Self {
        RegionCacheConfig { cache_in_budget: 1, kept_ring: 8 }
    }
}

/// The per-tick region-cache decision.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct RegionCacheDiff {
    /// Regions cached IN this tick (throttled to `cache_in_budget`): `(region_key, warm)` where
    /// `warm` = it was still in the kept ring.
    pub cache_in: Vec<(u32, bool)>,
    /// Regions cached OUT this tick (unthrottled — evict is never budgeted).
    pub cache_out: Vec<u32>,
    /// Regions explicitly CLEARED this tick (engine `msg==7`).
    pub cleared: Vec<u32>,
    /// The typed op stream mirroring the engine messages, in apply order: clears, then cache-outs,
    /// then the throttled cache-in drain. `cache_in`/`cache_out`/`cleared` are convenience
    /// projections of this.
    pub ops: Vec<RegionCacheOp>,
}

impl RegionCacheDiff {
    pub fn is_empty(&self) -> bool {
        self.cache_in.is_empty() && self.cache_out.is_empty() && self.cleared.is_empty()
    }
}

/// The region-cache decision layer. Owns the region catalog + live cache residency + the bounded
/// kept ring, and turns a player position into a [`RegionCacheDiff`] each tick. Pure — no I/O.
#[derive(Debug, Clone)]
pub struct RegionCache {
    cfg: RegionCacheConfig,
    regions: Vec<RegionUnit>,
    key_to_idx: HashMap<u32, usize>,
    /// Currently cached-in region keys.
    cached: HashSet<u32>,
    /// Bounded ring of recently cached-out region keys (engine `DAT_00ed55d4`, cursor `& (len-1)`):
    /// a re-entry that finds its key here is a cheap "warm" re-cache.
    kept: Vec<u32>,
}

impl RegionCache {
    pub fn new(cfg: RegionCacheConfig) -> RegionCache {
        RegionCache {
            cfg,
            regions: Vec::new(),
            key_to_idx: HashMap::new(),
            cached: HashSet::new(),
            kept: Vec::new(),
        }
    }

    pub fn add_region(&mut self, r: RegionUnit) {
        self.key_to_idx.insert(r.key, self.regions.len());
        self.regions.push(r);
    }

    pub fn config(&self) -> &RegionCacheConfig {
        &self.cfg
    }
    pub fn region_count(&self) -> usize {
        self.regions.len()
    }
    pub fn cached_count(&self) -> usize {
        self.cached.len()
    }
    pub fn is_cached(&self, key: u32) -> bool {
        self.cached.contains(&key)
    }
    /// Whether `key` is currently held in the kept ring (a warm re-cache candidate).
    pub fn in_kept_ring(&self, key: u32) -> bool {
        self.kept.contains(&key)
    }

    /// Push a region key into the bounded kept ring (dropping the oldest once full — the `& (len-1)`
    /// cursor overwrite). No-op when the ring capacity is 0.
    fn keep(&mut self, key: u32) {
        if self.cfg.kept_ring == 0 {
            return;
        }
        // Avoid duplicate entries so `in_kept_ring` stays a clean set membership.
        self.kept.retain(|&k| k != key);
        self.kept.push(key);
        while self.kept.len() > self.cfg.kept_ring {
            self.kept.remove(0);
        }
    }

    /// The per-tick region-cache decision for `player`: evict regions the player left (CacheOut →
    /// kept ring), then admit up to `cache_in_budget` newly-entered regions nearest-first (CacheIn).
    pub fn update(&mut self, player: [f32; 3]) -> RegionCacheDiff {
        let (px, pz) = (player[0], player[2]);
        let mut diff = RegionCacheDiff::default();

        // CacheOut pass (unthrottled): any cached region the player is now beyond `cache_out`.
        let mut cache_out: Vec<u32> = Vec::new();
        for r in &self.regions {
            if self.cached.contains(&r.key) && r.extent.dist_xz(px, pz) > r.cache_out {
                cache_out.push(r.key);
            }
        }
        for key in cache_out {
            self.cached.remove(&key);
            self.keep(key);
            diff.cache_out.push(key);
            diff.ops.push(RegionCacheOp::CacheOut(key));
        }

        // CacheIn pass (throttled to `cache_in_budget`, nearest-first): regions the player entered.
        let mut want: Vec<(f32, u32)> = Vec::new();
        for r in &self.regions {
            if !self.cached.contains(&r.key) {
                let d = r.extent.dist_xz(px, pz);
                if d <= r.cache_in {
                    want.push((d, r.key));
                }
            }
        }
        want.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (_d, key) in want.into_iter().take(self.cfg.cache_in_budget) {
            let warm = self.in_kept_ring(key);
            self.kept.retain(|&k| k != key); // consumed from the kept store on re-cache
            self.cached.insert(key);
            diff.cache_in.push((key, warm));
            diff.ops.push(RegionCacheOp::CacheIn { region: key, warm });
        }
        diff
    }

    /// Explicitly clear a region (engine `msg==7`: driver-data clear + faction cleanup): drop it from
    /// the cache AND the kept ring. Returns the diff (`cleared`/`ops` carry it) so the executor posts
    /// the reset. This is an event, not a proximity derivation.
    pub fn clear_region(&mut self, key: u32) -> RegionCacheDiff {
        let mut diff = RegionCacheDiff::default();
        if self.key_to_idx.contains_key(&key) {
            self.cached.remove(&key);
            self.kept.retain(|&k| k != key);
            diff.cleared.push(key);
            diff.ops.push(RegionCacheOp::Clear(key));
        }
        diff
    }

    /// The single density-driving region containing `player` (engine `FUN_004d60e0`): among regions
    /// whose rect contains the point, the highest `priority` wins; ties break by the deeper
    /// edge-margin (best-fit). `None` when the player is inside no region.
    pub fn active_density_region(&self, player: [f32; 3]) -> Option<u32> {
        let (px, pz) = (player[0], player[2]);
        let mut best: Option<(i32, f32, u32)> = None; // (priority, edge-margin, key)
        for r in &self.regions {
            if r.extent.dist_xz(px, pz) != 0.0 {
                continue; // not contained
            }
            let margin = (px - r.extent.min[0])
                .min(r.extent.max[0] - px)
                .min(pz - r.extent.min[1])
                .min(r.extent.max[1] - pz);
            let better = match best {
                None => true,
                Some((bp, bm, _)) => r.priority > bp || (r.priority == bp && margin > bm),
            };
            if better {
                best = Some((r.priority, margin, r.key));
            }
        }
        best.map(|(_, _, k)| k)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extent_distance() {
        let e = Extent2::from_center_half(100.0, 200.0, 40.0); // [60..140] x [160..240]
        assert_eq!(e.dist_xz(100.0, 200.0), 0.0); // inside
        assert_eq!(e.dist_xz(150.0, 200.0), 10.0); // 10 past the +X face
        assert!((e.dist_xz(150.0, 250.0) - (100f32 + 100.0).sqrt()).abs() < 1e-4);
    }

    // ---- region cache (PgSysPopulation CacheIn/CacheOut, row 9) ----

    fn region(key: u32, cx: f32, cz: f32, half: f32, prio: i32) -> RegionUnit {
        RegionUnit {
            key,
            extent: Extent2::from_center_half(cx, cz, half),
            priority: prio,
            cache_in: 50.0,
            cache_out: 80.0,
        }
    }

    #[test]
    fn region_caches_in_on_entry_and_out_on_exit_with_hysteresis() {
        let mut rc = RegionCache::new(RegionCacheConfig::default());
        rc.add_region(region(1, 0.0, 0.0, 10.0, 0)); // rect [-10..10]²
        // 40 m from the rect edge (player at 50): within cache_in 50 -> cache in (cold).
        let d = rc.update([50.0, 0.0, 0.0]);
        assert_eq!(d.cache_in, vec![(1, false)]);
        assert!(d.cache_out.is_empty());
        assert!(rc.is_cached(1));
        assert_eq!(d.ops, vec![RegionCacheOp::CacheIn { region: 1, warm: false }]);
        // Player at 100 (dist 90 from edge): past cache_out 80 -> cache out, key kept.
        let d = rc.update([100.0, 0.0, 0.0]);
        assert_eq!(d.cache_out, vec![1]);
        assert_eq!(d.ops, vec![RegionCacheOp::CacheOut(1)]);
        assert!(!rc.is_cached(1));
        assert!(rc.in_kept_ring(1));
    }

    #[test]
    fn region_boundary_loiter_does_not_thrash() {
        let mut rc = RegionCache::new(RegionCacheConfig::default());
        rc.add_region(region(1, 0.0, 0.0, 10.0, 0));
        rc.update([50.0, 0.0, 0.0]); // cache in
        assert!(rc.is_cached(1));
        // dist-from-edge 60 (player 70): past cache_in 50 but within cache_out 80 -> stays cached.
        let d = rc.update([70.0, 0.0, 0.0]);
        assert!(d.is_empty());
        assert!(rc.is_cached(1));
    }

    #[test]
    fn region_re_entry_from_kept_ring_is_warm() {
        let mut rc = RegionCache::new(RegionCacheConfig::default());
        rc.add_region(region(1, 0.0, 0.0, 10.0, 0));
        rc.update([50.0, 0.0, 0.0]); // cold cache in
        rc.update([100.0, 0.0, 0.0]); // cache out -> kept ring
        assert!(rc.in_kept_ring(1));
        // Re-enter: still in the kept ring -> warm re-cache, and consumed from the ring.
        let d = rc.update([50.0, 0.0, 0.0]);
        assert_eq!(d.cache_in, vec![(1, true)]);
        assert!(rc.is_cached(1));
        assert!(!rc.in_kept_ring(1));
    }

    #[test]
    fn region_cache_in_drains_one_lump_per_tick_nearest_first() {
        let cfg = RegionCacheConfig { cache_in_budget: 1, kept_ring: 8 };
        let mut rc = RegionCache::new(cfg);
        rc.add_region(region(1, 10.0, 0.0, 1.0, 0)); // nearer to player at origin
        rc.add_region(region(2, 30.0, 0.0, 1.0, 0)); // farther
        // Both within cache_in but budget 1 -> nearest (key 1) caches this tick.
        let d = rc.update([0.0, 0.0, 0.0]);
        assert_eq!(d.cache_in, vec![(1, false)]);
        assert!(rc.is_cached(1) && !rc.is_cached(2));
        // Next tick admits the second lump.
        let d = rc.update([0.0, 0.0, 0.0]);
        assert_eq!(d.cache_in, vec![(2, false)]);
    }

    #[test]
    fn kept_ring_is_bounded_and_evicts_oldest() {
        let cfg = RegionCacheConfig { cache_in_budget: 8, kept_ring: 2 };
        let mut rc = RegionCache::new(cfg);
        for k in 1..=3u32 {
            rc.add_region(region(k, (k as f32) * 1000.0, 0.0, 1.0, 0));
        }
        // Cache each region in near its own centre, then cache it out by moving far away, so the kept
        // ring fills in order 1 -> 2 -> 3.
        rc.update([1000.0, 0.0, 0.0]); // cache in 1
        rc.update([9000.0, 0.0, 0.0]); // 1 out -> kept {1}
        rc.update([2000.0, 0.0, 0.0]); // cache in 2
        rc.update([9000.0, 0.0, 0.0]); // 2 out -> kept {1,2}
        rc.update([3000.0, 0.0, 0.0]); // cache in 3
        rc.update([9000.0, 0.0, 0.0]); // 3 out -> kept {2,3} (1 evicted, cap 2)
        assert!(!rc.in_kept_ring(1));
        assert!(rc.in_kept_ring(2));
        assert!(rc.in_kept_ring(3));
    }

    #[test]
    fn region_clear_resets_cache_and_kept_ring() {
        let mut rc = RegionCache::new(RegionCacheConfig::default());
        rc.add_region(region(1, 0.0, 0.0, 10.0, 0));
        rc.update([50.0, 0.0, 0.0]); // cache in
        assert!(rc.is_cached(1));
        let d = rc.clear_region(1);
        assert_eq!(d.cleared, vec![1]);
        assert_eq!(d.ops, vec![RegionCacheOp::Clear(1)]);
        assert!(!rc.is_cached(1) && !rc.in_kept_ring(1));
    }

    #[test]
    fn region_cache_op_msg_types_match_engine_switch() {
        assert_eq!(RegionCacheOp::CacheOut(1).msg_type(), Some(3));
        assert_eq!(RegionCacheOp::Clear(1).msg_type(), Some(7));
        assert_eq!(RegionCacheOp::CacheIn { region: 1, warm: false }.msg_type(), None);
    }

    #[test]
    fn active_density_region_picks_highest_priority_container() {
        let mut rc = RegionCache::new(RegionCacheConfig::default());
        rc.add_region(region(1, 0.0, 0.0, 100.0, 1)); // big low-priority
        rc.add_region(region(2, 0.0, 0.0, 20.0, 5)); // small high-priority, overlapping
        // Inside both -> the higher priority (key 2) drives density.
        assert_eq!(rc.active_density_region([0.0, 0.0, 0.0]), Some(2));
        // Inside only the big one.
        assert_eq!(rc.active_density_region([50.0, 0.0, 0.0]), Some(1));
        // Outside both.
        assert_eq!(rc.active_density_region([500.0, 0.0, 0.0]), None);
    }

    #[test]
    fn streaming_manager_delegates_region_cache() {
        let mut m = StreamingManager::new();
        m.add_region(region(1, 0.0, 0.0, 10.0, 0));
        assert_eq!(m.region_count(), 1);
        let d = m.update_regions([50.0, 0.0, 0.0]);
        assert_eq!(d.cache_in, vec![(1, false)]);
        assert_eq!(m.cached_region_count(), 1);
        assert!(m.is_region_cached(1));
        assert_eq!(m.active_density_region([0.0, 0.0, 0.0]), Some(1));
    }
}
