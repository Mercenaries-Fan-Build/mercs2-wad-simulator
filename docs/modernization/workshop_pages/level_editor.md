# Level editor — behaviour contract (Level · Depot world edit · New level)

The design is the "Level editor" row of the Workshop Polish Pass canvas: `LevelMap`, `LevelLayers`,
`LevelState`, `LevelCompare`, `LevelChecks`, `LevelDraft`, `LevelNew`, `LevelGround`, and the rail `RailLevel`. Layers
leave Inspect and become one rail page, **Level**, which holds the world map, the outliner, the
viewport, world states, comparison, checks and budgets.

Every row is an element: what the user does, what happens, where the data comes from, what it writes,
what is missing, and what proves it. Nothing is drawn without its row being true. Inspect stays
read-only base game; edits live in a Depot item; a Shipment packages copies of Depot items, Draft or Ready; the workshop
validates and hands to Modkit, and never installs. Novel content is additive through `vz-patch.wad`.

Grades: PROVEN (measured this pass or cited to code), INFERRED, UNPROVEN. Numbers come from
`mercs2_probe layer --catalog`, `layer <name>` over all 925 layers, `save-dump`, `overlays`,
`dump-containers`, `dump-hibernation`, `dump-pool` and the decompiled Lua in [`docs/mercs2-luacd/src`](../../../crates/mercs2_script/corpus/mercs2-luacd/src).
Line numbers in Lua are decompiled lines.

## Facts the design stands on

| Fact | Evidence | Grade |
|---|---|---|
| A world state is a set of layers. A save stores the dynamic part as `tLayerData` | `mrxlayermanager.lua` `SaveSingleton`, `LoadSingleton`; `mercs2_formats::save` | PROVEN |
| New game = block 29 (173 layers), `vz_mar_roads`, `vz_base`, and 246 default dynamic layers: 421 layers, 75,263 entities | `vz/xQ!L.lua` `_tStaticLayers` (170), `_tDefaultDynamicLayers` (246) | PROVEN |
| Save act1end: 235 dynamic layers, 410 in all, 75,829 entities. Save 6A0E523C: 238, 413, 76,040. The difference is `vz_state_car_city_act2chi` (7), `_act2chi_staging` (193), `vz_state_cumana_act2chi` (11) | `save-dump`, joined to `layer` | PROVEN |
| `mercs2_probe overlays` counts 62,624 + overlays and leaves out `vz_mar_roads` (618) and `vz_base` (58), hence its 75,153 against 75,829 here | `main.rs` `overlays_report` | PROVEN |
| The layers of block 29 that no Lua requests are live: keys of `vz_angel_falls_base`, `vz_angel_falls_scrub` and `vz_chi_job005_b` are in the SceneObject container of both captures read (`0x000C9901` at −3001.48, 130.09, −3142.25, its Transform). Keys of `vz_hidden` and `vz_vehiclehandlingtest` are absent | `dump-pool <capture> SceneObject --key`, clean-load and mid-mission | PROVEN |
| Why they are live is not known. INFERRED: a load of one layer of block 29 brings the whole block | `layer_load_code_map.md` §1 says "never requested"; both hold | INFERRED |
| Switching: `Add` loads at once; `MarkForRemoval` / `MarkForAddition` queue, `ProcessMarkedLayers` applies | `mrxlayermanager.lua` | PROVEN |
| 16 missions switch the world on completion; PmcCon003 alone removes 5 and adds 65 | `vz/wifmissionflow.lua` `fConseq` | PROVEN |
| A job's layers come from slots in its script: `sPristineLayer`, `sStagingLayer`, `sDefenseLayer`, `sDestroyedLayer`, `sCapturedLayer`, `sVerifiedLayer`. 409 layer names sit in those slots, 35 of them built as the script runs (`gurjob002`, `oiljob011`), over 133 targets of 124 distinct slot sets, which are the subjects. Five name no layer, `Vz_State_AllJob009_01` to `_05` | 24 scripts, run: `layers_retail`; `mrxtaskjob.lua:15-28`, `mrxtaskjobdestroyset.lua:49-59`, `mrxtaskcontractoutpost.lua:10-20,153-160` | PROVEN |
| `_ruined` and `_destroyed` are one role: `oiljob008.lua:90-111` puts `_Ruined` layers in `sDestroyedLayer`, and 2 `_Captured` layers too (`:76`, `:83`). Ruins sit on the pristine positions: `oiljob008_d` 3 of 3 | Lua, `layer` | PROVEN |
| Swap pairs: states replace entities in place. Over 42 pristine/destroyed pairs, 264 of 393 destroyed entities sit within 5 cm of a pristine entity; ChiJob006_C is 11 of 11. Over 19 staging/captured pairs, 403 of 1,010; AllJob001_03 is 51 of 76, e.g. 28 `_vzoutpost_walla` → `_vzoutpost_walla_AL`. Nothing in the data links them | position join over `layer` output | PROVEN (join), INFERRED (intent) |
| Linked positions: a child named by a placed `PhysicalLink` sits at parent × hard point × offset; its Transform is not its position | [`docs/placement_data_format.md`](../../placement_data_format.md) §2.5 | PROVEN |
| A cdbsizes pool is a presize. Capture mid-mission: `Name` 82,666 against 6,912, `Label` 7,498 against 6,400 | `dump-containers` | PROVEN |
| The hibernation grid is the pool the veg work hit. Both use the 12-bit `+0x18` field, the `0x1F0` block, chain at `+0x1E8`, quantiser `FUN_005168B0`. Mid-mission capture: 78,163 rows in 2,919 blocks, none over 32 rows; 789 block ids below 1024 (the 32 × 32 cells), 2,130 at or above it, highest 3,161 | [`hibernation_grid.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/hibernation_grid.md) §1–§2; [`density_upgrade_state.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/density_upgrade_state.md) §1b; `dump-pool SceneObject --bytes 28`, `u16 @+0x18 & 0xFFF` | PROVEN |
| Cell occupancy predicts chained blocks: the capture's own positions give Σ(⌈n / 32⌉ − 1) = 2,137 against 2,130 live | same dump | PROVEN for this capture |
| The pool is 4,000 blocks with no bounds check; the game livelocked at cursor 4,003 (`0x4F217F`, `FUN_005161E0`) | [`density_upgrade_state.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/density_upgrade_state.md) §1b | PROVEN |
| The 1,024 cell blocks count against the 4,000: one cursor (`0x1175DE0`) hands out the cells' blocks and the chained ones, 3,154 = 1,024 + 2,130 in the mid-mission capture; the limit word is `0xDD5768` = 4000 (`push 4000; push 0x1F0` at `0x4F217F`). act1end needs 1,024 + 2,057 = 3,081 of 4,000 | `dump-read` of the cursor on the 2026-10-21 capture; `levelchecks::GRID_POOL` | PROVEN |
| Two Shipments writing different layers of one block conflict: each ships the whole block, so the one mounted last would erase the other's writes. `qm link` refuses them as M0207, naming the block; one Shipment writing both layers links. Shown on `vz_angel_falls_base` and `vz_chi_job005_b`, both of block 29 | `two_shipments_writing_one_block_conflict_whatever_layers_they_name` (qm `build_retail.rs`) | PROVEN |
| Other ceilings: stand-in slot lists 1,400 (`0x0050F1BE`, M0246), retail 1,208; 192 objects per stand-in (M0240) | `manifest_format.md` | PROVEN |
| Draw packets: the frame buffer holds 8,192 (`FUN_008546a0`); a model's draws cost one packet per draw group. 150 of a 34-group palm (5,100 packets) drew clean, 462 (15,708) froze in `FUN_00856760` | [`density_upgrade_state.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/density_upgrade_state.md) §3 | PROVEN |
| Key ranges: placed keys run to `0x00144F24`, then 242 at `0x10000000`–`0x10001F5B`; DLC01 stems show `0x0014EEC5`–`0x00156ABB`; runtime entities in the capture are `0x40000010`–`0x4004B45E` (25,551) | `layer` over all layers, `dump-pool`, `dlc_blocks` | PROVEN |
| Map image: `vz_lrterrain`, entry `0xA007B5B9` of block 3121, 2048 × 2048 DXT1, covers 8,000 × 8,000 m | `format_reference.md` §13.4 | PROVEN |
| Map mapping: `px = (4000 − x) / 8000 · W`, `py = (4000 − z) / 8000 · H`. The 8,000 m is the extent of the 20 × 20 terrain tiles, each 400 m wide | plotted once; `levelmap::retail` reads the extent from the tiles. Conflicts with §13.4.1 `u = (x + 4000) / 8000` | PROVEN |
| `vz_poi_lineregions` holds 42 `LineRegion`s; an outline is its asset's points plus its entity's X and Z. 41 carry a `LocalizedName`, the key of the name the HUD shows on entering them (`wifvzregionnames.lua`); `DisableDBs` carries none and switches dangerous buildings off round Caracas. A region's own point is inside its outline for 39: `poi_caracashighway` and `poi_maracaibohighway` are thin strips with the point beside them, and `poi_Cambias` has it in the notch of its L | `levelmap::retail` | PROVEN |
| Script names: 569 distinct literals in `GetGuidByName("…")` (567 folding case), 492 of them name a placed entity with or without its key suffix. The brief's 535 came from another count | regex over the Lua | PROVEN (this count) |
| 44 literal layer names in Lua have no layer; `_AddRequest` culls them by `Pg.AssetExists`. 30 are `_tg` names | Lua against the catalog; `mrxlayermanager.lua` | PROVEN |

