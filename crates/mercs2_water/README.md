# mercs2_water

Water for the Mercenaries 2 reimplementation: the static watermap query, the
executable's waterline query, and the third-person swim-state FSM, plus the `AiWaterZone` tag.

## What it is

The engine-owned water *mechanism* — the compiled-logic half of the water system, with the render pass
kept out of scope (it lives on the other side of a seam, in `mercs2_engine`).

Concretely the crate provides:

- **`Watermap`** — the static water asset (type hash `0x4D7D30C4`, `watr` UCFX chunk): a Layer-0 f32
  surface-height field + a Layer-1 `u8` wet mask over a 257×257 grid of 32 m cells. Parses raw `watr`
  bytes, maps world XZ → cell (nearest-cell, clamped), and answers the waterline query as a
  `WaterSample { is_water, surface_height }`. Also emits a CPU surface mesh (one flat quad per wet cell
  at that cell's height) for a translucent water pass.
- **`Waterline` / `WaveTable` / `WaveRecord`** — the executable's waterline query (pc-v10), in the
  listing's `f32` operation order: `FUN_00481710` (bilinear static height over the four cells around the
  point; false when all four are dry), the 20 global wave records `FUN_00480AF0` builds with
  `FUN_004800A0` and their amplitude sum, the 8192-entry sine table of the image (`0xCF2900`, shipped as
  `mercs2_core`'s `data/sine_table_cf2900.bin`, re-exported here), and the two queries `FUN_004803A0` (static height and the first wave
  record) and `FUN_00480440` with flag 1 (static height and wave records 0..k). Each returns the
  function's byte and what `*out` holds afterwards. Flag 0 of `FUN_00480440` adds `FUN_00481CA0` and
  panics here. `WaterWorld::waterline()` hands the query out over the loaded watermap;
  `WaterWorld::advance_waterline_clock(dt)` is `FUN_00466B80`'s clock step (`[0x11759FC] += dt`, stored
  as the water object's time `+0xCA0` when a watermap is loaded). The game runs it once a frame with the
  frame's time, in the frame job `0xE4FBF71F` the master tick waits for before its physics stepper and its
  weapon tick (`0x4C974D`, `0x4C9847`, `0x4C988F`, `0x4C9A1D`); the engine's `GameRuntime::tick` advances it
  first.
- **`Swimmer` / `SwimState` / `SwimConfig`** — the TPS swim FSM (`OnLand → Wading → Swimming →
  Submerged`), classified from feet-depth below the sampled surface, with a hysteresis band so a
  character bobbing at a boundary does not chatter. `update_swim_state` is the per-fixed-step ECS
  system.
- **`AiWaterZone`** — the AI water-type reflection tag (hash `0xdf6533de`, stride `0x04`), carried as a
  raw enum column.
- **`WaterWorld`** — the world-global bundle (loaded watermap + `SwimConfig`) the sim holds; `tick()`
  drives every `Swimmer` in the ECS `World` and is a no-op until a watermap is streamed in.

## Where it comes from

Provenance as the source states it:

- [`docs/reverse_engineer/water_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/water_code_map.md) (the sky/decal/water PC code maps).
- `docs/watermap_format.md` — the recovered `watr` layout: header (`layer_count`, `grid_width` 257,
  `grid_height` 257, `cell_size_m` 32.0, `height_min_m` −50.0, `height_max_m` ≈325.26, 3 unknown
  trailing fields), Layer 0 heights, Layer 1 wet mask. The type hash is asserted in-crate to equal
  `pandemic_hash_m2("watermap")`.
- `FUN_00480440` — the exe's waterline query. Its *exact* return packing (height vs boolean) is a
  SecuROM-island confirm-live item (code map §5), so the crate returns **both** facts and lets the
  caller pick.
- [`havok_contact/n10/buoyancy_action_spec.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n10/buoyancy_action_spec.md) — the game's buoyancy action
  (`FUN_00458AC0`), which is `mercs2_physics::hkp::buoyancy` and asks this crate's `Waterline` its two
  queries; the `Buoyancy` component's five floats are read by `mercs2_formats::physics_components`.
