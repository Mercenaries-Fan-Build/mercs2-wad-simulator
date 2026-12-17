---
covers: [crates/mercs2_formats/src/terrainmesh.rs]
---

# Terrain cell format (`terrainmesh`, `0x7C569307`) — PC retail

**Scope:** the byte format of the 400 hi-res terrain cells in PC retail `vz.wad`, what an encoder must
keep true when it edits one, and how the cell's collision relates to its render mesh. Written as an open
specification: everything below is enough to read and write a cell without any other tool.

**Status:** layout PROVEN on all 400 retail cells (a decoder built from this spec re-encodes every one
byte-for-byte). Fields marked *not decoded* are carried verbatim; nothing here guesses their meaning.
A new cell built from this spec (a flat 400 m plane, five surfaces) loads in game and is solid (§8.3). An
edited retail cell has not been loaded by the game.

**Reference implementation:** `mercs2_formats::terrainmesh` (wad_simulator workspace,
`crates/mercs2_formats/src/terrainmesh.rs`) and its retail gates in
`crates/mercs2_formats/tests/terrainmesh_retail.rs`. Companion docs:
[`terrainmesh_reencode_implementation.md`](terrainmesh_reencode_implementation.md) (the Xbox→PC
converter for the same asset), [`reverse_engineer/terrain_collision_regeneration.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/terrain_collision_regeneration.md)
(the collider), [`reverse_engineer/mopp_bytecode_format.md`](reverse_engineer/mopp_bytecode_format.md)
(the MOPP bytecode), [`ucfx_tag_registry.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/ucfx_tag_registry.md) §2 (UCFX conventions).

## 1. Conventions

- All integers and floats are **little-endian**. `f16` is IEEE-754 binary16; `f32` binary32.
- Coordinates are native game space (left-handed, +Y up, metres). No axis flips anywhere.
- *Patch-local* = as stored in a vertex. *Cell-local* = patch-local + the patch's `POFF`. *World* =
  cell-local + the cell's placement (§2).

## 2. Identification and placement

| Property | Value | Confidence |
|---|---|---|
| UCFX `type_hash` | `0x7C569307` (`pandemic_hash_m2("terrainmesh")`) | PROVEN |
| ASET `type_id` | 32; exactly 400 rows in PC `vz.wad` | PROVEN (400/400) |
| Carrying block | a c3 cell block (e.g. `blocks\VZ\c31411_P000_Q3.block`), alongside one terrain texture and several `scrub` (`0x600B904E`) ground-cover packages | PROVEN (example) |
| Placement | a `TerrainObject` COMP record `{u32 entity_key, u32 terrainmesh_hash}` in `layers_static`, joined by key to the entity's `Transform` in the same sub-block. Every record has one: across all 747 `layers_static` / `vz_state_*` layers, 400/400 `TerrainObject` (and 1,043/1,043 `ScrubObject`) records join, counted against the raw COMP records | PROVEN (400/400) |
| Grid | 20 × 20 cells of 400 m. Every tile sits at `(-3800 + 400·col, 0, -3800 + 400·row)` with identity rotation; 396 carry the entity name `Terrain_rRR_cCC 0`, 4 carry an empty name and sit on the same grid | PROVEN (400/400) |

Worked example: the PMC HQ (2647, 10, -951) lies in `Terrain_r07_c16`, terrainmesh `0xA241BC0C`, centre
(2600, 0, -1000).