## Page and navigation

Decided with the user (2026-11-01), for now: the rail reads LEVEL at 02 and DEPOT at 07.

| Element | Action → effect | Data / code | Writes | Missing | Proof |
|---|---|---|---|---|---|
| Rail (`RailLevel`) | Adds **LEVEL** at 02 and **DEPOT** at 07; every label 11 px. The later numbers move up by one or two | `app.rs` `Workbench::ALL`, `gui::theme::RailIcon` | — | — | the rail tests in `app.rs`; capture |
| Inspect tab strip | `LAYERS` leaves. Its row menu routes move to the outliner's row menu (`layer_menu`) | `index::Kind::TABS` | — | `Kind::Layer` stays an index kind; only the tab goes | test: Inspect tabs omit Layers |
| Keys | None but Esc: the outliner is pointed at, and Inspect's list, which the page does not show, takes no key from it | `app.rs` | — | — | — |
| `--ui-state` | `page: "Level"`, with `load`, `entity`, `filter`, `group`, `unfold`; a layer's name in any case | `ui_state.rs`, `levelpage::Page::named` | — | — | test: a layer opens by its name in any case |
| Level picker (header) | Lists levels by name: `vz`, each other level WAD found, the Depot's new levels. Choosing one reloads the page's catalog | `levels::found`, Inspect's picker | `settings.json` `level` | the Depot's levels | test: catalog per level |
| World state picker (header) | Lists New game, each profile in the Saves folder, each saved state, the current scrub. Choosing one sets which layers count as on, everywhere on the page | see world-state model | `settings.json` last state | — | test: 421, 410, 413 layers; 75,263, 75,829, 76,040 entities |
| Panel widths | Left and right panels use `gui::held_side_panel`; only a drag sets a width; rows cut text | `gui.rs` | `settings.json` | — | capture at the narrowest width |
| Type | Every size from `theme::type_scale()`: 11, 13, 15, 18 | `gui.rs` | — | — | `no_hard_coded_font_sizes_in_the_workshop_sources` |

Load cost: the page opens from a catalog built once per archive, not from layer blocks; only opened
layers read their entities. It is `mercs2_engine::layers::catalog`, beside the `PlacedCatalog` it resolves
entities with, and `mercs2_probe layer --catalog` prints it. It reads every layer's block, so the page
runs it on a worker. A level's own layer lists come from its master script's bytecode
(`layers::MasterLayers`), and slots, missions and who names a layer from its other scripts'
(`mercs2_engine::level_scripts`), so `dlc01` and a Depot level answer without a decompile. A script that
does not read or run is listed with why, never left out.

Those scripts may be a mod's. They run with no file, no process, no engine, and a bound on the
instructions they may run; the time one library call takes, and the memory a script takes, are not
bounded.

`layers::LevelLayers::read` is that reader, and the probe and the page share it. It reads the shipped
archives and the level's own WAD, not an installed `vz-patch.wad`: Ess links a module that holds every
known name there, and with it 102 of the 104 unrequested layers read as named by a script. The rows of a
level with its own WAD are the layers that WAD holds, `dlc01`'s 20 and not Venezuela's 925.

## Layer taxonomy

Three independent facets. **Role** is what a layer holds, **Lifecycle** is who switches it, **Place**
is where it is. The outliner groups by any one (Place, Role, Mission, Lifecycle), and chips show the
others.

Role comes from the Lua slot first and the name second. A name is never authoritative: slot and suffix
disagree on 6 layers, the four `_ruined` of OilJob008 and `vz_state_pirjob002_01_captured`,
`vz_state_gurjob005_captured`. 69 layers have a slot and no suffix, e.g. `vz_state_gurjob002_01`, the
defenses of a target. Name case never matters: the hash folds it and `mrxlayermanager.lua` lowers every
name.

A layer's name is its block path's, for 752 of 925, else a script's string; each must hash to the layer.
Four of block 29 are in neither, `vz_angel_falls_base`, `vz_angel_falls_scrub`, `vz_chi_job005_b` and
`vz_gur_job012_e`: the caller passes the reader a name table for those.

