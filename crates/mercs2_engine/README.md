# mercs2_engine

The native 64-bit engine of the Mercenaries 2 modernization — a Rust/wgpu reimplementation that runs
the retail game's own data (see `docs/modernization/00_charter.md`).

## What it is

A **pure library** (no binary, no `main`, no argument parsing). The engine is asset-agnostic
machinery; the game exe (`mercs2_game`) and the tooling (`mercs2_probe`) depend on it and configure
it. It provides:

- **An application shell** — one `winit` event loop + wgpu device/surface, `Time`, the fixed-step
  tick, raw input plumbing, background-load polling and the loading screen. A `Game` implementor
  supplies only *policy* through hooks (`config` / `spawn_loader` / `setup` / `settle` / `update` /
  `fixed_update` / `render_prep` / `ui` / `loading_screen`). `settle` is called once a frame after
  `setup` until it answers `Settle::Done`, the loading screen drawn in between (or the game's own
  frame, `Settle::Drawn`); `loading_screen` has a play frame show the loading screen in place of the
  world. `Scene::stage_front_layers` draws prepared Flash and Bink layers over a world frame. Both boots — the dev free-fly and the TPS game — run on
  this single loop (`app`).
- **A streaming world** — `game_world::run_game_world` owns the background WAD loader and the
  per-frame streaming executor: it loads/unloads c3 cells and terrain tiles and wakes/hibernates
  `ModelName` props by proximity.
- **The asset layer** — `AssetSource` (a base `vz.wad` plus an ordered stack of patch/overlay WADs,
  last-writer-wins) over a block-residency `AssetRegistry` whose hash-keyed chunk tables are
  first-wins, mirroring retail. Cross-block model assembly, texture extraction and high-mip
  streaming live here.
- **A render path** — a named-node render graph, a shadow-depth pass, a forward color pass with sky,
  an HDR + bloom post chain, a translucent water-surface node, a CPU billboard particle pass, and a
  2D UI/text overlay. Shaders are in `src/*.wgsl`.
- **The Lua host + simulation cluster** — `script_host` implements `mercs2_script`'s `EngineHost`
  seam; `spawn` resolves a template to an ECS archetype; `runtime`/`gameplay` tick the fleet
  subsystems (physics / vehicle / combat / audio) over the `mercs2_core` ECS `World`.

The engine also **owns and re-exports** every mechanism crate, so the game can depend on the engine
alone: `mercs2_engine::{ai, anim, audio, combat, decal, faction, physics, population, script,
vehicle}`, plus `widgets` (`mercs2_ui`, the retained HUD widget tree) and `water_sim` (`mercs2_water`,
the watermap/swim data crate) — renamed to avoid clashing with the engine's own `ui` and `water`
render modules.

## Where it comes from

The engine consumes the **original game's data** (WADs) through `mercs2_formats`; the retail exe and
its decompilation remain the oracle/spec, not the shipping artifact. The provenance the source
itself records:

