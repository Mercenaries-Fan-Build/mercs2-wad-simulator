//! `mercs2_population` — Population / spawners.
//!
//! **Code map:** [`docs/reverse_engineer/population_spawner_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/population_spawner_code_map.md) (the recovered
//! `PgSysPopulation` runtime, married Xbox↔PC), plus the component census in
//! `crates/mercs2_workshop/data/mercs2-ecs/02_ai_perception_population.md` and `ai_code_map.md` §3.
//! **Owned Lua namespace(s):** the population verbs on `Ai` (`TweakAttachedSpawners`, `SetSpawnList`, …)
//! and `Pg` (`StartHeliWaveSpawner`, `SetSkirmishTable`, …) — driven via the game's `EngineHost` seam.
//!
//! Per the code map's §11 reimpl disposition, this crate supplies the **mechanism the engine owns** —
//! the per-frame `PgSysPopulation::Update` fan-out (PC `FUN_00502510`) reduced to the pieces that are
//! actually recovered as native code:
//!
//! - [`death`] — the budgeted `DeathCheck`/`DeathCompute` retirement of aged-out bodies (§4, H);
//! - [`density`] — `DensityUpdate` `FUN_005051A0` and its dispatchers down to the placer `FUN_00508D90` (ported from
//!   the bytes, gate P1; not yet called by the tick), the `>>1 & 0x7f7f7f7f` spawn-history decay + the
//!   `TrafficControlEnum` gate;
//! - [`regions`] — the population region pool, its list pass `0x2460960` and the region select `FUN_004D60E0` that
//!   writes the desired counts `density_update` reads (gate P2; not yet called by the tick);
//! - [`spawner`] — the four-family `UpdateSimpleSpawners` mechanism over a 768-cap instance pool with
//!   per-family request queues, emitting [`SpawnRequest`]s, plus `TweakAttachedSpawners` apply (§6, H);
//! - [`components`] — the population reflection components (hashes/strides/defaults/enums, §9).
//!
//! # Entry point
//!
//! [`PopulationWorld`] is the host-owned bundle of those three sub-mechanisms.
//! [`tick`](PopulationWorld::tick) runs the per-fixed-step update; it **never mutates the entity world
//! itself** — it stages [`SpawnRequest`]s and retired [`mercs2_core::Entity`]s, which the caller drains
//! with [`take_requests`](PopulationWorld::take_requests) /
//! [`take_retired`](PopulationWorld::take_retired) and realizes/despawns on the other side of the
//! resolver seam. [`tweak_attached_spawners`](PopulationWorld::tweak_attached_spawners) is the
//! script-facing lever (`Ai.TweakAttachedSpawners`). `mercs2_engine` re-exports this crate as
//! `mercs2_engine::population` and holds a `PopulationWorld` in its runtime and script host.
//!
//! The ambient-density half ([`density_update`]) and the region select that feeds it
//! ([`RegionPool::region_select`]) are ported but **not ticked**: the placer `FUN_00508D90` reads the lists
//! `FUN_00503020` fills, which is ported whole ([`driver`]) with the `RtPopMembership` consumer its calls reach
//! ([`membership`]), and regions join the pool when their entity goes live, which the host does not drive yet.
//!
//! # Module map
//!
//! | Module | Owns |
//! | --- | --- |
//! | [`cell_grid`] | [`CellGrid`] (the cell grid `[0xDCEC30]`: the start `0x5013CF`, the cell `0x4E0650`, the nine cells `0x4E0550`, the raise `0x4E06E0`, the writer `0x028D2000`, the decay `0x4E0510`, the tick's step `0x502547`) with [`GridTunables`], and the 10 Hz counter [`TenHz`] `0x4DF000` (gate P25). |
//! | [`death`] | [`DeathQueue`] / [`PendingDeath`], [`DEATH_BUDGET_PER_FRAME`] (20/frame), [`DEATH_DISTANCE_SQ_TABLE`] (9 squared radii). |
//! | [`anchors`] | [`local_anchors`] / [`look_ahead`] / [`flat_forward`] / [`LocalView`] → [`Anchors`]: `FUN_00503E20`'s local-player anchors, positions, GUIDs, view blocks (`0x504400`) and view angles ([`view_angle`]) (gate P3), [`LOOK_AHEAD_LINKED`] 15, [`LOOK_AHEAD`] 5, [`VIEW_BLOCK_WORDS`]; the view test `0x53D550` ([`Anchors::out_of_view`]) with the frustum test `0x8575D0` ([`sphere_in_block`]). |
//! | [`density`] | [`density_update`] / [`DensityInputs`] / [`DensityState`] / [`AmbientPlacer`] / [`PlaceRequest`], [`decay_spawn_history`], [`traffic_allows`]; the kind lists [`KIND_LISTS`] ([`PEOPLE_KIND`] 0, [`VEHICLE_KIND`] 1, [`kind_list_count`]; test `kind_lists_capture`). |
//! | [`driver`] | [`ambient_driver`] (the ambient driver `FUN_00503020` whole, gate P17) over [`DriverState`] / [`DriverInputs`] / [`DriverWorld`] ([`DriverSource`]: the link owner, the driver lookup `0x5362E0`, the vehicle mode `0x4F20D0`, the disposer, `SceneObject` / `Label` rows, the physics objects, the ground and waterline queries) → [`DriverFrame`] ([`DriverEvent`]s in the exe's order); its head [`player_head`], the per-player section [`player_roads`] (gate P14) over [`PlayerFrame`] and [`DriverCarry`] → [`PlayerRoads`] with the [`Membership`] call (run by [`PopMembership::apply`]), and the tail: [`level_word`] `0x503D90`, [`surface_height`] `0x504880`, [`turn_point`] `0x504C10`, [`ring_point`] `0x5049B0`; [`quaternion_forward`]. Not yet called by the tick. |
//! | [`lists`] | [`PopulationLists`] / [`ListTable`] / [`ListRecord`] / [`UnitRecord`] / [`KeySet`] / [`UnitAssets`]: the list table `FUN_004E8510`, the loaded-list acquire `0x4E90E0` / release `0x248BD20` and the unit records (gate P4; not yet called by the tick). |
//! | [`membership`] | [`PopMembership`] (the `RtPopMembership` container `0x17BFA68`, its map of [`RtPopMembership`] rows): the make `FUN_00504680` / the add `FUN_00504760` ([`MemberAt`]) / the leave `FUN_00504720` and the 7 / 8 removal, the driver's [`Membership`] ([`PopMembership::apply`]); the four kind lists [`KindList`] (`0x5006A0`, `0x5001E0`; [`KIND_TABLE_SLOTS`] 0x500, [`KIND_LIST_CAP`] 0x400); the road counters (`0x5060F0` / `0x506030`, [`lane_type`] `0x4DF280`, [`lane_counter`]); the `RtPathMember` records [`PathMembers`]; the ECS notifies as [`MembershipEvent`]s (gate P16). |
//! | [`placer`] | [`RoutePlacer`] (the placer `FUN_00508D90`, gate P7) over [`RouteList`] / [`RouteEntry`]: [`route_candidates`] `0x4DFF10`, [`lane_bounds`] `0x4DF3B0`, [`lane_select`] `0x502650` (gate P13), [`vehicle_lane`] `0x500090`, [`people_lane`] `0x500100`; seams [`RoadLookup`] (`0x4DF720`) and [`AmbientSpawner`] (`0x50AEC0` on the request frame [`AmbientSpawn`], carried from lane to lane); not yet called by the tick. |
//! | [`spawn`](mod@spawn) | The ambient spawn `FUN_0050AEC0` ([`spawn()`], gate P18) on [`AmbientSpawn`] with [`SpawnArgs`] / [`SpawnInputs`] / [`SpawnState`] (`[0x198D9C4]`): the lane frame `0x50A170` / `0x462350`, the transform `0x50A3D0`, the placement `0x50A7A0`, the initial velocity `0x50A9F0`, the anchors `0x501F20`, the eyes `0x505D20`, the box `0x50A4A0`, the unit choice `0x24858B0`, the group; the callees outside it through [`SpawnSource`] (the lane spacing `0x5518C0`, the view test `0x4B3C10`, the vehicle ahead `0x551C60`, the cell grid `0x4E0650`, the world box `0x4042B0`, the region `0x4D5FB0`, the draw `0x4E86E0`, the creator `0x50AC70`). Not yet called by the tick. |
//! | [`roads`] | [`RoadTable`] (the runtime road table `0x1794908`, a [`KeyTable`], entries [`RoadEntry`] built by `FUN_00506220`) with the road lookup `FUN_004DF720` ([`RoadTable::lookup`], [`TableLookup`] the placer's [`RoadLookup`], gate P8) and the `Road` deactivate `FUN_0067BB40` ([`RoadTable::deactivate`]: the release `0x633100` and [`ActiveRoads`] `0x602CD0`, gate P9; not yet called by the engine) over [`RoadSource`] ([`RoadContainer`] rows through [`component_row`], `0x649C00`'s template fallback), and [`PathSpline`] (a `path` asset's arc lengths, `0x460F50` / `0x463896`); the nearest road `FUN_004DF0C0` ([`RoadTable::nearest`] → [`NearestRoad`]) with the path's nearest point `FUN_00461540` ([`PathSpline::nearest`] → [`PathNearest`]), gate P12; the road frame `FUN_004DC990` ([`PathSpline::frame`] → [`PathFrame`]) with the locate `0x461470` and the Hermite evaluate `0x41BED0`, gate P13. |
//! | [`routes`] | [`fill_route`] (the route list fill `FUN_004DFCC0`, gate P10) for a [`RouteRequest`]: the entry add `0x4DF820`, the junction walk `0x4DF8F0` (ring [`RING_SLOTS`], visited table [`VISITED_SLOTS`]) and the order sort `0x4E08F0` / `0x4E0A20`, over [`RoadLookup`] and [`Junctions`] ([`JunctionRows`]: [`RoadIntersections`], [`build_intersection`]); its caller `0x503ADA`'s request is [`player_roads`]'s fill; `0x504BF7` is not ported. |
//! | [`regions`] | [`RegionPool`] / [`Region`] / [`RegionInputs`] / [`RegionFrame`] / [`RegionOp`] / [`LineRegions`], [`REGION_POOL`] 128, [`DEFAULT_DESIRED`] 2; the pass's tail `0x2460C77` [`road_region_tail`] / [`arm_regions`] over [`RoadIntersections`] / [`RoadArms`] (gate P6), [`ROAD_QUEUE`] 256, [`ROAD_DRAIN`] 10; the `RtRoadIntersection` build `0x4DE3C0` [`build_intersection`] with its link pass `0x4DE270` [`link_levels`] over [`IntersectionLinks`], and the container's insert `0x64A600` with its grow [`ComponentMap::insert`] (gate P11), the generic component map [`ComponentMap`] (`RoadIntersections` = its `RoadArms` rows; `RtPopMembership`'s map `0x17BFA80` shares it) with its remove `0x64A0D0` [`ComponentMap::remove`] (gate P15). |
//! | [`spawner`] | [`SimpleSpawnerManager`] / [`SimpleSpawner`] / [`SpawnQueue`] / [`SpawnRequest`] / [`SpawnerAdjust`] / [`SpawnerFamily`] + [`SIMPLE_SPAWNER_POOL`] 768, [`SPAWN_QUEUE_CAP`], [`SPAWNER_GROUP_COUNT`] 8, [`SPAWNER_STATE_TERMINAL`] 5. |
//! | [`components`] | [`PopulationDensity`], [`PopulationDynamicRoad`], [`PopulationFlow`], [`SkirmishZone`], [`SkirmishSpawnList`], [`SocialUse`], [`RtPopMembership`], [`RuntimeTravelGroup`] + the [`TrafficControl`] / [`DynamicRoadType`] / [`FlowControlType`] / [`NeedType`] enums and the [`SpawnFaction`] spawn-list channels. |
//!
//! **What this crate deliberately does NOT build** (data / Lua / unrecovered per the code map):
//! the **terminal spawn worker** `0x24F3200` (SecuROM-VM dispatched — the
//! seam that turns a [`SpawnRequest`] into an entity, handled outside this crate); the 9 binding-table-
//! only cfunc bodies (§7, undecompiled); the CacheIn/CacheOut kept-ring (streaming-coupled, capacity
//! 64-vs-8 confirm-live §5). Those are represented as inputs/seams, never as invented bodies.

