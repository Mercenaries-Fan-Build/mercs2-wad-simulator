# Name lookups

The workshop's names, committed in the crate that uses them. Every file maps `pandemic_hash_m2` to a
name, and every entry satisfies `m2(name) == hash`.

| File | What it is | Made by |
|---|---|---|
| `production_names.json` | The **official, committed source of node/asset name lookups**: a curated, hash-verified map that `mercs2_workshop --pack-data` builds the redistributable `names.bin` from, and that `qm` (M0130), `mercs2_probe --bin skin_census` and the release workflow read. Brute-force `_gen_` handles, hex literals and collision debris are excluded. Do NOT hand-edit — regenerate it | `tools/build_production_names.py` |
| `aset_discovered_names.json` | Names cracked from the WAD itself (texture-base → model convention, audio names, character kits …). The home for newly cracked names: append, matching its `indent=2` | `asset_gap_probe --emit`, the crackers, by hand after a hash check, the model preview's Animation card (**Accept**) |
| `aset_expanded_names.json` | Slot-grammar expansion of seed names | `wad_simulator --bin name_expand` |
| `aset_external_names.json` | Block-path stems mined from the console WADs | `wad_simulator --bin aset_external_mine` |
| `aset_roster_names.json` | Model roots from the vehicle/weapon roster × the `<faction>_veh_<class>_<name>` grammar | `aset_external_mine --roster` |
| `aset_model_names.json` | Model names derived from the textures each model uses | `mercs2_probe --bin model_namer` |
| `aset_variant_names.json` | Decorated variants of named models (`vz_veh_tank_amx30_base`) | per-model search against its own hash |
| `rejected_names.json` | Names that hash to an asset and are collision debris: harvested from block bytes with an identifier's shape (`wxfm0u`, `i4e2`, `csumoe9mucfxp`); `j-cfe`, which `production_names.json` had taken in; and names of a grammar that hash to a model whose own template spells another name (`vz_veh_truck_m38_cab116_damage_nk` on `jungle_env_junglewallfoliage04`), which `mercs2_probe model-names` lists as contradicted. Every reader of the harvest, `--pack-data`'s read of `production_names.json`, `tools/build_production_names.py` and every table `aset_export` loads by default drop these pairs | by hand, each hash checked |
| `aset_names.tsv` | The ASET dictionary compiled into the binary (`0xHASH\tname`), applied over `names.bin` | `wad_simulator --bin aset_export --embed-tsv` |

`live_registry_hashes.csv` (the live registry dump) and `spawnable_templates.csv` are here too, and
so is the ECS schema set `mercs2-ecs/`. The other candidate sources: the repo's
`docs/data/aset_block_strings.json` (identifiers harvested out of block payloads, read only through
`mercs2_formats::hash::is_identifier_shaped` and `rejected_names.json`: a run that hashes to an asset
can be collision debris), and the dev-machine files named by the `bone_name_candidates` and
`rainbow_table` keys of `.mercs2-local.toml`.

## UI movies

`ui_movies.tsv` groups the Inspect UI tab's list (`index::ui_group`): each Scaleform movie under what
opens it in the game, a movie another one loads into its `_level1` under that parent, every row with its
evidence (the shipped-Lua line, the parent's `getURL`, the movie's content, or the sibling name
convention when nothing names it). Edited by hand; `index::ui_group_tests` checks every row.

## Pool counts

`pools_mid_mission.txt` is `mercs2_probe dump-containers` of the 2026-10-21 mid-mission capture
(`game-files/memory-dumps/updated-chris-exports/20261021_chris-jacobs-mid-mission.dmp`), as the probe
prints it: one row per ECS container, `VA class id N count N stride N per_page N Name`. The Level page's
Checks board shows each container's count beside its `cdbsizes.ini` presize (`levelchecks::pools`).
Regenerate it with that command from another capture.

## Regenerate `production_names.json` (after new names land)
1. Fold verified names into `aset_discovered_names.json` here (and the rainbow table the
   `rainbow_table` key names).
2. Rename `production_names.json` to `production_names.base.json`, then run
   `mercs2_workshop --pack-data target/release/workshop_data`. With no `production_names.json` present
   it builds `names.bin` from the raw corpora: the fragments and registry rows in this folder, the
   repo's `docs/data/aset_block_strings.json`, and the `rainbow_table`, `jul08_strings` and
   `bone_name_candidates` keys of `.mercs2-local.toml` (trimmed to the hashes the open
   archives reference: assets, model nodes, clips and their bones, and every animation-table value);
   then
3. `python tools/build_production_names.py`. It writes `production_names.json` as the base table plus
   the verified, non-junk names of that `names.bin` the base lacks, drops every `rejected_names.json`
   pair, and deletes `production_names.base.json`. The base is kept whole because the pack reaches only
   the archives at hand: a rebuild from `names.bin` alone loses every name of an archive it did not
   open.
4. `mercs2_probe model-names` checks the new table against the game: each model's name against
   the templates that name the model and the textures it cites. It exits 1 while a name is
   contradicted (the model's own data spells another name that hashes to it). Add the right name to
   `aset_discovered_names.json`, the wrong pair to `rejected_names.json`, remove the wrong name from
   the fragment that carries it, and regenerate again until it exits 0.
5. Commit `crates/mercs2_workshop/data/production_names.json`. Subsequent `--pack-data` runs build
   straight from it.
