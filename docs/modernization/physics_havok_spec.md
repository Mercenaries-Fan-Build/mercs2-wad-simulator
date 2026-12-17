---
covers: [crates/mercs2_formats/src/havok.rs, crates/mercs2_physics/src/lib.rs]
---

# Physics Layer Spec — Havok in Mercenaries 2, and the reimplementation plan

§1 and §2 are the Havok reference. §3 and §4 recommend adopting `rapier3d`; the engine does not use it. It
implements the query layer and the on-foot controller itself in `mercs2_physics` (`StaticCollision`,
`CharacterController`) behind `mercs2_core::PhysicsQuery`, and the drive models in `mercs2_vehicle`.

**Governing charter principle:** *implementation is free, behavior is gated by provable equivalence.*
Exact Havok numerics are **not** required — behavior must match within tolerance at an oracle boundary.

**Double-blind note:** every CONFIRMED claim below converges from **two independent sources** (e.g. the
LE reader `mercs2_formats/src/havok.rs` **and** the BE→LE converter `mercs2_formats/src/be_to_le/havok.rs`; or the
Xbox symbol/RTTI inventory **and** the PC Ghidra decomp). Single-source or inferred claims are marked **OPEN**.

---

## 1. Havok data as it exists in the WADs

### 1.1 Middleware version and provenance
- **Havok 5.5.0-r1, 32-bit.** CONFIRMED: build `VersionString` in the Xbox preview
  ([`docs/mercs2-pdb-analysis/havok-physics.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/mercs2-pdb-analysis/havok-physics.md)) **and** the version string both converters search for
  (`HAVOK_VER = b"Havok-5.5.0-r1"`). Older `Havok-x.y.z` strings are the version-registry up-conversion
  targets, not the build version.
- The full Havok class set is linked in (`#include <Common/Compat/hkHavokAllClasses.h>`): dynamics,
  collision, constraints, ragdoll, vehicle SDK, animation (`hka*`), behavior graph (`hkb*`), and the
  `hkx*` scene/export layer. ~918 `hk*` reflection symbols; ~95 vtable-resolved classes bridge to the PC decomp.

### 1.2 Where collision data lives: the `PHY2` chunk
A `PHY2` chunk is a **three-part structure** (CONFIRMED — `mercs2_formats::be_to_le::havok`,
[`format_reference.md`](../format_reference.md) §15.2):

```
[ u32 header prefix ][ Havok 5.5 packfile ][ trailing engine collision-wrapper ]
   ~48B, u32 fields    magic-searched, NOT     quaternion + intra-chunk u32
   [count][asset-hash] at offset 0             self-offsets + 0xAA/0xBB fills
   [flags…][pf-size]                           (present on all 110 DLC PHY2 chunks)
```
- The **8-byte packfile magic** `57 E0 E0 57 10 C0 C0 10` is word-palindromic (survives a byte-swap),
  so the packfile is **searched**, not assumed at offset 0.
- **Animation** `data` chunks (type `0x18166555`) are the *same* Havok packfile format (magic at +0, no
  header) — the ragdoll/skeleton side shares the reader.

### 1.3 Packfile internal layout (HK550, 32-bit) — the extractor's structural spec
CONFIRMED by two independent parsers (LE reader `mercs2_formats/src/havok.rs`; BE reader in the converter):

- `__classnames__` marks a table of **three 48-byte section headers** = 20-byte name +
  7×u32 `[abs, lf, gf, vf, exp, imp, end]`. The three sections are `__classnames__`, `__types__`, `__data__`.
- **classnames body:** `{u32 sig, u8 flag, ASCII name\0}` records → `offset → class name` map. These ASCII
  strings are why a blanket u32 swap crashes the loader (`STATUS_OBJECT_NAME_NOT_FOUND` AV) — the loader
  resolves classes **by name**.
- **`__data__`** carries the class instances plus two fixup tables:
  - **local fixups** `{src, dst}` — relocate an object's pointer fields (e.g. `hkArray` data pointers).
  - **virtual fixups** `{src, sec, cnoff}` — bind an object offset to its class name.
- Cross-platform guards baked in: endian / pointer-size / padding / empty-base-class checks (packfile
  header `layoutRules`, 4×u8 at magic+16). This is exactly why the WAD→PC pipeline must fix those bytes.

### 1.4 What collision shapes are stored (and decodable today)
CONFIRMED shape taxonomy (recognised in `mercs2_formats/src/havok.rs::Shape` + present in the Xbox class inventory):

| Shape class | Decode status | Notes |
|---|---|---|
| `hkpConvexVerticesShape` | **Fully decoded** | Destructible **break-piece hulls**: `+64` rotatedVertices (FourVectors SoA, X[4]Y[4]Z[4] = 4 verts/48B), `+76` numVertices, `+80` planeEquations (`hkVector4` = `n.xyz, -support`), `+84` planeCount. Verified on the resident2 crate: 6 hulls `[19,24,35,12,36,10]` verts / `[12,15,22,8,22,7]` planes, real O(1)-metre coords. |
| `hkpBoxShape` | Half extents at `+32`, convex radius at `+16` | The radius is 0.05 in each of retail's 669 placed boxes. The box is about its own origin: its centre and rotation are its leaf record's (§1.6). |
| `hkpSphereShape` | Radius at `+16` | Two placed models hold one each. About its own origin, placed by its leaf record. |
| `hkpMoppBvTreeShape` / `hkpMoppCode` | The tree's child at `+52` (a global fixup) is its mesh; the code is decoded by `mercs2_formats::mopp` | **Static non-convex mesh BV-tree** (Memory-Optimized Partial Polytope). Runtime layout pinned: `+0x34` = mopp code size, `+0x10` = mopp info ptr (from Xbox `TtrcMopp`/`MoppShape`). The mopp bytecode is a **u8 buffer** — must not be u32-swapped. |
| `WpMeshShape16` | Decoded (`havok::decode_mesh_shape16`) | **Pandemic-custom** 16-bit-indexed static collision mesh (two u16 index arrays at `+80`/`+88`). `nsub` at `+32`; 48-byte subparts from `+48`, each with a triangle array of `{u16 a, b, c, pad}` (ptr `+32`, count `+36`) and a u16 vertex-index array (ptr `+40`, count `+44`). A model's meshes share one vertex pool and each decodes with the whole of it: a mesh's own vertices are the ones its triangles name. |
| Other `*Shape*` | Counted by name | The full HK set exists in-inventory: sphere, capsule, cylinder, triangle, convexTransform/Translate, list, convexList, multiSphere, height-fields, etc. |
| `hkpCapsuleShape` | Decoded | |

Over `vz.wad`'s 1,964 `PHY2` packfiles (`mercs2_probe` `segm_collision_census`) the shapes are 18,638
`hkpConvexVerticesShape`, 4,380 each of `WpMeshShape16`, `hkpMoppBvTreeShape` and `hkpMoppCode`, 724
`hkpBoxShape`, 11 `hkpCapsuleShape` and 2 `hkpSphereShape`, under one `WpArray` each. No height-field shape
is serialized: each of the 400 terrain cells collides with a `WpMeshShape16` + MOPP
([`terrain_cell_format.md`](../terrain_cell_format.md) §8).

**CONFIRMED important nuance:** convex hull vertices are **inset from their face planes by a uniform convex
radius** (Havok's shape `m_radius` shrink) — `havok_extract::hull_faces` selects verts at each plane's
*maximum* `n·v + w`, not at 0. Any reimplementation that rebuilds collision from these verts must preserve
(or re-apply) that radius or contacts will sit slightly inside the visual surface.

### 1.5 Rigid bodies / constraints / motions in the packfiles
- **Rigid bodies:** `hkpRigidBody` (+ `hkpEntity`, motions `hkpBoxMotion`/`hkpSphereMotion`/`hkpKeyframedRigidMotion`/
  `hkpFixedRigidMotion`/`hkpCharacterMotion`/stabilized/thin-box). CONFIRMED present (RTTI + PC vtable ctors
  `FUN_008d4be0` etc.). No `hkpRigidBody` is serialized in `vz.wad`'s PHY2 packfiles (class census above):
  bodies are built at run time from the shapes and the wrapper's mass records
  ([`body_construction.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/body_construction.md)).
  The ECS `PhysicsActor` component carries a 4-byte handle ([`docs/mercs2-ecs/03_controllers_physics.md`](../../crates/mercs2_workshop/data/mercs2-ecs/03_controllers_physics.md)).
- **Constraints:** the full Havok constraint set is present — `hkpBallAndSocketConstraintData`,
  `hkpHingeConstraintData`, `hkpLimitedHingeConstraintData`, `hkpRagdollConstraintData`/`RagdollLimitsData`,
  `hkpPrismaticConstraintData`, `hkpWheelConstraintData`, `hkpStiffSpringConstraintData`,
  `hkpBreakableConstraintData`, `hkpGenericConstraintData`, plus motors and chains. The game exposes a matching
  `CONSTRAINT_TYPE_*` enum (BALLANDSOCKET, HINGE, LIMITEDHINGE, POWEREDHINGE, RAGDOLL, POWEREDRAGDOLL,
  STIFFSPRING, PRISMATIC, WHEEL, PULLEY, GENERIC, BREAKABLE, MALLEABLE, CONTACT, POINTTOPATH, POINTTOPLANE).
  **OPEN:** the constraint-data field layouts are not decoded (no HK550 physics classes in the class registry;
  only `hka*` animation + `hkpMoppCode`/`WpMeshShape16` are registered).

### 1.6 How collision binds to world objects / models — the binding chain (CONFIRMED, code-backed)
This is the single most important reimplementation fact. From `mercs2_formats/src/orchestrator.rs`
(`grounded_hulls`, `classify`, `parse_segm`) + `destruction_extract` + [`docs/heli_rig_dissection.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/heli_rig_dissection.md):

```
model container (a UCFX block)
├── HIER  : node tree (parent indices)          → world_matrices(hier) = per-node local→model transform
├── SEGM  : {u16 bone (LE), u8 seg_id, u8 state_mask}  → attachment bone + LOD-TIER MASK  [★CORRECTED]
├── PHY2  : prefix + Havok packfile + wrapper    → the shapes, each in its wrapper record's frame
├── INDX  : sub-object → seg_id (into SEGM)      → node = SEGM[INDX[k]].bone   [★CORRECTED]
└── SWIT  : flat list of node hashes             → the destruction switch set (intact ⇆ break_piece)
```
- **Shape → node:** the chunk's wrapper says it, in a tree of records (below). `SEGM` does not: the
  rule "`collision[i]` is the i-th SEGM node, descending" (`orchestrator::grounded_hulls`) agrees with
  the wrapper on 1,463 of 14,056 placed prop hulls and 50 of 2,505 vehicle hulls.
- **SEGM does not select collision.** It is the render draw table: the draw loop `FUN_004722a0` walks its
  records (`seg_id` → renderable, `state_mask` and node gate the draw). Collision is the `WpArray` of the
  PHY2 packfile. Over `vz.wad` (`segm_collision_census`): of 1,396 mesh colliders, 400 have no SEGM at all
  and only 45 have as many SEGM records as `WpMeshShape16`s; of 1,294 convex colliders only 276 have as many
  distinct SEGM nodes as hulls. So the rule `orchestrator::grounded_hulls` applies (SEGM nodes sorted
  descending, `node[i]` ↔ `hull[i]`), which fits the resident2 crate (nodes `{2,4,5,6,7,8}`, 6 hulls), is
  not a general one. A shape binds to its HIER node through the
  wrapper after the packfile: each 68-byte node record holds the HIER index (`+0x24`) and a shape record
  (`+0x2C`) whose `+0x64` is the `WpArray` index in the file ([`body_construction.md` §1.1](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/body_construction.md)).
- **Everything is addressed by HIER node name-hash (Pandemic hash)** — vehicles wire blades/gear/weapons/
  hardpoints by node hash, not by geometry embedded in the spawn definition. A vehicle = model (HIER+meshes)
  + animgroup (clips) + ECS component set + a generic Lua class.
- **Destruction is a state switch, not a fracture solve at runtime:** the model *ships* both the intact
  mesh and its wreck; the engine switches which subtree is shown/collidable. The convex hulls in PHY2 are
  the break-piece colliders.

  > ★**CORRECTED 2026-07-12.** The old **intact / break_piece / static** classification was a
  > *heuristic* inferred from `SWIT` sibling structure, and it predates the recovery of the engine's
  > actual state machine. Destruction is driven by the per-model `NODE`/`STAT`/`CHDR`/`CEXE` machine:
  > named states (`PristineState 0xACB51200` → `DamagedState` → `StartDestroyedState` →
  > `DestroyedState 0x7687DF41`) whose enter-scripts `SHOW`/`HIDE` **whole HIER subtrees**.
  > `PristineState` `SHOW`s the intact body (`0x255EAB53`); `DestroyedState` `SHOW`s the wreck body
  > (`0x75F1F74D`), which IS geometry in the container. "static" nodes are not a category — nodes the
  > machine never names are still hidden as *children* of a governed parent.
  > See [`vehicle_model_spec.md`](vehicle_model_spec.md) §5 and
  > [`../destruction_orchestrator_format.md`](../destruction_orchestrator_format.md).

#### The wrapper's records (`mercs2_formats::phy2_records`)

A model's `PHY2` body is a 48-byte prefix of 12 words, the packfile, and a wrapper that starts at
`48 + w8`:

| Prefix word | Is | Evidence |
|---|---|---|
| `w2` | records | loader |
| `w3` | rigid bodies | loader's region size; each body block is named once in all 1,329 placed models |
| `w4` | shapes = the `WpArray`'s size | loader's region size; data |
| `w5` | constraints | loader's region size; data |
| `w6` | the hulls' plane counts, summed | data, 1,329 of 1,329 |
| `w7` | *not decoded* | |
| `w8` | packfile size | loader |

```text
wrapper  w2 × 68 B records, then w3 × 108 B body blocks, then w4 × 108 B shape blocks,
         then w5 × 280 B constraints, then the mesh vertex pools

record   +0  AAAAAAAA            +40 body block, or FFFFFFFF
         +4  translation x y z   +44 shape block, or FFFFFFFF
         +16 rotation x y z w    +48 first constraint
         +32 HIER node name hash +52 parent record
         +36 HIER node index     +56 first child, +60 next sibling, +64 BBBBBBBB
shape block  +100: the shape's place in the WpArray
```

Pointers are offsets into the chunk body. A record with a body block is one rigid piece; a record
with a shape block is one shape of the piece it descends from; none has both. A shape's vertices are
in its record's own frame: its record's rotation and translation, then each ancestor record's up to
the root, take them to the model's space. A record's transform is relative to its **parent record**,
not to its HIER parent.

- **The loader** is at `0x0248BF10` (pc-v10). It takes the region sizes from the prefix (`[p+8]·68`,
  `([p+0xC]+[p+0x10])·108`, `[p+0x14]·0x118`, base `p+0x30+[p+0x20]`), relocates each record's
  `+0x28..+0x3C`, and for a record with a shape block indexes the `WpArray` with the block's `+0x64`
  and writes the record into the shape's `+8` (its user data). For a MOPP shape it sets the child
  mesh's `+0x28` to the end of the fixed regions, which is the vertex pool. It keeps a list of body
  records at `obj+0x2C` and of records with constraints at `obj+0x34`. The code that turns the
  records into Havok bodies is *not located*.
- **Whole-archive checks** (every placed prop and vehicle model): each `WpArray` element hangs from
  exactly one record; a body record's composed origin is its HIER node's model position for 14,979 of
  14,979; its rotation is the node's for 1,039 of 1,039 vehicle and 13,895 of 13,940 prop bodies (the
  45 others are nodes with scale or shear, which a record does not hold).
- **Only boxes and spheres have a transform of their own**: every hull and mesh leaf is identity, so a
  hull or mesh is authored in its piece's frame.
- **A part can be there twice.** `civ_veh_semi_austin`'s door is a hull on the chassis body in model
  space (record node `0xA529917E`) and the same hull on the door's own body (node `0x4205CFD0`,
  translation −1.0046, 1.7770, 2.5727 from the chassis), joined to the chassis by a constraint. The
  state machine shows one or the other: `PristineState` shows the first, the door-open state the
  second, and `SetRootNode` + `DisableConstraint` free it. That collision follows a node's show and
  hide is *inferred* from that; the consuming code is not located.
- **A body block** holds a 3×3 inertia, a centre of mass, a mass and four floats of 0.3 (*inferred*
  from the values: the Austin's chassis 54,980, a crate's intact body 1,320, `FLT_MAX` on props that
  do not move).

---

## 2. Runtime physics role (what Havok actually does in-game)

Sourced from `docs/mercs2-pdb-analysis/{havok-physics,physics-game,vehicles}.md`, ECS family 03, and the
`PgPhysicsActor*` bridge. Pangea wraps Havok behind `oPgHavokManager` / `PgHavokManager::Update` and a
polymorphic per-entity `PgPhysicsActor*` family (one stream-loaded ECS component family — CONFIRMED via the
shared `CopyFromStream` registrar).

| Role | Mechanism | Confidence |
|---|---|---|
| **Static world collision** | `hkpMoppBvTreeShape` (MOPP BV-tree) + `WpMeshShape16` (Pandemic mesh) for terrain/buildings/roads; `PgPhysicsActorTerrain(Mesh)/Building/Road/LowResTerrain`. | CONFIRMED |
| **Dynamic rigid bodies** | `hkpRigidBody` + motions; props/debris (`PgPhysicsActorProp/Debris`, ECS `RtDebris`). | CONFIRMED |
| **Character locomotion** | `hkpCharacterProxy` + `hkpCharacterState{InAir,Jumping,OnGround}`; game side `HumanPhysics`, `HumanIntegrateJob`, `HumanLinearCastJob` (a character-controller, swept-capsule model — NOT a full ragdoll while alive). | CONFIRMED |
| **Ragdoll (death/impact)** | `hkaRagdollInstance` + `hkpRagdollConstraintData`/`RagdollLimitsData`; `PgPhysicsActorRagdoll` + `RagdollController`; ragdoll↔animation skeleton mapper, bone-layer/frame fields. | CONFIRMED |
| **Vehicles** | **Not the Havok Vehicle SDK** on PC: no `hkpVehicle*` RTTI class exists (0 of the 173 `.?AVhkp*` type descriptors in pc-v10); the 31 `hkpVehicle*` strings at `0x00B36364`–`0x00B36730` are reflection class names. Game side: `PgPhysicsActorCar/Tank/Helicopter/Jet/Boat` + ECS `ControllerCar/Tank/Boat/Helicopter/Vehicle/LW/Ladder`. **Handling tuning IS in named reflection fields** (`vehicles.md`): `EngineTorque`, `GearRatio1–5`, `SteerMaxAngle`, `SpringStrength`/`SpringDamp`, `WheelRadius`, bike `BikeRoll*`, boat `WaterDrag*`/`HullFriction`, heli `MaxFwdSpeed`/`PitchAccel`/`RollAccel`. Heli rotor spin = `BoneCtrlLocalRotation` fed by `ControllerHelicopter` (no anim clip). | CONFIRMED (named tuning fields; their per-template values are `worldentity` component records, `mercs2_probe vehicle-tuning`) |
| **Destruction** | Ship-both-states + `SWIT` switch; break-piece convex hulls in PHY2; `hkpBreakableConstraintData` + `hkpConvexPieceStreamData` for streamed break pieces; ECS `BuildingDestruction`/`DestructionLink`(+`DestructionDelay`/`Radius`), `BuildingCollapseAnim`; prop-material variants `PropRock/BrickPlaster/Brick/Glass/Wood/Metal/Generic/Fragile`; `MassiveComponent`/`Crusher`/`RtDebris`. Not a runtime fracture solver — pieces are authored/streamed. | CONFIRMED |
| **Raycast/shapecast API** | `CastRay`, `CastRayShape{Box,Sphere,Capsule,Cylinder}`, `CastRayGroup`, delayed/queued casts, quota-limited (`Too many CastRay calls %i/%i`). Used by AI LOS, camera collision (5-camera record @ stride 0x620), weapons, floor probes. | CONFIRMED |
| **Constraints (gameplay)** | `ConstraintLink` layer + `Create/BreakAllConstraints`; grappling hook (`PgSysGrapplingHook`), winch/tow (`PgPhysicsActorWinch`, `AttachCargoToWinch`), anchors/tethers. | CONFIRMED |
| **Phantoms (triggers)** | `hkpAabbPhantom`/`hkpShapePhantom` overlap volumes → gameplay triggers, bounding phantoms. | CONFIRMED |
| **Fluid "droplets"** | `PgPhysicsSystemDroplet` linked-particle/blob system (fuel/liquid). | **OPEN** (only debug-counter strings; no decoded body) |
| **Threading** | `hkpMultiThreadedSimulation` + PIMP job system (`HavokIntegrateJob`, `HumanIntegrateJob`, `_CastRayWorkerMT`); simulation-islands with size alerts. | CONFIRMED |

**The per-step integrator** is read on pc-v10 (x87 code): the order of one step and both integrators are
[`step_and_integrate.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/step_and_integrate.md).

---

## 3. The rapier recommendation (not adopted)

**Do NOT reimplement Havok 5.5 semantics.** Parse the collision geometry + body/constraint/vehicle
descriptors out of the WADs and feed them to `rapier3d` (already a Rust crate; aligns with D2 "Rust engine").

### Rationale
1. **Charter alignment (D1).** Reimplementing Havok's solver is the same trap as auto-lifting the binary:
   a faithful HK550 solver port is a multi-year effort producing an opaque, unmaintainable numeric clone.
   The charter explicitly says implementation is free; only behavior is gated.
2. **Observable behavior is the surface a modern engine can be gated on.**
3. **The hard, game-specific data is already extractable.** The binding chain (PHY2 shapes → wrapper node →
   HIER → model space), the convex-hull decode, MOPP/mesh shapes, and the ECS controller/property component set are
   understood or nearly so. Feeding convex hulls + trimesh colliders to rapier is a solved shape-mapping
   problem; rapier natively supports convex hulls, trimesh, compound, capsule (character), and has a
   built-in character controller and raycast/shapecast API that maps 1:1 onto `hkpCharacterProxy` and the
   `CastRay*` surface.
4. **Effort is bounded and front-loaded on extraction, which we must do anyway.** Even a Havok reimpl would
   need the same PHY2/SEGM/HIER extraction. Adopting rapier means the *only* net-new work vs. "just parse the
   data" is the tuning/parity loop, not writing a rigid-body solver, MOPP VM, TOI/CCD, constraint solver,
   and a vehicle SDK from scratch.
5. **Vehicles: NOT a Havok-vehicle problem at all** (CORRECTED 2026-07-06). Mercenaries 2 does **not**
   use the Havok vehicle SDK — no `hkpVehicle*` RTTI class exists on PC (§2); the shipped drive model is
   **Pandemic's own custom raycast sim** (nine `hkpUnaryAction`-derived actors: `CarPhysicsV2` etc.),
   **now fully decoded** — per-axle raycast friction + linear torque falloff to MaxSpeed + donut LUT
   ([`../reverse_engineer/vehicle_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/vehicle_code_map.md) §4). So the reimpl mirrors **that decoded algorithm**,
   not `hkpVehicleRaycastWheelCollide`, which lowers the risk (we have the real math, not a black box).
   The tuning values are data (§5 item 3). Gate on behavioral milestones for parity.

### Why NOT reimplement Havok (weighing parity vs effort)
- **Effort.** A hand-written HK550 solver is a multi-year port with a worse maintainability story (D1).
- **Determinism is the one real risk with either choice.** The charter's gold-standard gate is
  record/replay with identical RNG seeding. Physics determinism (cross-platform, frame-rate) must be
  designed in from day one regardless of engine. rapier is deterministic *within a build/platform* given
  fixed timestep + seed; exact cross-engine determinism vs the original is **not achievable** and is not
  required by the charter (behavior-within-tolerance, not bit-equality).

### Where "faithful" is actually gated (the tolerance boundaries)
- **Static collision & raycasts (Surface A-adjacent):** hull/mesh vertices decoded from PHY2 must match the
  extractor's exact output (already byte-verified). Raycast hit points/normals against static world within
  a small epsilon of the original (capture original hits via x32dbg on `CastRay`).
- **Character locomotion:** same reachable/blocked cells, same step-up/slope limits — behavioral gate, not
  numeric. Capture original via the binding tracer (Surface B) + loadprobe-style milestones.
- **Ragdoll & destruction:** perceptual/statistical (does the body settle in a plausible pose; do the same
  break pieces detach on the same hit) — render-golden with tolerance, not per-body numbers.
- **Vehicles:** behavioral milestones (traversal, top speed band, roll-over thresholds), not wheel forces.

---

## 4. Phased plan

Fits the charter's Phase 4 ("gameplay → AI → **physics** → audio → net"), but the *extraction* half can and
should land earlier (Phase 1–2) because it is pure asset→struct (Surface A) work.

- **P0 — Extraction hardening (do now; pure Surface-A, no physics engine yet).**
  1. Add HK550 **physics** class layouts to the converter registry so PHY2 `__data__` is class-aware (today
     only `hkpMoppCode` and `WpMeshShape16` are registered; the rest is a u32 sweep). Decode `hkpRigidBody` mass/inertia/friction/restitution,
     `hkpMoppCode` mesh, `WpMeshShape16`, and the constraint-data field layouts. Gate: byte-parity vs retail.
  2. Extend `havok_extract`/`destruction_extract` to emit a **complete per-model physics manifest**:
     grounded hulls + MOPP/mesh colliders + body descriptors + constraint graph + SEGM/HIER binding, keyed
     by model hash. This is the engine's physics-asset input format.
  3. Capture oracle data via x32dbg: `CastRay` hit points/normals, `hkpWorld` body transforms at known
     frames, ragdoll settle poses — the golden set for P2–P4 gates.

- **P1 — Static world in rapier.** Load one level's MOPP/mesh + convex colliders, place by HIER world
  matrices, run rapier raycasts. Gate: raycast hits within epsilon of the captured `CastRay` oracle;
  render-golden of a collision-debug overlay.

- **P2 — Dynamic bodies + character controller.** Map `hkpRigidBody` descriptors → rapier rigid bodies;
  `hkpCharacterProxy` → rapier `KinematicCharacterController` (swept capsule). Gate: same reachable/blocked
  navigation, same step/slope limits (behavioral milestones).

- **P3 — Ragdoll + destruction.** Build rapier articulations from the ragdoll constraint graph
  (ball-socket/hinge/ragdoll limits → rapier joints); wire `SWIT` destruction state switching to swap
  colliders between intact/break-piece. Gate: perceptual/statistical parity (render-golden with tolerance).

- **P4 — Vehicles.** Port the game's **decoded custom raycast sim** ([`../reverse_engineer/vehicle_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/vehicle_code_map.md)
  §4 — `CarPhysicsV2`/`TankPhysics`/`BoatPhysics`/heli as `hkpUnaryAction`-style per-frame actors),
  NOT the Havok vehicle SDK (which the game doesn't use). Wheels = per-axle raycasts against the rapier
  world; suspension/friction/torque per the decoded algorithm. Gate: behavioral milestones (traversal,
  top-speed band, roll thresholds). Wire grappling hook / winch / anchors as rapier joints last.

- **Throughout:** fixed timestep + seeded RNG from day one (charter record/replay gate). Physics runs on the
  PIMP-equivalent job path; simulation-island size alerts preserved as diagnostics.

---

## 5. OPEN questions (surfaced for manual review — not guessed)

1. **Constraint field layouts.** The `hkp*ConstraintData` layouts are not decoded here. Body construction
   and the body cinfo are read in
   [`body_construction.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/body_construction.md);
   the exe carries Havok's own reflection tables for 224 classes
   ([`havok_contact/`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/README.md) §0).
2. **The per-step integrator.** Read on pc-v10 (x87): the order of one step and the two integrators
   `FUN_008EC5B0` and `FUN_008EE2D0` are
   [`step_and_integrate.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/step_and_integrate.md).
3. **Vehicle handling numeric values.** Per-template component records in `worldentity`
   (`_CarPhysicsV2`, `_CarWheel` and their siblings), read by `mercs2_probe vehicle-tuning`; field meanings
   are in [`workshop_pages/driving.md`](workshop_pages/driving.md).
4. **`PgPhysicsSystemDroplet` fluid model.** Single-source (debug counters only); the linked-particle reading
   is inference. Decide whether fuel/liquid physics needs faithful replication or can be a cosmetic modern
   particle system.
5. **Determinism policy vs the original.** Cross-engine bit-determinism vs Havok is **not achievable** and
   (per charter) not required — but the *record/replay* gate needs a defined tolerance band per system.
   Needs an explicit policy decision.
6. **MOPP vs re-tessellation.** MOPP is a Havok-internal BV-tree; rapier uses its own trimesh/BVH. Decode the
   **source triangles** MOPP was built from (or the `WpMeshShape16` mesh) and let rapier rebuild its own
   acceleration structure — do **not** port the MOPP VM. Confirm the source triangles are recoverable
   (WpMeshShape16 is; standalone MOPP-only shapes need their referenced child shape — verify).