**There is no heightmap.** The ground is a triangle mesh (§5) and the collider is a Havok
`WpMeshShape16` + MOPP (§8). Zero sampled-heightfield shapes are serialized anywhere in `vz.wad`
([`terrain_collision_regeneration.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/terrain_collision_regeneration.md) §1).

## 3. Container

A cell is one UCFX container:

```text
+0   "UCFX"
+4   u32 data_off      = 20 + 20·n
+8   u32 0
+12  u32 0
+16  u32 n             descriptor row count
+20  n × row {tag[4], u32 u0, u32 size, u32 x2, u32 x3}
data_off …             leaf bodies
end-8  "CSUM" u32 crc  CRC-32 (poly 0xEDB88320, init 0, no final XOR) of every byte before "CSUM"
```

Rows are the pre-order flattening of a tree:

- **Container row:** `u0 = 0xFFFFFFFF`, `size = 0`, `x3` = number of descendant rows (its whole
  subtree). Its children are the rows that follow, consuming exactly `x3` rows.
- **Leaf row:** body at `data_off + u0`, `size` bytes, `x3 = 0`.
- **`x2`** = the row's reverse ordinal among its siblings (last sibling 0).

In every retail cell the leaf bodies are **packed in row order**: the first leaf at `u0 = 0`, each
next leaf at the previous leaf's `u0 + size`, no gaps, no alignment padding, and the last body ends
exactly at the `CSUM` trailer. (PROVEN 400/400.) An encoder that keeps this rule reproduces retail
byte-for-byte.

## 4. Tree

```text
INFO                 root info (32 B)
MTRL                 materials
GEOM × 16            one per 100 m patch
  INFO               patch info (44 B)
  POFF               patch offset (12 B)
  PRMG × k           draw groups, k = patch INFO word 0
    INFO             draw-group info (44 B)
    PRMT             draw records
    STRM
      info           12 B
      decl           vertex declaration
      data           vertices
    IBUF
      info           4 B
      data           indices
PHY2                 collider
```

The order is fixed: exactly these tags, in exactly this order, in all 400 cells.

### 4.1 Root `INFO` (32 B)

| Off | Type | Field | Notes |
|---|---|---|---|
| 0 | `f32[3]` | min | cell-local box |
| 12 | `f32[3]` | max | |
| 24 | `u32` | material_count | = number of `MTRL` records (PROVEN 400/400) |
| 28 | `u32` | geom_count | = number of `GEOM`s; 16 in every cell |

The box is **exactly** the union over patches of `patch box + POFF` (float-equal, 400/400).

### 4.2 `MTRL`

`material_count` records, then `material_count` blocks of 256 bytes.

Record (stride `116 + 4·tex_count`):

| Off | Type | Field |
|---|---|---|
| 0 | `u32` | word 0 — *not decoded*; not a float (read as one it takes values like `-8.8e17`, `3.2e37`) |
| 4 | `f32[25]` | parameters; bytes 92..100 are the UV scale (§5.5), the rest *not decoded* here |
| 104 | `u16` | flags (0 or 128 in retail) |
| 106 | `u16` | tex_count (1…10) |
| 108 | `u32[tex_count]` | texture hashes; slot *i* is sampler stage *i* of the pixel shader (§5.5) |
| 108 + 4·tex_count | `u32` | `pandemic_hash_m2` of the pixel shader's registered name |
| 112 + 4·tex_count | `u32` | `pandemic_hash_m2` of the surface's name. A ground material's is one of the five of §8 in all 400 cells; an overlay's is one of ten values, three of those five among them |

The 256-byte blocks (64 words each) follow the last record; their count equals `material_count` in
every cell (PROVEN 400/400). A block is the material's `User` vertex constants, 16 float4 registers:
`FUN_004A8F30` stores a count of 16 and a pointer to the block at material `+0x16C`/`+0x170`, and
detail layer *n* of a ground material is the matrix at register `4n` (§5.5).

### 4.3 `GEOM` patch

**`INFO` (44 B):**

| Off | Type | Field |
|---|---|---|
| 0 | `u32` | prmg_count — number of `PRMG` children |
| 4 | `f32[3]` | sphere centre (patch-local) |
| 16 | `f32` | sphere radius |
| 20 | `f32[3]` | box min (patch-local) |
| 32 | `f32[3]` | box max |

The sphere is the box's centre and half-diagonal: across all 6,400 retail patches the centre agrees
to 3.8e-6 and the radius to 1.5e-5 (f32 rounding). A retail box can sit up to one f16 step inside the
stored vertex positions (INFERRED cause: computed before the positions were quantized to f16).

**`POFF` (12 B):** `f32[3]` patch offset. The 16 patches of a cell use x, z ∈ {−150, −50, 50, 150} —
every combination once — and y = 0 (PROVEN 400/400). A cell therefore spans ±200 m cell-local.

### 4.4 `PRMG` draw group

**`INFO` (44 B):**

| Off | Type | Field |
|---|---|---|
| 0 | `u32` | draw_count — the first `draw_count` `PRMT` records |
| 4 | `u32` | alt_draw_count — the remaining records |
| 8 | 3 × 12 B | pass groups `{u32 draw_count, u16 first_draw, u16 terrain_end, u16 alt_draw_count, u16 index}` |

Across all 8,859 retail draw groups: the pass groups' `draw_count`s sum to word 0, their
`alt_draw_count`s (always 1) sum to word 1 (always 3), and `index` is the group's position 0, 1, 2.

A console `INFO` holds the same fields big-endian. Swapped as eleven whole words, each pass group's
u16 pairs trade places, `first_draw` passes `terrain_end`, and `FUN_004AAAB0`'s unchecked second range
reads past the group's records to a null vertex-shader entry (crash `0x004AADBA`); the converter swaps
the counts as u32 and the pass groups field by field.

A pass group is the draws of one distance tier. `FUN_004AAAB0` takes the tier from `(distance to the
patch's sphere − radius) / TerrainFade.global_end`, clamped to 0..1 on PC, and draws `[first_draw,
first_draw + draw_count)`, with the patch's fade constants set for `[first_draw, terrain_end)` and
cleared for the rest. Tier 0 is the near one. A group can have no draws at a tier, and tier 0 does not
always draw the most triangles.

**`PRMT`:** `(draw_count + alt_draw_count)` records of 20 bytes:

| Off | Type | Field |
|---|---|---|
| 0 | `u32` | `pandemic_hash_m2` of the vertex shader's registered name (`PgTerrainMeshVP2D`, `PgMeshVP`, …) |
| 4 | `u32` | material index into `MTRL`, the only draw-to-material binding in the cell |
| 8 | `u32` | start_index into the `IBUF` |
| 12 | `u16` | prim_count; `FUN_004AAAB0` skips a draw whose count is 0 |
| 14 | `u16` | min index |
| 16 | `u16` | max index |
| 18 | `u16` | not read by these draws |

`FUN_004AAAB0` queues `DrawIndexedPrimitive(TRIANGLESTRIP, base 0, MinVertexIndex = min, NumVertices =
min(max − min + 1, vertex count), start_index, prim_count)`; +18 reaches `NumVertices` only for a draw with
no stream set, and this path sets one. Its value has no one rule: on cell `0x81348F94` it is `max − min` on
256 of 404 draws, and it is the draw's distinct index count on all 20,230 draws of the DLC's Xbox terrain.

min/max equal the smallest/largest index in the draw's range for 130,049 of the 130,224 retail draws.
The alternate draws are all `PgMeshShadowVP` (`0xA9EA4CF7`). Every one of the 103,647 draws names a
material of its cell (PROVEN, `every_draw_names_its_material_and_its_shaders_pair`).

**`STRM`:**

- `info` = `{u32 decl_rows, u32 stride, u32 vertex_count}`, where `decl_rows` counts the terminator.
- `decl` = `D3DVERTEXELEMENT9[]` `{u16 stream, u16 offset, u8 type, u8 method, u8 usage, u8 usage_index}`,
  terminated by `D3DDECL_END` (`FF 00 00 00 11 00 00 00`). `stride` equals the extent of the declared
  elements.
- `data` = `vertex_count × stride` bytes.

**`IBUF`:** `info` = `{u32 index_count}`; `data` = `index_count × u16`.

## 5. Geometry

### 5.1 Vertex declarations

Retail carries four declarations (usage: 0 POSITION, 3 NORMAL, 5 TEXCOORD, 6 TANGENT, 10 COLOR; type:
4 D3DCOLOR, 15 FLOAT16_2, 16 FLOAT16_4):

| Stride | Elements (offset:type/usage) | Draw groups |
|---|---|---|
| 20 | 0:F16x4/POS · 8:D3DCOLOR/COLOR · 12:F16x4/NORMAL | 6,400 — the **ground**, exactly one per patch |
| 20 | 0:F16x4/POS · 8:F16x2/TEX · 12:F16x4/NORMAL | 15 |
| 28 | 0:F16x4/POS · 8:F16x2/TEX · 12:F16x4/NORMAL · 20:F16x4/TANGENT | 692 |
| 32 | 0:F16x4/POS · 8:F16x2/TEX · 12:D3DCOLOR/COLOR · 16:F16x4/NORMAL · 24:F16x4/TANGENT | 1,752 |

Read the layout from `decl`, never from the stride. POSITION and NORMAL are always `FLOAT16_4` on
stream 0; positions are patch-local. The ground group is not always the first `PRMG` of its patch.

### 5.2 Triangle strips — one per draw

Indices are **D3D triangle strips**. Each draw covers `[start_index, start_index + prim_count + 2)`
and is its own strip: triangle *i* of the range is `(s[i], s[i+1], s[i+2])` for even *i* and
`(s[i], s[i+2], s[i+1])` for odd *i*, **counting from the draw's start**. Triples with a repeated
index are the degenerate stitches that join runs, and draw nothing.

Consequences an implementation must respect:

- **Do not destrip a whole `IBUF` as one strip.** The draws are separate strips; one pass over the
  buffer invents junction triangles and flips the winding of every draw that starts on an odd index.
- **Index slots no draw references are not drawn** and must be carried verbatim. In a 40-cell sample,
  556 draw groups had such slots and 400 of them held only zeros there.
- The same triangle is drawn by several draws (layered passes and the alternate draws). The
  geometry of a draw group is the set of distinct triangles over all its draws.
- There is no `0xFFFF` primitive restart on PC.

With winding taken this way, ground triangles face up and the retail normals follow
`(b − a) × (c − a)` (§5.3).

### 5.3 Normals and tangents

A NORMAL's xyz halves are a unit direction; its w half is carried. On cell `0xA241BC0C`'s ground,
the per-draw-group area-weighted sum of incident face normals `(b − a) × (c − a)` reproduces the
stored normals to a median of 0.96° (90th percentile 6.1°). They are not an exact function of the
stored triangles (INFERRED: baked from finer source geometry). Vertices are duplicated at creases, so
welding by position across a draw group smooths away edges that retail keeps hard.

A TANGENT (28- and 32-byte decls) is `xyz` = the per-draw-group sum of the incident triangles'
texture-u gradients `∂P/∂u`, made orthogonal to the normal (Gram–Schmidt) and normalized, and `w` =
+1 when `(n × t) · ∂P/∂v < 0`, −1 when `> 0`. On `0xA241BC0C` this reproduces the stored tangents to
a median of 0.33° (90th percentile 0.92°) and `w` on 14,484 of the 14,520 vertices where
`(n × t) · ∂P/∂v ≠ 0` (2 vertices have it exactly 0, where the handedness is not defined by the
geometry).

### 5.4 Cell edges

A cell's footprint is ±200 m cell-local. Ground vertices on the edge line coincide with the
neighbour's edge vertices: on the PMC HQ cell's four edges, 89–98 samples per edge sit at the same
along-edge position in both cells with heights equal to within one f16 step, and 0–6 samples per edge
exist on one side only (retail T-junctions). Moving an edge vertex in one cell without its twin in
the neighbour opens a crack.

### 5.5 How a cell is shaded

A cell draws two kinds of group, told apart by the pixel shader its draws' materials name.

**Overlays** (the 28- and 32-byte decls and the 20-byte `TEX` one): roads, paving, kerbs and decals, as
ordinary model materials on `PgMeshVP` / `PgMeshNoColorVP` and `PgDiffSpecNormFP` /
`PgDiffSpecNormAmbOccFP`, with their authored texture coordinates and textures `[diffuse, specular,
normal]`. The plaza at (2120, −1622) is one: cell `0x4514DE1F` material 113 binds
`caracas_bld_plazaparquecentral01_ground01_nm`.

**Ground** (the 20-byte `COLOR` decl): `PgTerrainMeshVP{,1D..4D}` + `PgTerrainMeshFP{,1D..4D}`, where the
suffix counts detail layers. The vertex shader may have more layers than the pixel shader reads (1 of
83,558 ground draws). Material slots are sampler stages:

| Slot | Stage | Use |
|---|---|---|
| 0 | `GlobalMap` | the cell's own map, `vz_terrainglobal_r<row>_c<col>_0x<key>`, stretched over the 400 m cell |
| 1 | `DetailMap` | a shared map (`0x3B030C8A`), signed about 0.5 |
| 2, 4, 6, 8 | `Layer1..4Map_Diff` | the detail layers |
| 3, 5, 7, 9 | none | `0xA3CD72A7`; the shaders declare no such stage |

From `shader3.bin` (records 486..525), with `d` the distance from the camera and `p` the world position:

```text
Σ       = v.r + v.g + v.b + v.a                      vertex COLOR, all four channels
global  = sat(max((d − global_start) / (global_end − global_start), 1 − Σ))
k       = sat((1 − global) / (Σ + 0.00001))
fade    = sat(1 − (d − detail_start) / (detail_end − detail_start))
albedo  = Global(0.5 + scale·x, 0.5 + scale·z) · global          x, z cell-local; scale from MTRL, −0.0025
        + 2·(Detail(p.xz / detail_size) − 0.5) · fade
        + Layer[i](row0·(p,1), row1·(p,1)) · k · v[i]             i = 0..3, rows = User registers 4i, 4i + 1
```

Lighting multiplies `albedo` by the sun term plus a per-vertex ambient cube, with no specular and no
normal map. The 0.5 in the global map's coordinates is measured, not read: the texel columns of
neighbouring cells' maps meet under `u = 0.5 − x/400` and `v = 0.5 − z/400` (mean difference 4.1 and 2.1
of 255) and under no other candidate (9 to 13). Where the shaders' `UVMatrix` gets it is *not decoded*.

`global_start`, `global_end`, `detail_start`, `detail_end` and `detail_size` are the entity's
`TerrainFade` record, which `FUN_0066CA40` reads and passes to each patch's constructor `FUN_004AA640`.
Retail's templates hold `200, 400, 15, 20, 2` (three) and `−75, 300, 15, 20, 2` (one); an entity with no
record gets `100, 150, 15, 20, 2` from `.rdata`. The vertex COLOR is not always a partition of unity: where
Σ < 1 the global map takes the rest, and `b`/`a` count in Σ even when no layer reads them.

## 6. Editing rules

An encoder that changes a cell must keep:

1. **Every derived word** — `x2`, `x3`, `data_off`, all counts (`material_count`, `geom_count`,
   `prmg_count`, PRMG `INFO` words 0/1, `STRM info`, `IBUF info`) — consistent with the tree.
2. **Packed bodies** and a recomputed `CSUM`.
3. **Bounds:** patch box ⊇ its vertices; sphere = box centre + half-diagonal; root box = union of
   `patch box + POFF`.
4. **Normals and tangents** consistent with moved geometry (§5.3).
5. **Cell edges** fixed, or edited together with the neighbour.
6. **Collision** rebuilt when the ground moves (§8) — the MOPP partitions on triangle bounds, so even
   a pure height edit needs a re-bake.

A vertical edit (move POSITION.y only) changes no topology: `PRMT`, `IBUF`, `decl` and every vertex
byte other than POSITION.y, NORMAL.xyz and TANGENT stay as they are. Moving every draw group, not only the ground,
keeps overlays (roads, decals) on the ground.

## 7. What moves with the ground and what does not

**Ground cover** (`scrub`, `0x600B904E`) is instanced in the cell's cell-local frame and must be moved
with the ground: see [`scrub_ground_cover_format.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/scrub_ground_cover_format.md). A container is
paired with its cell by its `ScrubObject` placement (which sits exactly on the cell's `TerrainObject`
position), not by the block it is stored in.

**World entities** placed by `layers_static` / `vz_state_*` `Transform` records are independent of the
cell and do not follow a terrain edit: an entity standing on ground that is raised ends up buried, and
one on ground that is lowered floats. The PMC HQ pyramid example (§9) has 36 placements in its
footprint (rocks, a `Road` entity, outpost walls and lampposts, mission vehicles and path nodes); they
stay where they are.

## 8. `PHY2` — the collider

```text
+0   12 × u32 prefix  [0x39, cell hash, 2, 1, 1, 0, 0, collision vertex count, packfile size, 0, 0, 0]
+48  Havok 5.5 packfile (magic 57 E0 E0 57 10 C0 C0 10)
…    engine wrapper (Pandemic runtime-object snapshot; pointers are PHY2-body-absolute offsets)
```

Every retail prefix has exactly this form (PROVEN 400/400). Word 2 is 2 in every cell while each cell
carries **one** shape, so it is not a shape count; its meaning is *not decoded*.

Every retail cell's packfile holds one `WpArray` → one `hkpMoppBvTreeShape` → {`hkpMoppCode`,
`WpMeshShape16`} (400/400), in cell-local coordinates (vertices span ±200 m). The retail collision mesh
is **not** the render mesh: on `0xA241BC0C` it has 8,669 vertices and 16,995 triangles, and 981 of its
8,093 distinct positions (rounded to 0.1 m) have no render vertex there (INFERRED: built from different
source geometry). Across the 400 cells the largest collider has 30,106 triangles and the most vertices
are 14,955.