pub mod adjust;
pub mod anchors;
pub mod cell_grid;
pub mod components;
pub mod death;
pub mod density;
pub mod despawn;
pub mod driver;
pub mod lists;
pub mod membership;
pub mod placer;
pub mod regions;
pub mod roads;
pub mod routes;
pub mod runtime_spawner;
pub mod slot_table;
pub mod spawn;
pub mod spawner;
pub mod units;

pub use anchors::{
    flat_forward, local_anchors, look_ahead, sphere_in_block, view_angle, Anchors, LocalView, CORNER_WORD, LOOK_AHEAD, LOOK_AHEAD_LINKED,
    VIEW_BLOCK_WORDS,
};
pub use cell_grid::{floor_to_int, CellGrid, GridTunables, TenHz, CELLS, CELLS_PER_SIDE, DECAY_DWORDS, WRITE_RAISE};
pub use components::{
    DynamicRoadType, FlowControlType, NeedType, PopulationDensity, PopulationDynamicRoad,
    PopulationFlow, RtPopMembership, RuntimeTravelGroup, SkirmishSpawnList, SkirmishZone, SocialUse,
    SpawnFaction, TrafficControl,
};
pub use death::{DeathQueue, PendingDeath, DEATH_BUDGET_PER_FRAME, DEATH_DISTANCE_SQ_TABLE};
pub use density::{
    decay_spawn_history, density_update, kind_list_count, sparse_flag, traffic_allows, AmbientPlacer, DensityInputs, DensityState, PlaceRequest,
    KIND_LISTS, KIND_LIST_STRIDE, PEOPLE_KIND, VEHICLE_KIND,
};
pub use despawn::{
    despawn_tick, despawn_walk, may_despawn, unit_deleted, DespawnInputs, DespawnSource, SpawnedList, SpawnedUnits, LABEL_KEEP, SPAWNED_SLOTS, WALK_DESPAWNS,
    WALK_GONE, WALK_STEP,
};
pub use driver::{
    ambient_driver, label_mode, level_word, player_head, player_roads, quaternion_forward, ring_point, surface_height, turn_point, DriverCarry,
    DriverEvent, DriverFrame, DriverInputs, DriverSource, DriverState, DriverWorld, Membership, PlayerFrame, PlayerRoads,
    FILLED_LISTS, FILL_RANGE, RING_ANGLES, VIEW_WORDS,
};
pub use lists::{KeySet, ListRecord, ListTable, PopulationLists, UnitAssets, UnitRecord};
pub use membership::{
    lane_counter, lane_type, AheadAnswer, AheadQuery, KindList, MemberAt, MembershipEnv, MembershipEvent, PathMembers, PopMembership, KIND_COUNT, KIND_LIST_CAP,
    KIND_TABLE_SLOTS, VM_TYPE0_ADD,
};
pub use placer::{
    lane_bounds, lane_select, people_lane, route_candidates, vehicle_lane, AmbientSpawn, AmbientSpawner, Candidate, LaneSelect,
    RoadLookup, RoadView, RouteEntry, RouteList, RoutePlacer, ROUTE_CAP,
};
pub use regions::{
    arm_regions, build_intersection, link_levels, road_region_tail, ComponentMap, IntersectionLinks, LineRegions, Region, RegionFrame,
    RegionInputs, RegionOp, RegionPool, RoadArms, RoadIntersections, ARM_NAMES, DEFAULT_DESIRED, REGION_POOL, ROAD_ARMS_WORDS,
    ROAD_DRAIN, ROAD_QUEUE,
};
pub use roads::{
    component_row, ActiveRoads, KeyTable, NearestRoad, PathFrame, PathNearest, PathSpline, RoadContainer, RoadEntry, RoadSource,
    RoadTable, TableLookup, ACTIVE_ROADS_CAP, NEAREST_POINTS, ROAD_FREE_CAP, ROAD_POOL, ROAD_TABLE_SLOTS,
};
pub use routes::{fill_route, JunctionRows, Junctions, RouteRequest, JUNCTION_ROADS, RING_SLOTS, VISITED_SLOTS};
pub use spawn::{spawn, SpawnArgs, SpawnInputs, SpawnSource, SpawnState};
pub use spawner::{
    SimpleSpawner, SimpleSpawnerManager, SpawnQueue, SpawnRequest, SpawnerAdjust, SpawnerFamily,
    SIMPLE_SPAWNER_POOL, SPAWNER_GROUP_COUNT, SPAWNER_GROUP_ENUM_COUNT, SPAWNER_STATE_TERMINAL, SPAWN_QUEUE_CAP,
};
pub use units::{UnitCatalog, UnitChoice};

