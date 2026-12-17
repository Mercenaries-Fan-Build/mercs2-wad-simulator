# Pangea → native-engine alignment

**Purpose.** Map the original Mercenaries 2 engine ("Pangea", `Pg*`) as recovered in
[`docs/mercs2-pdb-analysis/`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/tree/main/docs/mercs2-pdb-analysis) onto our native Rust reimplementation's crate/module boundaries, so the
engine/game/middleware/tooling split follows the line the *original developers* drew instead of one
we invent. This is the analysis that precedes the crate split — not the split itself.

**Evidence discipline (read first).** Everything here derives from a symbol/string dump of a
recovered Xbox 360 devkit "Profile" build **plus** the PC-retail Ghidra decomp — *not* a real `.pdb`.
Per the source docs:

- **No `Pg*`/`Mrx*` class has RTTI.** Every Pangea class *name* is debug/string evidence; only Havok
  (`hk*`) has RTTI descriptors. So class layouts, field offsets, and inheritance are **unknown**.
- **`[FACT]`** = a symbol/string provably exists (and, where noted, a decompiled body was read).
  **`[INFERRED]`** = behavior/architecture the source doc itself labels inferred. This doc keeps that
  distinction; do not promote an inference to fact downstream.
- **VMX128 math does not decode — Xbox only; several PC cores DO decode.** The per-frame numeric
  cores (Havok physics step, damage solver, anim sample/blend/IK, shader math, audio mix/pan, water)
  are undecoded on **Xbox** (VMX128). **CORRECTION (2026-07-06):** on **PC** these are x86/SSE, and a
  Ghidra defect — a false `noreturn` on the x87 `sqrt`/`abs` helpers (`FUN_00401740`/`FUN_00401750`)
  that truncated every float-heavy function at its first sqrt — had made them *look* undecoded. With
  it cleared, the **vehicle drive model is fully decoded** (custom raycast sim, NOT the Havok vehicle
  kit — [`../reverse_engineer/vehicle_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/vehicle_code_map.md)). Other PC cores (`hkpWorld::step`, damage/anim)
  are worth re-checking under the same fix, not assumed undecoded. Gate on the exe where not yet read.
- **Address spaces don't mix:** PC VAs (`FUN_00…`) and Xbox VAs (`@82…`) are different builds.
- **Pool-count strings are budgets, not `sizeof`** (e.g. `HibernationControl 14080` = pool count +
  alignment, not bytes).

---

## 1. The two keystones (the real engine core)

These are the highest-value finding: **the same two mechanisms recur in every subsystem doc**, and
both were confirmed in decompiled bodies in *both* builds. They are what "engine registers the type,
game defines its meaning" is literally built on.

### Keystone A — the reflection / ECS component-descriptor registry `[FACT, code-confirmed]`
One registration template instantiated once per component class, seen in streaming, rendering,
animation, physics, camera, audio, AI, game-systems, vehicles, and weapons:

- a `CopyFromStream` deserialize vtable pointer — the **single shared** `&PTR_FUN_82030fa0` is wired
  into **232 component descriptors**;
- the golden-ratio hash seed **`0x9e3779b9`**;
- a class-name string as the registration key;
- a per-type **pool budget** (the `cdbsizes.ini` presize values — see
  [`docs/game_config/`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/game_config/README.md));
- a shared registrar `FUN_0064a770` (PC) / `FUN_824fd490`+`FUN_824fcac8(globals, SIZE)` (Xbox) and a
  central enum dispatcher `FUN_0064ac50`.

Every world-content type (terrain, regions, spawn-lists, physics actors, weapons, AI behaviors, cash,
faction values, sound effects, runtime-render components…) streams in through this one path. **This is
the engine's asset/component/serialization spine** and maps to `mercs2_core` (+ `mercs2_formats` for
the byte-level decode).

**Corpus-verified spec (build from this, do not re-derive)** — [`docs/mercs2-ecs/`](../../crates/mercs2_workshop/data/mercs2-ecs/) + the ghidra decomp
already pin the exact ~0x50-byte descriptor each per-class registrar (`FUN_0063xxxx`/`FUN_0064xxxx`,
~16 byte-identical bodies) fills: `CopyFromStream` deserialize vtable · type-tag `3` · **stride**
(serialized record size) · pool cap `0x100` (256) · seed `0x9e3779b9` · shared pool vtable
`&PTR_FUN_00bc5ff8` · class-name string written **last** → `FUN_0064a770` registers it. The **field
schema** is a *separate* per-class template calling the field-builders in stream order —
`FUN_00656210`(int) / `…320`(float) / `…720`(enum,default) / `…890`(bool) / `…610`(vec3) — then
finalizing with `FUN_0064a600` + `FUN_00665590` change-notify. Pool budgets = `cdbsizes.ini`
(`SceneObject 161280` in
[`cdbsizes.ini`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/game_config/cdbsizes.ini)).
Ground truth: [`docs/mercs2-ecs/`](../../crates/mercs2_workshop/data/mercs2-ecs/README.md).

**Caveat (corpus, [`docs/mercs2-ecs/09_render_asset_pipeline.md`](../../crates/mercs2_workshop/data/mercs2-ecs/09_render_asset_pipeline.md)):** the D3D9 **GPU-precache** registry
(VB/IB/vertex-decl/VS+PS shaders) is a **separate** system — a distinct Precache resource vtable, a
per-resource size byte, **not** the `CopyFromStream + 0x9e3779b9` descriptor. Runtime-render
components (`RtLightAnimation`/`ParticleEmitter`/`ObjectMaterial`) *do* use Keystone A; GPU precache
resources do not. So "render streams through Keystone A" holds only for the former.

Corroborates the `ModelName`/world-content registrars ([`world_placements.md`](world_placements.md)).

### Keystone B — the serialized event / RPC bus `[FACT for the quartet + Net/GUI sharing; router internals are stubs]`
A single event bus, **shared by GUI, Networking, AI, and audio**:

- events are a **32-bit name hash + typed-TLV args** (4 arg types: string/guid, int, float, handle;
  argc capped at 7 on the wire);
- a frame **allocate → reserve N 8-byte slots (cap 2048) → build/dispatch → finalize** quartet
  (`FUN_8241d458` / `FUN_82878c50` / `FUN_82420690` / `FUN_8256eb28`);
- GUI (`ToggleHud`), Net (`NetEventCallback`), and AI (`DirectAction`) all dispatch through it; audio
  has its own filter→handler→translator variant.

Maps to a core engine service (`mercs2_core::event` / bus). **Caveat:** the *router* (`FUN_82420690`
local-vs-remote / on-the-wire decision) collapses to unrecovered stubs. The received packet's format is
read from the Xbox receive decoder `NetEventCallback @825d3ce8`
([`networking_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/networking_code_map.md) §2.1);
the PC leg's byte encoding is not.

