# mercs2_game

The Mercenaries 2 game exe: it boots the asset-agnostic engine from the player's real save
(`.profile` → `SaveState` → world), and holds all the Mercenaries-specific config that drives it.

## What it is

A binary crate (`mercs2_game`), not a library. There is **no separate engine binary** — this crate
calls `mercs2_engine`'s public entry points in-process, so `cargo run -p mercs2_game` rebuilds a
fresh engine and opens the window itself.

Default boot is the retail shell flow:

1. enumerate `*.profile` in the saves folder (`--saves-dir`, else `MERCS2_SAVES_DIR`, else
   `Documents/My Games/Mercenaries 2/SaveGames` under `$USERPROFILE`/`$HOME`, else
   `<install>/SaveGames`; header-only parse) and open on the native main menu / save browser
   (`menu.rs`);
2. the picked slot's profile is parsed to header + `SaveState` (active contract, mission flow chain,
   the `vz_state_*` world-state overlays to activate, playtime) via `mercs2_formats::save`;
3. the game hands `mercs2_engine::app::run` a `world::Mercs2Game` — the full third-person world:
   terrain, heightmap, player avatar + clips, c3 cells, placements, the PMC HQ interior and its
   furniture, exterior props, lights/FX, watermap, resident audio, hero spawn (19 load phases,
   `LOAD_PHASES` in `world.rs` is the loading bar's single source of truth).

The spawn is the authentic game-start **PMC interior**, `(3794.0427, 450.7505, -3911.0322)`
(`MrxUtil._TeleportHero`), which `pmc::derive_interior_spawn` can also re-derive from data: the
`HqInterior` actor position `{3750, 450, -3840}` (`mrxhq.lua:657 SpawnActor`) plus the
`hp_playerA_enter` hardpoint node in the hall mesh's HIER.

Everything Mercenaries-specific lives here — hero identity, the PMC interior layout, the shell menu,
the boot/render path — while the engine stays asset-agnostic. The game reaches every mechanism
(physics/combat/ai/anim/audio/vehicle/decal/population/faction/water/ui + the Lua script host)
through `mercs2_engine::…`, which owns and re-exports them.

## Where it comes from

* **Save format** — `mercs2_formats::save`: profile header (hero byte `@0x4D`, upgrade tier `@0x4E`, costume `@0x4F`,
  timestamp `@0x24`, cash, fuel, playtime) + the zlib Lua `SaveSingleton` payload.
* **Hero identity** (`hero.rs`) — the retail spawn path `mrxplayer.lua:155-179`
  (`GetTemplateAndModelName`): spawn template = `_tCharacterMap.templates[iUpgrade]`, wardrobe
  costume (`_tOutfits`) overrides the template model via `_tCharacterMap.models[iCostume]`. Hero byte
  values 1 mattias / 2 chris / 3 jen are engine-coded (`FUN_00634810` → `SHELL.SelectCharacter.*`);
  the engine-object offsets are `+0x61` (character) / `+0x62` (upgrade) / `+0x63` (costume).
* **Shell menu** (`menu.rs`) — the retail Lua shell state machine driving `shell.gfx`
  (`ChangeShellState("newGame"|…)`), reimplemented natively with the same option identity set
  (`autoContinue` / `newGame` / load / `quitGame`); save enumeration mirrors the retail profile
  manager (`getListProfiles` / `addSaveGame`). Docs: [`docs/ui/main_menu_structure.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/ui/main_menu_structure.md),
  [`docs/ui/shell_menu_lua_anatomy.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/ui/shell_menu_lua_anatomy.md).
* **PMC interior** (`pmc.rs`) — actor origin from `mrxhq.lua`; the renderable interior is placed
  instances in the `vz_state` overlay blocks 667/711/461/703 (the `pmc_interior_P000_Q3.block` = 3490
  asset block is FaceFX/Scaleform only, no geometry).
* **Resident audio** (`world.rs`) — the always-resident bank list is `MrxSoundBootstrap.LoadBanks`
  (`ui_hud`, `ui_shell`, `wpn_shared`, `veh_shared`, `veh_support`, `ambience`, `amb_birds`,
  `amb_shared`, `collision_shared`, `destruction_shared`, `fol_shared`, `music`), loaded as a
  `wavebank` (PCM) + a `sounddb` (cue→wave routing) under the same asset name.
* **Scripts** (`world.rs`) — the level's Lua is the bytecode its WAD stack ships
  (`mercs2_engine::script_host::level_script_host`): `Loading.wad`, `vz.wad`, `vz-patch.wad`, the
  language WADs, the last mounted first, so a script a patch archive carries is the one that runs. The
  master script is the script named after the level (`vz`).
* **Standing the world up** (`world.rs`) — `setup` realizes what needs no script and starts the
  scripts' boot (`script_host::BootFlow`); `settle` then runs it a 12 ms slice a frame behind the
  loading screen, on the wall's clock, until the scripts dismiss the loading screen
  (`Gui.OnGlobalExit`, `MrxState._GlobalExit`); `realize` places the hero's scene where
  the boot left the hero, the streamer settles around it, and `begin_play` hands over. A movie the
  scripts play during the load (the opening cinematic) is the frame while it plays
  (`mercs2_engine::movie::MovieStage`, `movie_frame`); in play it draws over the world.
* **Game states in play** — each fixed step runs the engine's state machine
  (`script_host::service_play_states`): the state the scripts ask for becomes current, the one before
  it exiting, and a current `WaitForStreaming` moves on to `ingame` once the streamer has settled
  around the player. The engine's loading screen belongs to the `loading` state
  (`GameScriptHost::loading_screen`): while it is up the engine draws it in place of the world.
  `Player.SetInputEnabled(player, false)` takes the hero's and the ridden vehicle's controls away
  and the stick's and keys' look with them (the input record's mask is 0); the mouse's look stays.
* **On foot** (`world.rs`) — the hero's template's `_HumanPhysics` and `ControllerPlayer` records
  (`TemplateRecords::hero_records`) activate its physics actor; a hero template without them stops
  the load. Each frame the input record, under the on-foot mask, goes through the on-foot mapper
  (`mercs2_engine::onfoot`) to the actor (`mercs2_engine::player`) and to the human camera
  (`mercs2_engine::human_camera`), whose view and horizontal FOV are the frame's; the stand-in fire
  aims along the camera's look. The mapper and the camera are built anew each time the hero goes on
  foot, the camera's yaw and pitch starting from the last view's.
* **Riding** (`world.rs`) — who sits in what is the script host's seat map: the scripts'
  `Vehicle.Enter` and the `Use` key both write it. Each fixed step a seated vehicle is woken
  (`StreamingWorld::wake_vehicle`), the streamer's Havok deltas reach the runtime's Havok world
  (`take_havok_ops` → `GameRuntime::apply_havok_ops`, beside its `CollisionOp`s, and once more when
  the pre-warmed world begins play), the vehicles step (a boat as its own Havok island against those
  fixed bodies and the dynamic props'), each unit a body moved takes its entity's `Transform`, its
  SceneObject row and the `StaticCollision` copy of its triangles to where the body is, and every
  rider is put at its seat's node
  (`mercs2_engine::riding`). Each frame the hero's input record (`Input::record`) goes through the
  mapper of the vehicle it drives (`mercs2_vehicle::controls`: car, boat, helicopter; a tank posts its
  stick's throttle, reverse and turn) and its records go to the vehicle's control ring at the next
  fixed step, which the pump applies through the vehicle's handler before the drive step. Leaving
  the seat posts ClearControls. The mapper is the seat's controller's (`ControllerCar`,
  `ControllerBoat`, `ControllerHelicopter`, `ControllerTank`). A car's or a boat's driver rides the
  car camera (`mercs2_vehicle::camera::CarCamera`) of the seat's `CameraCarPreset`, fed the look
  records; its FOV is horizontal. A tank, a helicopter and the other seats keep the stand-in orbit.
  In a seat the hero loops the clip its seat's name and its vehicle's `VehicleAnimationSet` pick
  (`riding::SeatedClips`: the ActionTable row, then the VehicleAnimationLookup), and a driver's
  Turn value switches it among the idle and the four steering clips (`riding::Steer`). A state the
  lookup has no clip for, a composite idle and the `SteerSweep` vehicles leave the clip as it is.
* **Engine/game split** — `docs/modernization/pangea_engine_alignment.md`.

Assets come from the installed retail `vz.wad`, resolved from `--game-dir` (alias `--wad`), else
`MERCS2_GAME_DIR`, else `VZ_WAD`, else (Windows only) the EA Games registry key
(`mercs2_engine::paths::resolve_game_dir`); with no install the binary exits 1 with a hint listing
those sources.

## Usage

```sh
# Retail boot: main menu → save browser → world.
cargo run -p mercs2_game

# Boot a specific save directly (no menu).
cargo run -p mercs2_game -- "C:\Users\<you>\Documents\My Games\Mercenaries 2\SaveGames\auto_634304EA.profile"

# Print the boot-state (profile, contract, flow chain, active missions, vz_state overlays, spawn)
# without opening a window.
cargo run -p mercs2_game -- --plan
```

Other boot modes:

| flag | effect |
| --- | --- |
| `--new-game` | a New Game without the front end: Mattias, default skin, the opening contract |
| `--world-shot <seconds> <out.png>` | a diagnostic, repeatable: write the frame presented that long after the asset load, or after play began for `play+<seconds>` |
| `--stream` | alternate free-fly streaming world (`mercs2_engine::game_world::run_game_world`) at the PMC spawn, with the save's overlays |
| `--interior-orbit` | adds the debug orbit camera to the interior |
| `--game-dir <path>` (alias `--wad`) | the install root, its `data` folder, or `vz.wad` itself |
| `--saves-dir <path>` (alias `--saves`) | the folder `*.profile` saves are listed from |

Full flag reference: `docs/cli/mercs2_game.md`.

## Modules

Internal (binary crate — no public API surface):

* `world` — the render/boot path: `Mercs2Game` (the engine's `Game` impl), `WorldData`, the 19-phase
  `load_world_data`, the third-person camera (the free-fly camera is the `--free-camera` diagnostic), player
  controller wiring, collision, audio hand-off.
* `pmc` — PMC HQ interior: spawn/actor constants, `derive_interior_spawn`, `load_pmc_interior`,
  `RecruitUnlocks`, `Stockpile`.
* `hero` — the three playable heroes: `HEROES`, `hero()`, `look_label()`, `player_model_candidates()`.
* `menu` — shell menu + save browser: `SaveSlot`, `scan_slots`, `Menu`, `MenuAction`, `Nav`.

## Notes / gotchas

* **The save's `vz_state` layers are folded in, but the PMC interior overlay is not.** The engine
  loads the interior ROOM (shells + furniture, by path) as static geometry at the spawn, because the
  room shells don't resolve via the streaming name-hash overlay recipe. Adding `vz_state_pmcinterior`
  to the layer list would double-load the furniture — hence `INTERIOR_OVERLAYS` is empty.
* **One World.** The ECS `World` is owned by the engine (`app::run`) and lent to the game via `Ctx`.
  The game must not keep its own — models spawned into a second World never render.
* **Hero look follows the costume** (header `@0x4F`, `_tCharacterMap.models[costume]`), over the
  hero's base model; the end-game Mattias save wears costume 3, the Jacket. The upgrade tier
  (`@0x4E`, 0 in every vendored save) picks the spawn template, whose own models are not yet
  extracted.
* The interior boot still runs `mercs2_engine::script_host::run_interior_boot` (the authentic
  `MrxUtil.SpawnActor` path) through the engine's public API; only the geometry realization
  (`pmc::load_pmc_interior`) lives in this crate.
* Exterior props are bounded: only meshes within 400 m of the spawn, capped at 200 distinct meshes.
