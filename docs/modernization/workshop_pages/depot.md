---
covers: [crates/mercs2_workshop/src/depot.rs, crates/mercs2_workshop/src/depotpage.rs, crates/mercs2_workshop/src/depotimport.rs]
---

# Depot — behaviour contract

The design is the "Depot" row of the Workshop Polish Pass canvas: `DepotBrowser` (All items),
`DepotCopy` (Copy to Shipment), `ShipmentCompose` (New item), `DepotLua` (Lua edit · spawn lists),
`LevelDraft` (World edit draft), `ShipmentEdit`, `Bench`, `BenchFit`, `ShipmentReskin`,
`ShipmentRawKind`, `ShipmentDestruction`, `ShipmentFallback` (the item editors), `SettingsDepot`
(Settings › Depot workspace), the shared `DepotNav`, and the rail `RailLevel`.

Every row is an element: what the user does, what happens, where the data comes from, what it writes,
what is missing, and what proves it. Grades: PROVEN (cited to code or measured), INFERRED, UNPROVEN.

## Decisions the page stands on

| # | Decision | By |
|---|---|---|
| D1 | **Inspect** is the base game, read-only. **Depot** is the modder's own items. **Shipments** are packages made of copies of Depot items | user, 2026-10-21 |
| D2 | An item holds what a Shipment can hold: any kind `qm` knows (`Contribution::ALL_KINDS`). Nothing else is drawn or offered | user, 2026-10-21, 2026-11-04 |
| D3 | An item is **Draft** or **Ready** | user, 2026-10-21 |
| D4 | Every item lives in **one workspace folder**, set in Settings | user, 2026-10-21 |
| D5 | **Any state** can be copied into **any Shipment**: the mechanism is "copy to shipment". The copy goes into that Shipment's `src/` and adds the item's contributions to its manifest, so the manifest spec is untouched | user, 2026-11-03 |
| D6 | The per-kind editors and the Benches are modes of one Depot item, not rail places | user, 2026-10-21, 2026-11-03 |
| D7 | Creation is right-click **New ▸**, mirrored by a visible button | user, 2026-10-21 |
| D8 | The workshop validates and hands to Modkit; it never installs | user, 2026-10-21 |
| D9 | The rail reads INSPECT, LEVEL, SAVES, DRIVING, MISSIONS, SYSTEMS, DEPOT, SHIPMENT, SETTINGS | user, 2026-11-01 (`level_editor.md`) |
| D10 | Main use cases: Lua script edits, placement-layer adjustments, state-machine changes, spawn-table tweaks. A spawn table is a `patch_lua` on a mission script's `Ai.TweakAttachedSpawners*` calls | user, 2026-11-03 |
| D11 | Nobody writes `item.yaml` by hand. Four ways in, each writing it: **Import a Shipment**, **Drop files**, **New Depot item from this** on the game's pages, **Make item** on a plain folder (below) | user, 2026-11-23 |
| D12 | An imported contribution keeps the Shipment's paths below `src/`; Make item moves a folder's files into its `src/` rather than copying them | user, 2026-11-23 |
| D13 | Contributions that name each other import as one item. A `fetch_package` is a container: everything built `from:` it is in its item, which is named after it | user, 2026-11-23 |
| D14 | Copy to Shipment copies into the Shipment the Shipment page has open, and is unavailable with none open: no list of Shipments, never the Modkit library folder (answers Q1) | user, 2026-12-03 |

## On disk

```
<workspace>/                       Settings › Depot workspace
  <folder>/…                       folders the modder makes (characters, missions, …)
    <item>/                        an item: any folder holding item.yaml
      item.yaml
      src/…                        the item's own files
```

`item.yaml`:

```yaml
state: draft            # draft | ready
contributions:          # the manifest's own form; paths are relative to the item folder
  - kind: set_spawn_lists
    target: gurcon002
    lists:
      - function: SetupDangerousObjBuildings
        building: TallCommBuild
        group: Rooftop
        list: Spawnlist (VZ Elite)
copies:                 # written by Copy to Shipment, one row per Shipment, the newest copy
  - shipment: /path/to/my-first-mod
    at: 2026-11-15T09:41:00Z
    sha256: <the item's content hash at the copy>
    contributions:      # as written into that Shipment's manifest, its paths at the copies
      - kind: set_spawn_lists
        # ...
```