- [`docs/reverse_engineer/ai_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/ai_code_map.md) §3/§4 — `AiWaterZone` hash `0xdf6533de`, builders
  `FUN_0065c520` / `FUN_00641560`, stride `0x04`.

## Usage

```rust
use mercs2_core::glam::Vec3;
use mercs2_core::{Transform, World};
use mercs2_water::{
    Swimmer, SwimState, WaterWorld, Watermap, CELL_SIZE_M, GRID_DIM, OPEN_WATER_SURFACE_M,
};

let mut world = World::new();
let swimmer = world.spawn((
    Swimmer::new(),
    Transform::from_translation(Vec3::new(0.0, -50.0, 0.0)),
));

let mut water = WaterWorld::new();
// Real asset: Watermap::from_watr_bytes(&watr_payload)?  — here, a uniform stand-in.
water.set_watermap(Watermap::uniform(GRID_DIM, CELL_SIZE_M, OPEN_WATER_SURFACE_M, true));

// The waterline query (the engine-owned half of FUN_00480440).
assert!(water.is_water(0.0, 0.0));
assert_eq!(water.water_surface_height(0.0, 0.0), Some(OPEN_WATER_SURFACE_M));

// Per-fixed-step: advance every Swimmer's FSM against the watermap.
water.tick(&mut world);
assert_eq!(world.get::<&Swimmer>(swimmer).unwrap().state, SwimState::Submerged);
```

## Modules

- `watermap` — the static `watr` asset: `watr` parse, grid→world mapping, the wet/height query
  (`WaterSample`), the static HeightMap and ClipMap (`static_maps`, `FUN_004834D0`) and the vertex shaders'
  `HeightScalingParams` (`height_scaling_params`, `FUN_00487540`).
- `grid` — the projected grid's `SubDivParams` and `WakeWorldUV` (`build_grid`, `FUN_00486390`).
- `waterline` — the executable's waterline query: `static_height` (`FUN_00481710`), `WaveRecord::new`
  (`FUN_004800A0`), `WaveTable::build` (`FUN_00480AF0`), `sine` (`0xCF2900`), `Waterline::query_first`
  (`FUN_004803A0`), `Waterline::query_full` (`FUN_00480440`, flag 1). Spec:
  [`buoyancy_action_spec.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n10/buoyancy_action_spec.md) §10.
  Gates: `tests/waterline_n10.rs` and, with the `retail` feature, `tests/waterline_n10_retail.rs`, on the
  tables in `gate_data/n10_water/` (the 20 wave records and the sine table as two captures hold them;
  both queries executed from the image on 1,500 points per capture).
- `swim` — the TPS swim-state FSM (`SwimState`, `SwimConfig`, `Swimmer`, `update_swim_state`).
- `zone` — the `AiWaterZone` reflection component (raw enum column).

The crate root additionally owns `WaterWorld`, the world-global water state (watermap + swim config)
with the per-fixed-step `tick`.

## Notes / gotchas

- **Sea level is not Y=0.** In the retail Maracaibo watermap the open-water plateau sits near
  **−36.0 m** (`OPEN_WATER_SURFACE_M`); dry cells store exactly the header's `height_min_m` = **−50.0**
  (`HEIGHT_MIN_M`) as a sentinel. Always gate on `is_water` before trusting `surface_height`.
- **Nearest-cell, never bilinear.** Layer 1 is a categorical mask and Layer 0 mixes the −50 dry
  sentinel with real wet heights, so interpolating across a shoreline would smear both. The engine
  samples the discrete field; so does this crate.
- **Only Layers 0 and 1 are modelled.** Layers 2–3 (coastal-variant / sparse-override, a hypothesis)
  and a 33,290-byte footer are left unread — the format doc marks them unconfirmed.
- **The grid origin is a hypothesis.** The centred mapping (index 0 → `-(dim-1)/2 * cell`; −4096 m for
  257 @ 32 m) is what the format doc proposes and what `from_watr_bytes` uses, but it is stored as the
  public `origin_x` / `origin_z` fields so an exe-confirmed origin can override it.
- **Swim thresholds are gameplay-derived, not exe-recovered.** `SwimConfig`'s `wade_depth` (1.0 m),
  `swim_depth` (1.7 m) and `hysteresis_m` (0.1 m) come from a ~1.8 m human, not from the code map. The
  state vocabulary and the depth-drives-state shape are faithful; the numbers are tunable config.
- **`AiWaterZoneEnum` member names are not recovered** — the code map lists the table but does not
  itemise it, so the zone value is carried raw.
- **Deliberately out of scope here:** the water *render* pass (wake → occlusion → reflection → surface,
  the ping-pong `pHeightS`/`pNormalS`/`pFoamMas` sim RTs, the reflection mirror-matrix, `PgWater*`
  shaders, `OWater::LOD` tessellation banding — code map §1–§3). The wave field is the
  exe's 20 Gerstner records (`waterline::WaveTable`), on top of the static waterline. Motion blur is **absent on PC** per the code
  map, and nothing here fabricates it.