use mercs2_core::glam::Vec3;
use mercs2_core::{Time, Transform, World};

/// A unit chosen for a fired spawner — what the resolver seam realizes: the template key, where, which
/// spawner group, which family, and the spawner's owner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UnitSpawn {
    pub template: u32,
    pub transform: Transform,
    pub group: u8,
    pub family: SpawnerFamily,
    pub owner: u32,
}

/// The `Event.Post` hash the spawn pipeline fires when a unit spawns (PC `FUN_004b7ab0(0x7962caf5,…)`,
/// code map §9). Carried so the reimpl's spawn resolver can post the same event the game does.
pub const SPAWN_EVENT_HASH: u32 = 0x7962_caf5;

/// Default ambient live-population ceiling the density gate throttles against.
///
/// **CONFIRM-LIVE (region cap):** the *faithful* per-region ceiling is the WAD-authored **desired
/// count** the game stores per player in `DAT_00ed55c8[]` / `DAT_00ed55b0[]`, written by region-select
/// (`FUN_004d8490`→`FUN_004d60e0`) from the `PopulationDensity` COMP records
/// ([`docs/reverse_engineer/render_distance_and_density_levers.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/render_distance_and_density_levers.md) §1–2: the ambient rule is literally
/// `desired − live > 0 → spawn`, and `DensityUpdate`'s 10 / 2 batch / trickle caps only fill that deficit *faster*,
/// they do not raise the ceiling). That desired-count data is not statically recoverable (it ships in
/// the vz_state overlays; COMP extraction is unimplemented). Until that feed exists, bound live ambient
/// actors by the recovered `PopulationSimpleSpawner` pool ceiling ([`SIMPLE_SPAWNER_POOL`] = 768,
/// `cdbsizes.ini`) so emission halts at a **recovered counter** instead of running away. Callers with a
/// real desired count set [`PopulationWorld::live_cap`] per zone.
pub const POP_LIVE_CAP: u32 = SIMPLE_SPAWNER_POOL; // CONFIRM-LIVE: exact per-region cap = WAD desired count

