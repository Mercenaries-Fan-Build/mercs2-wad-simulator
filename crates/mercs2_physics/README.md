# mercs2_physics

The Mercenaries 2 reimplementation's character controller, collision
queries and minimal rigid-body dynamics that stand in for the retail Havok world.

## What it is

This crate is the collision/physics backend of the reimplementation. It has two layers:

* **`StaticCollision`** — the concrete implementation of the `mercs2_core::physics_query::PhysicsQuery`
  seam, backed by a static world-space triangle set (buildings, roads, terrain mesh) plus an optional
  regular-grid `Heightmap`. It answers the three seam queries with exact math:
  * `raycast` — Möller–Trumbore ray/triangle, nearest hit, normal oriented against the ray.
  * `closest_point` — point/triangle (Ericson §5.1.5), **signed** distance (negative when the query
    point is behind the nearest wound face).
  * `move_character` — swept capsule collide-and-slide (`linear_cast` / `move_swept`, conservative
    advancement so the capsule cannot tunnel a thin wall at any speed) followed by a ground snap
    within the step height.

  It also carries `ground_hit` (slope-limited walkable-ground probe) and `step_rigid_body`
  (semi-implicit Euler + impulse resolve for a spherical `RigidBody` — props/debris that fall, bounce
  and settle on the collider).