| Role | Layers | Entities | Rule | What it holds (examples measured) |
|---|---:|---:|---|---|
| Terrain | 2 | 800 | exact names | `vz_terrain` hi-res cells, `vz_lowresterrain` low-res tiles, 400 each |
| Level root | 3 | 58 | `<level>_base` | `vz_base`; `english_base`, `loading_base` are empty |
| Area | 24 | 41,709 | remaining base layers | `vz_car_city` 5,848, the largest layer |
| Job sites | 82 | 10,978 | `vz_<fac>_job/con…` | always-loaded layers named for a job, `vz_chi_job006_c` 403 |
| Faction sites | 6 | 2,107 | exact names | `vz_pir_hq`, `vz_gua_vzbase`, `vz_sol_base` |
| Roads | 15 | 4,923 | `_road`, `_roads` | Road, RoadIntersection, LaneData |
| Scrub | 9 | 1,123 | `_scrub` | ScrubObject placements |
| Foliage | 9 | 145 | `_foilage` | 6 of 9 are empty; the game spells it so |
| Far stand-ins | 10 | 438 | `_tiny` | TinyGeometryObject |
| Billboards | 7 | 414 | `_billboard` | MassiveComponent props |
| Regions | 4 | 178 | exact names | `vz_atmosphere_regions`, `vz_boundary_regions`, `vz_poi_lineregions`, `vz_sfx_ambience` |
| Locations | 4 | 239 | exact names | `vz_commonlocations` 141, `vz_landingzone` 71, `vz_teleporter` 17, `vz_start_location` 10 |
| Sound | 1 | 187 | exact name | `vz_watersounds` |
| Test | 3 | 133 | exact names | `vz_rover_camera_test`, `vz_vehiclehandlingtest`, `vz_hidden` |
| Pristine | 156 | 4,342 | slot, or `pristine` | the buildings a job can remove, with their stand-ins; `chijob006_c` 8 buildings, 3 stand-ins |
| Staging | 127 | 9,468 | slot, or `_staging`, `_staging2`, `staging_` | site dressing, pickups, gate props; on from New game, not only during a mission |
| Defenses | 129 | 3,884 | slot, or `_defenses` | defenders, flags, emplacements. None is on at New game; a job adds it |
| Destroyed | 69 | 568 | slot, or `_destroyed`, `_ruined` | ruins at the pristine positions; `vz_state_mar_city_ruined` adds 68 fire effects |
| Captured | 17 | 1,004 | slot, or `_captured` | the site re-flagged for its new owner |
| Hostiles | 3 | 67 | `_hostiles` | ChiCon002 attackers |
| Act | 37 | 1,600 | `_act1..3` | story-wide state of an area; many hold only LineRegion and Path |
| Aftermath | 7 | 571 | `_post`, `nuked`, `_epilogue`, `_crash` | after a mission |
| Free roam | 20 | 4,510 | fuel, HQ structures, `cashpickups`, `munitions_freeplay`, `big_lineregion`, life missions, `sol_bunker`, `margarita_precrash` | not tied to one mission |
| Mission | 65 | 6,505 | `vz_state_<missionid>` | the default `tLayers` of a mission, `mrxmissionflow.lua:249` |
| Mission part | 76 | 3,287 | a mission id in the name | a catch-all: the mission is known, the role is not |
| Difficulty | 16 | 365 | `_easy`, `_med`, `_hard`, `_basicN`, `_interN`, `_advN` | variants; the rule is the name only |
| Co-op split | 7 | 107 | `_mp`, `_sp`, `_coop`, `_mpdeliverables` | |
| Interior | 5 | 182 | `pmcinterior` | |
| Cinematic | 1 | 600 | exact name | `vz_state_cinematic_vz` |
| Stand-in pair | 3 | 7 | `_tg` | three `_pristine_tg` layers |
| Residue | 8 | 800 | `recyclebin`, `old`, `temp`, `playtest`, `spawnerspam` | author leftovers; `vz_state_pmccon001old` 532 |

Every layer of `vz` lands in a row, but two rows are weak. Mission part (76) says which mission and not
what the layer does, so its role stays unknown. `vz_state_temp_staging_gurcon002` (39) is in Residue on
its `temp` token alone. Free roam (20) is mostly a list of names. The classifier is data: the rule table
`crates/mercs2_engine/data/layer_roles.tsv`, beside the catalog because the probe prints roles too. A
layer no rule knows has no role and the outliner says so: a level with other names, such as `dlc01` with
`dlc01_state_missionhub`, has some. The user's per-layer override is the workspace's, not the table's.

**Lifecycle**, from `xQ!L.lua`, `wifmissionflow.lua` and every Lua literal:

| Lifecycle | Layers | Entities |
|---|---:|---:|
| Static list | 170 | 60,737 |
| Level root | 1 | 58 |
| New game (default dynamic) | 246 | 11,963 |
| Story switch | 96 | 9,044 |
| Mission script, built name, or `Vz_State_<id>` default | 304 | 13,965 |
| Block 29, no Lua request found | 4 | 2,505 |
| No Lua request found | 104 | 3,027 |

"No Lua request found" means no literal or built name in the Lua. It does not mean the layer never
loads; the block-29 row proves that. None of the 104 is in either save. The label stays that literal.
The outliner names the block-29 row "In a static layer's block".

**Place** is a region the HUD names: a `LineRegion` of `<level>_poi_lineregions` with a `LocalizedName`,
called by that name (decided with the user, 2026-12-01, in place of name tokens and anchors). A layer is
in the outermost place holding more than half of its entities, a place holding the places inside it.
Otherwise it is in "Several places" when some of its entities are in places, else "Outside the named
places"; a layer with no entities is in "No entities". On `vz` the 925 layers fall into 24 places,
Several places (146), Outside the named places (234) and No entities (11). A level with no place regions,
such as `dlc01`, has its layers under "The level names no places".

## World-state model

A **world state** is a named set of layers, nothing more: `{level, on: [layer…]}`. Sources:

1. **New game**: `_tStaticLayers`, `<level>_base`, `_tDefaultDynamicLayers`, parsed from the level's master script.
2. **A save**: `SaveState.layers` plus the static set.
3. **A step of a site arc**: the slots of one subject.
4. **A story switch**: the `fConseq` deltas of `wifmissionflow.lua`, applied in order to a start state.
5. **A saved state**: the user's own, stored in the workspace. It is a workshop file, never a contribution.

The order of story switches is not linear: AllCon and ChiCon are branches, as the two saves show.
A scrub applies one chosen path and says so. Applying a state in the viewport loads no game code; it
loads the same block readers `LayerView` uses, one view per layer, into one scene.

Precedence between states follows retail: `RuntimeLayerId` is set-or-overwrite, so a key two dynamic
layers place belongs to the last loaded. No retail key is in two layers (101,299 distinct); a Shipment
key that collides is M0198.

## Boards

### World map (`LevelMap`)