- An item's **name** is its folder name. Two items with the same name anywhere in the workspace are an
  error naming both paths: their `src/` files would collide in any Shipment that takes both.
- A folder without `item.yaml` is a plain folder. A folder inside an item is part of the item.
- An `item.yaml` that does not parse is listed as a broken item with the parse error, never skipped.
- Every write of an existing file the Depot edits (`item.yaml`, a world, effect or `states:` file) and
  of a Shipment's manifest rewrites only what the edit changed, in the file's own format
  (`mercs2_quartermaster::lossless::rewrite`): the author's comments, spacing and spellings stay, a
  comment directly above a list item moves and goes with it, and an added item is set off by a blank
  line when the list's items are. The result must read back as the edited value or nothing is
  written. In JSON, a list or object that gains, loses or reorders members keeps the file's layout:
  its line breaks and indent step, or all on one line.
- `contributions` reuses `mercs2_quartermaster::manifest::Contribution`, so an item is checked by the
  same `qm lint` a Shipment is (below).
- The **content hash** is sha256 over `item.yaml`'s `state` + `contributions` and every file under
  the item's `src/`, in path order. It decides whether a copy is current.

## Rail and page

| Element | Action → effect | Data / code | Writes | Missing | Proof |
|---|---|---|---|---|---|
| Rail **DEPOT** | Opens the Depot. Glyph from `RailLevel` | `app.rs` `Workbench::ALL`, `gui::theme::RailIcon` | — | `Workbench::Depot`, `RailIcon::Depot` | rail-order test in `app.rs` |
| Rail **LEVEL** | Comes with the Level page (`level_editor.md` step 2). Until then DEPOT is the sixth entry | — | — | `Workbench::Level` | same test |
| Page with no workspace set | Centre says the Depot has no workspace and offers **Choose folder…** and **Open Settings** | `Settings.depot_dir` | `settings.json` | — | test |
| Workspace set but missing or not a folder | Same, red, with the path and the OS error | `settings::check_depot_dir` | — | — | test |

## Navigator (`DepotNav`)

The left panel of every Depot board.

| Element | Action → effect | Data / code | Writes | Missing | Proof |
|---|---|---|---|---|---|
| Header | **DEPOT**; inside an item, a back arrow to All items | — | — | — | — |
| New ▸ | The New item dialog (below) | — | — | — | — |
| Filter | Narrows rows by name, kind or target, case-folded | items | — | — | test |
| All · Draft · Ready | One chip on at a time, with counts | items | — | — | test |
| Rows | Grouped DRAFT then READY. A row: the kind's title (`quartermaster::kind_title`), the kind, the name, and one note line: the worst check finding (code and title), else where it was copied, else "in no Shipment". Left stripe: red error, amber held or warning, green clean | items, checks | — | — | test |
| Row click | Opens the item | — | — | — | — |
| Footer | The workspace path | settings | — | — | — |

## All items (`DepotBrowser`)

