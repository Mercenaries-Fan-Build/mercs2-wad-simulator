# mercs2_population

The population / spawner system of the Mercenaries 2 reimplementation: the
`PgSysPopulation` per-frame tick — budgeted death retirement, the ambient density update
`DensityUpdate` (ported down to its placer, not yet ticked), and the four-family simple-spawner pool
that emits spawn requests.

## What it is

A pure-simulation library. It owns the *mechanism* the original engine owns, and stops at the seams
where the original hands off to data or to code that was never recovered.

`PopulationWorld` bundles the three recovered sub-mechanisms and ticks them in the fan-out order the
code map records for `PgSysPopulation::Update` (PC `FUN_00502510`):

1. **Death check/compute** (`death`) — a pending-death list with a **20 entries/frame** budget and a
   per-viewport squared-distance gate. A body retires only when its timer has run out **and** it is
   beyond its gate radius from *every* viewport; an expired-but-nearby body stays queued.
2. **Simple spawners** (`spawner`) — a **768**-instance pool (the `cdbsizes.ini` cap) fanned out over
   four family updaters (Window / NoModel / Hardpoint / Path), each with its own **128**-cap pending
   queue. A spawner is a countdown timer; on elapse it emits one `SpawnRequest` and reloads.
3. **Spawn-queue drain** — the queued requests are pulled out for the caller's spawn resolver.