| Element | Action → effect | Data / code | Writes | Missing | Proof |
|---|---|---|---|---|---|
| Map | The level's `<level>_lrterrain` texture, north up, over the extent of its terrain tiles. Drag pans, wheel zooms down to one 256 m cell across. Hover reads cell, x, z and the count there. The outermost places are named on it, the chosen place's first, no name over another; the place under the cursor and the chosen one are outlined, and a click chooses one. `dlc01`'s map and density line up by eye; its mapping is not plotted | `levelmap::{read, center}` | — | — | `levelmap::retail`: 2048 × 2048 over ±4000; captures of `vz` and `dlc01` |
| Outliner | Same tree on every Level board. Row click selects; eye shows or hides the layer in the view, without changing the state; a row off in this state reads dim. The heading of the group at the top stays in view while its layers scroll under it; a click folds it | catalog | — | catalog in the workshop | test: 925 rows, every layer in one group per grouping |
| Group by | Place, Role, Mission, Lifecycle. A layer's mission is the id in its name, else the script whose slot names it. Place is the map's, so it reads after the map | `levelpage::groups` | `settings.json` `level_group` | — | test: every layer is in one group; `levelmap::retail`: 27 Place groups |
| New layer | The outliner's **New layer** button opens a form for the name, the layer or block it joins, and its first entity's model; it starts an `add_layer` and its `activate_layer` in the open Depot draft, at the view's centre (with no item open, the name prompt first) | `levelpage::navigator`, `LevelAct::NewLayer`, `leveldraft::Job::Add` | Depot item | — | `an_add_takes_the_items_first_key_and_builds_with_its_edits` |
| Layer bounds | The open layer's rectangle round its entities where they are: a link child at its parent times its offset, at rest | `LayerView::read` positions, `levelmap::Spots` | — | — | capture of `vz_state_mar_city_pristine` |
| Density lens | Entities per 256 m cell in this state: every entity of its layers but link children, which follow their parent. Amber over 32 (a chained block), red over 320. Until the state picker (step 4) the state is New game | `mercs2_core::hibernation::quantize`, `levelmap::Density` | `settings.json` `level_lenses` | act1end: 791 cells used, 448 over 32, 51 over 320, fullest 732 at (4, 18) Cumana, counted with link children at their stored Transforms | `levelmap::retail`: New game 74,381 entities, 405 cells over 32, 45 over 320, fullest 718 at (22, 10). Σ against a capture's 2,130 chained blocks comes with the states |
| Awake lens | Pick a viewer point; each entity shows awake, or asleep with its radius | `hibernation_grid.md` §2–§4, `mercs2_formats::hibernation_control` | — | offline compute of radius | test: on the capture's viewer, 2,214 awake of 78,163 rows |
| Script markers lens | Marks entities Lua names, with the mission | literals; `mercs2_autoplay` NDJSON for names built at run time; waypoints come from Lua (`MrxTaskObjective` line 428), not layers | — | the join table | test: 492 of 567 literals place |
| Grids | Toggles the 400 m terrain (from −4000), 256 m hibernation (from −4096) and 200 m stand-in (from −4000) grids | [`docs/terrain_cell_format.md`](../../terrain_cell_format.md), `mercs2_core::hibernation`, manifest `add_tiny_geometry` | `settings.json` `level_grids` | — | capture |
| Place card | Layers, base and overlay counts, on at a new game, every layer's entities, role chips. A chip, or **Open layers**, goes to Role grouping with the outliner showing that place only (a chip over the list clears it), the chip's role open | catalog, `levelmap::inspector` | — | **Show in 3D**, which needs many layers in one view (step 4) | capture: Maracaibo 34 layers, 3 base, 31 overlays, 13 on at a new game with 3,516 entities |
| Fullest cells | The eight fullest cells of the state, with the smallest place at each one's middle; click frames the cell | `Density::fullest` | — | — | `levelmap::tests` |
| Map · 3D · Plan | Same selection and state in three views. **Frame selection** on the map frames the open layer, else the chosen place | `levelmap::Mode` | `settings.json` `level_mode` | Plan, with many layers in one view (step 4) | captures of Map and 3D |

### Layers and the viewport (`LevelLayers`)

