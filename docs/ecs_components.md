# ECS `COMP` components — verified record format

**Date:** 2026-05-15 (updated)  
**Tools:** [`tools/ucfx_ecs_codec.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/tools/ucfx_ecs_codec.py), [`tools/ecs_metadata_extract.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/tools/ecs_metadata_extract.py)  
**Output:** `output/placements/ecs_components.json`

## Record format (layers_static)

Every COMP `data` blob in a `layers_static` sub-UCFX is an array of
fixed-stride records.  Each record is:

```
[ u32_le entity_key ][ payload bytes … ]
```

The **entity key** is the same u32 that appears in the Name COMP and the
Transform COMP for the same entity.  All COMPs in a sub-block share the
same key space.

### CHDR header `{ u16; u16; u32 }` and the Transform stride gate

Each sub-UCFX opens with a **CHDR** chunk. The engine chunk dispatcher
`0x654940` reads the CHDR body as:

```
struct CHDR { u16 fieldA @ +0;  u16 stride @ +2;  u32 flags @ +4; }
```

Retail `layers_static` block 29 stores `00 00 38 00 02 00 00 00` in **all 173**
sub-blocks → `u16@+0 = 0`, `u16@+2 = 0x0038 (56)`, `flags = 2`. The `u16@+2`
value is written to process-global `[0x01176078]`; the Transform record builder
`0x0063D7C0` strides **42** only when that gate is `>= 0x2A`, otherwise **40**.

**Byte-swap rule (DLC port):** swap the CHDR header per-field — `u16@+0`,
`u16@+2`, then `u32@+4` — **not** as two `u32`s. A whole-`u32` swap transposes
the two `u16` fields, zeroing the stride gate (`u16@+2 = 0`), which makes the
engine stride 40, drifts every Transform record by 2 bytes, and crashes the
spatial hash on save-load (AV `0x0248BBE2`). Implemented in
`crates/mercs2_formats/src/be_to_le/convert.rs::swap_chdr_header_inplace`;
see [`docs/spatial_hash_crash_analysis.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/spatial_hash_crash_analysis.md) §2026-06-01b.

### Stride determination

The `schm` child of each COMP carries a binary schema descriptor:

| Offset | Type  | Field          |
|--------|-------|----------------|
| 0      | u32   | n_fields       |
| 4      | u32   | payload_stride |
| 8+     | 16×N  | field entries (type, name_hash, unk, field_offset) |

**Total record stride = 4 (entity key) + payload_stride.**

Exception: `Transform` — the schm reports payload_stride=52 but the
verified payload is 38 (stride 42).  All other COMPs match schm exactly
(validated across all 173 sub-blocks).

### Verified COMP types and strides

| COMP name | Payload stride | Fields | Notes |
|-----------|---------------|--------|-------|
| Name | variable | entity name string | `u32 key + null-terminated "name 0xKEY" + \x00 pad` |
| Transform | 38 (stride 42) | position XYZ + rotation | `u32 key + 3×f32 pos + rotation data` |
| ModelName | 4 (stride 8) | u32 model hash | Consistent across 13 sub-blocks |
| HibernationControl | 6 (stride 10) | u8+u8+u16+u16 | 48 sub-blocks, 1797 entities |
| ObjectScript | 8 (stride 12) | u32 script hash + u32 | 7 sub-blocks |
| DestructionLink | 16 (stride 20) | u32 ref key + u32 flags + more | 39 sub-blocks |
| LightObject | 52 (stride 56) | u32 + RGB floats + intensity + radius + more | 22 sub-blocks |
| Road | 40 (stride 44) | lane/intersection data | 29 sub-blocks |
| RoadIntersection | 124 (stride 128) | intersection geometry | 38 sub-blocks |

### Road payload (40 bytes, stride 44)

Schm-validated layout ([`docs/schm_type_codes.md`](schm_type_codes.md), DLC `dlc01_dlccon004_roads`):

| Offset | Size | Type | Field (tool name) |
|--------|------|------|-------------------|
| +0x00 | 4 | u32 | `road_ref_key_0` — likely intersection entity key at segment start |
| +0x04 | 4 | u32 | `road_ref_key_1` — likely intersection entity key at segment end |
| +0x08 | 4 | u32 | `road_lane_hash_0` |
| +0x0C | 4 | u32 | `road_lane_hash_1` |
| +0x10 | 12 | Vec3 | `road_endpoint_a` (world-space lane endpoint) |
| +0x1C | 12 | Vec3 | `road_endpoint_b` |

Decoded by `tools/ucfx_ecs_codec.decode_road_payload` and graphed by [`tools/road_graph_extractor.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/tools/road_graph_extractor.py).

### RoadIntersection payload (124 bytes, stride 128)

| Offset | Size | Type | Field (tool name) |
|--------|------|------|-------------------|
| +0x00 | 28 | 7×u32 | `intersection_ref_keys` — connectivity / lane refs (semantics TBD) |
| +0x1C | 72 | 6×Vec3 | `intersection_vec3s` — approach or lane anchor points |
| +0x64 | 24 | 6×u32 | `intersection_tail_u32` — trailing hashes/flags (semantics TBD) |