### 8.1 Subparts and surfaces

PROVEN 400/400 (`every_retail_collider_has_the_form_the_writer_gives_one`).

The mesh has **one subpart per surface**, at most five, none named twice. Every subpart holds its
surface's triangles and indexes the one vertex pool under the one quantization frame. The MOPP keys a
triangle `subpart << 24 | its place in the subpart`. A triangle is `u16[3]` indices and a fourth `u16`
that is 10 on every triangle (*not decoded*). A subpart's second list names the vertices it is bounded by.

A surface is `pandemic_hash_m2` of a `TerrainKeyEnum` name:

| Name | Hash | Retail triangles |
|---|---|---|
| `Terrain_rock` | `0xB7278F60` | 719,044 |
| `Terrain_dirt` | `0xBFFDE8F8` | 1,045,517 |
| `Terrain_grass` | `0x8BADEBCF` | 1,817,650 |
| `Terrain_sand` | `0xBD923D99` | 129,665 |
| `Terrain_asphalt` | `0x0EEC28B8` | 272,039 |

The collider's surfaces do not follow the render materials above them.

### 8.2 Wrapper

Offsets are from the wrapper's start; a pointer is PHY2-body-absolute.

| Off | Content |
|---|---|
| 0 | `AA` node record: node hash 0 (+32), identity rotation, `+40` → 136, `+56` → 68 |
| 68 | `AA` node record: node hash 0 (+100), parent `0xFFFFFFFF` (+120), `+44` → 244 |
| 136 | `CC` record: nine `FLT_MAX`, four 0, `f32` 0, 1, 0, 0.8 (+192), seven 0, then 7 (+236) and `0xDDDDDDDD` |
| 244 | `EE` record: +4 → surface hashes, +8 surface count, +12 → triangle counts, then 2, `0x27`, the collider's box, 4, …, the vertex count (+68) and +76 → the vertex pool |
| 352 | vertex pool, `u16[3]` each |
| … | 4-aligned: the surface hashes, then their triangle counts, one each per subpart |