| Element | Action → effect | Data / code | Writes | Missing | Proof |
|---|---|---|---|---|---|
| Outliner by Role | Group row shows layers · entities and expands | catalog | — | — | test: counts |
| Viewport | One or many layers in the world state, using today's view: models with link children, markers by kind, kind labels. **Show beside the open layer** (the outliner's menu) adds a layer to the same 3D view, listed in the inspector's **Shown beside** card with × to take it out; all of them load within one budget a frame. The inspector, table and gizmo are the open layer's; a click on an entity of a layer beside opens that layer. A model several views draw stays loaded until the last of them closes. A draft write rebuilds every layer beside that the item writes | `layerview::{LayerView, overlay, pick, step_until, teardown_beside, close_all}` | — | — | `every_layer_reads_and_every_link_is_a_rotation`; capture of act1end Maracaibo; `--ui-state` `beside` capture of `vz_state_chijob006_c_pristine` with its `_staging` |
| Move, Rotate, Select | Q W E. Gizmo in world axes. On a world entity it edits Transform; on a link child it edits the link offset; the chip says which | `layerview::LayerEntity::link` | Depot draft | gizmo; undo stack in the draft | test: frame chosen by `link` |
| Drop to ground | Sets Y from terrain under the entity | `mercs2_formats::terrainmesh` | Depot draft | ray against the cell; retail entities do not follow terrain | test on one cell |
| Parent awake | Toggles the two positions of a link child | `entity_world`, `resting_world` | — | — | `linked_entities_sit_where_retail_puts_them` |
| Show flags | The 3D toolbar's **Show** menu: Models, Markers, Link lines, Regions, Roads, Terrain. Each entity answers to one switch by its kind, drawn and picked or neither; a path goes with its entity, a `LineRegion` outline and a `SphereRegion` or `CircleRegion` ring with Regions; Terrain takes the ground cover. Retail places 1,399 `Path` and 625 `LineRegion` records, and no `SphereRegion` or `CircleRegion` record | `layerview::{Show, Shape}`, `MARKER_KINDS`; regions in local XZ plus the entity's X, Z, no rotation; paths through the transform ([§2.6](../../placement_data_format.md)); `Scene::set_entity_hidden` | — | — | `every_path_and_region_reads_in_its_entitys_frame` (alljob010_03_staging's path `0x0010FCBD`); `shapes_take_their_entitys_frame_by_kind`; `--ui-state` `show` capture of `vz_poi_lineregions` |
| Entity table | The panel under the 3D view, its height (120 to 600 points) set by a drag of its top edge: a row per entity with name, kind, template and position; filter by kind, Linked; a click selects and frames | `layerview::entity_table`, `gui::held_side_panel` (`Side::Bottom`) | — | — | `pick` test; capture of `vz_state_alljob010_03_staging` |
| Layer card | Role, lifecycle, block and how many layers share it, who loads and removes it with script:line. The line is the one the retail chunk's line info carries, the original source's, not a decompile's: `vz_state_mar_city_pristine` is named at `chicon002:16`, `vz:232` and `wifmissionflow:489` (in the decompiled files, `chicon002.lua:13`, `xQ!L.lua:175`, `wifmissionflow.lua:338`) | catalog, `level_scripts::Site` | — | — | `a_layer_card_names_its_scripts_and_its_blocks_layers` |
| Entity card | Name, frame, parent (click selects it), hard point | `EntityLink`, `physical_link` | — | hard point names from `index.names` | capture |
| Link offset fields | x, y, z of the `Position` blob, and quaternion. Light `0x0010D532`: (1, −4, 0), hard point `hp_fx_light` `0x125C0227`, on pole `0x00102868`. Stored Transform shows read-only. A move of a linked child writes its link (P1: `edit_world`'s `link:`) | `physical_link::{placed_links_in_order, patch_placed_link}`, `leveldraft::Put::Link` | Depot draft | — | `a_linked_childs_edit_writes_its_link_offset`; qm `edit_world_moves_a_linked_child_on_its_link` |
| Why asleep or awake | In the grid or following a parent; `Distance` own or template; wake radius `1.2 × Distance`, sleep at radius + 7 m; viewer distance. Pole: 120 → 144 m, 151 m; viewer 435.4 m | `hibernation_control`, capture viewer (2350.1, 1491.8) | — | — | test: radius rule on capture rows |
| Used by | Count of script literals naming the entity; its swap partner | literals, swap join | — | an index in `lua_source.rs` | test: `ChiJob006_C_Objective0` found in `alljob020.lua` |
| A name Lua uses | Renaming or removing it is refused in the draft with the file:line | literals | — | — | test |

### World state (`LevelState`)

| Element | Action → effect | Data / code | Writes | Missing | Proof |
|---|---|---|---|---|---|
| World states list | New game and every save, with layers · entities. Click applies it to the page | `save::SaveState` | — | — | test: counts above |
| Site arcs | 124 subjects from the Lua slots. Click opens the arc | `level_scripts::LevelScripts::targets` | — | — | test: 24 scripts, 133 targets, 124 subjects, 409 names |
| Step bar | Four steps. New game, job or contract running, target down or taken (marks queued, nothing moved), marks applied | see each step's cited lines | — | the call that applies the marks for a given job is INFERRED: `wifmissionflow.lua:1448` among 7 callers | U6 |
| Plan view | Entities of the layers on, in plan, by role | `layer` positions | — | — | test: entity counts per step |
| This step | Each layer with on, marked for removal, marked for addition | slots | — | — | test against `mrxtaskjobdestroyset.lua:49-59` |
| Both saves | Whether a save's list equals this step: ChiJob006_C and AllJob001_03 both equal step 4 in both saves | `SaveState.layers` | — | — | test on both profiles |
| Story switches | 16 missions with removed, added counts. Click lists the names and applies them in order | `wifmissionflow.lua` | — | branch handling | test: PmcCon003 −5, +65 |
| Save state as… | Dialog: name; stores the current set | workspace | `states/<name>.json` | — | test: round trip |
| Compare steps | Opens Compare with these two sets | — | — | — | capture |

ChiJob006_C reads New game = Pristine 11 + Staging 98, running adds Defenses 172, after = Destroyed 11.
AllJob001_03 keeps Pristine after capture, because `mrxtaskcontractoutpost.lua:153-160` removes only
Staging and Defenses. The two arcs differ, so the arc is read from the script's class, not assumed.

### Compare (`LevelCompare`)

| Element | Action → effect | Data / code | Writes | Missing | Proof |
|---|---|---|---|---|---|
| A, B pickers | Any layer, world state or save | catalog | — | — | test |
| Suggested | Pairs from arcs and saves. Over the arcs' suggestions both of whose layers the level has: 48 pristine/destroyed pairs, where 97 of 104 destroyed entities have a partner within 5 cm; 16 staging/captured pairs, 406 of 946. These are the arcs' pairs, not the 42 and 19 name pairs of the Facts row above | `levelcompare::{suggested, join}` | — | — | `the_suggested_pairs_swap_as_the_contract_counts` |
| Plan | Swap, only A, only B | position join within 5 cm; XZY distance | — | layer-level comparison lists layers instead when A and B are states | test: 11 of 11, 51 of 76, 130, 3 of 3 |
| Swaps card | From → to template with counts | join | — | — | test: `_vzoutpost_walla` → `_AL` 28 |
| Only in B | Top templates; Maracaibo's ruined adds 31, 22 and 15 fire effects | join | — | — | test |
| Move swap partners together | On by default. A move of one entity moves its partners in the same draft | join | Depot draft | INFERRED intent: the pairing is by position only, so the partner list is shown and can be cut | test: a draft holds both edits |
| Copy list | Tab-separated rows | — | clipboard | — | test |
| Open A and B | Both layers on in the view | — | — | — | capture |

### Checks and budgets (`LevelChecks`)

| Element | Action → effect | Data / code | Writes | Missing | Proof |
|---|---|---|---|---|---|
| Re-check | Runs every check for the state and draft | below | — | — | test |
| My draft checks | Claims (layers, blocks, block neighbours), swap partners, `aset_refcheck`, M0198, M0194, M0246, keys in range, name in use | `qm lint`, `qm preflight` | — | claim footprint from block index | fixtures per rule |
| Names with no layer | 65, with who names each: the names job slots, `tMissionData` and the story switches use that the level has no layer of; 28 are `_tg` names. The Facts row's 44 and 30 are another count, of literals in the Lua text | `levelpage::Catalog::no_layer` | — | — | `the_checks_of_vz` |
| Layers with no Lua request | 104; click filters the outliner | Lifecycle | — | — | test |
| Slot and suffix disagree | 2: `vz_state_gurjob005_captured` and `vz_state_pirjob002_01_captured`, whose slot gives one role and whose name another of the slots' roles | `levelpage::Catalog::disagree` | — | — | `the_checks_of_vz` |
| Template models in no archive | 293 of 2,027 | `load_model`, `wad::aset_types` | — | run over all templates | test |
| Links on a child twice | 9 (layer, child) pairs, over every layer the map reads, where one layer places two `PhysicalLink` records naming one child. The layer view takes the last; which one the game takes was not read | `placed_links_in_order`, `levelmap::LayerChecks::links_twice` | — | — | `the_checks_of_vz` |
| Grid blocks | 3,081 of 4,000 at act1end: 1,024 cells + Σ(⌈n / 32⌉ − 1), the cells' blocks and the chained ones from one pool | `levelchecks::{GRID_POOL, GRID_CELLS}` | — | — | Σ against the capture, 2,137 and 2,130; the cursor's 3,154 |
| Far stand-in slot lists | 1,208 of 1,400 | M0246 | — | — | M0246 fixtures |
| Same-model draws | Two proven runs, no ceiling drawn past them | memory | — | — | — |
| Pools | Bar is the capture's count; the tick is the presize, and a bar may pass it. Columns State, Capture, Presize. State shows own placed records; the pool also holds template and runtime rows | [`docs/game_config/cdbsizes.ini`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/game_config/cdbsizes.ini), `dump-containers` | — | captures bundled as numbers in the release: `index::data_home()` | test: `Name` passes its tick |
| Add my draft | Adds the draft's entities to State and to cell density | draft | — | — | test |

Cdbsizes rows are never drawn as limits. A modder who sees `Name` at 12 × presize learns it grows;
what ends a run is the grid pool, the stand-in lists and draw load.

### Depot draft (`LevelDraft`)

| Element | Action → effect | Data / code | Writes | Missing | Proof |
|---|---|---|---|---|---|
| Depot list | Draft and Ready items in the one workspace folder | Depot, Settings | — | all of it; `workshop-depot-ia-decisions` | Depot's own contract |
| World edit item | Every edit on Level lands in the open item. An edit or new layer with no item open is held, and a prompt asks once for the name of the item to make; the held change goes into it, or Cancel drops it | `leveldraft::{submit, name_prompt}` | item folder | — | `a_change_with_no_item_is_held_for_a_name` |
| Change table | One row per change, grouped by entity. Click opens it in Level, framed | draft | — | — | test |
| Undo, Redo | Draft history | — | item folder | — | test |
| Lowering | Moves → `edit_world` per layer; adds to a layer → `add_placement`; a new layer → `add_layer` + `activate_layer`; a stand-in → `add_tiny_geometry`. Layer named exactly | `quartermaster.rs:1130-1206`; `layer_block_for_edit` gives way to exact lookup, user-approved | `manifest.yaml`, `src/*.yaml` of the item | `edit_world` extract-then-edit stays the base: `qm extract-world` | `edit_world_builds_an_overlay_that_moves_an_entity` |
| Manifest preview | The YAML written | — | — | — | test: `qm lint` reads it |
| Check chain | `qm lint` on every scan; then, from the Depot item's Checks card, `qm build` of the item alone into its `_build/` (the overlay's size and sha256), `aset_refcheck` of that overlay, `qm preflight` of the item alone, stopping at the step that fails; `qm link` in a Shipment. `_build/` is not the item: a build leaves the item current | `depot::run_chain`, `mercs2_formats::aset_refcheck::check` | `_build/` | — | `the_check_chain_passes_a_world_edit_item`; `--ui-state` `depot_chain` capture |
| Claims | Block, layer, why. A block-29 layer shows 173 layers and 7.97 MB. **Put it in a new layer** turns the item's `add_placement` on a layer into an `add_layer` in the block of a layer or block the user names (the layer itself by default), its records moved to the new layer's own file, plus an `activate_layer`; one undo | `leveldraft::{claims, to_new_layer}` | item folder | — | `edits_of_two_layers_of_one_block_claim_it_once`; `additions_to_a_layer_move_to_a_new_layer`; `additions_put_in_a_new_layer_build_as_that_layer` |
| Switch warning | The Draft board's **Switch** card lists the layers the item turns on with `activate_layer`, which qm's loader marks at every `world.begin`, once per VM (`link.rs`). **Switch with the job** (a mission from `tMissionData`) replaces one with a block in the item's `patch_lua` on `wifmissionflow`: a binding that wraps the global `GetOriginalFlowData` (`wifmissionflow.lua:27`, read by `Reset` at `:1409`). When the mission's key is held (`HasKey`), it marks the replaced layers for removal and the layer for addition, as retail's bindings do (PmcCon003's `fConseq`). `MrxMissionFlow.Refresh` runs the binding once and saves it as culled. The mark loads at the next `ProcessMarkedLayers` (PMC entry) and is in `SaveSingleton`'s data | `leveldraft::{switch_block, switch_with_job}`, `MrxMissionFlow.Refresh`, `MrxLayerManager` | item | — | `a_layer_switches_with_a_job`; `a_layer_switched_with_a_job_builds`; live (rig, save `6A0E523C`, 2026-12-03): `Executing action (binding "Qm_vz_state_qm_switch_test")`, the layer loaded at HQ entry, its barrel at the authored (2425.373, −33.754, 1065.031), the layer in `SaveSingleton`'s 243 rows. A save made with the switch and loaded again was not run |
| Mark Ready | Enabled when lint has no error and the chain, if run on the item as it is, failed at no step. With P1 approved, no change is held | `depotpage::Panel::chain_failed` | item state | — | capture of a failed run with Mark Ready off |
| Copy to Shipment | **Copy to `<shipment>`** on the World edit item card copies the item into the Shipment the Shipment page has open, as the Depot's Copy does ([`depot.md`](depot.md) DepotCopy, D14) | `depot::copy_to_open` | Shipment, `item.yaml` | — | `a_copy_is_recorded_and_goes_out_of_date_with_the_item` |

