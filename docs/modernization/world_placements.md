---
covers: [crates/mercs2_formats/src/placement.rs]
---

# World-Content Pipeline — the `ModelName` COMP Keystone

How a placed world entity links to the mesh it renders.

## The placement records

`mercs2_formats/src/placement.rs` `load_placements(block 29)` parses **62,624 placements
(exact)**: `{ entity_key, name, pos, quat }`, `yaw_from_quat = 2·atan2(qy, qw)`
(`mercs2_probe placement-names`).

## ★ The keystone: `ModelName` COMP

The explicit entity → mesh link is the **`ModelName` COMP** — a sibling COMP keyed by the same
`entity_key`.

- Record layout = **`{ u32 entity_key, u32 model_hash }`** (8-byte stride; schm
  payload_stride 4 + key).
- `model_hash` = `pandemic_hash_m2(model-name)` = the model ASET `asset_hash` **directly**
  → feed straight to `wad::extract_container`.
- All 464 `ModelName` records of block 29 and the one of block 667 resolve to loadable containers
  (`mercs2_probe comp-probe`).

Engine side: [`docs/mercs2-ecs`](../../crates/mercs2_workshop/data/mercs2-ecs) `Model` `0x5b724250` / `SceneObject` `0xb6185886` are the
runtime handles; `ModelName` is the on-disk serialized reflection field. Tooling:
`placement::comp_inventory` / `CompInfo` + `mercs2_probe comp-probe`. Block 29 holds
**43 COMP types** (Transform ×166 st52, Name ×166 st5, ModelName st4, LightObject,
RoadIntersection, DestructionLink, Road, LaneData, DangerousBuilding, …).

> Cross-reference: `ecs_components.md` lists `ModelName | 4 (stride 8) | u32 model hash`
> but without the pipeline; `placement_data_format.md` documents Transform / Name /
> LowResTerrainObject but **not** ModelName. This doc is the authority for the
> entity→mesh pipeline; those two should point here.

## ★ Two links, one model library

A placed entity names its model in one of two ways, and both name a model by hash:

1. **`ModelName` COMP.** For each `ModelName {key, hash}`: `extract_container(hash)` placed at the key's
   Transform (full quaternion). 446 distinct hashes.
2. **Its name.** With no `ModelName`, the model is `pandemic_hash_m2` of the placement name without its leading
   `_` and trailing ` 0xKEY`. 51,386 of 62,623 named placements (82 %) resolve this way.

Buildings take the second path: `_outskirt_bld_house05` (key `0x00097F0C`) → `0xA517D4A3`, placed 5 times. They
are not baked into c3 cells. A bare c3 block without a terrain cell is a library of origin-local models that
these entities draw from; the counts are in [`world_streaming_spec.md`](world_streaming_spec.md) §2B.

## Interiors

The interior rooms are the `HqInterior` actor's meshes and block 667 holds the furniture
([`pmc_interior_loading.md`](pmc_interior_loading.md)). The HQ teleport targets are the interior
`(3794.0427, 450.7505, -3911.0322)` (off-map, high Y) and the exterior pool `(2560.2646, -13.1779, -926.2511)`
([`vanilla_boot_load_order.md`](vanilla_boot_load_order.md)).