| Element | Action → effect | Data / code | Writes | Missing | Proof |
|---|---|---|---|---|---|
| Folders | All folders, then each top-level folder with its item count. Click narrows | scan | — | — | test |
| State | Draft, Ready checkboxes with counts | items | — | — | test |
| Kind | One checkbox per kind present, with counts. **Every kind qm knows (n)** lists `ALL_KINDS` | items, `ALL_KINDS` | — | — | test |
| In a Shipment | In none, then each Shipment copied into, with counts. A copy is counted only while that Shipment still holds it (see Copy) | `copies` | — | — | test |
| Search | Name, kind or target | items | — | — | test |
| Re-check all | Re-runs every item's checks | checks | — | — | — |
| Sort | Modified (newest first) or Name | folder mtimes | — | — | test |
| Tiles · List | Two views of the same rows | — | `settings.json` | — | — |
| Tile | Thumbnail, Draft/Ready chip, check dot, name, kind, folder and where it is | items | — | thumbnails (below) | capture |
| Thumbnail | A model kind renders its own model; a kind that targets a shipped model renders that model; an animation plays on its rig; other kinds draw the kind's glyph | `shot` renderer, shared, one device | — | a shared offscreen renderer; `shot::HeroRenderer` owns a device per instance | capture |
| Selected item | Kind title and kind, state chip, name, folder and modified time; **Target**; **Writes into manifest.yaml** (the contributions as YAML) and the files; **Checks**; **In Shipments** | item | — | — | test |
| Open | Opens the item's editor (below) | — | — | — | — |
| Checks | `qm lint` and Lua compile on every scan. **Run build, aset_refcheck, preflight** runs the rest of the chain on a worker: `qm build` of the item alone into its `_build/`, `aset_refcheck` of the overlay, `qm preflight` of the item alone, a row each, stopping at the step that fails. A run goes grey once the item changes (`_build/` is not the item) | `depot::run_chain` | `_build/` | — | `the_check_chain_passes_a_world_edit_item` |
| Mark Ready | Draft → Ready. Disabled while a check has an error, or while the chain run on the item as it is has a failed step | checks, chain | `item.yaml` | — | test |
| Back to Draft | Ready → Draft | — | `item.yaml` | — | test |
| Copy to `<shipment>` | Copies the item into the Shipment the Shipment page has open (below) | `depot::copy_to_open` | Shipment, `item.yaml` | — | `a_copy_is_recorded_and_goes_out_of_date_with_the_item` |
| Context menu | New ▸, Open, Reveal folder, Duplicate, Rename, Delete (to the OS trash) | — | item folder | — | test |
| Footer | workspace · items · draft · ready · with errors | items | — | — | test |

## Checks

| Check | What runs | Shown | Proof |
|---|---|---|---|
| qm lint | `mercs2_quartermaster::lint::lint` over a manifest holding the item's contributions, with the item folder as root, so `src/` checks (M0110, M0111, M0112) read the item's own files | count and worst finding; each finding with its code, linked to the rule's page | test with a missing source |
| Lua compile | `mercs2_luac::compile` of every Lua file a `patch_lua`, `replace_lua` or `add_script` names | pass, or the compiler's message | test with a syntax error |
| qm link | Only in a Shipment: "in a Shipment" until the item is copied | — | — |

An item with an error cannot be marked Ready. A Ready item that gains an error stays Ready and shows the
error; it is never silently moved back.

## New item (`ShipmentCompose`)

| Element | Action → effect | Data / code | Writes | Missing | Proof |
|---|---|---|---|---|---|
| Search kinds | Filters by kind, title or description | `quartermaster::KINDS` | — | — | test |
| Chips | All, World, Characters, Weapons, Driving, Audio, Missions, Systems | `domain::Domain` | — | which kinds each domain owns | test |
| Kind list | Grouped by layer (Data, Script, Code, Any), `KINDS` order | `KINDS` | — | — | test: every `ALL_KINDS` kind listed |
| Detail | Title, description, **You'll be asked for** (the fields with the rule each one satisfies), **Writes into manifest.yaml** (the stub) | `quartermaster::stub` | — | the per-kind "asked for" table | test |
| Name | The item's folder name; refused when an item of that name exists | scan | — | — | test |
| Create | Makes `<folder>/<name>/item.yaml` (Draft, the stub) and `src/`, then opens it | — | item folder | — | test: round trip |

## Copy to Shipment (`DepotCopy`)