### Keystone C — the `PgSys*` system registry + per-frame tick `[FACT for registration; master tick recovered on PC]`
`PgGameSystem.cpp` + a family of `PgSys<Name>` systems. Each ctor claims a bit in a **32-slot
allocation bitmask + parallel name-string table** (per system family), and `PgSysPopulation` appends
its update fn to a bounded global update-list. Confirmed: `PgSysVehicle @82373600`,
`PgSysNetworking @82593618`, `PgSysPopulation @823641f0`. Engine systems (`PgSysRender`,
`PgSysCamera`, `PgSysAnimation`, `PgSysTransformController`, `PgSysDelete`) and gameplay systems
(`PgSysVehicle`, `PgWeaponSystem`, `PgSysAi`, `PgSysPopulation`) share the framework. The master tick is
recovered on PC: RunFrame `FUN_00630ef0` → `FUN_004c14f0` → `FUN_004c15e0`, a 5-layer stack ticked 0→4
([`scheduler_tick_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/scheduler_tick_code_map.md));
`mercs2_core::frame::LayerStack` mirrors it.

---

## 2. Subsystem → layer → crate cross-reference

Layer legend: **E**=engine service · **F**=engine framework/kernel · **G**=game content ·
**M**=middleware (replace/port) · **T**=tooling/reference. "Straddle" rows split explicitly.

| Pangea subsystem | Layer | Our crate/module | Notes (evidence-grounded) |
|---|---|---|---|
| pangea-engine-core (`PgGameSystem`, `PgSys*`, Update/RunState, asset registries, `PgModelStateMachine`, heaps, `Pal*`/`Pimp*`) | **F** | `mercs2_core` | Keystones A/C live here. `PgModelStateMachine`/`CreateStateTransTable` = per-entity state machine `[FACT: fn exists]`. Framerate-policy state = string-only. |
| rendering-shaders | **E** | `mercs2_engine::render` | Frame driver, multi-pass scene, renderables, materials/textures, shadows, post/HDR, particles (PgFX), lighting, Scaleform draw. Pass **ordering INFERRED**. Shader math undecoded. FaceFX here is **M** (misfiled by name). SSM/ucode compiler is XDK **T**. |
| world-streaming | **E**+G | `mercs2_core::streaming` + `mercs2_engine::stream` + `mercs2_formats` | Mechanism (StreamingManager, per-object `HibernationControl`, `TerrainObject`/`PropPhysics` activate, DMA load, terrain height query, 2-tier terrain LOD) = engine. Faction spawn-lists, `prop_*` catalog, `vz.wad` = **G**. Pre/post-load **pipeline ordering unconfirmed**. `UpdateStreamBlocks` is **audio**, not world. |
| animation-skeleton | **E**+M+G | `mercs2_engine::anim` + `mercs2_formats` (decode) + `mercs2_engine::render` (skinning) | Pose sample / bone controllers / skeleton-map / ragdoll orchestration = engine. Havok `hka`/`hkb` + FaceFX = **M**. Bone-name tables, anim-sets = **G**. Wavelet decode is ours ([`wavelet_decode_verification.md`](wavelet_decode_verification.md)). |
| audio-pal | **E**(M-flavored)+G | `mercs2_engine::audio` + `mercs2_core` (ECS sound comps) + `mercs2_game` (cues/music policy) | Pal = voice/mixer/3D/cue/bank-stream/16-state instance FSM/ducking/dynamic-music engine (replace XAudio backend). Cue/bank assets + faction/action music policy = **G**. Pal internals are **PC-build-only / string-inferred**. |
| gui-hud | **E**+M+G | `mercs2_engine::gui` + `mercs2_game::hud` | Scaleform/GFx render framework + movie player = engine (GFx itself **M**). `Gui*Update`, minimap, PDA blips, markers, reticle, screen-effects = **G**. Uses Keystone B. |
| networking | **E**+G+M | `mercs2_engine::net` + `mercs2_game::net` + `mercs2_game::session` | Bus/replication framework (Keystone B) = engine. `NetSubCat*`/`NetSafe*`/`NetClient*` payloads = **G**. Massive ads + Xbox LIVE/XLSP transport = **M** (replace, don't port). |
| lua-scripting | **E**+G | `mercs2_script` + `mercs2_game` (scripts) | VM host + `Sys.*` binding table + module loader + console/debugger = engine (the VM is the game's Lua 5.1.5, `mercs2_luac`). Mercenaries Lua corpora ([`corpus/`](../../crates/mercs2_script/corpus/README.md)) = **G**. No `PgScriptEventManager` in this doc (it's in core). |
| physics-game | **E**(seam)+G | `mercs2_engine::physics` (integration + backend trait) | `PgHavokManager` + the `PgPhysicsActor*` family = the **integration seam** (one stream-loaded component family; our backend slots behind it). Grapple/winch/droplet behaviors = **G**. |
| havok-physics | **M** | `mercs2_physics` behind the `PhysicsQuery` seam; `mercs2_formats` reads packfiles | Havok **5.5.0-r1** — the capability contract our backend must satisfy (world/shapes/MOPP/constraints/character/packfile serialization). Its vehicle SDK is in the binary as reflection data only: no `hkpVehicle*` RTTI class exists on PC. |
| camera | **E** | `mercs2_engine::camera` | `PgSysCamera` → view/proj + `cameraPos`/`InvViewport` constants, collision cast (≤5 viewports = split-screen). Camera-mode blocks = ECS components (**F**), tuning = **G**. |
| jobs-threading | **E**(F) | `mercs2_core` (job/scheduler) + `mercs2_engine` (worker pool, GPU fence) | Pimp = worker pool / bounded `a64` queue / per-CPU timers / Jobtypes. **Entirely string-only** in decomp — internals inferred. `MassiveThread` ≠ Pimp. |
| vehicles | **G** on E | `mercs2_game::vehicles` (+ `mercs2_core` for the ring) | Bounded **command-ring** transport + per-class controller singletons + reflection stream-load = engine mechanism (Keystone A). Action classes, control verbs, tuning fields, physics actors, AI driving states, parts = **G**. Drive model **DECODED on PC** (2026-07-06): custom raycast sim (nine `hkpUnaryAction` actors), NOT the Havok vehicle kit — [`../reverse_engineer/vehicle_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/vehicle_code_map.md). |
| weapons-combat | **G** on E | `mercs2_game::weapons` (+ `mercs2_core`) | Same Keystone-A registry; homing lock = event-dispatch FSM; `DamagePerson` = event **authoring**, not the hit solver. All `Weapon*/Projectile*/Homing*/Damage*/Explosion*` + tunables + `wpn_*` = **G**. Ballistics/damage math **undecoded**. |
| ai | **E**(F)+G | `mercs2_core`/`mercs2_engine` (framework) + `mercs2_game`/`mercs2_script` | `PgSysAi` host + `DirectAction` bus + component registry = engine. Goal verbs, cover FSM, squad, pedestrian chatter, `Ai.Goal` Lua = **G**. **Pathfinding algorithm unnamed/unrecovered** (`PathFind` is a debug-color registrar). |
| game-systems | **G** (+E spine) | `mercs2_game::*` + `mercs2_core` (save/serialize mechanism) | Save versioning/hash/corruption/critical-section dispatch = engine mechanism; economy, missions/contracts, factions, achievements, profile content = **G**. Stats/leaderboards/entitlement = EA Blaze/Nucleus online back-end (**M/G-online**). |
| symbol-map / pdata-functions | **T** | reference (into `mercs2_probe` workflows) | RTTI↔PC-`FUN_` bridge (204/287) and 39,013-function inventory. Oracles, no portable logic. |
| data-defaults | **E-ref** | reference for `mercs2_formats`/`mercs2_core` | `.data` = the **Havok reflection schema** (1,287 classes) + format/math enums. Explicitly carries **no game tuning defaults** (those are WAD `wpn_*`/`wif*` blocks). Field offsets are all `0x0000` — no `name→default` chain. |
| imports-exports | **E (platform)** | `mercs2_engine` platform-abstraction + `mercs2_core` OS shim | The platform surface to abstract: D3D9/XGRAPHC→wgpu, XAUD/XMP→audio, XNET/XONLINE/XHV→net/voice, xboxkrnl/xam→OS/system. **Module-level only** — no per-function (incl. input) list recoverable. |
| debug-cheat-menu | **T** (+G) | `mercs2_probe` + `mercs2_game` (cheats) | ~250 items = a verified **subsystem checklist**. Cheats (God Mode/Infinite Ammo) are **Lua-bound, not engine-native** `[FACT correction]`. |

---

## 3. What is middleware (replace or port — never "our engine")

- **Havok 5.5.0-r1** — physics (`hkp*`), animation (`hka*`), behavior (`hkb*`), packfile
  serialization. Replace with a Rust backend behind `mercs2_engine::physics`; parse its packfiles in
  `mercs2_formats`.
- **Scaleform GFx** (Flash UI) + **FaceFX** (facial) — replace with our own UI/facial modules.
- **Pal** (audio) and **Pimp** (jobs) — Pandemic's *own* internal libraries, but still "not our
  engine": reimplement their capability, don't port their code (and their internals are largely
  undecoded anyway).