New entity keys are ids, not hashes. An item takes a range `0x0F000000 + (item number << 12)`, so
`0x0F00A001` is item 10's first entity, the shape the manifest documentation already uses. That range
sits above DLC01's `0x00156ABB` and below retail's `0x10000000` run, clear of runtime `0x4…` keys.
M0198 checks only the target block, so the Depot also checks across every layer and its own items.
Layer, model and template names are real names hashed by `pandemic_hash_m2`.

### New level (`LevelNew`)

| Element | Action → effect | Data / code | Writes | Missing | Proof |
|---|---|---|---|---|---|
| Levels list | Each level with its layer or block count. `dlc01` and `dlctest01` read as block lists until a package is opened | `dlc_port --list-blocks` | — | a workshop reader for a level WAD | test: 1,467 and 178 |
| Name | Derives `data/<name>.wad`, script `<name>`, `<name>_base`. Refuses a clash with any known level | `levelbootstrap.lua:14-15` | Depot item | — | test |
| Start from | Empty 20 × 20, or cut a rectangle of `vz` into layers by cell | terrain grid | Depot item | the cut is a copy of cells and entities; collision reuse is UNPROVEN | U7 |
| Slot table | vz's layer, the DLC's stems and the new name for each slot. Rows for a state add `_atmofx`, `_pathfinding`, `_spawns`, stems the DLC uses | `dlc_blocks`, `dlc01.lua` | — | DLC layer contents are unread | test against the stems |
| Write master script | Writes `<name>.lua` with `_tStaticLayers`, `_tDefaultDynamicLayers`, the start points, and an `Init()` that drives the boot (below). It defines `LoadSingleton`, `SaveSingleton`, `SaveComplete`, `ResetSingleton` and `_StartPlayerVisibleGameplay`, which qm's hooks wrap | `level_asset` script | item | — | `qm lint`, exact Lua compile, boot |
| Sea, Trees, Minimap, PDA map rows | The slots a level overrides under the base game's own name, because no layer switches them | `level_asset` | Depot item | — | boot: own sea, no trees, own maps |
| Ground | Opens the Ground board | — | — | — | capture |
| Make Depot item | Stores the level as an item: one `add_level` and a `level_asset` per asset | Depot | item folder | Depot | test |
| Needs list | Fourteen rows with grades, in the order they fail | below | — | — | each row's test |