/// The host-owned population mechanism — the `PgSysPopulation` state the fixed schedule ticks. Bundles
/// the three recovered sub-mechanisms (death retirement, the spawn-history decay, simple spawners)
/// the way [`crate`]'s doc describes the `FUN_00502510` fan-out. The game's `EngineHost` forwards the
/// population Lua verbs here; [`tick`](Self::tick) runs the per-frame update, and the resolver seam
/// drains [`take_requests`](Self::take_requests).
pub struct PopulationWorld {
    /// The budgeted death-retirement queue (`DeathCheck`/`DeathCompute`).
    pub deaths: DeathQueue,
    /// The 768-cap simple-spawner pool + four family request queues.
    pub spawners: SimpleSpawnerManager,
    /// The unit lists fired spawners choose from (empty until the host loads the `PopulationList`
    /// data).
    pub units: UnitCatalog,
    /// The live ambient-population ceiling the density gate throttles emissions against — the reimpl's
    /// analogue of the game's per-player WAD **desired count** (`DAT_00ed55c8[]`/`ed55b0[]`). Defaults
    /// to [`POP_LIVE_CAP`]; a caller with a real per-zone desired count overwrites it. Emission stops
    /// entirely once [`live`](Self::live) reaches this — the anti-runaway ceiling.
    pub live_cap: u32,
    /// Units chosen this tick, awaiting the resolver seam (drained by [`take_requests`]).
    ///
    /// [`take_requests`]: PopulationWorld::take_requests
    requests: Vec<UnitSpawn>,
    /// Entities retired this tick by the death system, awaiting despawn by the caller.
    retired: Vec<mercs2_core::Entity>,
    /// Current live ambient-population count — the reimpl's analogue of the game's live-count DATs
    /// (`DAT_016d3078` &c.): incremented by each request emitted (the caller realizes them 1:1),
    /// decremented as the death system retires bodies. `desired − live` (i.e. `live_cap − live`) is the
    /// headroom the density gate emits toward, exactly as the ambient rule `desired − live > 0 → spawn`
    /// does (`render_distance_and_density_levers.md` §2). Tracked here rather than by scanning the ECS
    /// because the game itself keeps explicit counters, and no faithful "ambient" ECS tag exists.
    live: u32,
    /// Packed 4-byte spawn-history accumulator, decayed each tick by the recovered `>>1 & 0x7f7f7f7f`
    /// op ([`decay_spawn_history`]) so a zone that spawned recently ages out of its throttle (code map
    /// §3 density-decay step; the accumulator's role in the WAD region-select throttle is data /
    /// CONFIRM-LIVE, so it is recorded + decayed here, not used to fabricate a stronger gate).
    spawn_history: u32,
    /// One-shot diagnostic latch: log the spawner-proximity picture (total / in-range / nearest) the
    /// first tick with a viewport, so a live boot shows whether the activation-radius gate found any
    /// spawner near the player or excluded them all. Debug observability, not game state.
    diag_done: bool,
}