- **Massive** (in-game ads), **Xbox LIVE / XLSP** (sessions/matchmaking/voice), **EA Blaze/Nucleus**
  (stats/achievements/entitlement), **XDK** (D3D9/XAudio/XNet/XHV/xam/kernel), **Bink** (movies).
  Replace with native equivalents.

---

## 4. Guard rails — what is NOT proven (anti-hallucination)

Do not let synthesis assert any of these:

1. **All Pangea behavior is inference** — no `Pg*` RTTI; class layouts/hierarchies unknown.
2. **VMX128 numeric cores are undecoded on Xbox** — physics step, damage/ballistics solver, anim
   sample/blend/IK, shader pixel/vertex math, audio mix/3D-pan, water. Behavior-gate against the exe;
   never state the math. **EXCEPT (PC, 2026-07-06):** the **vehicle drive model IS decoded** (custom
   raycast sim — [`../reverse_engineer/vehicle_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/vehicle_code_map.md)); the old "undecoded" was a Ghidra
   noreturn-on-sqrt truncation, not VMX128. Re-check other PC cores under that fix before asserting.
3. **Pipeline orderings are inferred from profiler labels, not traced control flow** — anim pipeline,
   streaming pre/post-load, physics step order. The master tick and the per-viewport render pass order are
   read from PC control flow (Keystone C; `FUN_00466d40`, `render_core_code_map.md`).
4. **Pimp job system internals are string-only** (0 decomp hits) — worker pool, lock-free queue,
   Jobtype registry are inference.
5. **Pal audio bodies are PC-build-only**; Xbox methods not locatable; "Pandemic Audio Library" is a
   prefix inference.
6. **The event-bus router is unrecovered** (stubs) — senders and the Xbox receive format are known, not routing.
7. **Naming ≠ implementation.** Confirmed misnamers: `PathFind`=debug-color registrar; `BoatStop`=AI
   state-table registrar; `DamagePerson`=damage-event authoring, not the hit solver;
   `UpdateStreamBlocks`=audio, not world streaming; `ClipGeneratorFlags`≈Havok anim, not a magazine.
   Treat a symbol name as "this fn references that string" until a body proves otherwise.
8. **`.data` has no game tuning defaults** — weapon/vehicle handling values live in WAD reflection
   blocks; `.data` is the Havok reflection schema (field offsets all zero).
9. **Cheats are Lua/game-side, not native.**
10. **Pool-count strings ≠ `sizeof`**; **PC VAs ≠ Xbox VAs**.

---

## 5. Where each Pangea capability lives in the engine

- **Component/asset registry** (Keystone A) — `mercs2_core::registry`, `mercs2_formats::schema`;
  assets in `mercs2_engine::registry`.
- **The event/RPC bus** (Keystone B) — `mercs2_core::event`.
- **The `PgSys` scheduler** — `mercs2_core::frame::LayerStack` and `Time`.
- **Jobs/threading** (Pimp analog) — `mercs2_jobs`; no crate depends on it.
- **Camera system** — `mercs2_engine::camera`, vehicle modes in `mercs2_vehicle::camera`.
- **Audio** — `mercs2_audio`.
- **GUI/Scaleform** — `mercs2_gfx` (player), `mercs2_engine::{flash, gfx_pass, shell}`, `mercs2_ui`.
- **Physics seam + backend** — `mercs2_core::PhysicsQuery`, implemented by `mercs2_physics`.
- **Net framework** — `mercs2_net`; no crate depends on it. Online play on the retail game is the
  `multiplayer-restored` Shipment.
- **Script host** — `mercs2_script` (the game's Lua 5.1.5 VM + bindings + module loader).
- **Load areas / region cache** — `PgSysPopulation` `CacheIn`/`CacheOut`/`CacheRequired` is a
  region-scoped cache, **distinct** from per-object `HibernationControl`:
  `mercs2_core::streaming::RegionCache` and `mercs2_core::hibernation`.

---

## 6. Layering (the workspace `Cargo.toml` is the crate list)

```
mercs2_formats (lib)   ENGINE — asset/format decode: WAD/UCFX, terrain, anim (wavelet/spline/delta),
                        texture/MTRL, .sho pairing, Havok packfile/reflection parse
mercs2_core   (lib)    ENGINE KERNEL — ECS World + Keystone A (component registry) + Keystone B
                        (event/RPC bus) + Keystone C (PgSys scheduler) + fixed-tick + job system +
                        GUID handles + save/serialize spine
mercs2_engine (lib)    ENGINE SERVICES — render · camera · anim · stream (+ load areas) · audio ·
                        gui · net (transport/replication) · physics (integration seam + backend
                        trait) · script (Lua host) · platform-abstraction (input/IO/device)
mercs2_game   (bin)    GAME (Mrx* + gameplay) — vehicles · weapons · ai · missions/economy/factions/
                        achievements · hud content · spawn lists · PMC interior + spawns · Lua corpora
                        · dynamic-music policy   → the exe
mercs2_probe  (bin)    TOOLING — the diagnostic/export subcommands + reflection/enum/pool oracles
```

The engine/game line holds cleanly; the only straddlers (gui, net, lua, audio, save) split the same
way every time — **framework/mechanism = engine, content/policy = game**.

---

## Provenance
Synthesized 2026-07-02 from all 20 [`docs/mercs2-pdb-analysis/`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/tree/main/docs/mercs2-pdb-analysis) docs (12 parallel evidence-grounded
readers), each required to tag FACT vs INFERRED and flag build/naming traps. Cross-refs:
[`00_charter.md`](00_charter.md), [`docs/mercs2-ecs/`](../../crates/mercs2_workshop/data/mercs2-ecs/README.md),
[`world_streaming_spec.md`](world_streaming_spec.md).