A model's wrapper names a `HIER` node at +32 and +100. A terrain entity has no model to look the node up
in, and a cell with a model's wrapper crashes PC v1.1 at `0x006320C1` on the first impact.

### 8.3 Building one

The reference implementation (`TerrainCell::build_collision`, `phy2_terrain::build_terrain_phy2`) welds
every draw group of the cell into one soup, groups its triangles by surface, and bakes one
`WpMeshShape16` + MOPP in the form above, keyed by the cell hash. The MOPP bounds the quantized vertices,
which are the ones the shape holds. `TerrainCell::rebuild_collision` gives each triangle the surface of
the replaced collider's nearest triangle. A whole cell's MOPP is well past 64 KiB (the largest retail
rebuild is 81,619 triangles, a 2.02 MB `PHY2`), so its split offsets need the JUMP24 trampoline described
in [`reverse_engineer/mopp_bytecode_format.md`](reverse_engineer/mopp_bytecode_format.md). The rebuilt
collider re-parses, its MOPP walk reaches every byte and yields every triangle key once, and a query at
each triangle's box returns that triangle (no-miss, 32,618 queries on the edited HQ cell).

In game (PC v1.1), a new flat cell with five subparts held a car and a wreck dropped on each of the five,
and the player standing on all but the dirt, with no exception. Which effect or footstep each surface gives there was not checked, and a collider
rebuilt for a retail cell has not been loaded by the game.