| Subsystem | Oracle |
|---|---|
| `render_graph` — per-viewport pass order | `FUN_00466d40`, the one shared scene-pass driver ([`docs/reverse_engineer/render_core_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/render_core_code_map.md) §5/§11, `water_code_map.md` §2, `shadow_code_map.md` §4) |
| `render_state` — the per-segment draw gate, distance LOD and fade | `FUN_004722a0` (blob-shadow pass) / `FUN_00472a50` (main pass); `view_state` recomputed per frame from the box metric (`0x476D60`) through the selector `0x477240` / `0x470740`, the fade and record alphas of `0x477490`, the fade range of `0x466A00` / `0x669854` ([render distance §B](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/render_distance/distance_spec.md)); gated in `tests/n12_distance_lod.rs` and `tests/n12_distance_retail.rs`. `docs/modernization/model_render_gate_spec.md` |
| `projection` — near/far planes, camera record, projection | `FUN_007140B0` (ViewDistance far), `0x713A40` (near formula), `0x70B100` (blend channels, `Graphics.Camera.SetNearFar`/`RestoreNearFar`), `FUN_00858F30` (projection through the sine table, X mirrored), the billboard far plane of `0x856ED0` ([render distance §A, §D](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/render_distance/distance_spec.md)); gated in `tests/n12_camera_planes.rs` |
| `registry` — chunk registry insert is **first-wins** | `FUN_004cc130`; the probe `FUN_008242b0` is `slot = key % size` with an 8-way unrolled linear scan (verified live) |
| `camera` — mode-based rig + presets | [`docs/reverse_engineer/camera_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/camera_code_map.md); `HumanCameraModifier` schema defaults from `FUN_0065eaf0`, `CameraCarPreset` from `FUN_0065e1d0`; on-foot offset from a live x32dbg capture; near/far are the camera record's (`projection`); `car_view` frames `mercs2_vehicle`'s car camera (`FUN_00716E30`) from the vehicle's `CameraCarPreset` record, its FOV `[0xDFBE68]`·lerp(DefaultFov, MaxFov) radians into the record. On foot the view is `human_camera`'s; the on-foot preset frames only the seats whose camera is not read |
| `human_camera` — the on-foot camera | the human camera `FUN_0071DC40` / `FUN_0071E730` (vtable `0xBD2100`) as [`docs/reverse_engineer/controls/camera/human_camera_findings.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/controls/camera/human_camera_findings.md) reads it: the pitch parameter and the Bézier eye / look curves (`FUN_0070CCA0`, presets `FUN_0071ADF0`), the stick blocks and their lo / mid / hi tables (`FUN_0071A910`, `FUN_0071A780`, `FUN_0071ED40`), the mouse at 0.75°·30dt, the eased collision pull-in (`FUN_00713A40`), and the FOV the projection builder `FUN_00858F30` scales by the snapped 4:3 / 16:9 aspect |
| `onfoot` — the on-foot mapper | `FUN_0069C100` as [`docs/reverse_engineer/controls/onfoot_velocity_and_camera.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/controls/onfoot_velocity_and_camera.md) and the controls `README.md` §3 read it: the camera-relative move (Walk ×0.4 on forward, minimum 0.25), sprint, jump on its press within the jump grace, hold-to-crouch with its move lock, and the aim stance (`ControllerPlayer.TimeForAimState`), under the on-foot mask `0x027FFFFE` |
| `water` — the water-surface node | the exe's `FUN_00487540` / `FUN_00487dd0` slot |
| `model` — cross-block LOD assembly | the `<model>_P00N_Q(3-N)` block chain; only the resident block ships `HIER`/`SEGM`/`MTRL`/`SWIT` |
| `input` — action bindings and the input record | the retail `Mercs2.ini` (`[Actions1]`, `[Actions2]`, `[Mouse]`, `[Joystick] Invert`, `[Controller (XBOX 360 For Windows)]`); `Input::record` fills the per-frame record as `FUN_004FB270` does (each action's pad byte `0x00B9BCB0` from its gamepad binds through the 40/255 rescaled dead zone, a held key ORing 255 in, the mouse × `[Mouse] Sensitivity` × 0.02) |
| `wad` — install discovery | `HKLM\SOFTWARE\WOW6432Node\EA Games\Mercenaries 2 World in Flames` → `Install Dir` + `data\vz.wad` |

The engine/game boundary rule is `docs/modernization/pangea_engine_alignment.md` §6: **mechanism →
engine; selection / content / tunables → game.**

## Usage

This is a library — there is nothing to `cargo run`. Boot the streaming world in-process and use the
`populate` hook to spawn your own entities once the base geometry has loaded:

```rust
use mercs2_engine::{game_world, wad};

fn main() {
    // Find the retail install (Windows registry), or pass a path.
    let vz = wad::registry_vz_wad().expect("vz.wad not found");

    pollster::block_on(game_world::run_game_world(
        vz,
        Some([3794.0, 451.0, -3911.0]), // spawn; None = default exterior bird's-eye
        Vec::new(),                     // vz_state overlay layer names
        |_world: &mut mercs2_core::World,
         _scene: &mut mercs2_engine::scene::Scene,
         _wad: &mut wad::Wad| {
            // GAME hook: base geometry is loaded — spawn the player, interiors, ...
        },
    ));
}
```

Opening the asset stack directly (base + the sibling `vz-patch.wad`, auto-discovered):

```rust
use mercs2_engine::asset::AssetSource;

let mut src = AssetSource::discover("C:/.../data/vz.wad", &[])?;
let container = src.extract_container(0x9FCAE910)?; // oc_veh_helicopter_md500
let tex = src.extract_texture_hires(0x22101D86)?;
# Ok::<(), String>(())
```

For a full game rather than the free-fly boot, implement `app::Game` and call `app::run(game)` — the
engine owns the window, loop and render; you supply the config, the loader, and the per-frame policy.

## Modules

| Module | Owns |
|---|---|
| `app` | The application shell: winit event loop, `Game` trait, `GameConfig`, `Ctx`, fixed step, loading screen; the look's mouse motion, taken once a frame (`Ctx::mouse_delta`) from raw device deltas, or from the cursor's offsets from the window centre until ten raw deltas have arrived or for good once one is an absolute coordinate, the cursor's position at a grab never counting as motion. |
| `asset` | `AssetSource` — base WAD + ordered overlay/patch stack, resolved last-wins. |
| `camera` | Mode-based camera rig (`CameraMode` → `CameraPreset`), the car camera's pose (`car_pose`) and the camera collision `FUN_00713A40` / `FUN_007112E0` (`CameraCollision`, `collision_cast`) through the game's world ray, gated in `tests/camera_collision.rs`. |
| `diag` | Headless, render-agnostic diagnostic/export subcommands consumed by `mercs2_probe`. |
| `game_world` | `run_game_world` + `StreamingWorld`: the streaming executor and its render-coupled WAD loaders. |
| `gameplay` | `GameplaySystems` — the fleet subsystems (physics/vehicle/combat/audio) wired into the fixed tick; the three vehicle control rings (`post_controls`) and their pump before the drive step. |
| `havok` | The Havok bodies of the streamed world and of the boats, built through `mercs2_physics::hkp::body` (pc-v10's `FUN_0041B0D0` / CreatePhysics): the owner classes' layer records and qualities (`CLASS_RECORDS`, reconstructed from two captures; the static owner's from its build slot `0x435E30` with the entity's `_BuildingPhysics` row, `static_record`), the intact node-enable bitset (the model's activation table), a unit's fixed bodies (`fixed_unit`), a dynamic prop's bodies with their buoyancy actions and gravity scalers (`placed_owner`, `prop_record`, `prop_unit`), the boat's body (`boat`), and the interim checks: `interim_unsupported` and `interim_transform_shape`, which keep a model whose bodies the port cannot build out of the Havok world, and `interim_unsupported_boat`, which refuses a boat whose body could meet a fixed body of the world (`world_fixed_sides`: the fixed owner classes' layers and the shapes construction builds) in a pair whose agent is not ported, decided with the dispatcher's agent3 table and the filter, walking each pair down to its child pairs (a list's children, a MOPP's triangles under a convex child, and the triangle pairs of a MOPP child against a MOPP child). |
| `input` | Data-driven action/binding layer from `Mercs2.ini`; keyboard, mouse and `gilrs` gamepad; the per-frame input record (`Input::record`). |
| `mesh` | UCFX container → indexed geometry (`Vertex`, `BoneRig`). |
| `model` | Cross-block model assembly over the `_P00N_Q` LOD chain. |
| `particles` | CPU billboard particle system driven by `fxdict` effect templates. |
| `human_camera` | `HumanCamera` — the on-foot camera. |
| `projection` | The camera owners' records, ViewDistance far, near formula, blend channels and the projection builder. |
| `onfoot` | `OnFootMapper` — the input record into the hero's locomotion records and the human camera's look records. |
| `player` | `PlayerController` — the hero's on-foot physics actor (`mercs2_player::locomotion`). |
| `pose` | Skinning-palette recomposition from a `BoneRig` + local transforms. |
| `post` | HDR target + bright-pass → gaussian bloom → tone-map chain (fallible; degrades to plain forward). |
| `registry` | `AssetRegistry` — block residency + hash-keyed chunk tables (first-wins). |
| `render` | Shared render types + wgpu helper glue (`LoadedModel`, `ClipAnim`, `TexMap`, `LoadProgress`). |
| `render_graph` | The named-node scene pass order recovered from `FUN_00466d40`. |
| `render_state` | Per-object render state + the three-clause per-segment draw gate. |
| `runtime` | `GameRuntime` — realizes script spawn intents and ticks the fleet; no GPU state. |
| `scene` | The multi-entity wgpu `Scene` renderer over the ECS `World`. |
| `script_host` | `GameScriptHost` — the engine's `EngineHost` impl; records `Pg.Spawn` intents. |
| `spawn` | `SpawnResolver` — spawn template → ECS archetype (plain prop vs. full fleet entity). |
| `ui` | 2D overlay pass: screen-space quads + monospace text (`ui.wgsl`). |
| `wad` | FFCS/`vz.wad` access: open, block decompress, ASET/container extraction, textures. |
| `water` | `WaterNode` — the water-surface `RenderNode`: the projected grid, the sim maps and the vertex stage of the exe; the fragment stage is a stand-in. |
| `worldutil` | Render-agnostic world/asset helpers: `HeightMap`, the streaming decision catalog, reverse-hash utils. |

## Notes / gotchas

- **The Havok world's game side is `havok`.** The runtime holds the one world
  (`mercs2_physics::hkp::HavokWorld`) and its game side (`havok::HavokGame`): the add queue of 64
  (`0x413260`, flushed by the frame's step and by an enqueue that finds it full: six bodies or fewer
  by single adds, more as one batch, all asleep), the link on each body with its two listeners
  (`havok::Links`: added, `0x41C190`, which adds the body's actions and wakes it when its `+0x5A` is
  set or it moves; deactivated, `0x41C270`, the actions' sleep veto), and the owner's physics on and
  off (`0x4301A0`, `0x41D630`). The streamer (`StreamingWorld`) builds the bodies of each awake
  terrain tile (a terrain owner's, from the terrainmesh's `PHY2`), placed prop (a static owner's) and
  c3 cell model (a static owner's) at the same wake / load / hibernate / unload events that produce
  its `CollisionOp`s, and hands them over as `HavokOp`s (`take_havok_ops`) to
  `GameRuntime::apply_havok_ops`; it builds each boat's body by CreatePhysics with system groups from
  the one counter it owns, and the boat's entity carries that body until `havok::step` makes it an
  entity of the world with its action. `havok::step` is the frame's physics step, and `havok::frame`
  the water clock's advance followed by it, in the master tick's order (`GameRuntime::tick`); the game writes each unit's `Transform` from `HavokGame::unit_transforms`, and
  for a unit its body moved also its SceneObject row and, from `StreamingWorld::moved_collision`, the
  `StaticCollision` copy of its triangles.
  A placed prop's owner comes from its physics component, its own or its template's
  (`worldutil::EntityPhysics`, `havok::placed_owner`): `_BuildingPhysics`, or none, gives the static
  owner's fixed bodies; `_PropPhysics` gives the dynamic prop's owner (`havok::prop_unit`: CreatePhysics
  with the row's `Mass`, the layer record its build slot `0x43CCD0` picks, one buoyancy action per link
  body and, with a `PhysicsPropertyGravityScaler` row, a gravity scaler; `HavokOp::InsertOwner`,
  `HavokGame::insert_owner`), whose bodies enter the world asleep unless the entity has a
  `PhysicsDefaultActivator`; another component's owner class (`_DebrisPhysics`, …) is not built. The
  step applies each action of the active islands: a buoyancy action on the water mechanism's two
  waterline queries (`riding::Waters`), its link's submerged fraction kept on
  `HavokGame::buoyancy_of`, its splash and sunk records in `HavokGame::buoyancy_events`, which nothing
  consumes. A terrain tile's bodies are a terrain owner's (`HavokOp::Insert` carries the owner class;
  `HavokGame::insert_terrain_unit`): each enters the cell table `0xE793A0` (`HavokGame::cells`, the
  slot of its root shape's box, `FUN_00442030`) and leaves it when the unit is removed (`0x602E00`); a
  boat's pre-step asks the ground query `FUN_004423A0` through those cells (`HavokGame::ground`,
  `riding::BoatAround`). Gated in the retail tests against the captures' cells: the port's cells are
  the captures' word for word, and the ground query and the shape rays through them equal the exe's
  on every row of `gate_data/n11_raycast/`. A dynamic body under the static owner, a prop whose `Mass` of 0 calls
  `hkpRigidBody::setMotionType`, and a unit with several moving bodies are kept out by the interim
  checks. The cameras cast the game's world ray and the followed-object cast into this world. The hero's ground and capsule, wheel rays and bullets query the
  `StaticCollision` triangles; cars, tanks and helicopters keep their own drive models; parked
  (dormant) vehicles have static collision and no body in the world. A model the interim check
  refuses is reported once on stderr (`[havok] model 0x…`) and counted in the streamer's collision
  stats line (`havok: units=… interim=…`); a boat whose body could meet a fixed body in a pair the
  port does not collide is refused when it is built (`havok::interim_unsupported_boat`), and boarding
  it is refused.

- **Two different "overlay" vocabularies — do not conflate.** `AssetSource`'s overlays are whole patch
  **WAD files** stacked on top of the base. The `overlays` argument to `run_game_world` is a different
  thing: `vz_state` **layers inside one wad**, which the free-fly boot requests as dynamic layers.
- **Placed entities arrive by layer loads.** `StreamingWorld` starts empty; the layer requests on the
  shared `GuidMap` (`Pg.LoadLayer` & co., `Sys.RequiredAsset` for `<level>_base`) instantiate each
  layer's own container — catalog, hibernation grid, SceneObject rows, names, LandingZone rows,
  population regions, lights — per [`docs/reverse_engineer/layer_load_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/layer_load_code_map.md). A headless
  `step_headless` runs the same layers, grid and activations with no presentation (the boot tests,
  `mercs2_autoplay`).
- **The two resolution rules run at once, in opposite directions.** Which *block* becomes resident for
  a hash is resolved by walking the WAD stack in reverse (**last** overlay wins). Once a block is
  resident, its chunks register into the global tables **first**-wins. That is exactly how retail
  composes them.
- **Deliberate divergence from retail:** retail never evicts registry entries and stores no owning
  block id, so a stale reference resolves to a null sentinel and is dereferenced unchecked (the AV at
  `0x47AA5C`). This engine tracks the owning block, evicts its chunks with it, and returns `None`.
- **LOD rung and destruction state are orthogonal axes** of the draw gate, not one mechanism. Getting
  this backwards put an intact helicopter and its wreck on screen simultaneously.
- **A streamed instance of a model with a state machine draws through its activation table.**
  `StreamingWorld` gives each spawned entity of such a model the render state
  `game_world::activation_render_state` builds (rung 0, the machine run from `InitState`), as retail's
  render object holds it at `+0x2A0`, which keeps a boat's break pieces hidden.
  `tests/speed_boat_render_retail.rs` checks it against the capture's table.
- **The colour mesh is `PRMT` list A.** `ModelMesh::tris` holds a group's list-A records and
  `ModelMesh::shadow_tris` its list-B records ([`docs/format_reference.md`](../../docs/format_reference.md)
  §4.2a). The shadow pass (`Scene::record_shadow_cascade`) draws list A's triangles, which are the same
  surfaces, of each material with the `0x080` caster flag, at the object's own rung.
- **A shadow caster is tested by its shadow, not by itself.** `Scene::cast_masks` sweeps an object's box
  along the sun to below the ground under the camera (`atmosphere_regions::caster_bounds`) and tests that
  against the camera's view and its four slabs of depth (`CasterGate`, `FUN_00858150`, `FUN_00857C00`).
  `tests/n13_casters.rs` holds it to the masks of three captured frames. Terrain is tested draw by draw.
- **A model is not one container.** Resolving a fine LOD rung against its own (absent) `SEGM` is what
  made every vehicle render as a low-poly proxy; the resident block's `SEGM` is the master table for
  the whole chain. `tests/model_assembly.rs` fails if single-container loading ever returns.
- **The render graph is mostly seams.** Canonical passes that are not yet implemented render *nothing*
  (they are not faked), so executing the full `SCENE_ORDER` reduces to the engine's current command
  sequence.
- **UI font:** a system monospace TTF is rasterized with `fontdue` at `UiPass` creation
  (`MERCS2_UI_FONT` overrides the search); when none is found, the `font8x8` bitmap set is baked
  instead, so the overlay always works.
- `Post::new` returns `Option` — on failure the caller renders straight to the swapchain rather than
  breaking.
- **Tests:** `shader_validation` parses + validates every WGSL with `naga` (no GPU needed);
  `registry_wad_probe` and `gate_invariant_probe` need the retail install. They are game-gated: built
  only by the `retail` feature, they read the `vz.wad` named by the repo-root `.mercs2-local.toml`
  (`scripts/find-vz-wad.sh --write`) and fail when it is missing —
  `cargo xtask retail-test`, or
  `cargo test -p mercs2_engine --features retail --test registry_wad_probe -- --nocapture`.