impl Default for PopulationWorld {
    fn default() -> Self {
        PopulationWorld {
            deaths: DeathQueue::default(),
            spawners: SimpleSpawnerManager::default(),
            units: UnitCatalog::default(),
            live_cap: POP_LIVE_CAP,
            requests: Vec::new(),
            retired: Vec::new(),
            live: 0,
            spawn_history: 0,
            diag_done: false,
        }
    }
}

impl PopulationWorld {
    pub fn new() -> Self {
        PopulationWorld::default()
    }

    /// Current live ambient-population count the density gate throttles against (see the [`live`] field).
    /// `live_cap − live` is the emission headroom.
    ///
    /// [`live`]: PopulationWorld::live
    pub fn live(&self) -> u32 {
        self.live
    }

    /// `PgSysPopulation::Update` (PC `FUN_00502510`) — the per-fixed-step population tick, mirroring the
    /// recovered fan-out order (§3): **death check/compute → spawn-history decay → simple-spawner
    /// families → spawn-queue drain** (`DensityUpdate`, the fan-out's last call, is not run here). `viewports` are the camera anchors
    /// the death distance gate measures against. Each drained request's unit is chosen by its spawner's
    /// [`UnitChoice`] ([`UnitCatalog::pick`]) with `next` — the game's random draw — and, for the
    /// `Health*` rules, `owner_health(world, owner)`. Retired entities and chosen units are staged for the
    /// caller to drain ([`take_retired`](Self::take_retired) / [`take_requests`](Self::take_requests));
    /// the actual entity despawn/spawn is the resolver seam, not owned here.
    ///
    /// Idle-safe: with no pending deaths and no registered spawners it does nothing, the same
    /// data-driven way the sibling systems idle until their content exists.
    pub fn tick(
        &mut self,
        world: &mut World,
        time: &Time,
        viewports: &[Vec3],
        next: &mut dyn FnMut() -> u32,
        owner_health: &dyn Fn(&World, u32) -> f32,
    ) {
        // 1. Death check/compute — retire aged-out, far bodies (budget 20/frame). Retiring frees live
        //    headroom, exactly as the game decrements its live-count DATs (`DAT_016d3078` &c.) on death,
        //    so a saturated zone reopens for spawning as bodies age out and leave.
        let retired = self.deaths.check(time.dt, viewports);
        self.live = self.live.saturating_sub(retired.len() as u32);
        self.retired.extend(retired);
        // 2. Spawn-history decay — the recovered per-byte halving `>>1 & 0x7f7f7f7f` applied each tick
        //    (code map §3 density-decay step) so recent-spawn history ages out of its throttle.
        self.spawn_history = decay_spawn_history(self.spawn_history);
        // 3. Simple-spawner families — advance timers, enqueue fired requests to the family queues.
        //    Gated by the recovered activation-radius test (`UpdateSimpleSpawners`, §6): only spawners
        //    within a `viewport`'s activation radius fire — the rest are cached-out and hold their
        //    countdown. This is the PROXIMITY half (WHICH spawners fire, clustered around the player);
        //    it composes with the headroom gate below (HOW MANY requests are let through).
        self.spawners.update(time.dt, viewports);
        // One-shot proximity diagnostic: how many of the registered spawners sit within their
        // activation radius of the player, and how far the NEAREST one is — the datum that says whether
        // the gate is correctly clustering or excluding everything at this location.
        if !self.diag_done {
            if let Some(vp) = viewports.first() {
                self.diag_done = true;
                let sp = self.spawners.spawners();
                let mut nearest = f32::MAX;
                let mut in_range = 0u32;
                for s in sp {
                    let t = s.transform.translation;
                    let d = ((t.x - vp.x).powi(2) + (t.z - vp.z).powi(2)).sqrt();
                    nearest = nearest.min(d);
                    if s.within_activation_radius(viewports) {
                        in_range += 1;
                    }
                }
                println!(
                    "[pop-diag] {} spawners registered; {in_range} within activation radius of focus; nearest spawner {:.0} m away (focus {:.0},{:.0},{:.0})",
                    sp.len(), if nearest.is_finite() { nearest } else { -1.0 }, vp.x, vp.y, vp.z
                );
            }
        }
        // 4. Headroom-gated drain — the anti-runaway gate: emit at most `live_cap − live` requests. A
        //    saturated population (`live ≥ live_cap`) emits 0 → no runaway; requests over the gate are
        //    refused this tick (they are not realized). No per-class per-tick budget applies here: the
        //    10 / 2 of `DensityUpdate` (`density::density_update`) bound the ambient placer's calls, not
        //    the simple-spawner requests.
        let mut headroom = self.live_cap.saturating_sub(self.live); // hard desired-count ceiling
        let mut emitted = 0u32;
        for req in self.spawners.drain_requests() {
            if headroom == 0 {
                break; // desired count reached — refuse the remaining requests this tick
            }
            // The spawner's unit (`FUN_004E4150`); a rule that spawns nothing ends the request here.
            let owner = req.choice.owner;
            let Some(template) = self.units.pick(&req.choice, || owner_health(world, owner), next) else {
                continue;
            };
            headroom -= 1;
            // Record the emission into the decaying spawn-history accumulator (saturating; the low byte
            // is what `decay_spawn_history` halves back down over subsequent ticks).
            self.spawn_history = self.spawn_history.saturating_add(1);
            self.requests.push(UnitSpawn { template, transform: req.transform, group: req.group, family: req.family, owner });
            emitted += 1;
        }
        self.live += emitted;
    }