## 9. Verification

With the game (`MERCS2_GAME_DIR` = install root, `data` folder, or `vz.wad`), from the wad_simulator
workspace:

```
cargo test -p mercs2_formats --features retail --test terrainmesh_retail -- --nocapture
```

| Gate | Result |
|---|---|
| decode → encode of every cell | 400/400 byte-identical; typed decode reflexive |
| layout invariants (§3–§4) | hold on all 400 cells / 6,400 patches / 8,859 draw groups |
| every draw strip → triangles → strip → triangles | 130,224 draws, 27,310,164 triangles, winding preserved |
| normal convention (§5.3) | median 0.96°, p90 6.1° on `0xA241BC0C` ground |
| edges vs neighbours (§5.4) | HQ cell: within one f16 step on all 4 edges |
| 40 m pyramid on `0xA241BC0C` (base half-width 60 m, apex at cell-local (−120, −120)) | 1,706 vertices moved (1,975 re-normalized, 480 re-tangented), apex −13.125 → 26.875 m, edge untouched, container re-parses |
| tangent convention (§5.3) | median 0.33°, p90 0.92°; `w` 14,484/14,520 on `0xA241BC0C` |
| rebuilt collider, HQ cell edited | one shape; re-parses; MOPP no-miss over all 32,618 edited triangles |
| collider form (§8.1, §8.2), and the writer's against it | 400/400; every wrapper word equal but those the geometry decides |
| rebuilt collider, every cell | 400/400 one-shape colliders rebuild and re-parse (largest soup 81,619 triangles / 35,790 vertices) |