`density` supplies the ambient half: `density_update`, the exe's `DensityUpdate` (`FUN_005051A0`)
with its vehicle / people batch (at most 10 a frame) and trickle (at most 2) dispatchers, their
timers and draws, down to the call of the placer `FUN_00508D90` (the `AmbientPlacer` seam); the
`>>1 & 0x7f7f7f7f` per-byte spawn-history decay; and the `TrafficControlEnum` gate
(`Default` / `NoTraffic` / `NoVehicles` / `NoPeds` / `BanFaction` / `SingleFaction`) that decides
whether a given faction channel may spawn in a zone. `placer` is that placer (`RoutePlacer`, gate P7):
the route scan `0x4DFF10`, the lane bounds and pickers, one vehicle per lane of type 0 or a group of one
or two people on the first lane of type 1, over two seams, the road lookup `0x4DF720` (`RoadLookup`) and
the spawn `0x50AEC0` (`AmbientSpawner`, not ported). `roads` ports the lookup (`RoadTable::lookup`,
gate P8; `TableLookup` is the placer's `RoadLookup`): the runtime road table `0x1794908` and the entry
`0x506220` builds (the road's matrix and its box on the ground), the `Road` / `LaneData` /
`LaneZeroDirection` rows through `0x649C00`'s template fallback, and the `path` asset's arc lengths
(`PathSpline`, the loader `0x460F50` with its Hermite segment length `0x463896`), over the `RoadSource`
trait (the engine's `StreamRoads`). It also ports the `Road` handler's deactivate `0x67BB40`
(`RoadTable::deactivate`, gate P9): an idle road's entry goes back to the free list (`0x633100`, the
table's remove reinserting the run after it) and the road leaves `ActiveRoads`, the list `0xDCF030` and
its index the lists' fill walks (`0x602CD0`; the add is `0x56F060`); and its begin's activation `0x506620`
(`RoadTable::activate`, gate P19, `tests/road_activate_gate.rs`, every road of the mid-mission capture): a
road with a `Road` row, an end key or a `PopulationDynamicRoad` row, and a `LaneData` row with a lane of a
type other than 2 / 3 joins the active roads and gets its entry. The engine's activation runs both as the
`Road` listener (57). `routes` fills a route list (`fill_route`, the exe's `FUN_004DFCC0`, gate P10): the road itself,
then the roads reached through the junctions at each end, breadth first through a 0x80-slot ring, up to
0x80 entries, ordered by where each starts. It reads the junctions' `RtRoadIntersection` rows through the
`Junctions` trait (`JunctionRows` over `RoadIntersections`); a junction the container lacks is built
(`regions::build_intersection`, the exe's `0x4DE3C0`) and inserted (`RoadIntersections::insert`,
`0x64A600` with its grow), gate P11. `RoadIntersections` is `ComponentMap<RoadArms>`: the component map
that the `RtPopMembership` map `0x17BFA80` shares, with its remove (`ComponentMap::remove`, `0x64A0D0` =
`0x621C40`: the slot emptied, then the run after it placed again), gate P15
(`tests/component_map_gate.rs`) on both captures' maps. Its callers `FUN_00503020`, `FUN_005049B0` and `FUN_00504C10`
are ported (below) but not wired, so `PopulationWorld::tick` does not call `density_update` yet. The road `FUN_00503020` fills list `p` from is
the active road nearest player `p`: `RoadTable::nearest` (`0x4DF0C0`, each road's entry box grown by the
radius, its lookup and lane types) with `PathSpline::nearest` (`0x461540`, the nearest of the path's points
through the entry's matrix, then the projection on the segment after it), gate P12
(`tests/nearest_road_gate.rs`) on both captures. Where the player stands on that road is the road's frame
at the nearest `t`: `PathSpline::frame` (`0x4DC990`: the segment `0x461470`, the Hermite point and
derivative `0x41BED0`, the direction and the flat across vector through the entry's matrix) and the lane
`placer::lane_select` (`0x502650`), gate P13 (`tests/path_frame_gate.rs`) on both captures. `driver`
ports `FUN_00503020`'s per-player section `0x503603..0x503CA7` (`player_roads`, gate P14,
`tests/player_roads_gate.rs`, run from the head's own frame on the mid-mission capture): the words
`0xED557C` / `0xED558C` / `0xED562C` / `0xED563C`, the frame's carried forward vector and `+0x4C`, the
`RtPopMembership` call it makes (`Membership`) and the fill request of list `p`. `ambient_driver` is the
whole function (gate P17, `tests/ambient_driver_gate.rs`, `0x503020` run whole on both captures, as captured
and rewritten): the head (`player_head`: the vehicle the player drives or left, the `RtPopMembership`
removals, the left vehicle's kind list 2, the physics object's velocity), the section, and the tail: the
level word `0x503D90`, the heights over the surface `0x503CF0` / `0x504880` (ground and waterline queries),
the turning players' look-ahead and fill `0x504C10` and the ring point `0x5049B0`. What it reads from other
systems comes through `DriverSource`; what it hands them comes back as `DriverEvent`s. Nothing calls
`ambient_driver` yet.

`spawn` is the placer's callee `FUN_0050AEC0` (gate P18, `tests/spawn_gate.rs`, the placer run with the spawn
unhooked on the mid-mission capture's route lists): on the placer's request frame `AmbientSpawn` (written once
per route candidate, carried from one lane to the next and between candidates), the lane frame `0x50A170` /
`0x462350`, the transform `0x50A3D0`, the placement `0x50A7A0` (distance, rise, the view test by kind), the
initial velocity `0x50A9F0` / `0x508CE0`, the anchors `0x501F20`, the eyes `0x505D20`, the box `0x50A4A0`, the
unit choice `0x24858B0` (the region's people or vehicle list, the draw) and the group of people around the
point (`[0x198D9C4]`, `0x40DF10` / `0x40DE80`). Its callees outside this port come through `SpawnSource` (the
lane spacing `0x5518C0`, ported as `PopMembership::members_near`, gate P20, `tests/members_near_gate.rs`: how many
`RtPathMember` members of the road on the lane lie within the distance; the view test `0x4B3C10`, the vehicle ahead `0x551C60`, the cell grid `0x4E0650`, the
world box `0x4042B0`, the region `0x4D5FB0`, the draw `0x4E86E0`, the creator `0x50AC70`). Nothing calls
`spawn` yet.

`membership` is that call's consumer, the `RtPopMembership` container `0x17BFA68` (`PopMembership`, gate P16,
`tests/membership_gate.rs`, run on the mid-mission capture): the make `0x504680`, the add `0x504760`, the
leave `0x504720` (which `0x503020`'s modes 7 / 8 make inline for a member with a row: one removal), over the
map `0x17BFA80` (`ComponentMap` of `RtPopMembership` rows), the four kind lists `0x175D8B0 + 0x3814·k`
(`KindList`: a 0x500-slot `KeyTable` and an array capped at 0x400; the remove `0x5006A0`, the add
`0x5001E0`), the road entries' counters `+0x40..+0x8B` (`0x5060F0` adds, `0x506030` takes off) and the
`RtPathMember` records (`PathMembers`). The SecuROM slot `[0x246028C]` the counters' add compares a lane's
type with is written 1 by that function's first call through its stub (`PopMembership::type_one`). The
ECS notifies (`0x665590`, `0x6656D0`) come back as `MembershipEvent`s for the caller to log. Nothing calls
the consumer yet.

`regions` supplies the desired counts `density_update` reads: `RegionPool`, the exe's 128 population
region slots and their free / pending / active lists. A `PopulationDensity` entity going live adds a
region (`add`, the component activate `0x66B3A0` -> `0x2478250`), going to sleep removes it
(`remove`, `0x66B3C0` -> `0x2465E50`); `region_select` is `FUN_004D60E0`: the list pass `0x2460960`
(a region whose widened rect holds a player's anchor becomes active), then per player the
highest-priority active region whose `LineRegion` polygon holds the anchor, the smaller edge margin
breaking ties, gives its vehicles / people, or 2 / 2 when none does. Nothing calls it per frame yet,
and the host does not add regions on activation yet. It also holds the `RtRoadIntersection` container
(`RoadIntersections`, `0x17BFE28`) and its element (`RoadArms`, 0xC4 bytes): the build `0x4DE3C0`
(`build_intersection`: each arm matched by name, its road, heading and point, the turn masks from the
`RoadIntersectionHint` rows, the link pass `0x4DE270` `link_levels` over the `RuntimePhysicalLink`
children and their `Health`, then the arm regions `0x4DEC10`), read through `IntersectionLinks`, and the
insert `0x64A600` with its grow (`RoadIntersections::insert`); gate P11 (`tests/intersection_build_gate.rs`)
runs them on both captures (the full table through `MERCS2_P11_FULL`).

`lists` is what a region's two references hold: `PopulationLists`, the runtime list table `FUN_004E8510`
builds on demand (the one `UnitCatalog` draws from), the loaded lists the acquire `0x4E90E0` makes and the
release `0x248BD20` unloads, and the unit records that count the loaded lists naming each unit and the
started lists keeping its assets requested. A list of at most four units from its first non-negative
weight requests them all; a longer one its heaviest and a working set of three. The asset calls go
through `UnitAssets` (request / release / ready / whether the unit has a bundle). The per-frame driver
`PopulationLists::tick` (`0x4E9030`) re-reads each started list's readiness into its status bytes and
turns a long list's working set over (the third member by a game-LCG draw). Nothing applies the regions'
acquires and releases to it yet.

`components` carries the population reflection components with their m2 hashes, record strides and
recovered field defaults: `PopulationDensity`, `PopulationDynamicRoad`, `PopulationFlow`,
`SkirmishZone`, `SkirmishSpawnList`, `SocialUse`, `RtPopMembership`, `RuntimeTravelGroup`, plus the
eight spawn-list channels (`SpawnFaction`: VZ / Pir / Oil / Gur / Chi / Ali / Ped + the shared
`VehicleSpawnList`).

The crate never spawns or despawns entities itself. `tick` stages `SpawnRequest`s and retired
`Entity`s; the caller drains them with `take_requests()` / `take_retired()` and performs the actual
world mutation. `mercs2_engine` re-exports the crate as `mercs2_engine::population` and holds a
`PopulationWorld` in its runtime and script host, which is where the population Lua verbs land.

## Where it comes from

Provenance as the source itself states it:

| Piece | Oracle |
| --- | --- |
| Overall system | [`docs/reverse_engineer/population_spawner_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/population_spawner_code_map.md) (the recovered `PgSysPopulation` runtime, married Xbox↔PC), plus the component census in [`docs/mercs2-ecs/02_ai_perception_population.md`](../mercs2_workshop/data/mercs2-ecs/02_ai_perception_population.md) and `ai_code_map.md` §3. |
| Per-frame fan-out | `PgSysPopulation::Update`, PC `FUN_00502510` (code map §3). |
| Death system | PC `FUN_00500b40` (DeathCheck) → `FUN_00500ac0` (DeathCompute); pending list `DAT_00dd12e8` / count `DAT_00dd13ec`, timers `DAT_017959d0[i*0xc]`. Budget **20/frame** from the Xbox `li 0x14`; the 9-entry squared-distance table from Xbox `FUN_8235efc0` (code map §4). |
| Density | Spawn-history decay `(w >> 1) & 0x7f7f7f7f` = PC `FUN_004e0510`. `DensityUpdate` = PC `FUN_005051A0` and its dispatchers `0x509680` / `0x509700` / `0x5098E0` / `0x509C50` / `0x509620` / `0x509490` / `0x5091E0` / `0x509240` / `0x509380` / `0x5093E0`, ported from the bytes; gate P1 (`tests/density_update_gate.rs`) runs them in the notes emulator on the new-game and mid-mission captures. |
| Regions | Region select PC `FUN_004D60E0`, list pass `0x2460960` (activation test `0x4D6410`, anchor test `0x4D6790`), `LineRegion` test `0x28F1000` -> `0x45EBB0`, add `0x2478250` / init `0x4D6300`, remove `0x2465E50`, ported from the bytes; gate P2 (`tests/region_select_gate.rs`) runs them in the notes emulator on the new-game and mid-mission captures. The data: `mercs2_engine::worldutil::population_region_sources`, joined to the mid-mission capture's nine regions. |
| Population lists | List table PC `FUN_004E8510` (build `0x4E83F0` / `0x4E8130`, insert `0x4EA950`), acquire `0x4E90E0` (start `0x4E8050` -> `0x4EA620` / `0x247BFB0`, unit acquire `0x2476D90`), release `0x248BD20` (`0x4E8080`, stop `0x2468EF0`, unit release `0x6D5350`, unload `0x4E80E0`), the probe-table removes `0x4EA9F0` / `0x24759D0`, the per-frame driver `0x4E9030` / `0x4EA260` (turn unload `0x248D330`, load `0x4E5500`, LCG draw `0x4EA400`), ported from the bytes; gate P4 (`tests/population_list_gate.rs`, two tables) runs them in the notes emulator on the new-game and mid-mission captures. |
| Simple spawners | `UpdateSimpleSpawners`, Xbox `FUN_82338768` ↔ PC `FUN_004e4100`; register `FUN_004e4620`; family procs `FUN_004e1590/1ad0/2110/1d50` draining queues `DAT_00dccb00/ce30/cfd0/d300` (Xbox lists `0x82C1F488/7B8/958/C88`). Class-manager `@0x00DF8510`. Instance field layout `+0x20 … +0x8c` recovered from the consumers (code map §6). |
| Pool caps | `cdbsizes.ini`: `PopulationSimpleSpawner` 768, `PopulationList` 1024, `SpawnerAdjust` 16/16, `SpawnOnDeath` 384/128 (PC image strings). |
| Component hashes/strides | The ECS census (`desc+0x24` stride, pool budget); each `*_HASH` is asserted equal to `mercs2_formats::hash::pandemic_hash_m2(ClassName)` in the crate's own tests. |
| Enums | Recovered from exe `.rdata`: `TrafficControlEnum` @`0xbc75fc` (6), `DynamicRoadTypeEnum` @`0xbc675c` (2), `FlowControlTypeEnum` @`0xbc6734` (2), `NeedTypeEnum` @`0xbc6118` (5). |
| `SPAWN_EVENT_HASH` | `0x7962caf5` — the `Event.Post` hash the spawn pipeline fires, PC `FUN_004b7ab0(0x7962caf5, …)` (code map §9). |

**Deliberately not built** (per the code map's §11 reimpl disposition): the terminal spawn worker `0x24F3200` (SecuROM-VM dispatched — the seam that turns a
`SpawnRequest` into an entity), the 9 binding-table-only cfunc bodies (§7), and the CacheIn/CacheOut
kept-ring (streaming-coupled). These are represented as inputs and seams, never as invented bodies.

## Usage

```rust
use mercs2_population::{PopulationWorld, SimpleSpawner, SpawnerFamily, UnitCatalog, UnitChoice};
use mercs2_formats::unit_list::{weighting, UnitListEntry};
use mercs2_core::glam::Vec3;
use mercs2_core::{Time, Transform, World};
use std::collections::{BTreeMap, BTreeSet};

let mut world = World::new();
let mut pop = PopulationWorld::new();

// The PopulationList data: one list of two unit templates, neither a vehicle.
let lists = BTreeMap::from([(0x8000_0100, vec![
    UnitListEntry { unit: 0x8000_0001, weight: 2 },
    UnitListEntry { unit: 0x8000_0002, weight: 1 },
])]);
pop.units = UnitCatalog::new(lists, BTreeSet::new()).unwrap();

// Register a window spawner: fires every 1.0s, group 3, choosing from that list by weight.
let choice = UnitChoice { owner: 0x0001_0000, unit_list: 0x8000_0100, weighting: weighting::SIMPLE };
pop.units.check(&choice).unwrap();
pop.spawners
    .register(SimpleSpawner {
        interval: 1.0,
        countdown: 1.0,
        reload: 1.0,
        choice,
        family: SpawnerFamily::Window,
        group: 3,
        transform: Transform::from_translation(Vec3::new(10.0, 0.0, 0.0)),
        ..SimpleSpawner::default()
    })
    .unwrap();

// Tick the system. `viewports` are the camera anchors the death distance gate measures against;
// `next` is the game's random draw; `owner_health` serves the Health* rules.
let time = Time::new(60.0);
pop.tick(&mut world, &time, &[Vec3::ZERO], &mut || 0, &|_world, _owner| 1.0);

// The resolver seam: realize each chosen unit template into an entity (and post SPAWN_EVENT_HASH).
for req in pop.take_requests() {
    let _ = (req.template, req.transform, req.group, req.family, req.owner);
}
// The caller despawns whatever the death system retired.
for e in pop.take_retired() {
    let _ = world.despawn(e);
}

// `Ai.TweakAttachedSpawners` — the 8-group bit loop; here: terminate group 3 only.
let touched = pop.tweak_attached_spawners(&SpawnerAdjust {
    group_mask: 1 << 3,
    spawner_state: Some(SPAWNER_STATE_TERMINAL),
    ..SpawnerAdjust::default()
});
assert_eq!(touched, 1);
```

The ambient density update runs one frame against the exe's inputs and its own state, and hands each
placement to an `AmbientPlacer`:

```rust
use mercs2_core::random::Lcg;
use mercs2_population::{density_update, AmbientPlacer, DensityInputs, DensityState, PlaceRequest};

struct Placer;
impl AmbientPlacer for Placer {
    fn place(&mut self, req: &PlaceRequest, _rng: &mut Lcg) -> Result<i32, String> {
        Err(format!("FUN_00508D90 not ported (site 0x{:08X})", req.site))
    }
}

let inputs = DensityInputs {
    players: 1, focus: 1,
    desired_vehicles: [2, 0, 0], desired_people: [2, 0, 0], live_vehicles: 0, live_people: 0,
    mode: [6, 0, 0], range: [0.0; 3], band: [0.0; 3], crowd: 0.0, people_off: 0, dt: 1.0 / 60.0,
};
let mut state = DensityState::default();
density_update(&inputs, &mut state, &mut Lcg::game(), &mut Placer).unwrap(); // no timer has fired yet
assert!(state.sparse); // 2 vehicles < 10 and 2 people < 5 set [0x1175D70]
```

## Modules

| Module | Owns |
| --- | --- |
| (crate root) | `PopulationWorld` — the host-owned bundle (`deaths` / `spawners` / `units`), the `tick` fan-out, the `take_requests` / `take_retired` drains, `tweak_attached_spawners`, and `SPAWN_EVENT_HASH`. |
| `death` | `DeathQueue` / `PendingDeath` + `DEATH_BUDGET_PER_FRAME` (20) and `DEATH_DISTANCE_SQ_TABLE` (9 squared radii) — the round-robin, distance-gated retirement of aged-out bodies. |
| `density` | `density_update` / `DensityInputs` / `DensityState` / `AmbientPlacer` / `PlaceRequest` — `DensityUpdate` `FUN_005051A0` down to its placer — plus `decay_spawn_history` and `traffic_allows`; the kind lists `KIND_LISTS` / `KIND_LIST_STRIDE` / `PEOPLE_KIND` 0 / `VEHICLE_KIND` 1 / `kind_list_count`, pinned to the mid-mission capture's members by `tests/kind_lists_capture.rs`. |
| `placer` | `RoutePlacer` / `RouteList` / `RouteEntry` / `Candidate` / `RoadView` / `AmbientSpawn` + the seams `RoadLookup` / `AmbientSpawner`, `route_candidates` / `lane_bounds` / `vehicle_lane` / `people_lane`, `ROUTE_CAP` 0x80 — the placer `FUN_00508D90`. |
| `roads` | `RoadTable` / `RoadEntry` / `TableLookup` + `RoadSource` / `RoadContainer` / `component_row`, `PathSpline`, `ROAD_TABLE_SLOTS` / `ROAD_POOL` 0x400 — the road lookup `FUN_004DF720` and the runtime road table `0x1794908`; the `Road` handler's activation `0x506620` (`RoadTable::activate`) and deactivate `0x67BB40`. |
| `routes` | `fill_route` / `RouteRequest` + the seam `Junctions` (`JunctionRows`: the container, the build's sources, and the keys a build added for the caller's `0x665590`), `RING_SLOTS` 0x80, `VISITED_SLOTS` 0x100, `JUNCTION_ROADS` 6 — the route list fill `FUN_004DFCC0`. |
| `regions` | `RegionPool` / `Region` / `RegionInputs` / `RegionFrame` / `RegionOp` / `LineRegions` + `REGION_POOL` 128, `DEFAULT_DESIRED` 2 — the population regions and the region select `FUN_004D60E0`; `RoadIntersections` / `RoadArms` / `IntersectionLinks`, `build_intersection` / `link_levels`, `ARM_NAMES` — the `RtRoadIntersection` container, its build `0x4DE3C0` and insert `0x64A600`. |
| `spawner` | `SimpleSpawnerManager` / `SimpleSpawner` / `SpawnQueue` / `SpawnRequest` / `SpawnerAdjust` / `SpawnerFamily` + `SIMPLE_SPAWNER_POOL` 768, `SPAWN_QUEUE_CAP`, `SPAWNER_GROUP_COUNT` 8, `SPAWNER_STATE_TERMINAL` 5, `WINDOW_RADIUS_SQ` 160². |
| `lists` | `PopulationLists` / `ListTable` / `ListRecord` / `UnitRecord` / `KeySet` / `UnitAssets` — the population-list layer: the list table `FUN_004E8510`, the loaded-list acquire `0x4E90E0` / release `0x248BD20`, the unit records. |
| `units` | `UnitCatalog` / `UnitChoice` — what a fired spawner spawns (`FUN_004E4150`): its `UnitList` drawn by its `UnitListWeighting` over the `PopulationList` data (`mercs2_formats::unit_list`), with the `Exhaustive*` bags and the vehicle set. |
| `slot_table` | The pursuit/skirmish seed-table constants (`FUN_004d9840` / `FUN_004d742c`). |
| `components` | The population reflection components with their m2 hashes, strides, pool budgets and recovered defaults, plus the `TrafficControl` / `DynamicRoadType` / `FlowControlType` / `NeedType` enums and the `SpawnFaction` spawn-list channels. |

## Notes / gotchas

* **The crate emits requests; it does not spawn.** The terminal commit (`SpawnRequest` → entity) is the
  SecuROM-VM-dispatched worker `0x24F3200` in the original — a seam handled by the caller's resolver.
  Same on the other side: `tick` stages retired entities, the caller despawns them.
* **Confirm-live items are flagged in the source, not smoothed over.**
  * The death distance table's numeric constants were read on **Xbox** (`FUN_8235efc0`); the PC gate
    uses the same distance-select logic but the values were not read out on PC (§10.4).
* **`PopulationDensity` is the seven words the region init `0x4D6300` reads**: vehicles, people, two
  name references, priority, traffic control, faction. `SkirmishSpawnList::slots` is six raw ints — the
  engine mechanism picks *a slot*, the *meaning* is content-authored data.
* **A region's `+0x3C` is unknown where it needs the faction hash `0x4DEE00`** (`Region::mask` `None`);
  nothing ported reads it.
* **`RegionFrame::changed` marks unported work.** When a region changed list, retail requeues the
  membership pool `[0x17BFE48]` for a containing-region lookup (`0x2460C77` -> `0x4DEC10`); the
  reference calls (`RegionOp`) belong to the population lists, also unported.
* **Bounds.** A full spawn queue **drops** overflow (counted by `SpawnQueue::dropped()`), it does not
  overwrite; `SimpleSpawnerManager::register` **refuses** the 769th spawner (returns `None`).
* **`PopulationSimpleSpawner` is a class-manager, not a flat descriptor** — which is why it never
  appeared in the 231-class registry TSVs.
* The 7 and 8 the density dispatchers test are the per-player mode `[0xED558C + 4p]`, not faction types:
  those players take `FUN_00509700` in the vehicle batch and are skipped by the vehicle trickle.
* **Which count is people and which vehicles is read from the members, not the code.** Kind list 0
  (`[0x175D8B0]`) holds the mid-mission capture's five ambient humans, kind list 1 (`[0x17610C4]`) its
  twelve vehicles; `0x5051A0` nets `[0xED55C8]` against `[0x17610C4]`, so `0xED55C8`, the batch
  `0x509680` and the placer's lane-0 path are the vehicles' (`tests/kind_lists_capture.rs`).
</content>
</invoke>