    /// Drain the units chosen so far — the resolver seam realizes each into an entity (and posts
    /// [`SPAWN_EVENT_HASH`]). Empties the staging buffer.
    pub fn take_requests(&mut self) -> Vec<UnitSpawn> {
        std::mem::take(&mut self.requests)
    }

    /// Drain the entities the death system retired — the caller despawns them from the `World`.
    pub fn take_retired(&mut self) -> Vec<mercs2_core::Entity> {
        std::mem::take(&mut self.retired)
    }

    /// `Ai.TweakAttachedSpawners` / `…InGroup` — the primary script-facing lever (§7). Applies a
    /// [`SpawnerAdjust`] over the 8-group bit loop; returns how many spawners it touched.
    pub fn tweak_attached_spawners(&mut self, adjust: &SpawnerAdjust) -> u32 {
        self.spawners.apply_adjust(adjust)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mercs2_formats::unit_list::UnitListEntry;

    /// A person unit and the one-entry list (`Simple`) every test spawner draws from.
    const PERSON: u32 = 0x8000_0001;
    const CHOICE: UnitChoice = UnitChoice { owner: 0x8000_0F00, unit_list: 0x8000_0100, weighting: 1 };

    /// A population world whose catalog serves [`CHOICE`].
    fn pop_world() -> PopulationWorld {
        let lists = std::collections::BTreeMap::from([(CHOICE.unit_list, vec![UnitListEntry { unit: PERSON, weight: 1 }])]);
        PopulationWorld { units: UnitCatalog::new(lists, Default::default()).unwrap(), ..PopulationWorld::new() }
    }

    /// One population tick with a fixed draw and full owner health.
    fn tick(pop: &mut PopulationWorld, world: &mut World, time: &Time, viewports: &[Vec3]) {
        pop.tick(world, time, viewports, &mut || 0, &|_, _| 1.0);
    }

    #[test]
    fn spawn_event_hash_is_recovered_constant() {
        assert_eq!(SPAWN_EVENT_HASH, 0x7962_caf5);
    }

    /// A registered spawner fires through the full tick and its request surfaces via `take_requests`,
    /// proving the `Update` fan-out (spawner update → queue drain) end to end.
    #[test]
    fn tick_emits_spawn_requests_from_registered_spawners() {
        let mut world = World::new();
        let mut pop = pop_world();
        pop.spawners
            .register(SimpleSpawner {
                interval: 1.0,
                countdown: 1.0,
                reload: 1.0,
                choice: CHOICE,
                family: SpawnerFamily::Window,
                transform: Transform::from_translation(Vec3::new(10.0, 0.0, 0.0)),
                ..SimpleSpawner::default()
            })
            .unwrap();

        let time = Time { dt: 1.0, ..Time::default() }; // dt = 1.0s → one tick crosses the 1.0s interval
        tick(&mut pop, &mut world, &time,&[Vec3::ZERO]);
        // The clock's dt is 1.0; the spawner's countdown 1.0 - 1.0 <= 0 fires.
        let reqs = pop.take_requests();
        assert_eq!(reqs.len(), 1, "the window spawner fired once");
        assert_eq!(reqs[0].template, PERSON, "the spawner's list chose the unit");
        assert_eq!(reqs[0].owner, CHOICE.owner);
        assert_eq!(reqs[0].transform.translation, Vec3::new(10.0, 0.0, 0.0));
        assert!(pop.take_requests().is_empty(), "requests drained");
    }

    /// **Activation-radius clustering fix.** A spawner far from every viewport emits nothing through
    /// the full tick (cached-out); once a viewport comes within its activation radius it fires. This is
    /// the recovered `UpdateSimpleSpawners` proximity gate (§6) — ambient actors spawn near the hero,
    /// not scattered across the whole ~1.3 km × 5 km map (the live bug).
    #[test]
    fn tick_gates_spawners_by_viewport_proximity() {
        let mut world = World::new();
        let mut pop = pop_world();
        pop.spawners
            .register(SimpleSpawner {
                interval: 1.0,
                countdown: 1.0,
                reload: 1.0,
                choice: CHOICE,
                family: SpawnerFamily::Window,
                // 2 km from the origin — far outside the 160 m Window activation radius.
                transform: Transform::from_translation(Vec3::new(2000.0, 0.0, 0.0)),
                ..SimpleSpawner::default()
            })
            .unwrap();
        let time = Time { dt: 1.0, ..Time::default() }; // dt 1.0 would cross the 1.0s interval — IF the spawner were active.

        // Hero far away: the spawner is cached-out — nothing fires no matter how long we wait, and its
        // countdown does not drain.
        for _ in 0..5 {
            tick(&mut pop, &mut world, &time,&[Vec3::ZERO]);
            assert!(pop.take_requests().is_empty(), "far spawner stays cached-out");
        }

        // Hero moves within the 160 m Window radius (50 m from the spawner): it resumes and fires.
        tick(&mut pop, &mut world, &time,&[Vec3::new(1950.0, 0.0, 0.0)]);
        let reqs = pop.take_requests();
        assert_eq!(reqs.len(), 1, "in-range spawner fires");
        assert_eq!(reqs[0].transform.translation, Vec3::new(2000.0, 0.0, 0.0));
    }

    /// **Anti-runaway guarantee.** With a stationary viewport and many always-firing spawners (the
    /// live repro: 29 spawners firing every tick), the population climbs to the desired-count ceiling
    /// and STAYS there — it does not realize N new actors every tick forever. Before the density gate
    /// was wired, `tick` drained every request unconditionally → +29 actors/tick, unbounded.
    #[test]
    fn population_stabilizes_at_bounded_live_count_under_constant_spawn_pressure() {
        let mut world = World::new();
        let mut pop = pop_world();
        // A small stand-in for the WAD per-region desired count so saturation is reached quickly. The
        // gate is identical at the recovered 768 default; the cap is data (see `POP_LIVE_CAP`).
        pop.live_cap = 25;
        // 29 always-firing spawners — the exact count from the live runaway report.
        for i in 0..29u8 {
            pop.spawners
                .register(SimpleSpawner {
                    interval: 1.0,
                    countdown: 1.0,
                    reload: 1.0,
                    choice: CHOICE,
                    family: SpawnerFamily::NoModel,
                    group: i % SPAWNER_GROUP_COUNT,
                    transform: Transform::from_translation(Vec3::new(i as f32, 0.0, 0.0)),
                    ..SimpleSpawner::default()
                })
                .unwrap();
        }
        let time = Time { dt: 1.0, ..Time::default() }; // dt 1.0 crosses each 1.0s interval → all 29 fire every tick

        // Drive many ticks, draining emitted requests each tick as the runtime caller would.
        for _ in 0..200 {
            tick(&mut pop, &mut world, &time,&[Vec3::ZERO]);
            let _ = pop.take_requests(); // realized by the caller; `live` already tracks the count
        }
        // Bounded: never exceeds the desired-count ceiling despite 29 spawners firing every tick.
        assert!(
            pop.live() <= 25,
            "live population must not exceed the desired-count cap; got {}",
            pop.live()
        );
        // Saturated AND stable: filled to the ceiling, and a further tick emits nothing.
        assert_eq!(pop.live(), 25, "population fills to the desired-count ceiling");
        tick(&mut pop, &mut world, &time,&[Vec3::ZERO]);
        assert!(
            pop.take_requests().is_empty(),
            "a saturated population emits zero — the anti-runaway gate holds"
        );
        assert_eq!(pop.live(), 25, "and stays at the ceiling, not +29/tick");
    }

    /// No per-class per-tick cap on the drain: `DensityUpdate`'s 10 / 2 (`0x50524B`, `0x50527B`) bound its own placer
    /// calls, not simple-spawner requests, so 29 in-range spawners firing with headroom emit 29 in one tick.
    #[test]
    fn the_drain_has_no_per_tick_class_cap() {
        let mut world = World::new();
        let mut pop = pop_world();
        for i in 0..29u8 {
            pop.spawners
                .register(SimpleSpawner {
                    interval: 1.0,
                    countdown: 1.0,
                    reload: 1.0,
                    choice: CHOICE,
                    family: SpawnerFamily::NoModel,
                    group: i % SPAWNER_GROUP_COUNT,
                    transform: Transform::from_translation(Vec3::new(i as f32, 0.0, 0.0)),
                    ..SimpleSpawner::default()
                })
                .unwrap();
        }
        tick(&mut pop, &mut world, &Time { dt: 1.0, ..Time::default() }, &[Vec3::ZERO]);
        assert_eq!(pop.take_requests().len(), 29);
        assert_eq!(pop.live(), 29);
    }

    /// The gate throttles, it does not permanently stop: as the death system retires bodies, live
    /// headroom frees and emission resumes the very next tick (up to the freed headroom).
    #[test]
    fn retiring_bodies_reopens_spawn_headroom() {
        let mut world = World::new();
        let mut pop = pop_world();
        pop.live_cap = 5;
        // Enough spawners that supply is never the limit (8 fire every tick).
        for i in 0..8u8 {
            pop.spawners
                .register(SimpleSpawner {
                    interval: 1.0,
                    countdown: 1.0,
                    reload: 1.0,
                    choice: CHOICE,
                    family: SpawnerFamily::NoModel,
                    group: i % SPAWNER_GROUP_COUNT,
                    ..SimpleSpawner::default()
                })
                .unwrap();
        }
        let time = Time { dt: 1.0, ..Time::default() };
        // Saturate to the cap.
        for _ in 0..10 {
            tick(&mut pop, &mut world, &time,&[Vec3::ZERO]);
            let _ = pop.take_requests();
        }
        assert_eq!(pop.live(), 5, "saturated at the ceiling");
        tick(&mut pop, &mut world, &time,&[Vec3::ZERO]);
        assert!(pop.take_requests().is_empty(), "no headroom → no emission");

        // Retire two far, expired bodies via the death queue → live drops, headroom frees.
        let a = world.spawn(());
        let b = world.spawn(());
        pop.deaths.push(PendingDeath { entity: a, timer: 0.0, gate: 0, position: Vec3::new(1000.0, 0.0, 0.0) });
        pop.deaths.push(PendingDeath { entity: b, timer: 0.0, gate: 0, position: Vec3::new(1000.0, 0.0, 0.0) });
        tick(&mut pop, &mut world, &time,&[Vec3::ZERO]);
        assert_eq!(pop.take_retired(), vec![b, a], "both far+expired bodies retired");
        // Spawning resumed: the freed headroom (2) was refilled this same tick, back to the ceiling.
        assert_eq!(pop.take_requests().len(), 2, "emission resumes into the freed headroom");
        assert_eq!(pop.live(), 5, "refilled to the ceiling — throttled, not stopped");
    }

    /// The death half of the tick retires a far, expired body and surfaces it via `take_retired`.
    #[test]
    fn tick_retires_dead_bodies() {
        let mut world = World::new();
        let body = world.spawn(());
        let mut pop = pop_world();
        pop.deaths.push(PendingDeath {
            entity: body,
            timer: 0.0,
            gate: 0,
            position: Vec3::new(1000.0, 0.0, 0.0),
        });
        let time = Time::default();
        tick(&mut pop, &mut world, &time,&[Vec3::ZERO]);
        assert_eq!(pop.take_retired(), vec![body]);
    }

    /// `tweak_attached_spawners` drives the group bit loop from the world bundle.
    #[test]
    fn tweak_attached_spawners_routes_to_manager() {
        let mut pop = pop_world();
        pop.spawners
            .register(SimpleSpawner { group: 2, ..SimpleSpawner::default() })
            .unwrap();
        let touched = pop.tweak_attached_spawners(&SpawnerAdjust {
            group_mask: 1 << 2,
            spawner_state: Some(SPAWNER_STATE_TERMINAL),
            ..SpawnerAdjust::default()
        });
        assert_eq!(touched, 1);
        assert!(pop.spawners.spawners()[0].is_terminal());
    }

    /// An empty population world ticks without doing anything (idle-safe).
    #[test]
    fn empty_world_tick_is_noop() {
        let mut world = World::new();
        let mut pop = pop_world();
        let time = Time::default();
        tick(&mut pop, &mut world, &time,&[]);
        assert!(pop.take_requests().is_empty());
        assert!(pop.take_retired().is_empty());
    }
}
