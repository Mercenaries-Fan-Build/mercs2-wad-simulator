//! Havok 5.5's rigid-body path as the pc-v10 executable runs it, ported function by function.
//!
//! The prefix is Havok's own for its physics classes. Every function here names the executable
//! function it is (pc-v10 VAs, the unpacked exe `mercs2_unpacked.exe` sha256 `8c179a99…bc7ba`), and
//! every constant the address it is read from. The sources are the notes repo's
//! [`docs/reverse_engineer/havok_contact/step_and_integrate.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/step_and_integrate.md)
//! with its line-level write-ups `s2/fork_8ec5b0.md` (the integrator) and `s2/fork_motion.md` (the
//! motion's virtuals), and
//! [`docs/reverse_engineer/havok_contact/contact_solve.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/contact_solve.md)
//! (the contact manager, the Jacobians, the solver and the export), each function read again in the
//! asm at the addresses its doc names.
//!
//! | module | is |
//! |---|---|
//! | [`x87`] | the precision rule: x87 code at 53-bit precision, rounded to `f32` only where the exe stores a float; the x87 NaN rule |
//! | [`sse`] | scalar SSE arithmetic with the x86 NaN rule |
//! | [`ufloat8`] | the `hkUFloat8` table at `0xB13380` and its encoder `FUN_0043D080` |
//! | [`motion`] | the `hkpMotion` / `hkMotionState` fields of every motion type, the virtuals of `hkpBoxMotion` (vtable `0xB5921C`) and `hkpSphereMotion` (vtable `0xB58A4C`) dispatched on the type byte, the point velocity `FUN_00412710`, and the fixed motion `FUN_008EF470` |
//! | [`world`] | the world's step arithmetic: `stepBegin` `FUN_008F72C0`'s times, solver fields and deactivation flags, the world-time reset `FUN_008FA4A0`, the finish's time advance, and the solver info with its setter `FUN_008D5F80` |
//! | [`havok_world`] | `hkpWorld`: the entities and islands with the active, inactive and dirty arrays, the broadphase, the world lock and its pending operations (`0x8F8530`, `FUN_008F8AF0`), the single and batch add, `FUN_008EB300`, the island merge `0x6B1260`, activation and deactivation, actions, the removal, and the step over every active island with its finish `FUN_008F7B60` |
//! | [`island`] | `hkpSimulationIsland` and its solve, the single-CPU solver `FUN_008FD040`; the agent-track merge `FUN_00909B50` |
//! | [`split`] | the island split `0x6B0310` with its connectivity pass `0x8EB9A0` |
//! | [`activation`] | the sleep's final energy test `FUN_008EBD70` and motion-state collapse `FUN_008978E0`, the time words `FUN_00896A20` |
//! | [`entities`] | the world's rigid bodies, contact managers, joints and motors by handle, and the manager's addContactPoint, removeContactPoint and processContact |
//! | [`chain`] | the ball-and-socket chain (`hkpBallSocketChainData` under `hkpConstraintChainInstance`): buildJacobian `0x8E8EA0` with its links `0xA23D10` and factor `0xA251F0`, the solver's opcode 0x1B `0xA269D0`, the export's `0xA3E368` |
//! | [`joint`] | the joints: `hkpConstraintInstance` with the limited hinge and the ragdoll data, their motors, and the atom walk `FUN_00A1C940` over them |
//! | [`ragdoll`] | a person's ragdoll `FUN_0043D800`: the twelve bodies and eleven joints of the shipped model `0xB9BAC8B5` |
//! | [`slab`] | the store of the world's objects by handle |
//! | [`entity`] | the rigid body's material, uid, process delay, contact listeners, island and constraint lists, setDeactivator `0x8D52D0` and the select-flag stamp `FUN_006AF2D0` |
//! | [`contact`] | `hkpSimpleConstraintContactMgr` and its contact atom: points, properties, ids, persistence; the constraint's modifier chain (`0x8E0EC0`, `0x8E0F20`, `0x8E1630`, `0x8FB190`) |
//! | [`solver`] | the query input `FUN_008F4590`, the accumulators, the deferred new-point pass `FUN_008DCF30`, the Jacobian dispatch `0x8FD4E0` with the modifier cases of `FUN_00A1C940`, the Jacobian builder `FUN_00A209B0`, the solver `FUN_00A2F840`, the export `FUN_00A3CE20`, each for contacts and for the joints' rows |
//! | [`integrate`] | the single-object integrator `FUN_008EC5B0`, the accumulator build `FUN_008EDCF0` and the solver-path integrator `FUN_008EE2D0` |
//! | [`shape`] | the list, `hkpConvexVerticesShape`, box, sphere, capsule, convex translate and convex transform, MOPP bv-tree, `WpMeshShape16` and `hkpTriangleShape` with their supports, conversions and getAabb, and the transforms |
//! | [`input`] | the collision input, the collision-quality table and quality info, the process output and the contact manager calls |
//! | [`gsk`] | the GSK closest point `FUN_00913970` / `FUN_00912130` with its classifiers, penetration entry, clamp exit and cache write-back |
//! | [`epa`] | the penetration-depth subtree `FUN_00941E10` |
//! | [`manifold`] | the convex-vs-triangle manifold: refresh `FUN_00916360`, add `FUN_00918580`, reduction `FUN_00917A40`, match, removes |
//! | [`convex_agent`] | agent3 #10, any convex against a triangle or a convex: create `FUN_00901380`, process `FUN_00901510`, removePoints `FUN_00901310`; agent2 #29's getPenetrations `0x8CE990` |
//! | [`capsule_agent`] | the getClosestPoints of agent2 #38 capsule-capsule `0x8B7130` (with `FUN_00923C70`); #40 capsule-triangle `0x8B8390` is unported |
//! | [`sphere_agent`] | the getClosestPoints of agent2 #35 sphere-triangle `0x8B4810` with the triangle cache `FUN_00921DF0`, the point-triangle `FUN_009227B0` and the point-segment `FUN_00921C90` |
//! | [`aabb`] | the post-integrate AABB update `FUN_008EF520` with the swept transforms `FUN_008CFDA0`: the entity's bounding-volume record and the child records |
//! | [`broadphase`] | `hkp3AxisSweep` (16-bit): update, single and batch add, removal, re-query, the ray walk `0x933130`, the AABB cache `0x9361A0` and querySingleAabb `0x930780`, getExtents `0x92F690`, the float add `0x92FD00` and update `0x9317A0`; the typed broadphase handle; removeDuplicates `FUN_008CD850`; the deferred-pair order `FUN_008F7220` |
//! | [`phantom`] | `hkpCachingShapePhantom` (vtable `0xB5988C`): its constructor `0x8E7D60`, calcAabb `0x8E78F0`, setPosition `0x8E7860` and the overlap add / remove / test `0x8E7BD0` / `0x8E7AA0` / `0x8E7A50` with its cached agents' agent2 types; `hkpAabbPhantom` (vtable `0xB594C8`): its constructor `0x8DEEA0`, calcAabb `0x8DE6B0`, setAabb `0x8DE700` and the overlap add / test / remove `0x8DEB80` / `0x8DEB40` / `0x8DEBD0` |
//! | [`sort`] | the Hoare quicksort the exe has several times (`FUN_008F21A0`, `FUN_00928B00`, `FUN_009369E0`, `FUN_008F8360`, `FUN_0092F040`, `0x93FBF0`) |
//! | [`dispatch`] | the collision dispatcher's discrete agent3 table (`+0xEB0`) and agent3 records, and its agent2 table (`+0x1A0`) and records (`+0x9A0`), as captured |
//! | [`narrowphase`] | the collidables and the agent entries of the islands' tracks: an entry's creation with the dispatcher's flip (`FUN_00909000`, `FUN_009090C0`), its end (`FUN_00909A20`), its step (`FUN_00909CA0`), agents #9 (with its tree branch and the nested #9 child of two MOPPs), #8, #3/#2 and #10 under the Nn, child and 1n machines, the list sort `FUN_00928B00` / `FUN_008F21A0`, the flipped-child mirror of `FUN_0090CF30`, the agents' time walk `FUN_008EB290`; the list's and the bv-tree's agent2 getPenetrations `0x8AC970` / `0x8C79E0` |
//! | [`body`] | the bodies a model's `PHY2` records give: `FUN_0041B0D0` and CreatePhysics' mass step, with the shape tree, the filter infos, the cinfo `FUN_00418320` and the ctor `FUN_008D5570` |
//! | [`buoyancy`] | the game's buoyancy action (vtable `0xBAA4EC`): its constructor `0x457740`, init `0x457800` and applyAction `0x458AC0` with every function it calls |
//! | [`fake_continuous`] | the game's fake-continuous action of kind 4 (vtable `0xBAA3B0`): its constructor `0x4507E0` and step `0x4508A0` |
//! | [`gravity_scaler`] | the game's gravity scaler action (vtable `0xBA91C4`): its constructor `0x42EEC0` and applyAction `0x42EF20` |
//! | [`penetrations`] | the world's penetration query `0x8DBA60` with the all-pairs collector `0x8A90D0` and the agents' getPenetrations dispatch, and the game's box query `0x404630` / `0x403EC0` |
//! | [`raycast`] | castRay (vtable `+0x20`) of the game's list `0x8C89B0`, `hkpMoppBvTreeShape` `0xA12640` with the ray VM `0xA4AC90` / `0xA49B10`, `hkpTriangleShape` `0x8ABD80` and the convex leaves and wrappers; castRayWithCollector (vtable `+0x10`) of the same shapes; the world caster `0x6B2890` / `0x6B26D0` with the layer-mask filter and the closest-hit collector `0x8BF450`; the game's clip `0x414090`; the owner raycast `0x432A30` over a phantom's cast (a trait); the AABB phantom's casts `0x8DE750` / `0x8DE940` over its overlap array; the followed-object cast `0x41C960` and the body box cast `0x41CCF0` |
//! | [`shape_cast`] | the car's world shape cast `0x414CD0` (as `0x44CE10` calls it): `0x415390`, `0x4150E0`, `hkpWorldLinearCaster` `0x416810` over castAabb, the per-handle `0x8BF1B0` with the stack filter's `0x724F10` / `0x724FB0`, the linearCasts `0x8CF700` and `0x8ACFB0` / `0x8AC740` with the flip collector `0x8CDF90`, the MOPP's `0x8AA780` → `0x8C82C0` → the AABB-cast VM `0x92A0C0` / `0x928E00`, the game cast collector `0x412EC0` / `0x8BF4D0` and the record `0x414610` |
//! | [`gate`] | the joints of a prop's `PHY2` model (`0x68F940`, `0x41A1D0` with its shared data) and the powered gates over them: the rows, open, close and the per-frame update `0x410620` with its position readers |
//! | [`cylinder`] |`hkpCylinderShape` (vtable `0xB57FE4`): its ctor `0x8C2F20` with `0x8C2590` and `0x8C2370`, getAabb `0x8C3010`, the support `0x8C25B0` and the vertex ids `0x8C2900` |
//! | [`character`] | the game's `hkpCharacterProxy` (`CharacterController`), the human physics actor (`HumanPhysicsActor`, `FUN_004255C0`) and the character pass `0x429A90` against the moving bodies: the proxy's integrate (parts A `0x42CFC0` and B `0x42DA50`), updateManifold `0x42E4B0`, the surfaces `0x94E1B0`, the slope plane `0x42C650`, the pushes `0x42DF80` |
//! | [`simplex`] | `hkSimplexSolver` `0x8D3700`: the velocity that breaks none of the contacts' moving planes |
//! | [`geometry`] | createConvexGeometry `0x906AD0` and the `hkpConvexVerticesShape` ctor `0x8BBAF0` (the P2b car hull's): the points' sorts and welds, `0x93F630`'s hull loop (both passes of the hull builder `0x93F190`, `0x93D2B0`, `0x9399E0`), the validity test `0x943290`, the triangles `0x93D550`, the planes `0x93D620` → `0x93C0B0`, and the ctor (`0x8BB460`, the box `0x8CFC30`) |
//! | [`ground`] | the game's ground query `FUN_004423A0` with its cell cast `FUN_00442100` and the terrain cell table `0xE793A0` (`FUN_00442030`) |
//!
//! One step of the world is [`havok_world::HavokWorld::step`]: stepBegin with the dirty-island
//! cleanup and the actions, each active island's integrate job (the single-object integrator when
//! the island holds no constraint, the solver path when it does), each island's broadphase and
//! narrowphase jobs, the finish. Contacts the collide of one step leaves are solved in the next.

