---
covers: [crates/mercs2_core/src/lib.rs, crates/mercs2_core/src/components.rs]
---

# `mercs2_core` — ECS Simulation Spine + Multi-Entity Scene

[`tools/wad_simulator/crates/mercs2_core`](../../crates/mercs2_core) is the renderer/asset-agnostic **simulation
spine** for the 64-bit native reimplementation (see
[`docs/modernization/00_charter.md`](00_charter.md)). The design decision was to **mirror the original
engine's architecture**, with an ECS crate as the substrate.

> Note: this documents the *modernization Rust reimplementation's* ECS. It is distinct
> from [`docs/mercs2-ecs/`](../../crates/mercs2_workshop/data/mercs2-ecs/), which documents the *original game's* native reflection-based
> component system.

## Crate contents (`mercs2_core`)

- **`hecs`** re-exported as the ECS storage substrate (`pub use hecs; World =
  hecs::World`). Chosen over `bevy_ecs` so **we own the explicit system order** (mirror
  the exe's tick), with no auto-scheduler reorder and no version churn.
- **`Time`** — fixed-timestep clock: `Time::new(hz)`, `fixed_dt/dt/elapsed/tick`,
  accumulator, `max_steps = 8` spiral-of-death clamp.
- **`Schedule`** — ordered named systems: `add_system(name, FnMut(&mut World, &Time))`,
  `run_fixed()` drains the accumulator. **Registration order = execution order.**
- **Components** (`components.rs`), all in canonical game space (LH +Y up, see
  `coordinate_systems.md`):
  - `Transform { translation, rotation, scale }` (glam) with `.matrix()`
  - `ModelRef { model: u32 }`
  - `AnimState { clip, time, speed, playing }` (+ `prev_clip/prev_time/blend` for
    crossfades, added with the locomotion work)
  - `SkinPalette { mats: Vec<[[f32;4];4]> }` — the **sim → render hand-off**

## Engine wiring

- **Clip playback** (`mercs2_engine::scene::animate_assetstore`): at the fixed tick, for every
  entity with `{AnimState, SkinPalette, ModelRef}`, advances `AnimState.time` and samples the
  clip through the `pose` Havok math into `SkinPalette`.
- **Multi-entity Scene + asset store** (`mercs2_engine/src/scene.rs`): `Scene` owns
  shared GPU state once + a per-model GPU store (`ModelGpu`, keyed by hash) + per-entity
  GPU resources (`EntityGpu`: own MVP uniform group0 + bone-palette group2).
  `AssetStore` / `ModelAnim` is the CPU rig+clip store shared to the animation system via
  `Rc`. `Scene::load_model(hash, …)` uploads once (idempotent per hash);
  `Scene::render(&World)` snapshots drawable `(Transform, ModelRef, SkinPalette)` entities
  and draws each model's groups with `view_proj · (entity_model · fit)`.

## Related

`mercs2_script` (the script host, on the game's Lua 5.1.5 VM vendored by `mercs2_luac`) drives the
shared `World` through the `EngineHost` seam. See `world_terrain_loader.md` and `00_charter.md`.
