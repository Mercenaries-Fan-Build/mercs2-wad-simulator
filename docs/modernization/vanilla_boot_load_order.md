# Vanilla boot — expected Lua script load/exec order (bisect reference)

Reconstructed from the decompiled resident Lua ([`docs/mercs2-luacd/src/resident/`](../../crates/mercs2_script/corpus/mercs2-luacd/src/resident/)). This is the
**expected order a vanilla boot runs**, to bisect against a live `pmc_bb` trace (`pmc_blackbox.log`): run
the retail game with `pmc_bb.dll`, which writes every game `print`/`Printf` as a `[lua]` line, then diff the
order against this.

## The chain

```
1. Init.lua                       engine entry — Init() sets tEvents (weapon-anim event table); no boot logic
2. gamebootstrap.lua  (GameBootstrap)
     import LevelBootstrap, MrxSoundBootstrap, MrxGuiShellBootstrap, MrxGuiBase
     ├─ SHELL path:  MrxGuiShellBootstrap.LoadShell() → EnterShell()      [main menu + save browser]
     └─ PLAY  path:  LevelBootstrap.LoadLevel(Sys.GetLevelName(), Sys.GetMasterScriptName())
3. levelbootstrap.lua :: LoadLevel(LevelName, MasterScript)
     Sys.SetLevelName / SetMasterScriptName
     Sys.RequiredAsset(LevelName.."_base", "layer",  -2)     ← the level base layer (the world)
     Sys.RequiredAsset(MasterScript,        "script", -3)     ← the master script (below)
     Sys.RequestGameState("Loading")                          ← engine streams the level, then runs the master
4. mrxbootstrap.lua   (the MASTER SCRIPT for vz)
     import MrxSoundBootstrap, MrxFactionManager, MrxGuiBootstrap, MrxLayerManager,
            MrxSupportData, MrxPlayer, MrxPmc, MrxState, MrxUtil
     Start():
        _sHeroSpawnLocation = nil
        MrxGuiBootstrap.SetOnGuiLoadedFunc(_GuiLoaded)
        MrxPlayer.SetLocalPlayerJoinedCallback(_LocalPlayerJoined)
        MrxPlayer.Start()
     SetDefaultAtmosphere()                                   ← the default "afternoon" atmosphere
5. MrxPlayer.OnPlayerJoined(id, name, cfg, bLocal, …)         [fires when the local player joins]
        vSpawnLocation = Player.GetPlayerStart()              ★ HERO SPAWN LOCATION (engine binding, world data)
        (or _tSpawnLocations[id+1] if SetSpawnLocations ran)
        CreatePlayerCharacter(bLocal, id, sTemplate, vSpawnLocation)   ★ HERO ENTITY CREATED HERE
6. _GuiLoaded()  →  MrxState.Enter(MrxState.STATE_WAITFORGAME, _End)
7. MrxPmc / MrxHq boot:
        MrxHq:_LoadInterior()
           MrxLayerManager.Add(self.tLayers, …)              ← vz_state overlays for the HQ
           vPosition = {3750, 450, -3840}                    ★ PMC INTERIOR ORIGIN (Lua literal, mrxhq.lua:652)
           MrxUtil.SpawnActor(self.tInterior.sTemplate, "HqInterior", vPosition, …)   ★ PMC BLOCKS SPAWN HERE
        MrxUtil._TeleportHero (via _TeleportHeroes / TeleportHeroesToLocations)
           Object.SetPosition(uHero, nX, nY, nZ, false)      ★ HERO TELEPORT (mrxutil.lua:328)
8. _End()  →  MrxState.Exit(STATE_WAITFORGAME)
        if Sys.StartWithResources(): MrxPmc cheats (cash/fuel/support) — dev boots only
```

`★` = a value the engine must take from the game's scripts or data, not from a constant.

`mercs2_game`'s default boot hands the save to the resident script host (`Mercs2Game::apply_boot`), whose boot
flow runs the master script; the script decides the start marker, and `new_game_and_resume_take_different_boot_branches` (`mercs2_engine::script_host`) pins it — new game
`VzaCon001_Start1`, a hub save `Pmc_Entry1`, a mid-contract save its checkpoint marker (`PmcCon001_Start1`).
`pmc::PMC_INTERIOR_SPAWN` seeds only the `--stream` free-fly camera, and the interior meshes are loaded by
`mercs2_game::pmc` on a hub resume.

## Bisect procedure

1. Run retail vz with `pmc_bb.dll`; capture `pmc_blackbox.log`.
2. Grep its `[lua]` prints for the `@@@@@@@@@@` markers (`MrxPlayer.CreatePlayerCharacter`,
   `MrxUtil._TeleportHero: Teleporting to X,Y,Z`, `MrxHq: Spawning interior for HQ`) — that gives the
   **real GetPlayerStart coord + teleport coord + interior origin + the exact call order**.
3. Diff that order against this chain and against what our resident host executes (its own `[lua]` trace).

## Live bisect — 3 `pmc_bb` traces

Retail vz+`pmc_bb` on three saves. The boot chain matches the reconstruction above.

| Save | `SetSpawnLocations` (mrxplayer:208) | `CreatePlayerCharacter` location (mrxplayer:821) | `_TeleportHero` (mrxutil:490) |
|---|---|---|---|
| chris 0% (pre-takeover) | `PmcCon001_Start1` | `PmcCon001_Start1` | **none** |
| jen early (HQ up) | `Pmc_Entry1` | `Pmc_Entry1` | → `3794.0427, 450.7505, -3911.0322` |
| mattias endgame (HQ up) | `Pmc_Entry1` | `Pmc_Entry1` | → `3794.0427, 450.7505, -3911.0322` **then** → `2560.2646, -13.1779, -926.2511` |

**Proven mechanism (two stages, both data-driven):**
1. **Spawn at a NAMED marker.** `SetSpawnLocations(<name>)` sets the spawn; `CreatePlayerCharacter(…,
   location=<name>)` creates the hero there. The name is **save-state/contract-driven** — the active
   contract's start (`PmcCon001_Start1` for the opening contract) or the HQ portal entry (`Pmc_Entry1`,
   from `mrxhq.lua:141 self.tPortal.sStart1`). The engine resolves the *name* → world coords (a named
   marker / hardpoint in the level data). **No raw coordinates anywhere.**
2. **Conditional `_TeleportHero`.** Only once the PMC HQ exists (jen/mattias, not chris 0%) does the
   flow teleport the hero — via `Object.SetPosition(uHero, …)` — to the HQ interior
   `(3794.0427, 450.7505, -3911.0322)`, and mattias then teleports back out to the exterior
   `(2560.2646, -13.1779, -926.2511)`. The coords come from the HQ/portal config data (`mrxhq.tPortal`),
   passed through `TeleportHeroesToLocations`.

So `[3794.0427, 450.75, -3911.03]` and `[2560.2646, -13.1779, -926.2511]` are teleport targets of an
HQ-established save, not spawns; a fresh save has no teleport at all.