pub mod aabb;
#[cfg(test)]
mod aabb_gate;
pub mod activation;
pub mod agent2;
pub mod body;
pub mod broadphase;
#[cfg(test)]
mod broadphase_gate;
pub mod buoyancy;
#[cfg(test)]
mod buoyancy_gate_n10;
pub mod capsule_agent;
pub mod chain;
#[cfg(test)]
mod chain_gate;
pub mod character;
#[cfg(test)]
mod bvtree_gate_n8;
pub mod contact;
pub mod convex_agent;
pub mod cylinder;
pub mod dispatch;
pub mod entities;
pub mod entity;
pub mod epa;
pub mod geometry;
pub mod fake_continuous;
pub mod gate;
pub mod gravity_scaler;
pub mod ground;
pub mod ground_collector;
pub mod inertia;
pub mod gsk;
pub mod havok_world;
pub mod input;
pub mod integrate;
pub mod island;
pub mod joint;
#[cfg(test)]
mod joint_gate;
#[cfg(test)]
mod joint_scenes;
pub mod manifold;
#[cfg(test)]
mod modifier_gate;
pub mod motion;
#[cfg(test)]
mod n9_islands_gate;
pub mod narrowphase;
#[cfg(test)]
mod narrowphase_scenes;
pub mod penetrations;
pub mod phantom;
pub mod ragdoll;
pub mod raycast;
#[cfg(test)]
mod raycast_gate_n11;
pub mod shape;
pub mod shape_cast;
#[cfg(test)]
mod shape_gate;
#[cfg(test)]
mod shape_gate_n5;
pub mod simplex;
pub mod slab;
pub mod solver;
pub mod sphere_agent;
#[cfg(test)]
mod sphere_gate_n9;
pub mod sort;
pub mod split;
pub mod sse;
pub mod ufloat8;
#[cfg(test)]
mod winch_narrowphase_gate;
pub mod world;
#[cfg(test)]
mod world_cast_gate_n12;
#[cfg(test)]
mod world_scenes;
pub mod x87;

pub use contact::{ConstraintAccess, ConstraintModifier, ContactAtom, ContactManager, ContactPoint, ContactPointProperties, ProcessEntry};
pub use entity::{ConstraintRef, ContactListener, ContactPointCounter, Deactivator, Material, RigidBody};
pub use integrate::{build_accumulator, integrate_from_solver, integrate_single_object};
pub use entities::Entities;
pub use havok_world::{Action, EntityListener, HavokWorld, NoListener, TaskHeader, ACTIVATE, DO_NOT_ACTIVATE};
pub use island::{Island, StepOutcome};
pub use joint::{Joint, JointData, LimitedHinge, PositionMotor, Ragdoll};
pub use motion::{Motion, MOTION_BOX_INERTIA, MOTION_FIXED, MOTION_SPHERE_INERTIA};
pub use solver::{Accumulator, QueryIn, SchemaRecord};
pub use world::{DeactivationClass, SolverInfo, Step, StepInfo, World};