| Element | Action → effect | Data / code | Writes | Missing | Proof |
|---|---|---|---|---|---|
| Into | The Shipment the Shipment page has open (D14). **Copy to `<shipment>`** on the selected item, and on the Level page's Draft board; with none open the button is off and says to open one | `depotpage::Panel::shipment`, `leveldraft::BoardUi::shipment` | — | — | capture |
| Copies into `<shipment>/src/` | Each file the item's contributions name: same bytes reuse the file there, a different file of that name makes a `_N` copy (`props.place_1.yaml`) | `quartermaster::Panel::import_source` | Shipment `src/` | — | `a_depot_item_copies_into_the_open_shipment` |
| Adds to manifest.yaml | The contributions, their paths at the copies | `Contribution::sources_mut`, `Panel::mutate` | Shipment manifest | — | same |
| Checked against the Shipment | `qm lint` of the Shipment with the copy: an error refuses the copy, and the manifest and `src/` are put back. Items writing one layer's block share a Shipment: within one Shipment those writes compose. One key placed by two items is M0198, which lint without the game does not see; the Shipment's build refuses it | `Panel::copy_in` | — | — | same |
| Copy again | Replaces the last copy's contributions where they stand and removes the files only they named. A last copy changed in the Shipment since (another contribution names its file) is refused; a removed one is copied fresh | `copy_in`'s `previous` | Shipment | — | same |
| Record | `copies:` in `item.yaml`, one row per Shipment: the folder, the time (UTC, RFC 3339), the item's content hash, and the contributions as written | `depot::{CopyRecord, copy_to_open, content_hash}` | `item.yaml` | — | `a_copy_is_recorded_and_goes_out_of_date_with_the_item` |