Live rows are one run of a prototype level, `qm_flats`, on PC v1.1 over the Lua bridge: one 400 m cell,
eight `level_asset` rows, built and linked by qm 7.4.1.

| Need | Grade | Test |
|---|---|---|
| Boot by name, `Sys.StartSingleplayer(level, master)` | PROVEN live for dlc01 and `qm_flats` | — |
| `<level>_base` layer, master script asset | PROVEN | — |
| Master script runs the boot | PROVEN live. A master whose functions are empty stalls after `world.scripts_loaded`: the engine only calls into it. `Init()` starts `MrxBootstrap` (`SetHandleStateTransitions(false)`, `Start`), resets `MrxPlayer` and sets its spawn locations (a table `{x, y, z, yaw}` is enough), adds the static layers through `MrxLayerManager`, then passes `STATE_WAITFORGAME` and `STATE_WAITFORSTREAMING`. `MrxMissionFlow.Reset(true)` gives the flow its tables: without it `MrxPmc.AddSupportQty` raises an error the engine swallows, and a support call takes its fuel and never spawns | — |
| Static and default lists | PROVEN, `dlc01.lua` 11 and 3 | — |
| Level over the base | PROVEN live. `dlc01.wad` alone spins on "1 outstanding asset"; `add_level` places `<name>-patch.wad` above a copy of `vz.wad` | — |
| New terrain cell loads | PROVEN live | — |
| New cell is solid | PROVEN live with five surfaces ([`docs/terrain_cell_format.md`](../../terrain_cell_format.md) §8). A collider with a model's wrapper crashes at `0x006320C1` on the first impact | — |
| Own sea and trees | PROVEN live. `watermap` `0x3A032A6F` and `vz_foliage` (`0x27E02A15`) ignore layers; a level that does not override them has Venezuela's. A foliage chunk of no species is accepted | — |
| Minimap and PDA map | PROVEN live. `MINIMAP` and `Map` ship in one block, as retail's `minimap` block holds both: loading the first makes the second resident. Apart, opening the PDA crashes at `0x0060D9CF` | — |
| Extras page, quit to menu | PROVEN live: start, quit, load a campaign save, start again | — |
| Saving | a saved level is untested. A level turns Save off with the pause menu's `SetUserSaveEnabled(false)`, PROVEN live, and on again in `ResetSingleton` | save and load in a level |
| Edited retail cell | untested | U7 |
| Road graph | built at run time from Road, RoadIntersection, LaneData, `path` | one road on a test level, a traffic spawner |
| AI ground navigation | undecoded; no nav asset; DLC ships `_pathfinding` stems | read `dlc01_state_dlccon003_pathfinding` |

### Ground (`LevelGround`)

The ground of a level of the Depot. The page authors it; the Shipment carries the files with `level_asset`.
No manifest kind authors terrain.

| Element | Action → effect | Data / code | Writes | Missing | Proof |
|---|---|---|---|---|---|
| Cells | Each `terrainmesh` of the level with its triangle count and centre. Click selects and frames | `placement::load_terrain_tiles`, `terrainmesh` | — | — | test: dlc01 lists 81, vz 400 |
| New cell, New cell here | Adds a flat cell on the 400 m grid, sharing its edge heights with the cells beside it. Refuses a taken square | `TerrainCell`, `build_collision`, `placement_build::insert_terrain` | item `src/` terrainmesh, texture; its placement in `<name>_base`: a `TerrainObject` record with its `Name`, `Transform` and `flgs` | `insert_terrain` is not on main | boot; test: the layer reads back through `load_terrain_tiles` |
| Remove cell | Takes the cell and its placement out | — | item | same | test |
| Name | Renames the asset; the hash beside it is `pandemic_hash_m2` of it | `hash` | item | — | test |
| Select, Sculpt, Flatten, Smooth (Q W E R) | A stroke moves `POSITION.y` inside the brush, rewrites normals and tangents, and moves the neighbour's vertices on a shared edge with it | `TerrainCell::displace` | item | `displace` refuses a cell-edge vertex today: two cells in one stroke | test: shared edges stay equal; box, sphere and normals hold |
| Brush | Radius, falloff and height of a stroke | — | `settings.json` | — | test |
| Surface (T) | Paints the surface of each collision triangle under the brush; the count beside each name is its triangles | `phy2_terrain::SURFACES`, `Collider` | item | the render material's surface word stays the cell's: whether effects read it or the collider's is not established | test: `Collider::read` gives what was painted |
| Collision is rebuilt | On stroke end the cell's `PHY2` is rebuilt, painted surfaces kept | `TerrainCell::rebuild_collision` | item | the rebuild off the UI thread | test: no-miss over every triangle |
| Texture | Picks the cell's ground texture from the item or the game, or imports an image. The card draws it | `add_texture`'s encode | item | detail layers: a new cell draws one texture (`PgTerrainMeshFP`) at every distance | capture |
| Cell edges | Per side: the cell beside it, whether the heights meet, or open | neighbour cells | — | — | test on one seam |
| Sea level | The level's own sea, one height everywhere | `watermap_codec`, [`docs/watermap_format.md`](../../watermap_format.md) | item watermap | a `watr` writer | boot |
| Trees | None ships a foliage chunk of no species; Venezuela's ships none | `foliage` | item foliage | species authoring | boot |
| Maps | Draws `MINIMAP` and `Map` from the cells: sea everywhere, land cut out, its lines. One shape serves both, in movie pixels `(−(x + 35) / 4, −(z + 40) / 4)`. `Map`'s place names and landmarks are cleared | `gfx_stream`, `MINIMAP` character 4, `Map` character 342, sprites 346 and 358 | item cfx_pack ×2, one block | a shape writer; a movie the player did not extract | boot; capture of the PDA |
| Start points | One per player. Click places one; the master script holds them | — | item script | — | boot |
| Level assets | Every `level_asset` the item holds, with its block and size | item | — | — | test: equals the manifest |
| Map · 3D · Plan, Collision | Same cell and selection; Collision draws the rebuilt mesh by surface | `layerview`, `mopp` | — | Plan, as in World map | capture |

## How a modder builds

- **A change to a site**: Level › Role › Staging › open a layer › move. The swap partner moves along.
  Depot draft lowers to `edit_world`. Scrub the arc to see it at each step.
- **A new outpost**: Level › New layer, template a small `vz_state_*` layer, not block 29 › place
  models. Add Defenses and Captured as sibling new layers and bind them to a mission's slots in a
  `patch_lua`, or switch with `activate_layer`. Within the current kinds this covers model-only props;
  a soldier or spawner needs P3.