Decoded by `decode_road_intersection_payload`. Graph **nodes** use placement Transform position;
Vec3 fields are exported as `lane_hints` only.

Related road components (record size without the key): `IntersectionToIntersection` 8, `LaneData` 64,
`LaneZeroDirection` 4 — see
[`06_world_terrain_roads_streaming.md`](../crates/mercs2_workshop/data/mercs2-ecs/06_world_terrain_roads_streaming.md).

| COMP name | Payload stride | Fields | Notes |
|-----------|---------------|--------|-------|
| ModifierKey | 8 (stride 12) | modifier reference | 23 sub-blocks |
| ScrubObject | 4 (stride 8) | scrub hash | 12 sub-blocks |
| LineRegion | 4 (stride 8) | region ref | 16 sub-blocks |
| MaterialMapping | 8 (stride 12) | material refs | 3 sub-blocks |
| PhysicalLink | 44 (stride 48) | physics link data | 16 sub-blocks |
| LandingZone | 272 (stride 276) | zone definition | 1 sub-block |
| Label | 4 (stride 8) | label hash | 22 sub-blocks |
| Anchor | 16 (stride 20) | anchor data | 3 sub-blocks |

### Extraction results (layers_static)

- **62,624** total placements with entity_id
- **10,030** ECS records extracted across 43 unique COMP types
- **7,984** placements (12.7%) received at least one ECS component

### COMP distribution

| COMP | Entities with it |
|------|-----------------|
| Road | 2,441 |
| HibernationControl | 1,797 |
| LightObject | 1,197 |
| ScrubObject | 1,033 |
| RoadIntersection | 883 |
| DestructionLink | 672 |
| ModifierKey | 537 |
| PhysicalLink | 465 |
| ModelName | 464 |
| ObjectScript | 103 |
| Label | 91 |
| LineRegion | 77 |
| MaterialMapping | 18 |
| DangerousBuilding | 14 |
| Anchor | 8 |
| StateMachine | 4 |
| PointLocation | 2 |
| LandingZone | 2 |
| BuildingDestruction | 1 |

## vz_state — different structure

vz_state CHDR COMP entries do **not** follow the per-component-type keyed
record pattern.  Instead, each COMP entry contains:

- **info**: a packed blob with component names, field name hashes, and
  metadata — the offset frequently points into the middle of a string
- **schm**: a string table with entity names and references
- **data**: mixed data (entity names, enum value tables, config data)

Placement data for vz_state entities comes from the `flgs` section, which
is already extracted by `placement_extractor.py`.  The COMP entries in
vz_state carry component *definitions* (VehicleWeakPoint, TreeLeaves, etc.)
and enum value tables, not per-entity keyed records.

Cross-referencing between vz_state placements and layers_static is done via
the shared `entity_id` field.

## Merge rules

`ucfx_ecs_codec.merge_ecs_into_placements`:

- **layers_static:** match by u32 entity key (from `entity_id` hex string on
  placements → `entity_key` int on ECS records).
- **vz_state:** no ECS records are currently extracted from vz_state COMP
  blobs (fundamentally different structure).

## RuntimeLayerId

Not found as an explicit ASCII string in `layers_static` or `vz_base` blobs.
May be hash-identified in `schm` tables without a plaintext `info` name.

## Compact containers (console `worldentity` and layers)

The converter is [`crates/mercs2_formats/src/be_to_le/ecs.rs`](../crates/mercs2_formats/src/be_to_le/ecs.rs);
the container is specified in [`worldentity_container_format.md`](worldentity_container_format.md).

- **CHDR decides the form, and nothing else does.** Bit 2 of its flags set (every console
  `worldentity`) is the compact form: no `schm`, no `enum`, and a 16-byte `info` of
  `[u32 class hash][u32 version][u32 count][u32 flags]`. Clear is the named form. The bytes of `info`
  do not tell them apart: a hash can be printable or valid UTF-8 (`EB A0 9B 1A` is `AiSkill`).
- **A compact container's layouts are compiled into the exe** (native table `0x017C0B58`, by class
  hash). The PC bake writes the same layouts as `schm`, so the converter reads them from the player's
  `vz.wad` (`ComponentSchemas`, by class hash and `info` version).
- **`data` is a run of records** that must consume it exactly. CHDR bit 0 set (a `worldentity`) makes
  each one `[u32 n][n × u32 key][payload]`; clear (a layer), `[u32 key][payload]`. So a `ModelName`
  record is `[u32 n][n keys][u32 model hash]` in a `worldentity` and `[u32 key][u32 model hash]` in a layer.
- **Most payloads are fixed-size; four are not** (`RecordPayload`): `Name` (`[cstring][u8]`, or a
  `u32` hash when compact), `PointLocation` (`[32 bytes][cstring]`, so its bodies are not u32-aligned),
  the packed-`u16` class, and `Transform` (nine `u32` words, plus a `u16` when the CHDR gate is at
  least `0x2A`). Every field swaps at its own width; a blanket `u32` sweep corrupts these.