"The item is copied as it is now, Draft or Ready. Later edits in the Depot stay in the Depot until you
copy again." A copy is **current** while the item's content hash equals the one recorded, and **out of
date** when it differs (the selected item's **In Shipments** card). The content hash is SHA-256 over the
contributions as YAML, then each file they name, by path and bytes, in order.

**One writer into `src/`.** Copy writes through `Panel::import_source`: same bytes reuse the file,
different bytes get a `_N` suffix, a failed copy is an error. The Shipment page's file picker,
`gui::copy_into_src`, is still a second writer: it suffixes `-2` and keeps the absolute path when the
copy fails.

## Settings › Depot workspace (`SettingsDepot`)

| Element | Action → effect | Data / code | Writes | Missing | Proof |
|---|---|---|---|---|---|
| Navigator entry | **Depot workspace** · "Where your drafts live", between Shipments library and Shortcuts | `SettingsSection` | — | the variant | test |
| Folder | The path, found or not, with **Choose folder…** and **Reveal folder** | `Settings.depot_dir`, `settings::pick_depot_dir`, `check_depot_dir` | `settings.json` | — | test |
| Summary | items · draft · ready, and the top-level folders | scan | — | — | test |
| One item on disk | The folder layout and `item.yaml` above | — | — | — | — |

Choosing a folder that does not exist is refused; an empty folder is a valid workspace with no items.

## Item editors

Opening an item shows the editor for its kind, with the Depot navigator on the left, the item's name
and state in the header, and **New ▸ · Re-check · Reveal folder · Copy to `<shipment>` · Mark Ready**
(or **Back to Draft**) in the toolbar. An edit writes the item, never a Shipment.

| Board | Kind | Today | Missing |
|---|---|---|---|
| `DepotLua` Lua edit · spawn lists | `set_spawn_lists` | `mercs2_quartermaster::spawn_lists` reads every call of the target that sets a literal list: `Ai.TweakAttachedSpawnersInGroup(guid, group, {…})` and `Ai.TweakAttachedSpawners(guid, {…})` (all groups). gurcon002 has 15: the 9 `InGroup` calls at lines 530–561 and 6 all-groups calls at 581–614. A row's choices are the lists the `vz.wad` scripts set (6). A choice is an edit of the item's `lists:` rows, written into `item.yaml` in place; choosing the shipped list again takes the row out. A building that is a parameter of the function, or a `local`, a `for` variable or a parameter of a function inside it, is read-only, with the reason. Rows qm refuses (M0317) are listed above the table. The shipped function beside the Lua qm writes for the rows. A `patch_lua` item shows its append, edited by hand | **Preview run ▸** (`missions.md` D4); whether the game runs the wrapper is UNPROVEN until a run |
| `LevelDraft` World edit draft | `edit_world`, `add_placement`, `add_layer`, `activate_layer` | path fields only | the Level page (`level_editor.md` steps 2–9) |
| `ShipmentEdit` Wearable outfit, `ShipmentReskin` | `add_outfit` | form exists | moved onto the item |
| `Bench` Retarget rig | `add_outfit`, `add_model` | writes into the open Shipment and replaces the whole entry with wearer `"mattias"` (`app.rs:7636`) | writes the item; keeps every field the bench does not own |
| `BenchFit` Fit to donor | `add_model` | publishes `vz-mod.wad` beside the base WAD (`app.rs` `mod_out_beside`) and records no contribution | writes an `add_model` item; writes nothing into the game folder (D8) |
| `ShipmentRawKind` Collision swap | `replace_phy2` | Opening the item loads the target model into the viewport. `collision.rs` reads the shipped `PHY2` through the game stack as `qm build` does (`container_for_asset`, `phy2_span_in_container`) and decodes it with `havok::parse_phy2_body`: the destroyer reads 80,212 B, Havok 5.5.0-r1 (56,832 B), 7 `WpMeshShape16` (1,078 tris), 66 hulls, 7 MOPP, 27.6 × 46.2 × 155.8 m. The viewport draws the item's file, or the shipped one, over the model: mesh edges, and each convex shape's projected hull. **Save shipped as .phy2** writes the shipped body into the item and points it there. The form gains Target and PHY2 file | Render mesh off; making a `.phy2` from a model (`phy2_build::build_phy2_multi`) |
| `ShipmentDestruction` Destruction states | `edit_state_machine` | path to `states.yaml` only | the visual editor |
| `ShipmentFallback` New animation · clip preview | `add_animation`, `replace_animation` | `depotanim.rs`: the clip's class, duration, frames and tracks, and M0213's findings; for a replace the shipped clip's too, read from the target's own container as qm's replace reads it (`container_for_asset`; a MANM keyframe animation is refused), and **Start from the shipped clip** writes its packfile, `trnm` and `evnt` into `src/` and points the item at them. **Hero**: every model of the game, ranked by how many of the `trnm`'s bones its skeleton holds (`heroidx`), the best by default, the choice kept per contribution. The viewport plays the clip on the hero through the engine (`ClipAnim::from_sources`, posed by the same `clip_palette` Inspect uses), with Play/Pause, Restart, Loop and a scrub marking each event; a replace's shipped clip plays on a copy of the hero beside it, on the same clock. **Bone binding**: each track's bone and whether the hero holds it. **Events**: the `evnt` file as rows (time, name, category), written with `build_evnt`, refused when the file changed on disk; **+ Add events** creates `<clip>.evnt` and names it | tile thumbnail (no kind has one yet) |

Every other kind opens `contribution_form`, as the Shipment page does today.

## Getting things in (D11)

Every route ends the same way: the Workshop writes `item.yaml` (Draft) and puts the files under the
item's `src/`. A route never writes over an item that exists: a taken name is shown with what differs,
and the author picks a new name or leaves it out. The code is `depotimport.rs`; the page is
`depotpage.rs`.

### Import a Shipment

| Element | Action → effect | Data / code | Writes | Proof |
|---|---|---|---|---|
| **Import Shipment…** | Under the navigator's header, and in the empty state. Picks a Shipment folder (one holding a manifest); a Shipment folder in the workspace offers **Import…** directly, and a dropped one opens the dialog | `discover::open` | — | — |
| Rows | One row per item: the contributions that name each other (D13, `linked_groups`: `from:` → its `fetch_package`, a `level_asset`'s `level:` → its `add_level`, a `load_sound` stream → the `add_level` installing it, as M0316 and M0222 read them), else one contribution. Listed by its `fetch_package`, else its `add_level`, else its kind; named as the Shipment page names that contribution (`contribution_name`), a second of a name taking `-<kind>`, then `-2`, `-3`. Each row new, already in the Depot (same contributions, same files), or holding something else; ticked when new. Tick every new row, Untick all, rename a row | the manifest, `sources()` | — | `a_package_and_what_is_built_from_it_import_as_one_item`, `a_shipment_imports_as_one_item_per_contribution_with_its_files` |
| Refused | A row whose file is missing or leaves the Shipment folder; the whole import when its items would land in a Shipment folder (the workspace holds the Shipment, or is inside it) | `fate`, `refusal` | — | `a_missing_or_escaping_file_refuses_its_row`, `a_workspace_that_holds_the_shipment_is_refused` |
| Import | Every ticked row must be new, or nothing is written. One item per row under `<workspace>/<shipment name>/`; each file its contributions name copied to the same path in the item, so the contributions are unchanged | `import` | items | `a_changed_file_differs_and_imports_only_under_a_new_name` |

blow-it-up-again imports as 12 items, none with a check error: `biua_ps3` with the 120 contributions
built from it, and its hook, string tables, shop items and outfits (run 2026-11-23 against the
Shipment on disk).

### Drop files

| Element | Action → effect | Data / code | Writes | Proof |
|---|---|---|---|---|
| Drop onto the Depot | Files dragged over the page mark it as a drop target. Dropped files group by stem; a group's kinds are those whose main file field takes one of them and whose other fields take the rest (a clip with its `.trnm` and `.evnt`, a model with its texture). One file no kind takes is a `place_file`. A dropped folder adds its own files | `mercs2_quartermaster::filetypes` (the table the form pickers read too), `group_files` | — | `files_group_by_stem_and_choose_the_kinds_their_main_file_makes` |
| One kind each | The items are made at once, each named by its stem, in the selected folder; one item opens on its editor | `make_dropped` | items | `a_drop_makes_one_item_per_chosen_group_and_refuses_a_taken_name` |
| A choice | The dialog lists each group with its kinds (or leave it out), then makes them | `plan_window` | items | — |
| The contribution | The kind's stub with each file in the field that takes it, as `src/<file>` | `contribution_for`, `Contribution::sources_mut` | `item.yaml` | `a_contribution_names_each_file_in_the_field_that_takes_it` |

### New Depot item from this

The asset and layer menus, the domain's kinds and Lens cards, the Text page, the Audio page, the
Missions page and the Retarget bench open the New item dialog with a seed (`Panel::new_from`): the kind,
named from what was clicked, its target or donor seeded (`quartermaster::seeded`), or the contribution the
page made in full (the kind then fixed) with its files. Create writes the item and opens it. A Retarget
bench entered from a Shipment contribution still updates that contribution, and `--export-shipment`
still writes a Shipment: neither starts something new.

Proof: `a_route_seeds_the_dialog_and_create_writes_its_files_and_opens_it`.

### Make item

| Element | Action → effect | Data / code | Writes | Proof |
|---|---|---|---|---|
| Not items yet | Below the items: each Shipment in the workspace (**Import…**; its folders are not searched) and each other folder holding files of its own, in no item (**Make item…**) | `depot::PlainFolder` | — | `a_shipment_in_the_workspace_is_listed_not_searched` |
| Make item | The folder's files grouped as a drop groups them, each group's kind chosen or left as a plain file, and every move listed. Make moves every file into the folder's `src/` (D12) and writes `item.yaml` with a contribution per chosen group; nothing moves when a file of that name is in `src/` | `make_item` | the folder | `make_item_moves_the_folders_files_into_src_and_writes_the_item` |

## Open

| # | Question | Blocks |
|---|---|---|
| Q2 | What "layout" means in D10: placement layout (World edit) or UI layout (`add_ui`) | nothing built yet |

## Order of work

Each step is one-file commits, with tests, proven before the next starts.

1. This contract.
2. `Settings.depot_dir`, the Settings section, and `depot.rs`: scan, `item.yaml` read and write, checks.
3. Rail entry and page shell: `Workbench::Depot`, `RailIcon::Depot`, navigator, empty states.
4. All items: filters, tiles and list, the selected item, Mark Ready, the context menu.
5. New item.
6. Copy to Shipment into the open Shipment (D14), the copy record, In Shipments. Then: the file picker's
   `gui::copy_into_src` through the one writer; an imported item records the Shipment it came from, so
   it shows as current there.
7. Getting things in: Import a Shipment, then Drop files and its file-type table, then New Depot item from
   this on each route, then Make item.
8. Item editors: move the existing ones, then build Lua, collision, destruction and animation.
9. Thumbnails through one shared renderer.