* **`CharacterController`** / **`HumanPhysicsActor`** (`hkp::character`) — the game's
  `hkpCharacterProxy` record and the human physics actor `HumanPhysics::Activate` `FUN_004255C0`
  builds for every human: six capsules, the caching phantom (layer 21, a system group from the Havok
  manager's counter), the proxy, the character context (state 2) and its five states' parameters.

The `hkp` module is Havok 5.5's rigid-body path as the pc-v10 executable runs it, ported function by
function (Havok's own prefix for its physics classes):

* `hkp::motion` — `Motion`, the `hkpMotion` / `hkMotionState` fields of every motion type:
  the type byte, the rotation matrix and translation, the swept transform (com0/com1/rot0/rot1 with
  their time stamps, comLocal), deltaAngle, objectRadius, damping, the `hkUFloat8` velocity limits, the
  deactivation state, inertiaAndMassInv and the velocities. Its virtuals: setMass, setInertiaLocal /
  InvLocal, setLinear/AngularVelocity, applyLinearImpulse, applyPointImpulse, applyAngularImpulse, the
  applyForce / applyTorque forms, setPosition and setPositionAndRotation, and the point velocity
  `FUN_00412710`. The type byte selects the vtable, and the twelve slots that differ between the
  classes (3, 5–10, 19–23) dispatch on it: `hkpBoxMotion` (`0xB5921C`, with the stabilized and thin box,
  which share its slots) and `hkpSphereMotion` (`0xB58A4C`, with the stabilized sphere) are ported
  (the sphere has no rotation in its impulses, one inverse inertia, a zero-mass guard, and the four
  inertia getters); a slot of the keyframed, fixed or character vtable, and the box's inertia getters,
  are hard errors that name the vtable, the slot and its function.
* `hkp::world` — `stepBegin` `FUN_008F72C0`: the step info (start, end, dt' = f32(f32(psi + dt) − psi),
  its inverse), gravity per step and per substep, the solver's substep fields and deactivation frame
  flags, the world-time reset at 63 s (`FUN_008FA4A0`), and the finish's clock advance.
* `hkp::integrate` — the single-object integrator `FUN_008EC5B0`, the box path: gravity, damping, the
  finiteness guard with its (1, 0, 0, 0) reset, the linear clamp, the move, the rotation with its
  angle limit and the exe's quaternion step, deltaAngle, the transform rebuild and the deactivation
  counters. It is the integrator of an island without constraints (the boat afloat).
  It also holds the solver path of an island with constraints: the accumulator build `FUN_008EDCF0`
  (damping before the solve, Rᵀ, the start-of-step centre of mass) and the solver-path integrator
  `FUN_008EE2D0` (the body moves with the solver's velocity sums, then the post-clamps on the stored
  velocities); the two integrators share their move and their deactivation counters.
  Each of the three functions dispatches once on the motion type (jump tables `0x8EDCDC`, `0x8EE2A0`,
  `0x8EF414`). The box (type 4), the stabilized box (type 5: it keeps the
  solver's velocity sums, its angular one left in the body's frame as the exe leaves it) and the sphere
  (type 2) are covered: a sphere's accumulator keeps the
  angular velocity in the world frame with its w lane, has the identity rows and the identity flag 1,
  and its integrator block copies the solver's velocities and sums with no rotation; the single-object
  integrator runs one code for all. A body of any other motion type in an island is a hard error that
  names its case.
* `hkp::ufloat8` — the 256-float `hkUFloat8` table read from `0xB13380` and its encoder `FUN_0043D080`.
* `hkp::x87` — the precision rule: the exe's motion and integrator code is x87 at 53-bit precision, so
  each expression is evaluated in `f64` and rounded to `f32` only where the exe stores a float; and the
  x87 NaN rule (`nan`, `fadd`, `fsub`, `fmul`, `fdiv`, `fsqrt`).
* `hkp::sse` — scalar SSE arithmetic with the x86 NaN rule (`add`, `sub`, `mul`, `div`), which the game
  actions (`hkp::buoyancy`, and the boat's in `mercs2_vehicle`) do their float arithmetic through.
* `hkp::entity` — `RigidBody`: the motion plus the entity fields the contact solve reads (material
  `+0x80`: response type, friction, restitution; uid `+0xC0`; process-contact delay `+0x96`; the
  contact listeners `+0x1F0`, whose count decides where a new point's impulse is seeded), the
  `ContactListener` trait (added / confirmed / removed / process; `Send + Sync`, so a built body can
  be an ECS component until it is an entity of the world), the boat's point-counting listener (`0xBAA310`, `ContactPointCounter`, whose
  count its clones share), and setDeactivator `0x8D52D0` (spatial deactivation starts its counter at the uid's
  low four bits).
* `hkp::contact` — `hkpSimpleConstraintContactMgr` and its contact atom: points, per-point properties
  (impulse, solverData, the hkUFloat8 friction byte, the restitution byte, maxImpulse, flags,
  dataA), the id allocator (highest free id first; the table never shrinks), the atom's grow /
  shrink / shift on removal, reserveContactPoints, and setupProperties `0x8D47F0`.
* `hkp::solver` — the query input `FUN_008F4590`, the velocity accumulators, the deferred new-point
  pass `FUN_008DCF30` (the impulse seed of a point whose bodies have listeners), the Jacobian builder
  `FUN_00A209B0` (single, maxImpulse and paired contact rows with their FLT_EPSILON opcode tags, the
  right-hand side with its dataA memory, the 2-D friction record and the rolling row), the solver
  `FUN_00A2F840` (positive-only normal increments, the friction disc bounded by the previous step's
  impulses, the per-iteration accumulator pass with gravity per substep and the slow-body ×0.968 /
  zeroing), and the export `FUN_00A3CE20` (impulses, solverData and the friction results that carry
  across steps).
* `hkp::joint` — joints: the constraint instance with the limited hinge's and the ragdoll's data (their
  atoms, limits, friction and position motors, `set_in_world_space`), and the atom walk
  `FUN_00A1C940` that makes their rows; `hkp::solver` solves and exports them into the joint's runtime.
  The classes of other joints (ball and chain, prismatic, stiff spring, pulley, ...) and the velocity,
  spring-damper and callback motors are not ported. `HavokWorld::add_joint` (`FUN_008DBFC0`) puts the two
  bodies in one island; `Entities::power_ragdoll` / `limp_ragdoll` are `0x88A630` / `0x88A6C0`.
* `hkp::entities` — `Entities`: every rigid body, contact manager, joint and motor of the world by handle
  (`hkp::slab`), the world's contact listeners, and the manager calls the narrowphase makes
  (`add_contact_point`, `remove_contact_point`, `process_contact`,
  `ContactManager::reserve_contact_points`), whose constraint-owner calls the world plays.
* `hkp::island` — `Island`, the 0x6C-byte `hkpSimulationIsland`: its entities in order, its index in
  the world's array (`+0x20`) and on the dirty list (`+0x22`), the split counter (`+0x24`), the flag
  bytes `+0x25` / `+0x26`, the sleep time (`+0x44`), its actions, its agent track (four entries a
  sector; the track merge `FUN_00909B50`) and its constraint count; and the single-CPU solve of one
  island `FUN_008FD040` (`solve_island`). An island of 70 or more constraints or entities belongs to
  the multi-job solver `0x9004A5`, which is not ported: it is named once on stderr and solved here.
* `hkp::havok_world` — `HavokWorld`, the one world: the clock, the entities, the collidables, the
  islands with the fixed island and the active, inactive and dirty arrays, the broadphase, the lock
  (`+0x84`) and the pending-operation queue with its executor `FUN_008F8AF0` (operations 1, 2, 6, 8, 9,
  0x0A, 0x0C, 0x20, 0x21; the deferred merges sorted first). The single add `FUN_008D65A0` and the
  batch add `FUN_008DA450` with their activation argument; the pair callbacks `FUN_008F70A0` /
  `FUN_008F7170` with the deferral during a step, the entry's island `FUN_008EB300` / `FUN_008EB3E0`;
  the constraint add and removal `FUN_008E1030` / `FUN_008E0BF0`; the island merge `0x6B1260`; the
  activation (`FUN_008DDA50`, `FUN_008DD660`, the dirty-island cleanup `0x6B1C80`, the sleep
  `0x6B1F00` and the wake `0x6B1D80`); actions (`FUN_008DAE30`, `FUN_008DAFB0`); the single removal
  `FUN_008D75D0`; and the step in the exe's order: `step_begin` (`FUN_008F72C0`), the actions of the
  active islands, the integrate jobs ascending (`FUN_009001B0`, with the split check), each island's
  broadphase and narrowphase jobs descending (`FUN_008FE2E0`, `FUN_008FDA80`), `step_finish`
  (`FUN_008F7B60`). `EntityListener` is the entity and activation listener arrays of the entities
  (the game's link). The batch removal `FUN_008DAA90` (operation 7) is not ported.
* `hkp::activation` — the final energy test `FUN_008EBD70`, the collapse of the swept transform at
  the sleep `FUN_008978E0` and the time words `FUN_00896A20`.
* `hkp::split` — the island split `0x6B0310` with the connectivity `0x8EB9A0` (union-find over the
  agent entries and constraints) and the track's redistribution, from the integrate job
  (`FUN_008FE740`) and from the world (`0x6B10C0`). The sparse-island case is a hard error.
* `hkp::shape` — the shapes of the boat-against-terrain path as the exe holds them: the game's list
  shape (container keys `0x417600`, `0x417620`, `0x8C8830`/`0x8C8840`), `hkpConvexVerticesShape` in
  its padded four-wide blocks (support `0x8BAF00` with its lane jump table, convertVertexIds
  `0x8BB230`, getAabb `0x8BB7C0`/`0x8BBE50`; built from a PHY2 packfile object), the MOPP bv-tree
  over `WpMeshShape16` (getAabb `0xA12520` → `0x725BA0` over each subpart's extremal vertices; the
  mesh container's keys, getFirstKey `0x6D5640` and getNextKey `0x7255B0`), the
  `hkpTriangleShape` getChildShape builds (support `0x8AB120`, convertVertexIds `0x8AB260`, weld
  `0x8AB520` for weld type 6, getAabb `0x8AAC10`), `hkpBoxShape` (support `0x8A8200`, convertVertexIds `0x8A8300`, getAabb
  `0x8A81D0`), `hkpSphereShape` (`0x8A9190`, `0x8A91B0`, `0x8A9220`), `hkpCapsuleShape` (`0x8A9680`,
  `0x8A9740`, `0x8A9D70`), the wrappers `hkpConvexTranslateShape` (ctor `0x8CBAF0`; `0x8CB820`,
  `0x8CB860`, `0x8CBB60`) and `hkpConvexTransformShape` (ctor `0x8CC480`; `0x8CCA20`, `0x8CCB50`,
  `0x8CC4E0`) under the `Convex` enum, the list's getAabb `0x8C8B20`, and the transforms
  `FUN_008933D0`, `FUN_008931E0`, `0x88EA10`, `0x88EB30`, setMul `FUN_00893280`.
* `hkp::input` — the collision input (`CollisionInput::opening_level`, the captured world's),
  the dispatcher's collision-quality table and quality info[0] (`FUN_008C4430` from the world cinfo),
  the process output and the `ContactMgr` calls the agents make.
* `hkp::gsk` — the GSK closest point: the wrapper `FUN_00913970`, the core `FUN_00912130` with its
  classifiers (`0x90E200`, `0x90F7D0`, `0x90E640`, `0x90E010`), segment/segment `0x9219B0`, the
  penetration entry `0x9118D0`, the reducer `0x910030` and the cache write-back `0x90FE80`.
* `hkp::epa` — the penetration-depth subtree `FUN_00941E10` (driver `0x941C50`, the polytope
  expansion, the horizon, the extraction and the 20-attempt fallback `0x944270`).
* `hkp::manifold` and `hkp::convex_agent` — agent3 #10, any convex shape against a triangle or a
  convex shape: create `0x901380` → `0x92AB20` (triangle B) / `0x92A8F0` (any other B), process
  `0x901510` (refresh-only `0x916360` or the full path `0x92A270`, whose weld runs only for a triangle
  B), the manifold's match `0x914800`, add `0x918580`, 4-point reduction `0x917A40`, removes and id
  compaction, and the calls on the contact manager. Gated on every contact-manager point, five stored
  separating normals and the 17 top-level hull-vs-hull creates of the winch capture
  (`hkp::winch_narrowphase_gate`); the convex-vs-convex path has no retail gate.
* `hkp::dispatch` — the collision dispatcher's discrete agent3 table (`+0xEB0`) and agent3 records,
  as both captures hold them (dispatcher `0x2021D930`).
* `hkp::narrowphase` — `Narrowphase`, the world's collidables by entity handle and the agents on an
  island's track: the
  post-integrate child records `FUN_008EF520` (`update_aabb`: current boxes and the ranks of the rank
  tail over numChildShapeAabbs: the quicksort `FUN_008F21A0` below 0x100, key order from it), the
  child-list sort `FUN_00928B00` (the same quicksort), the entry's creation and destruction
  (`create_entry`: the dispatcher's flip, `FUN_009090C0`; `find_entry` `FUN_00908DA0`;
  `destroy_entry` `FUN_00909A20`) for each pair in the order the world's broadphase reports it, the Nn machine
  `FUN_00909CA0` (command 2 with aTb and the linearTimInfo; command 4, the top-level convex TIM),
  the list-vs-list agent #9 `FUN_00927710` (child lists `FUN_00926900`, the sweep `FUN_009427D0`,
  the pair sort, the keyB-first merge `FUN_0090CF30` with its command 2, 3 (flipped, mirrored) and 4
  children), #9's tree branch for a bv-tree on a side (`0x9278AC`..`0x928661`: a MOPP child of one
  list against a MOPP child of another is a nested #9 entry with its own stream; `select_tree` picks
  the queried tree by the alternate-type bit 9, the cached-child-record test, the MOPP-over-a-list
  test and the objectRadius compare; the tree is queried once with the other shape's whole box, the
  hit keys get records, the other side's triangles are all enumerated, and the triangle pairs run
  as #10 entries; the sweep keeps the first 0xFFF pairs and drops the rest, as the exe does), the
  shape-vs-list agent #8 `0x925410`, the game's filter `FUN_006AF040` with
  `FUN_006AF0D0` and the parent walk of `FUN_006AF110`, the convex-vs-MOPP agent #3 / #2
  `FUN_009089A0` (query box `FUN_00907EF0`, the MOPP query, keys sorted ascending), the 1n machine
  `FUN_0090C290` (commands 2, 3 and 4: stale reset, plane test, remove-all), the world-time reset's
  walk of every TIM entry's time (`FUN_008EB290` → `FUN_00908CE0` / `FUN_0090AAC0`), and the
  captured filter's layer table (`OPENING_LEVEL_LAYER_TABLE`). Every other agent3 type is a hard
  error naming it. `hkp::narrowphase_scenes` steps synthetic scenes of #8 with the flip, #9 in both
  orders, the top-level #10 and a mesh on a mesh (the nested #9 with triangle-vs-triangle entries)
  (no retail gate).
* `hkp::aabb` — `FUN_008EF520` in full (`update_aabb`): the single-AABB path (numChildShapeAabbs 0)
  and the child path with `FUN_008CFDA0`'s swept transforms (T0, T1⁻¹, the intermediate transforms:
  one with its lever up to π/8, branch A (one midpoint transform) to π/4, branch B (N samples, the
  w lane written to a constant) past π/4, none for NaN; gated bit for bit in `hkp::aabb_gate`), the swept boxes,
  the expansion bytes, the entity record (`EntityAabb`, entity `+0x30`..`+0x4F`, with the batch add's
  invalidation and the broadphase job's expanded box) and the child records (`ChildAabb32`) with the
  rank tail.
* `hkp::broadphase` — `Broadphase<H>`, hkp3AxisSweep with 16-bit endpoints over caller-owned handles:
  the constructor `0x9347E0` with slot `+0x68` `0x92F1E0` and the world constructor's 32-bit info
  (`Aabb32Info`; `Broadphase::opening_level` over the captured world AABB), the step update `FUN_009321A0`, the single add `FUN_009329E0`, the batch add
  `FUN_00935790` (float quantisation, quicksort `FUN_009369E0`, merge `FUN_0092F950`, X sweep
  `FUN_00934CF0`), the removal `FUN_00932D00` with the last-node move and the re-query `FUN_00930540`,
  each emitting its pairs in the exe's order; removeDuplicates `FUN_008CD850` (both branches) and the
  deferral finish's order `FUN_008F7220` / `FUN_008F8360` (`sort_deferred_pairs`, `finish_deferred`).
  The float add `0x92FD00` (`add_f32`) and the float update `0x9317A0` (`update_f32`), gated by the exe run
  on the clean-load and mid-mission broadphases. The world's handles are `BroadphaseHandle` (entity or
  phantom). Markers are a hard error. `hkp::sort` is the one Hoare quicksort behind the exe's six.
* `hkp::phantom` — `hkpCachingShapePhantom` (vtable `0xB5988C`): constructor `0x8E7D60` (with the
  matrix → quaternion `0x88D4F0` in `hkp::motion`), calcAabb, setPosition, and the overlap add / remove
  whose cached agents are named by the dispatcher's agent2 table (`hkp::dispatch`). `HavokWorld` holds the
  phantoms: addPhantom `0x8D7760`, removePhantom `0x8D66D0`, the AABB set `0x8FA060`, the pending
  operations 0x0D / 0x0E / 0x11, and the typed pair dispatch of addPairs / removePairs.
* `hkp::buoyancy` — the game's buoyancy action (vtable `0xBAA4EC`, one per link body of an owner
  whose class attaches it): the constructor `0x457740`, init `0x457800` (the box that has the body's
  inertia, cut into 8 octants; the `Buoyancy` component's five floats; the counter starting at the
  owner's guid) and applyAction `0x458AC0` with every function it calls (the cull and its cached
  height, the full pass of per-octant forces on even counters and the cheap impulse on odd ones,
  flooding, the splash and sunk records), in the listing's `f32` order with the x86 NaN rules. Its
  body is an `ActionBody` (`WorldTarget` for a body of the world), its water a `BuoyancyWater` (the
  two waterline queries, which `mercs2_water::waterline` ports), and what it sends the game is
  returned (`BuoyancyEffects`). `hkp::gravity_scaler` is the gravity scaler action (vtable
  `0xBA91C4`): its constructor `0x42EEC0` and applyAction `0x42EF20`. `hkp::body` holds the two D3DX
  imports the buoyancy action calls (`d3dx_vec3_transform_coord` with `RCPPS_ONE_CAPTURE_CPU`,
  `d3dx_vec3_transform_normal`). Gates: `hkp::buoyancy_gate_n10` on the tables of
  `hkp/gate_data/n10_buoyancy/` (148 captured action objects rebuilt byte for byte; 12,000 steps of
  applyAction and 1,600 runs of the scaler executed from the image; the dry path's captured state).
* `hkp::raycast` — the shape ray cast (castRay, vtable `+0x20`) of a terrain cell's shapes: the game
  list `0x8C89B0` (its children's isChildEnabled `0x417620`), `hkpMoppBvTreeShape` `0xA12640` with the
  ray VM's entry `0xA4AC90` and the ray VM `0xA49B10` (every opcode, read through the one instruction
  decoder `mercs2_formats::mopp::instruction` the AABB query VM uses), getChildShape `0x725600`
  (`TriangleShape::try_of_key`) and `hkpTriangleShape` `0x8ABD80`, with the output key protocol, a
  `RayTrace` of the opcodes, keys and triangle calls, and `cast_ray` the general entry; every convex
  shape's castRay is an error naming its function. The Havok keycode check `FUN_00A3EA60(4)` at the
  VM's start (`0xA49B1C`, cached in `0xE78B7D`) is taken as passed. `hkp::ground` is the game's ground
  query `FUN_004423A0` (`ground_query`: the cell index, the neighbour rule, the miss), its cell cast
  `FUN_00442100` (`cell_cast`) and the cell table `0xE793A0` (`CellTable`, the slot rule of
  `FUN_00442030`). Gates: `hkp::raycast_gate_n11` on the synthetic tables of `hkp/gate_data/n11_raycast/`
  (7,980 triangle rows; 2,331 rows that tell the triangle's sums of squares apart; 1,876 MOPP rays on
  324 synthetic programs over synthetic meshes, opcode and key order compared; 959 slot boxes; each with
  negative controls made by the exe with one constant or instruction changed). The real terrain cells'
  gates are `mercs2_engine`'s retail tests.
* `hkp::body` — the bodies a model's `PHY2` records give (`mercs2_formats::phy2_wrapper`):
  `FUN_0041B0D0` (`build_bodies`) and CreatePhysics' mass step `FUN_00430E90` (`create_physics`): the
  system groups `FUN_0041AF50`, the merge test `FUN_0041B040`, one body per enabled root
  (`FUN_0041A670`), the shape tree `FUN_00418000` / `FUN_00417DD0` with the placing `FUN_00417C60`
  (convex translate / transform, transform shapes) and the list `FUN_00418200` (recalcAabbExtents
  `0x8C8630`, getAabb `0x8C8B20`), the filter infos `FUN_0041ACD0` with the layer selector `0x247ECD0`
  and the disabled-node layer 24, the cinfo `FUN_00418320` with the inertia clamp `FUN_00415B00`, the
  ctor `FUN_008D5570` (the motion factory `FUN_008D4E90`: the cinfo's motion type 1 gives a sphere
  motion when the smallest inertia is over 0.8 of the largest, else a box; type 5, which the build's
  `stabilized` argument asks for, a stabilized box; objectRadius `FUN_008D4D10`, penetration
  depth `FUN_008D4C90`), the rescale `FUN_00415EB0`, and setCenterOfMassLocal `0x8D5290`. The layer
  record, quality, mass, bitset, the owner's flags and the two runtime globals are arguments; a layer
  record slot the caller leaves unset is an error when the selector reads it (`node_layer` answers
  the layer one node's shape gets). The
  node matrices go through `d3dx9_36.dll` (normalize, rotation, multiply), outside the image: the
  reference formulas are used, exact for the identity rotations and translations every gated body
  has. Not ported, each a hard error: the shape-computed inertia `FUN_0094BAF0`, a nonzero initial
  velocity (`D3DXVec3TransformNormal`), the layer-19 attachment `0x41B670` (SecuROM VM), CreatePhysics
  with mass 0 (`FUN_0041D490`), a `hkpTransformShape` (type 28) handed to the narrowphase
  (`BodyList::to_list_shape`, `BodyShape::to_root_shape`; its getAabb `0x8CD0D0` is ported); the update
  path of an owner that already has bodies and the two-pass build are not covered.
  `BuiltBody::into_world_body` gives a built body as the world takes it (`WorldBody`: the entity and
  its collidable's shape, filter info and quality type).

The integrator is gated bit for bit against the opening boat in the capture
`20261103_new-game-first-mission-start` (body `0x1EBB8000`): from the captured state before its step
it reproduces the 26 values the capture holds after it, and `stepBegin` reproduces the captured step
info and gravity per step. In the same capture the solver info setter reproduces the captured solver
info and `FUN_008F4590` the captured query input (job `0x1ED45A80`); in the capture
`20261021_chris-jacobs-flying-winch` setupProperties reproduces the friction and restitution bytes of
the managers' points, and the id allocator reaches the managers' captured id tables. No capture holds
the inputs of a solve, so the tests of the Jacobians, the solve and the export check the properties
the transcriptions state.

The sphere motion and the solver path's two ends are table-gated against the listing interpreter
(`hkp::sphere_gate_n9`, 4,800 rows): the motion choice of `FUN_008D4E90` (`0x8D4F5B`), the sphere's
twelve virtuals, the accumulator build `FUN_008EDCF0` and the solver-path integrator `FUN_008EE2D0`,
the last two for the sphere and for the box. The generator maps only the words a row lists, so a row
holds everything the listing read. The same module replays `FUN_008EE2D0` on the ten chain spheres of
`20261021_chris-jacobs-flying-winch` whose stale accumulator records survive in the solver's buffer
(`0x219143E0`), against the capture's own words: the 23 words a body's step determines (rotation,
translation, com1, rot1, deltaAngle) and the 33 it copies. That replay covers the integrator on real
type-2 state; the accumulator build's inputs do not survive in the capture.

The island port is table-gated in `hkp::n9_islands_gate`. Against the listing interpreter:
`FUN_008978E0` on 350 motion states, `FUN_00896A20` on 20 rows, and the quicksort `FUN_0092F040` with
the dirty-island comparator `0x6B1C40` on 440 arrays (the final array and every comparator call).
Against the two captures' own words: the transform of all 135 non-fixed bodies from its swept
transform (the tail of `FUN_008978E0`), the state of the 97 sleeping bodies (zero velocities, the
collapsed sweep, the time words), the 39 islands' indices, flags, entity places, accumulator offsets
and constraint counts, and the order of the 28 master records (five of them from
`20261021_chris-jacobs-mid-mission`). A capture holds states and not the
course to them: the course of every island operation (add, merge, sleep, veto, wake, split, removal,
the executor's order) is covered by the synthetic scenes of `hkp::world_scenes`, which have no
retail gate.

The narrowphase is gated against two captures. In `20261021_chris-jacobs-flying-winch` the refresh of
the triangle sub-entry `0x1E35C270` reproduces the manager's contact point (8 words) and the GSK at the
start-of-step transform plus the plane test reproduce the entry's separating normal and distance (4
words). In `20261103_new-game-first-mission-start` the quality info and the quality table equal the
dispatcher's, the linearTimInfo equals the job's, and the retail test `boat_terrain_retail` (feature
`retail`) builds the Speed Boat's body from model `0xB1EB099F`'s PHY2 and the terrain cell's from
container `0x80EA11C2` of `c30829_P000_Q3` through `hkp::body`, places them at the captured motion
states, and reproduces the boat's entity record and 13 child records with their expansion bytes, the
child cache (12 NULL entries and (11, 0)), the empty MOPP query of hull 11 and the empty manager. The
broadphase (`hkp::broadphase_gate`) reproduces the captured broadphase's offsets and scales, the
endpoints of the 121 captured bodies with a valid record (NG 6, WI 115) from their records, and the
stored order of the 12 WI #9/#10 entries whose fixed body was batch-added after the dynamic one (a
consistency check); its other operations have synthetic tests only. The supports, convertVertexIds and getAabb are
table-gated against the listing interpreter (`hkp::shape_gate`; the box, sphere, capsule, wrapper and
transform shapes and setMul in `hkp::shape_gate_n5`, 16,053 rows), and the GSK, the penetration subtree,
create, refresh, the 4-point reduction, the manifold add and match and the whole process against it too.
No capture holds an entry of #9's tree branch (a nested #9 child), so that branch has no retail gate:
`hkp::bvtree_gate_n8` gates the triangle getAabb `0x8AAC10`, the discrete hit record
`0x928264`..`0x9285F1` and the mesh container's getNextKey `0x7255B0` and getNumChildShapes `0x725590`
against the listing interpreter (630 rows), and the rest is checked by synthetic tests of the
selection, the merge order, the pair capacity and the scenes.

Body construction is gated bit for bit by `body_construction_retail` (feature `retail`) against six
captured bodies: in `20261103_new-game-first-mission-start` the Speed Boat (`0x1EBB8000`: the 13
children with their filter infos, the list's half extents and centre, inertiaAndMassInv, friction,
restitution, damping, the two hkUFloat8 bytes, quality, penetration depth, filter info, motion type,
the system groups 183/184, and after the boat hull setup's centre of mass its comLocal and
objectRadius) and the terrain cell (`0x1EC16A00`); in `20261021_chris-jacobs-flying-winch` a static
(`0x1D2A8400`), a sphere-motion prop (`0x1D2A1000`), the boat-class vehicle `0x1DF9D000` (a disabled
child on layer 24) and a car (`0x1E560000`, its shape and filters).

Not ported: the multi-job solver (islands of 70 or more), the restitution path `FUN_008FB200`,
broadphase markers, continuous (ToI) quality, the
potential-contact pass (`collisionInput+0x68` ≠ 0, which the game never sets), weld types other than
6, shape pairs other than (list, list) → (convex vertices, MOPP) → (convex vertices, triangle) and
(list, list) → (MOPP, MOPP) → (triangle, triangle) in the narrowphase's dispatch, the overflow
callback of the MOPP query's 0x1000-key buffer (`0x90893A`..`0x908969`), contact point user datas, motion types other than sphere
inertia (2), box inertia (4) and fixed (7) in an island, constraints between two dynamic bodies, and the island-level deactivation
(SecuROM VM code at `0x6B2050`, not read). Each is a hard error where the port would reach it.

The `broadphase` module is a separate, lighter-weight API: free functions over a raw `&[[Vec3; 3]]` with no
owning world object, used by the engine's on-foot player controller (`mercs2_engine::player`). Its broad phase culls by each triangle's **bounding box**, not by
distance to one vertex — that vertex-distance cull was the "fell through the floor after moving" bug
when a player stood in the middle of a large floor triangle.

The crate has no Lua surface of its own; it backs the `PhysicsQuery` seam that the vehicle / combat /
anim systems query. `mercs2_engine` re-exports it as `mercs2_engine::physics`.

## Where it comes from

Provenance as recorded in the source ([`docs/reverse_engineer/physics_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/physics_code_map.md)):

| Reimpl item | Retail oracle |
| --- | --- |
| `PhysicsQuery::raycast` | `hkpWorldRayCaster` / Pangea `CastRay` |
| `PhysicsQuery::closest_point` | `LthkpWorld::getClosestPoints` `FUN_008db880` + closest collector |
| `PhysicsQuery::move_character` | `hkpCharacterProxy` swept capsule (`FUN_0094f2c0`) / `HumanPhysics::Activate` `FUN_004255c0` |
| `CharacterController` | the game's `hkpCharacterProxy`: ctor `FUN_004241c0` → `FUN_0094f2c0` → setCinfo `FUN_0094dd30` (maxSlopeCosine at `+0xa4`) |
| `HumanPhysicsActor` | `HumanPhysics::Activate` `FUN_004255c0`; context `FUN_0094d2e0`; states OnGround (id 0, `FUN_0094ce90`), Jumping (id 1, `FUN_00951ef0`), InAir (id 2, `FUN_0094d7b0`), game states 5 and 6 |
| `DEFAULT_GRAVITY` | `hkpWorldCinfo` gravity `hkVector4` (`FUN_008e2da0`) |
| `RigidBody` / `step_rigid_body` | `hkpRigidBody` (`FUN_008d4be0`) stepped by `hkpWorld::step` |
| triangle set + `Heightmap` | `hkpMoppBvTreeShape` + `hkpSampledHeightFieldShape` world |
| `broadphase` camera raycast | the exe's `CameraCollisionCastRay` radius² probe |
| `hkp` | `hkpBoxMotion` `0xB5921C`, `stepBegin` `FUN_008F72C0`, the single-object integrator `FUN_008EC5B0`, read from the unpacked pc-v10 exe ([`havok_contact/step_and_integrate.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/step_and_integrate.md)); the narrowphase from [`query_path.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/query_path.md), [`convex_triangle.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/convex_triangle.md), [`manifold_arithmetic.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/manifold_arithmetic.md), [`support_and_tim.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/support_and_tim.md) and [`bvtree_branch.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/bvtree_branch.md) |

The numeric constants marked `// CONFIRM-LIVE:` in source are **faithful defaults, not the exe's
values**: the per-frame integrator (`hkpWorld::step`) and the cinfo setup paths are VMX128/SSE and do
not statically decode in either build (`physics_code_map.md` §1/§10). On PC the integrator of an island
without constraints does decode, from its disassembly; that one is `hkp::integrate`. They are to be pinned by reading
`hkpWorldCinfo` / the proxy cinfo / `hkpRigidBody` material fields live.

## Usage

Library only — no binaries. Build a `StaticCollision` over world geometry and query it:

```rust
use mercs2_core::glam::Vec3;
use mercs2_core::physics_query::PhysicsQuery;
use mercs2_physics::{Heightmap, RigidBody, StaticCollision};

// A floor quad, wound +Y so it is walkable.
let tris = vec![
    [Vec3::new(-10.0, 0.0, -10.0), Vec3::new(-10.0, 0.0, 10.0), Vec3::new(10.0, 0.0, -10.0)],
    [Vec3::new(10.0, 0.0, -10.0), Vec3::new(-10.0, 0.0, 10.0), Vec3::new(10.0, 0.0, 10.0)],
];
let phys = StaticCollision::new(tris);
// Or with terrain: StaticCollision::with_heightmap(tris, Heightmap::new(ox, oz, cell, w, d, heights))

// The PhysicsQuery seam.
let hit = phys.raycast(Vec3::new(0.0, 5.0, 0.0), -Vec3::Y, 100.0).unwrap();
assert!((hit.distance - 5.0).abs() < 1e-3);

// Props / debris.
let mut body = RigidBody::new(Vec3::new(0.0, 5.0, 0.0), 0.5);
phys.step_rigid_body(&mut body, 1.0 / 60.0, Vec3::Y * mercs2_physics::DEFAULT_GRAVITY);
```

The direct-tri API (what the engine's player + camera use) takes the triangle list itself:

```rust
use mercs2_core::glam::Vec3;
use mercs2_physics::broadphase;

let tris: Vec<[Vec3; 3]> = vec![/* world-space collision triangles */];
let feet = broadphase::move_character(&tris, Vec3::ZERO, Vec3::X * 0.1, 0.4, 1.8, 0.5, true);
let ground = broadphase::ground_below(&tris, feet, 0.4, 4.0);          // landing probe
let ahead = broadphase::raycast(&tris, feet, Vec3::Z, 5.0);            // nearest hit along +Z
```

## Modules

* **(crate root)** — `StaticCollision` (the `PhysicsQuery` impl: raycast / closest_point /
  move_character / linear_cast / move_swept / ground_hit / step_rigid_body), `Heightmap`, `GroundHit`,
  `CharacterController` + `HumanPhysicsActor` (from `hkp::character`), `RigidBody`, `DEFAULT_GRAVITY`.
* **`hkp`** — the ported Havok rigid-body path: `Motion`, `World` (`step_begin` / `step_end`,
  `Step`, `StepInfo`, `SolverInfo` with `set_tau_and_damping`, `DeactivationClass`),
  `integrate_single_object`, `build_accumulator`, `integrate_from_solver`, `RigidBody` / `Material` /
  `ContactListener` / `ContactPointCounter` / `Deactivator`, `ContactManager` / `ContactAtom` /
  `ContactPoint` / `ContactPointProperties` / `ProcessEntry`, `QueryIn` / `Accumulator` /
  `SchemaRecord` and the solver functions, `HavokWorld` (`create_entity`, `add_entity`,
  `add_entities`, `remove_entity`, `create_action`, `add_action`, `activate`, `step`, `motion`) with
  `EntityListener` / `NoListener` / `Action` / `ACTIVATE` / `DO_NOT_ACTIVATE`, `Entities`, `Island` /
  `StepOutcome`, the `ufloat8` table
  and encoder and the `x87` precision helpers; `hkp::shape`, `hkp::input`, `hkp::gsk`, `hkp::epa`,
  `hkp::manifold`, `hkp::convex_agent` and `hkp::narrowphase` (`Narrowphase`, `CollisionBody`,
  `GroupFilter`) for the narrowphase; `hkp::body` (`ModelPhysics`, `BuildArgs`, `EnableBits`,
  `SystemGroups`, `build_bodies`, `create_physics`, `BuiltBody`, `WorldBody`, `BodyShape`, `BodyList`)
  for the bodies of a model's `PHY2`.
* **`broadphase`** — direct-triangle collision over `&[[Vec3; 3]]`, no world object: `ray_tri`,
  `raycast`, `move_character`, `ground_below`. Bbox-culled broad phase (large-triangle-safe). Folded
  here from `mercs2_game::collision` — the game owns content, the engine/physics owns the mechanism.

## Notes / gotchas

* **The broadphase is a uniform XZ grid, not a MOPP BV-tree.** A query visits only the grid cells its
  probe/ray/capsule covers, then runs the exact per-triangle tests (with the cheap proximity cull) on
  those candidates. The retail engine uses `hkpMoppBvTreeShape`.
* **The two culls have different tuning.** The crate-root `StaticCollision` culls by distance to a
  triangle's *first vertex* — it is tuned for the game's **small** world triangles (the tests build
  tiled floors for exactly this reason). The `broadphase` module culls by triangle **bbox** and is therefore
  large-triangle-safe. If you feed the root impl huge quads, the ground probe can miss them.
* **Static geometry only.** `RayHit::entity` / `ClosestPoint::entity` are always `None` — there is no
  owning entity for MOPP/heightfield geometry, and dynamic `hkpRigidBody` props are not in the query
  world yet.
* **`closest_point`'s sign is only meaningful for consistently-wound closed shells** (it is taken from
  the nearest triangle's wound normal). An open triangle set has no well-defined inside.
* **Walls vs floors.** A triangle is a *wall* when `|n.y| < 0.5` (normal more horizontal than
  vertical). Walls block and slide; floors are handled exclusively by the downward ground probe, which
  owns Y.
* **Climbing / Ladder-Flying are not implemented.** The retail machine registers two extra game states
  (ids 5 & 6, built inline in `HumanPhysics::Activate FUN_004255c0`); they are driven by ladder-volume
  game data, not physics geometry. See `DEFERRED.md` for the full deferred list.
* `RigidBody` is a sphere with no rotation/inertia tensor and no body↔body contacts (only
  body↔static collision).
