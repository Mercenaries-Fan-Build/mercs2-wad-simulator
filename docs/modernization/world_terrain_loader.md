---
covers: [crates/mercs2_formats/src/terrain.rs]
---

# Native World Terrain Loader

The low-res Maracaibo terrain. Coords stay in native game space (LH +Y up) with **no UE flips** (see
`coordinate_systems.md`).

## Rust loader — `mercs2_formats/src/terrain.rs`

`load_terrain(low_res_block, layers_static_block) -> TerrainMesh`. Ports the *logic*
(no coord math) from [`tools/terrain_extractor.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/tools/terrain_extractor.py) + `ucfx_mesh_codec.py`:

- **Low-res terrain block = WAD block index 3121.** 401-entry TOC (`u32[0] == 401`); each
  tile is a UCFX container `INFO + MTRL + GEOM(BNDS + PRMT + STRM + IBUF)`, no PRMG.
  `STRM` = flat verts, stride 16 = pos f16×3 @0, 1.0 @6, unit normal f16×3 @8, 1.0 @14 (the @8–13
  lanes are unit length on 203,514 of 203,514 verts, `mercs2_probe terrain-probe`); `IBUF` = triangle
  **strips**. Handles the entry-0 dual-purpose case and the entry-224 dummy (`u3 < 10`
  skip).
- **Layers-static block = index 29**, sub-block `LowResTerrainObject` COMP = 400 records
  `(key, mesh_hash, scene)` row-major; record index `i` ⇒ cell `(row = i//20, col =
  i%20)`. `mesh_hash → TOC hash1 → UCFX iter index` selects the tile mesh per cell.
- **Placement formula:** tile center = `(-3800 + col·400, 0, -3800 + row·400)`; verts
  offset to world.
- Also extracts the shared `vz_lrterrain` 2048² DXT1 atlas.

Every tile's `MTRL` names one texture, `0xA007B5B9` = `pandemic_hash_m2("vz_lrterrain")` (400 of 400). None of
the 30 `terraintextures` materials is named by a tile, and none of their hashes occurs anywhere in block 3121
or in `layers_static` (block 29): the low-res ground is the baked atlas, with no splat.

## The ground-material textures (`terraintextures`)

`block-grep terrain` lists seven blocks: 3121 and six of these.

| Block | Holds |
|---|---|
| 3434 `terraintextures_P000_Q3` | 32 textures `tt_*`; the resident mip tail (a 256² BC1 is about 2.8 KB) |
| 5270 `_P001_Q2`, 8287 `_P002_Q1` | 30 of those (all but `tt_detail01` and `tt_scorch`), one finer `BODY` each (256²: 8,240 then 32,816 bytes) |
| 10732, 11025, 11232 `terraintextures-tt_mountain01` / `-tt_rock` / `-tt_pmcgrass02` `_P003_Q0` | one finest `BODY` each: 512², 512² (131,120 bytes) and 1024² (524,336 bytes) |

The hi-res cells sample them: `tt_detail01` (`0x3B030C8A`) is the shared `DetailMap`, and a ground draw's
`Layer1..4Map_Diff` textures come from these blocks ([`terrain_cell_format.md`](../terrain_cell_format.md) §5.5;
`game_world::load_terrainmesh_tile`).
Evidence: `mercs2_probe` `terrain-probe`, `block-grep terrain`, `block-probe <index>`; names in
`docs/data/aset_names.csv`.

## Engine render

Merges all 400 tiles into **one** world-space mesh loaded as a single static entity in
the `Scene` (see `ecs_core_spine.md`). `game_world::terrain_to_vertices` maps terrain verts into the
engine `Vertex` (the decoded normal, white color, identity bone-0 weight) with planar-XZ UV synthesis +
retail V-flip.

Numbers: TOC 401 / 400 decoded / **400 placed**, 203,514 verts, 271,150 tris, X&Z ∈ [-4000, 4000],
Y ∈ [-167.75, 435.75], atlas 2048² BC1.

A low-res tile is hidden while the hi-res cell over it is awake.

## Sky + fog

*Similar look, free tech* — NOT a PgSky port. `sky.wgsl` draws the dome, its sun from
`mercs2_formats::atmosphere::Atmosphere::sun_dir`; exponential distance fog in `shader.wgsl`
(`1 - exp(-density · max(d - start, 0))`, `d = clip.w`) is enabled via
`Scene::set_fog(color, density, start)`. The real game's PgSkyFP/PgSunFP/PgMoonFP/PgCloudGen stack is the
oracle for LOOK tuning (see
[`docs/mercs2-pdb-analysis/rendering-shaders.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/mercs2-pdb-analysis/rendering-shaders.md)).

## Cameras

Mercs2 gameplay = third-person over-the-shoulder; free cam is for engine/dev.
`Scene::set_view(view, near, far)` is caller-driven.

## TPS locomotion

- Clips come from the AnimationLookup (`human_animation_selection.md`).
- **Root-motion strip** = `pose::havok_palette_in_place` (root bones keep BIND
  translation).
- **Crossfade blending** (0.25 s Havok `blendPoses`: lerp T/S + hemisphere-nlerp R on
  local QsTransforms), walk↔run phase sync, exponential yaw damp (12 rad/s), speed easing,
  FOOT_SYNC playback scale.
- **Human-scale speeds** (`mercs2_player::locomotion`): WALK 2.2 / RUN 6.5 m/s, ACCEL 12 / DECEL 16.
- **Ground follow** (`worldutil::HeightMap`): exact triangle spatial hash (250² 32 m cells, barycentric,
  f64; `height_at_near(y_hint)` for overhangs). Foot offset from model minY.

## Hi-res cells

The hi-res ground is the 400 `terrainmesh` (`0x7C569307`) cells, placed by the `TerrainObject` records of
`layers_static` on the 400 m grid, each of 16 patches at its `POFF` offset
([`terrain_cell_format.md`](../terrain_cell_format.md) §2, §4). The c3 block name's 77.5 m grid does not place
them. The engine loads one with `game_world::load_terrainmesh_tile`.

## Loading screen

Window-first + threaded load (20 s → 9 s via a single cached animgroup scan
`load_clips_for_rig`). Real plate from `shell.wad` = `lti_precache1` `0x7329D083`
(2048×1024 BC1, cropped to authored 1280×720; found via `mrxguiloadscreen.lua` — it is a
Scaleform swf composite, the plate is the precache art). Staged progress bar fills the
plate's own frame (`LoadProgress` atomic `step(name)`, 6 stages).