- **A new mission's world**: Missions blueprint and a Level draft share layer names; a layer name in a
  blueprint slot reads as a link to Level.
- **A far stand-in**: select a cell in a layer, `add_tiny_geometry` from `qm extract-tiny`.
- **A new level**: `LevelNew` › Ground. Copy to Shipment writes its `add_level` and `level_asset` rows.

## Borrowed and new

Borrowed, by name, from Unreal Engine: the **World Partition** minimap (world map), **Data Layers**
with **Initial Runtime State** (Lifecycle facet, New game as initial state; Unreal has Unloaded,
Loaded, Activated, this game has off and on, with a marked pending state), **One File Per Actor** (a
draft's per-layer edits, so two people touch one file only when they touch one layer), **Level
Snapshots** (saved states, of layer sets rather than properties), the **Reference Viewer** and
**Size Map** (Used by, Claims), and the **World Outliner**.

New here, and possible only because of how this game is built:

1. **Any save is a world state.** A player's own `.profile` opens in the editor as the exact layer set.
2. **Arcs read from the script.** The step bar is the game's own Lua slots, not an authored timeline.
3. **Swap pairs.** Editing a pristine building moves its ruin; the join finds a relation the data never states.
4. **Why it is awake.** Each entity answers with the rule retail runs: its radius, its viewer, or the parent it follows.
5. **Honest budgets.** Only proven ceilings end a bar. Presizes are ticks that a bar passes, and per-cell density is the budget that matters.
6. **Script-safe edits.** A name Lua uses cannot be renamed by accident, and 44 dead names are visible.
7. **Graded facts in the tool.** A value from a capture, a rule, or a guess says which.

## Manifest proposals

Approved by the user (2026-11-01): P1, P2, P3, P4a, P4b, P5. The order they land in is
[`../blow_it_up_again.md`](../blow_it_up_again.md).

| # | Change | Enables | Without it | Touches |
|---|---|---|---|---|
| P1 | `edit_world` edit (`world.rs` `EntityEdit`) gains `link: {pos, quat}` for a placed `PhysicalLink` record | Moving a link child at all. 679 to 882 children per capture | Child moves are held; `raw` can ship the block | `crates/mercs2_quartermaster/src/world.rs`, the `edit_world` arm of `build.rs`, a `patch_link` beside `placement::patch_transform` (the record is fixed-size, so the in-place overlay holds); a released `qm` for Modkit |
| P2 | `edit_world` edit gains `remove: true` | Deleting a placed entity | Swap the model, or move it out of play | Not an in-place patch, which is all `edit_world` does today: the overlay overwrites words and `Placement` cannot round-trip a rebuild. A COMP rebuild, unsurveyed |
| P3 | `add_placement` / `add_layer` record (`world.rs` `EntityRecord`) gains `template:`, and `model` becomes optional | Soldiers, spawners, vehicles, regions placed by template. Today `key`, `model`, `pos` only | Spawn by `patch_lua` with `Pg.Spawn`; props only by layer | `placement_build::NewEntity` has no parent and `transform_record` writes the `Parent` word as 0; `modelname_data` writes a record per entity |
| P4a | `edit_world` edit gains a component field: `HibernationControl.Distance` | Wake distance edited in place | `raw` with `touches` | `world.rs`, a per-class patch; an entity without its own record reads its template's, so the edit may have no record to patch |
| P4b | New same-hash kinds for the `lineregion` and `path` assets | Region polygons and patrol paths edited | `raw` with `touches` | These are assets an entity names by hash, not entity fields, so `edit_world` is the wrong home. `build.rs` `opaque_new_asset` is the shape `replace_terrain_cell` uses |
| P5 | `add_level` kind with destination `data_wad` | A new level as a Shipment | A hand-built WAD; `data_wad` exists for `add_language`, and `place_file` has no data destination (`manifest.rs` `PlaceIn`) | `build.rs`, Modkit |

Terrain sculpting needs no new kind: `replace_terrain_cell` (`manifest.rs`, in `qm kinds`, absent from
`manifest_format.md`'s kinds table) ships a pre-encoded cell, and `mercs2_formats::terrainmesh`
(`TerrainCell::displace`, `rebuild_collision`, `encode`) makes one. U7 stays the test.

What needs no manifest change: every read-only board; moving, rotating, re-modelling world entities;
adding model-only entities and new layers; stand-ins; switching layers; saved states.

## Unproven, and the test for each

| # | Question | Test |
|---|---|---|
| U1 | Does editing a child's Transform have any effect? | `edit_world` on `0x0010D532`, capture, `layer --frames` |
| U2 | Does an edited link offset move the child? | P1 or a `raw` block on the same entity, capture |
| U3 | Rotation of link children | `layer --frames` extended to quaternions |
| U4 | Do moved buildings confuse free-moving AI? | Move a building on a patrol route; what AI navigates on is undecoded |
| U6 | Which call applies a job's marks | `lua_trace_asi` through one job |
| U7 | Does the game accept an edited terrain cell and collider? | The HQ pyramid cell in-game |
| U8 | Why are unrequested block-29 layers live? | Break on the block's load in a session the user drives |
| U10 | Does `Pg.ReloadLayer` destroy old entities first? | Live, `layer_load_code_map.md` §3 |

## Conflicts found in the record

- `layer_load_code_map.md` §1: "the other 4 in block 29 are never requested" is true of the Lua, but three carry live entities.
- `format_reference.md` §13.4.1 gives the map's U unmirrored; the POI plot needs it mirrored.
- `manifest_format.md` M0194 calls layer names case-sensitive; `mrxlayermanager.lua` lowers them and the hash folds them.
- The workshop's row match is case-sensitive (`app.rs:3025`). The Level page folds case.

## Order of work

Each step is one-file commits, proven before the next starts.

1. **Catalog** in `mercs2_engine::layers`; rule table; Lifecycle from master script and Lua; state sets. Test: 925 rows, 101,299 entities, the counts here.
2. **Rail and page**: `Workbench::Level`, Inspect tab out, `--ui-state` case fold, outliner with today's single-layer view.
3. **World map**: `vz_lrterrain`, grids, density, bounds from resolved positions.
4. **Many layers in one view** and the state picker. Test: act1end entity count.
5. **World state** board: arcs, step bar, story switches.
6. **Compare** and swap pairs.
7. **Checks and budgets**.
8. **Depot** (its own contract), **World edit** item, exact `layer_by_name` lookup in place of the needle.
9. **Editing**: gizmo, drafts, lowering, Mark Ready. U1 and U2 before child editing is offered.
10. **Awake and script lenses.**
11. **Proposals**, one at a time, each with a released `qm`, in the order of
    [`../blow_it_up_again.md`](../blow_it_up_again.md).
12. **New level** and **Ground**. U7 gates editing a retail cell, not a new one.
