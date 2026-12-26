//! `hkpWorld` with its multithreaded simulation (vtable `0xB59E04`) as pc-v10 runs it on one thread:
//! the entities and their islands, the broadphase, the world lock with its pending operations, the
//! adds and the removal, the island merge, activation and deactivation, and the step over every
//! active island.
//!
//! Sources, each function read again at the addresses its doc gives: the notes repo's
//! [`islands_and_dynamic_pairs.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/islands_and_dynamic_pairs.md)
//! (the island, the adds, `FUN_008EB300`, the merge, the step order, activation),
//! [`islands_followup.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/islands_followup.md)
//! with its sub-pages `n9/exec/pending_operations.md`, `n9/time/wake_sleep_callees.md`,
//! `n9/remove/entity_removal.md` and `n9/jobs/narrowphase_jobs.md` (the queue and its executor, the
//! callees of wake and sleep, the removal, the narrowphase job), and
//! [`pair_order_and_broadphase.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/pair_order_and_broadphase.md)
//! §2 (the add paths and the pair listener).
//!
//! **The world's settings** are the two captures' (`n7/caps/census.md` §3, §4), identical in both:
//! `+0xA0` processActionsInSingleThread 1 (the actions run in stepBegin, `0x8F74FB`), `+0xA4`
//! minDesiredIslandSize 1, `+0xB8` wantSimulationIslands 1, `+0xC5` wantDeactivation 1. The branches
//! of the other values are not ported; the functions here name the one they take.
//!
//! **One step** ([`HavokWorld::step`]) in the exe's order for the one thread that runs every job
//! (thread type 2; `islands_followup.md` §7.3): stepBegin `FUN_008F72C0` (the lock, the times, the
//! world-time reset over the active islands, the dirty-island cleanup `0x6B1C80`, then the actions of
//! every active island, `FUN_008F2650`); the integrate job `FUN_009001B0` of every active island in
//! ascending index (solve or integrate, `FUN_008EF520`, the split); then per island in descending
//! index the broadphase job `FUN_008FE2E0` followed by its narrowphase job `FUN_008FDA80`, each
//! island a split made right after its parent; the finish `FUN_008F7B60`.
//!
//! **Listeners.** The entity listeners the game hangs on every body (`[entity + 0xCC]`) are the
//! caller's [`EntityListener`], handed to every call that can reach one; the character proxies that registered
//! on a body are ids in its own [`RigidBody::entity_listeners`] ([`HavokWorld::register_proxy`]). The world's own listener
//! arrays (`+0xFC`, `+0x12C`, `+0xF0`, `+0x114`) are empty in both captures and are not kept.
//!
//! **The flush block** `world + 0x8C` is set by the constraint add `FUN_008DBFC0`, whose own end flushes what
//! its unlock did not ([`HavokWorld::add_joint`]), and by two operations that are not ported (the collision
//! filter update `0x8DBC40`, the motion-type change `0x6B15E0`), so every unlock here flushes.

use super::aabb::Aabb32;
use super::activation::{collapse_motion_state, final_energy_test, set_time_words};
use super::broadphase::{finish_deferred, remove_duplicates, AabbCache, Broadphase, BroadphaseHandle, FloatAabb};
use super::contact::{chain_callback_flags, ContactPoint};
use super::entities::{ConstraintLink, Entities, OwnerCall};
use super::entity::{is_dynamic_type, stamp_world_select_flags, ConstraintRef, MotionTypeChange, RigidBody};
use super::input::{AgentConfig, CollisionInput, QualityInputs};
use super::shape_cast::{world_shape_cast, GameCastCollector, WorldShapeCast, WorldShapeCastHit};
use super::integrate::integrate_single_object;
use super::island::{merge_tracks, solve_island, with_motions, Island, StepOutcome, NO_INDEX};
use super::joint::Runtime;
use super::motion::{Motion, MOTION_FIXED};
use super::narrowphase::{self, AgentEntry, CollisionBody, GroupFilter, Narrowphase, OPENING_LEVEL_LAYER_TABLE};
use super::penetrations::{box_query, capsule_query, sphere_query, BoxQuery, BoxQueryAnswer, CapsuleQuery};
use super::phantom::{AabbPhantom, CachingShapePhantom, WorldPhantom};
use super::body::IDENTITY_TRANSFORM;
use super::raycast::{aabb_phantom_cast_ray, body_box_cast, game_ray, object_cast, object_cast_filter, phantom_link_transform, transform_matrix, world_cast_ray, Collidable, GameRay, GameRayHit, ObjectRayHit, PhantomRayCast, WorldRayCastInput, WorldRayHitCollector, NO_KEY};
use super::shape::{motion_transform, RootShape, Transform, Vec4};
use super::slab::Slab;
use super::sort::hoare_quicksort;
use super::world::{Step, World};
use super::x87::{ld, st};

/// `world + 0xE0` as the world constructor leaves it (`or edi, -1` at `0x8D8DBC`, stored at
/// `0x8D8DBF`); each add increments it first, so the first body added has uid 0.
pub const UID_BEFORE_THE_FIRST_ADD: u32 = 0xFFFF_FFFF;
/// `f64 [0xBEA940]` = 0.5: the batch add's half tolerance, f32(tolerance·0.5) (`0x8DA61D`–`0x8DA630`).
const HALF: f64 = 0.5;
/// The integrate job keeps the header's deactivation flag only when the integrators answer more than
/// this (`0x900425`–`0x90042A`: `[hdr + 8]` = 0 unless r > 5, signed).
const DEACTIVATION_FRAMES: i32 = 5;
/// `f32 [0xBEAB40]`: the energy maxima `FUN_008DD660` writes (`0x8DD6E8`).
const ENERGY_MAXIMUM_BITS: u32 = 0x7F7F_FFEE;
/// The activation argument that puts a body's new island in the active array (`0x247EFBA`: the
/// compare with 1).
pub const ACTIVATE: u32 = 1;
/// The activation argument every game add passes (`islands_followup.md` §5.1).
pub const DO_NOT_ACTIVATE: u32 = 0;

static ADD_REFUSED: std::sync::Once = std::sync::Once::new();
static REMOVE_REFUSED: std::sync::Once = std::sync::Once::new();

/// One line the first time a call cannot be done: the joint is left out and the world goes on.
fn say_once(once: &std::sync::Once, what: impl FnOnce() -> String) {
    once.call_once(|| eprintln!("[havok] {}", what()));
}

/// The dirty-island comparator `0x6B1C40(out, a, b)` on two slots of the dirty list, each the uid of
/// its island's first entity or `None` for a null slot: b null answers false, a null answers true,
/// else uid(a) < uid(b), unsigned.
pub(crate) fn dirty_less(a: Option<u32>, b: Option<u32>) -> bool {
    match (a, b) {
        (_, None) => false,
        (None, Some(_)) => true,
        (Some(x), Some(y)) => x < y,
    }
}

/// Where `FUN_008E1030` inserts a master record of key `key` (priority, uid of A, uid of B) in a
/// list of `keys`: before the first record whose key is greater, so after its equals
/// (`0x8E117D`–`0x8E120E`).
pub(crate) fn master_position<K: PartialOrd>(keys: impl Iterator<Item = K>, key: &K) -> usize {
    let mut n = 0;
    for k in keys {
        if k > *key {
            return n;
        }
        n += 1;
    }
    n
}

/// The listeners on an entity (`[entity + 0xCC]`: the game's link, in both of its arrays).
pub trait EntityListener {
    /// The entity-added callback (`FUN_008F4930`, from the end of both adds, the world locked).
    fn entity_added(&mut self, world: &mut HavokWorld, entity: usize);
    /// The entity-removed callback (`FUN_008F49E0` `0x8F49EF`, the world locked).
    fn entity_removed(&mut self, world: &mut HavokWorld, entity: usize);
    /// The island-activated callback for one of its entities (`FUN_008EA8E0`, the world locked).
    fn entity_activated(&mut self, world: &mut HavokWorld, entity: usize);
    /// The island-deactivated callback for one of its entities (`FUN_008EAA90`, after the island's
    /// bodies were frozen and stopped, the world locked).
    fn entity_deactivated(&mut self, world: &mut HavokWorld, entity: usize);
}

/// An entity listener array with no entry.
pub struct NoListener;

impl EntityListener for NoListener {
    fn entity_added(&mut self, _world: &mut HavokWorld, _entity: usize) {}
    fn entity_removed(&mut self, _world: &mut HavokWorld, _entity: usize) {}
    fn entity_activated(&mut self, _world: &mut HavokWorld, _entity: usize) {}
    fn entity_deactivated(&mut self, _world: &mut HavokWorld, _entity: usize) {}
}

/// An action as the world holds it: its entities (the action's `vtbl[+0x10]`), its world (`+0x08`)
/// and its island (`+0x0C`). What the action does is its owner's ([`HavokWorld::step`]'s caller
/// applies it).
#[derive(Clone, Debug, PartialEq)]
pub struct Action {
    pub entities: Vec<usize>,
    pub(crate) in_world: bool,
    pub(crate) island: Option<usize>,
    pub(crate) references: u16,
}

impl Action {
    /// `+0x0C`: the island the action is in.
    pub fn island(&self) -> Option<usize> {
        self.island
    }

    /// `+0x08`: whether the action is in the world.
    pub fn in_world(&self) -> bool {
        self.in_world
    }
}

/// A pending operation (`world + 0x7C`'s 0x14-byte record), by its type byte.
#[derive(Clone, Debug, PartialEq)]
enum Operation {
    /// 1: `FUN_008D65A0`'s locked branch (`0x8D65A6`).
    AddEntity { entity: usize, activation: u32 },
    /// 2: `FUN_008D75D0`'s (`0x8D75D6`).
    RemoveEntity { entity: usize },
    /// 6: `FUN_008DA450`'s (`0x8DA46C`), with its copy of the entity array.
    AddEntityBatch { entities: Vec<usize>, activation: u32 },
    /// 8: `FUN_008DBFC0`'s (`0x8DBFDD`).
    AddConstraint { joint: usize },
    /// 9: `FUN_008DC110`'s (`0x8DC12A`).
    RemoveConstraint { joint: usize },
    /// 8 and 9 for a chain instance ([`HavokWorld::add_chain`], [`HavokWorld::remove_chain`]).
    AddChain { chain: usize },
    RemoveChain { chain: usize },
    /// 0x0A: `FUN_008DAE30`'s (`0x8DAE39`).
    AddAction { action: usize },
    /// 0x0C: `FUN_006B1200`'s (`0x32B0026`).
    MergeIslands { a: usize, b: usize },
    /// 0x20: the wrapper `0x8DDAC0`'s.
    ActivateEntity { entity: usize },
    /// 0x21: the wrapper `0x8DD720`'s.
    DeactivateEntity { entity: usize },
    /// 0x0D: `FUN_008D7760`'s (`0x8D7781`).
    AddPhantom { phantom: usize },
    /// 0x0E: `FUN_008D66D0`'s (`0x8D66F1`).
    RemovePhantom { phantom: usize },
    /// 0x11: the AABB set `FUN_008FA060`'s (`0x8FA08A`), with its copy of the box.
    SetPhantomAabb { phantom: usize, aabb: FloatAabb },
    /// 0x13: updateCollisionFilterOnPhantom `0x8D9DA0`'s (`0x8D9DC4`), with its mode byte (`+8`).
    UpdateFilterOnPhantom { phantom: usize, update_shape_collection_filter: bool },
    /// 0x12: updateCollisionFilterOnEntity `0x8D9FE0`'s (`0x8DA01A`), with its mode (`+8`) and collection (`+9`) bytes.
    UpdateFilterOnEntity { entity: usize, full_check: bool, update_shape_collection_filter: bool },
    /// 0x14: updateCollisionFilterOnWorld `0x8DBC46`'s (`0x8DBC6B`), with its two argument bytes (`+1`, `+2`, read at
    /// `0x8F90D5`, `0x8F90DB`). The record names no object, so no reference is taken.
    UpdateFilterOnWorld { scan_tracks: bool, collection: u8 },
    /// 4: setMotionType `0x8D50D0`'s (`0x8D50E3`–`0x8D510A`), with its three argument bytes (`+8` the type, `+9` the
    /// activation, `+0xA` the filter update's mode, here `full_check`, read at `0x8F8BDC`–`0x8F8BEA`).
    SetMotionType { entity: usize, motion_type: u8, activation: u32, full_check: bool },
    /// 0x15: the update after a move `0x8D5AA0`'s (`0x8D5ABB`–`0x8D5ACD`).
    EntityMoved { entity: usize },
    /// 0x17: setPositionAndRotation `0x8D5C30`'s (`0x8D5C46`–`0x8D5CAD`), with its copies of the two vectors.
    SetPositionAndRotation { entity: usize, position: Vec4, rotation: Vec4 },
}

/// The task header of one island's integrate job (`FUN_009001B0` `0x900261`–`0x9002C9`), which its
/// broadphase job reads.
#[derive(Clone, Debug, PartialEq)]
pub struct TaskHeader {
    /// The job's island.
    pub island: usize,
    /// `+0x08`: 1 from the job's start, 0 once the integrators answer 5 or less.
    pub may_deactivate: bool,
    /// `+0x5C`: the islands the job's split made.
    pub new_islands: Vec<usize>,
}

/// The Havok world.
pub struct HavokWorld {
    /// The clock, gravity and solver info.
    pub world: World,
    /// The rigid bodies and contact managers.
    pub entities: Entities,
    /// The collidables, the collision input (`+0x6C`) and the filter (`+0x70`).
    pub narrowphase: Narrowphase,
    pub(crate) islands: Slab<Island>,
    /// `+0x20` the fixed island.
    pub(crate) fixed_island: usize,
    /// `+0x28` the active islands, `+0x34` the inactive ones, `+0x40` the dirty ones (a slot is nulled
    /// when its island is merged away or deleted).
    pub(crate) active: Vec<usize>,
    pub(crate) inactive: Vec<usize>,
    pub(crate) dirty: Vec<Option<usize>>,
    /// `+0x54`.
    broadphase: Broadphase<BroadphaseHandle>,
    /// The phantoms by handle, each with its reference count (`+4`/`+6`).
    pub(crate) phantoms: Slab<WorldPhantom>,
    /// `+0xE4` the phantoms in the world, in add order (a removal swaps the last one in).
    pub(crate) world_phantoms: Vec<usize>,
    /// `+0xE0` lastEntityUid.
    last_entity_uid: u32,
    /// `+0x84` criticalOperationsLockCount.
    lock_count: i32,
    /// `+0x88` criticalOperationsLockCountForPhantoms: 0 from the constructor, −1 around stepBegin's
    /// action pass (`0x8F74F2` / `0x8F7503`, `world + 0xA0` set), added to `+0x84` by the phantom
    /// operations' lock test.
    phantom_lock_count: i32,
    /// `+0x80` pendingOperationsCount.
    pending_count: i32,
    /// `+0x8C`: the byte that holds the pending operations back while the world runs one operation that locks
    /// the world several times (`0x8DBC83` sets it, `0x8DBD8A` clears it); an unlock that reaches lock count 0 runs
    /// the queue only while it is clear (`0x8DBD82`–`0x8DBD9F`).
    operations_held: bool,
    /// `+0xB8` wantSimulationIslands, 1 in the captured worlds. With it clear the add-to-island `0x6AF9A0` puts a body
    /// that is not fixed into the first active island (`0x247EFAB`, `0x247F131`) and the removal `0x6AFD40` deletes no
    /// emptied island (`0x6AFD6C`).
    want_simulation_islands: bool,
    /// `+0x7C`: the queue's operations, its deferred merges and its defer flag (`Q + 0x1C`).
    operations: Vec<Operation>,
    deferred_merges: Vec<(usize, usize)>,
    defer_merges: bool,
    /// Simulation `+0x68`: set from stepBegin to the finish.
    stepping: bool,
    /// Simulation `+0x6C` and `+0xA8`: the pairs of two non-fixed bodies in different islands that
    /// the broadphase reported during the step.
    deferred_adds: Vec<(usize, usize)>,
    deferred_removes: Vec<(usize, usize)>,
    /// Simulation `+0xF4`: the active array's size at stepBegin.
    active_at_step_begin: usize,
    pub(crate) actions: Slab<Action>,
    /// The removals the character proxies have not heard yet, in the order they happened: the proxy's listener id and
    /// the body or phantom that was removed ([`HavokWorld::take_proxy_removals`]). The exe calls the proxy's
    /// entity-removed or phantom-removed callback inside the removal; the port's proxy is its actor's, which the world
    /// does not hold, so the callback's work on the proxy is done the next time the proxy reads its manifold.
    proxy_removals: Vec<(u32, BroadphaseHandle)>,
}

impl Default for HavokWorld {
    /// The opening level's world ([`World::default`]) with an empty broadphase over the captured world
    /// AABB ([`Broadphase::opening_level`]), its collision input, quality inputs and filter
    /// ([`CollisionInput::opening_level`], [`QualityInputs::opening_level`],
    /// [`OPENING_LEVEL_LAYER_TABLE`]).
    fn default() -> HavokWorld {
        HavokWorld::new(World::default(), CollisionInput::opening_level(), QualityInputs::opening_level(), GroupFilter { layer_table: OPENING_LEVEL_LAYER_TABLE }, Broadphase::opening_level())
    }
}

impl HavokWorld {
    /// A world with no entity: the fixed island (`world + 0x20`, its `+0x20` 0xFFFF), no other
    /// island, an unlocked world with an empty queue.
    pub fn new(world: World, input: CollisionInput, quality_inputs: QualityInputs, filter: GroupFilter, broadphase: Broadphase<BroadphaseHandle>) -> HavokWorld {
        let mut islands = Slab::default();
        let fixed_island = islands.insert(Island::new());
        HavokWorld {
            world,
            entities: Entities::default(),
            narrowphase: Narrowphase::new(input, quality_inputs, filter),
            islands,
            fixed_island,
            active: Vec::new(),
            inactive: Vec::new(),
            dirty: Vec::new(),
            broadphase,
            phantoms: Slab::default(),
            world_phantoms: Vec::new(),
            last_entity_uid: UID_BEFORE_THE_FIRST_ADD,
            lock_count: 0,
            phantom_lock_count: 0,
            pending_count: 0,
            operations_held: false,
            want_simulation_islands: true,
            operations: Vec::new(),
            deferred_merges: Vec::new(),
            defer_merges: false,
            stepping: false,
            deferred_adds: Vec::new(),
            deferred_removes: Vec::new(),
            active_at_step_begin: 0,
            actions: Slab::default(),
            proxy_removals: Vec::new(),
        }
    }

    /// The island of handle `island`.
    pub fn island(&self, island: usize) -> &Island {
        &self.islands[island]
    }

    /// `+0x28`: the active islands' handles, in array order.
    pub fn active_islands(&self) -> &[usize] {
        &self.active
    }

    /// `+0x34`: the inactive islands' handles, in array order.
    pub fn inactive_islands(&self) -> &[usize] {
        &self.inactive
    }

    /// `+0x40`: the dirty islands' handles, in array order; `None` is a nulled slot.
    pub fn dirty_islands(&self) -> &[Option<usize>] {
        &self.dirty
    }

    /// `+0x20`: the fixed island's handle.
    pub fn fixed_island(&self) -> usize {
        self.fixed_island
    }

    /// `+0x54`.
    pub fn broadphase(&self) -> &Broadphase<BroadphaseHandle> {
        &self.broadphase
    }

    /// `+0x84` ≠ 0.
    pub fn is_locked(&self) -> bool {
        self.lock_count != 0
    }

    /// `+0x80`.
    pub fn pending_operations(&self) -> i32 {
        self.pending_count
    }

    /// The motion of entity `e`.
    pub fn motion(&self, e: usize) -> &Motion {
        &self.entities.bodies[e].motion
    }

    /// The motion of entity `e`, to write.
    pub fn motion_mut(&mut self, e: usize) -> &mut Motion {
        &mut self.entities.bodies[e].motion
    }

    /// The action of handle `action`.
    pub fn action(&self, action: usize) -> &Action {
        &self.actions[action]
    }

    /// The track that holds the agent entry of entities (`a`, `b`): `FUN_008EB3E0`'s choice
    /// (`0x8EB405`–`0x8EB433`).
    pub fn track_of(&self, a: usize, b: usize) -> &[AgentEntry] {
        let id = self.narrowphase.find_entry(a, b).unwrap_or_else(|| panic!("no agent entry for entities ({a}, {b})"));
        &self.islands[self.entry_island(id, a, b)].track
    }

    // ---- entities ------------------------------------------------------------------------------

    /// A rigid body outside the world (the entity constructor's result: no island, an invalid
    /// bounding-volume record, the maker's one reference): `body` with the collidable of `shape`,
    /// `collision_filter_info` and `quality_type`. Its handle. `shape` is `None` for a null shape: such a body
    /// goes into the world without going into the broadphase ([`Self::add_entity`], [`Self::add_entities`],
    /// [`Self::remove_entity`]).
    pub fn create_entity(&mut self, body: RigidBody, shape: impl Into<Option<RootShape>>, collision_filter_info: u32, quality_type: u16) -> usize {
        let e = self.entities.add_body(body);
        self.narrowphase.add_body(CollisionBody::new(e, shape, collision_filter_info, quality_type));
        e
    }

    /// addReference (`FUN_008DC740`): the entity's count rises.
    pub fn add_reference(&mut self, e: usize) {
        self.entities.bodies[e].references += 1;
    }

    /// removeReference (`0x8DC750`, `0x8F84B0` = `jmp 0x4D6946`, whose `cmp word [ecx+4], 0` falls into the body
    /// `0x8F84B5`): the u16 count at `+6` drops by one and wraps (`add word [ecx+6], -1`), and at 0 the entity is
    /// deleted (vtable slot 0 with 1). The exe's skip of an object whose `+4` is 0 (a statically allocated one) has no
    /// counterpart: every entity here is counted.
    pub fn release_entity(&mut self, e: usize) {
        let body = &mut self.entities.bodies[e];
        body.references = body.references.wrapping_sub(1);
        if body.references == 0 {
            if body.in_world {
                panic!("entity {e} lost its last reference while it is in the world");
            }
            self.entities.bodies.remove(e);
            self.narrowphase.remove_body(e);
        }
    }

    fn fixed(&self, e: usize) -> bool {
        self.entities.bodies[e].is_fixed()
    }

    fn island_of(&self, e: usize) -> usize {
        self.entities.bodies[e].island.unwrap_or_else(|| panic!("entity {e} is in no island"))
    }

    // ---- the lock and the pending operations ---------------------------------------------------

    /// The unlock every world operation ends with (45 sites of one form, `pending_operations.md`
    /// §3.2): `[world + 0x84] −= 1`; at 0 with operations pending, `FUN_008D6370`:
    /// `[world + 0x80]` = 0 (`0x4FF5FE`), then the executor.
    fn unlock(&mut self, l: &mut dyn EntityListener) {
        self.lock_count -= 1;
        if self.lock_count == 0 && !self.operations_held {
            self.run_pending(l);
        }
    }

    /// `0x8D6370` behind its test `[world + 0x80] != 0` (`0x8DBD94`): the count cleared (`0x4FF5FE`), then the executor.
    fn run_pending(&mut self, l: &mut dyn EntityListener) {
        if self.pending_count != 0 {
            self.pending_count = 0;
            self.execute(l);
        }
    }

    /// `0x8D6390(rec)` (`mov ecx,[ecx+0x7C]; jmp 0x8F8530`, the world's queue form) and `0x8F8530(Q; rec)`: the record appended, `[world + 0x80] += 1`, a reference taken on each
    /// object it names; a merge queued while the defer flag is set goes to the deferred list
    /// (`0x8F86AB`–`0x8F86FA`; its count stays).
    fn queue(&mut self, op: Operation) {
        self.pending_count += 1;
        match &op {
            Operation::AddEntity { entity, .. } | Operation::RemoveEntity { entity } | Operation::ActivateEntity { entity } | Operation::DeactivateEntity { entity } | Operation::UpdateFilterOnEntity { entity, .. } | Operation::SetMotionType { entity, .. } | Operation::EntityMoved { entity } | Operation::SetPositionAndRotation { entity, .. } => {
                self.entities.bodies[*entity].references += 1
            }
            Operation::AddEntityBatch { entities, .. } => {
                for &e in entities {
                    self.entities.bodies[e].references += 1;
                }
            }
            Operation::AddConstraint { joint } | Operation::RemoveConstraint { joint } => self.entities.joints[*joint].references += 1,
            Operation::AddChain { chain } | Operation::RemoveChain { chain } => self.entities.chains[*chain].references += 1,
            Operation::AddAction { action } => self.actions[*action].references += 1,
            Operation::AddPhantom { phantom } | Operation::RemovePhantom { phantom } | Operation::SetPhantomAabb { phantom, .. } | Operation::UpdateFilterOnPhantom { phantom, .. } => *self.phantoms[*phantom].references_mut() += 1,
            Operation::UpdateFilterOnWorld { .. } => {}
            Operation::MergeIslands { a, b } => {
                self.entities.bodies[*a].references += 1;
                self.entities.bodies[*b].references += 1;
                if self.defer_merges {
                    self.deferred_merges.push((*a, *b));
                    return;
                }
            }
        }
        self.operations.push(op);
    }

    /// The comparator `0x8F84D0` of the deferred merges: (index of A's island, index of B's island)
    /// lexicographic, each the u16 `+0x20` of the island the entity is in when the flush runs. An
    /// entity that left its island is a hard error: the exe reads `+0x20` of a null island.
    fn merge_key(&self, m: (usize, usize)) -> (u16, u16) {
        let idx = |e: usize| {
            let i = self.entities.bodies[e].island.unwrap_or_else(|| panic!("0x8F84D0: entity {e} of a deferred island merge is in no island"));
            self.islands[i].storage_index
        };
        (idx(m.0), idx(m.1))
    }

    /// The executor `FUN_008F8AF0(Q)`: the deferred merges first, sorted by the quicksort `0x93FBF0`
    /// with `0x8F84D0` when there are several (`0x8F8AFD`–`0x8F8B36`); then the queue, taken whole,
    /// in order; after every record whatever was queued meanwhile runs before the next
    /// (`0x8F93BE`). It does not lock the world: each case is the world's own call.
    fn execute(&mut self, l: &mut dyn EntityListener) {
        let mut deferred = std::mem::take(&mut self.deferred_merges);
        if deferred.len() > 1 {
            let keys: Vec<((usize, usize), (u16, u16))> = deferred.iter().map(|&m| (m, self.merge_key(m))).collect();
            let mut keyed = keys;
            let hi = keyed.len() as i32 - 1;
            hoare_quicksort(&mut keyed, &|x: &((usize, usize), (u16, u16)), y: &((usize, usize), (u16, u16))| x.1 < y.1, 0, hi);
            deferred = keyed.into_iter().map(|(m, _)| m).collect();
        }
        let mut local: Vec<Operation> = deferred.into_iter().map(|(a, b)| Operation::MergeIslands { a, b }).collect();
        local.append(&mut self.operations);
        for op in local {
            match op {
                // Case 1 (`0x8F8B92`).
                Operation::AddEntity { entity, activation } => {
                    if !self.entities.bodies[entity].in_world {
                        self.add_entity(entity, activation, l);
                    }
                    self.release_entity(entity);
                }
                // Case 2 (`0x8F8BB7`).
                Operation::RemoveEntity { entity } => {
                    if self.entities.bodies[entity].in_world {
                        self.remove_entity(entity, l);
                    }
                    self.release_entity(entity);
                }
                // Case 6 (`0x8F8C49`). The exe tests no entity; one that is in the world by then
                // would be added a second time, which is refused here.
                Operation::AddEntityBatch { entities, activation } => {
                    if let Some(&e) = entities.iter().find(|&&e| self.entities.bodies[e].in_world) {
                        panic!("FUN_008F8AF0 0x8F8C49: the queued batch add holds entity {e}, which is in the world by the time the queue runs; the exe adds it a second time");
                    }
                    self.add_entities(&entities, activation, l);
                    for e in entities {
                        self.release_entity(e);
                    }
                }
                // Case 8 (`0x8F8D45`): only a joint outside the world whose bodies are both in it.
                Operation::AddConstraint { joint } => {
                    let j = &self.entities.joints[joint];
                    if j.island.is_none() && [j.body_a, j.body_b].iter().all(|&e| self.entities.bodies[e].in_world) {
                        self.add_joint(joint, l);
                    }
                    self.release_joint(joint);
                }
                // Case 9 (`0x8F8D76`): only a joint in the world.
                Operation::RemoveConstraint { joint } => {
                    if self.entities.joints[joint].island.is_some() {
                        self.remove_joint(joint, l);
                    }
                    self.release_joint(joint);
                }
                // Cases 8 and 9 for a chain, under the same tests (its entities A and B).
                Operation::AddChain { chain } => {
                    let c = &self.entities.chains[chain];
                    if c.island.is_none() && c.entities[..2].iter().all(|&e| self.entities.bodies[e].in_world) {
                        self.add_chain(chain, l);
                    }
                    self.release_chain(chain);
                }
                Operation::RemoveChain { chain } => {
                    if self.entities.chains[chain].island.is_some() {
                        self.remove_chain(chain, l);
                    }
                    self.release_chain(chain);
                }
                // Case 0x0A (`0x8F8DBE`): only an action outside the world whose entities are all in it.
                Operation::AddAction { action } => {
                    if !self.actions[action].in_world && self.actions[action].entities.iter().all(|&e| self.entities.bodies[e].in_world) {
                        self.add_action(action, l);
                    }
                    self.release_action(action);
                }
                // Case 0x0C (`0x8F8E75`).
                Operation::MergeIslands { a, b } => {
                    let (ba, bb) = (&self.entities.bodies[a], &self.entities.bodies[b]);
                    if ba.in_world && bb.in_world && !ba.is_fixed() && !bb.is_fixed() && ba.island != bb.island {
                        self.merge_request(a, b, l);
                    }
                    self.release_entity(a);
                    self.release_entity(b);
                }
                // Case 0x20 (`0x8F92E4`): no world test.
                Operation::ActivateEntity { entity } => {
                    self.activate(entity);
                    self.release_entity(entity);
                }
                // Case 0x21 (`0x8F92FB`).
                Operation::DeactivateEntity { entity } => {
                    if self.entities.bodies[entity].in_world {
                        self.deactivate_entity(entity);
                    }
                    self.release_entity(entity);
                }
                // Case 0x0D (`0x8F8ECD`): only a phantom in no world.
                Operation::AddPhantom { phantom } => {
                    if !self.phantoms[phantom].in_world() {
                        self.add_phantom(phantom, l);
                    }
                    self.release_phantom(phantom);
                }
                // Case 0x0E (`0x8F8EEE`): only a phantom in this world.
                Operation::RemovePhantom { phantom } => {
                    if self.phantoms[phantom].in_world() {
                        self.remove_phantom(phantom, l);
                    }
                    self.release_phantom(phantom);
                }
                // Case 0x11 (`0x8F9029`): the AABB set again, for a phantom still in this world.
                Operation::SetPhantomAabb { phantom, aabb } => {
                    if self.phantoms[phantom].in_world() {
                        self.set_phantom_aabb(phantom, &aabb, l);
                    }
                    self.release_phantom(phantom);
                }
                // Case 0x13 (`0x8F90B0`): the filter update again, for a phantom still in this world
                // (`0x8F90B8` compares its `+8` with the world), with the record's mode byte `+8`.
                Operation::UpdateFilterOnPhantom { phantom, update_shape_collection_filter } => {
                    if self.phantoms[phantom].in_world() {
                        self.update_collision_filter_on_phantom(phantom, update_shape_collection_filter, l);
                    }
                    self.release_phantom(phantom);
                }
                // Case 0x12 (`0x8F9086`): for an entity still in this world, with the record's bytes `+8`, `+9`.
                Operation::UpdateFilterOnEntity { entity, full_check, update_shape_collection_filter } => {
                    if self.entities.bodies[entity].in_world {
                        self.update_collision_filter_on_entity(entity, full_check, update_shape_collection_filter, l);
                    }
                    self.release_entity(entity);
                }
                // Case 0x14 (`0x8F90D5`): the world update again, with the record's two bytes.
                Operation::UpdateFilterOnWorld { scan_tracks, collection } => self.update_collision_filter_on_world(scan_tracks, collection, l),
                // Case 4 (`0x8F8BDC`–`0x8F8BFD`): setMotionType again, with the record's three bytes and no test of its
                // own (`0x8D50D0` takes the no-world path for an entity that has left).
                Operation::SetMotionType { entity, motion_type, activation, full_check } => {
                    self.set_motion_type(entity, motion_type, activation, full_check, l);
                    self.release_entity(entity);
                }
                // Case 0x15 (`0x8F90EE`): `0x8D5AA0` again.
                Operation::EntityMoved { entity } => {
                    self.entity_moved(entity, l);
                    self.release_entity(entity);
                }
                // Case 0x17 (`0x8F9109`): `0x8D5BD0` with the record's two vectors.
                Operation::SetPositionAndRotation { entity, position, rotation } => {
                    self.motion_mut(entity).set_position_and_rotation(position, rotation);
                    self.entity_moved(entity, l);
                    self.release_entity(entity);
                }
            }
            if !self.operations.is_empty() {
                self.execute(l);
            }
        }
    }

    // ---- adds ----------------------------------------------------------------------------------

    /// The add-to-island `0x6AF9A0(world, entity, activation)` (moved code `0x247EF60`–`0x247F163`):
    /// the entity's world set; a fixed body (motion type 7) joins the fixed island; with `+0xB8` clear any
    /// other joins `active[0]`, whatever `activation` says (`0x247F131`–`0x247F15B`; the exe reads that slot
    /// without testing the count, and the port makes the island below when the array is empty); else it gets a
    /// new island, in the active array when `activation` is 1 and else in the inactive one, its
    /// place bits and mark both that choice (`0x247F09A`–`0x247F0B3`), its `+0x20` the array's size
    /// and its `+0x24` the low byte of the entity's uid (`0x247F153`).
    ///
    /// The search of the last ten active islands for a sparse one to join (`0x247EFD4`–`0x247F03D`)
    /// tests max(constraints + 3, entities + 1) < `world + 0xA4`, which is 1: it never holds.
    pub fn add_entity_to_island(&mut self, e: usize, activation: u32) {
        self.entities.bodies[e].in_world = true;
        if self.fixed(e) {
            let f = self.fixed_island;
            self.islands[f].add_entity(f, &mut self.entities, e);
            return;
        }
        if !self.want_simulation_islands {
            if let Some(&first) = self.active.first() {
                self.islands[first].add_entity(first, &mut self.entities, e);
                self.islands[first].split_counter = self.entities.bodies[e].uid as u8;
                return;
            }
        }
        let want = u8::from(activation == ACTIVATE);
        let mut isl = Island::new();
        isl.flags26 = (isl.flags26 & 0xF0) | (want << 2) | want;
        let arr = if want != 0 { &mut self.active } else { &mut self.inactive };
        isl.storage_index = u16::try_from(arr.len()).unwrap_or_else(|_| panic!("0x247F0B6: {} islands do not fit the u16 island +0x20", arr.len()));
        let h = self.islands.insert(isl);
        arr.push(h);
        self.islands[h].add_entity(h, &mut self.entities, e);
        self.islands[h].split_counter = self.entities.bodies[e].uid as u8;
    }

    /// The single add `FUN_008D65A0(world, entity, activation)`. With the world locked it is queued
    /// (operation 1) and answers false. Else: `FUN_008DD7D0` (the child-AABB array and the invalid
    /// record), the motion state's time words to +0.0 (`FUN_00896A20`), both inactive counts to 0,
    /// uid = ++`world + 0xE0`, the world's reference, the island ([`Self::add_entity_to_island`]), the
    /// select-flag stamp `FUN_006AF2D0`; then with the world locked `FUN_006AF720` (`FUN_008EF520`
    /// with the world's collision input, the broadphase's single add of the unexpanded record,
    /// addPairs) and the entity-added listeners; the unlock, where the merges the pairs asked for
    /// run. `FUN_006AF720` does nothing for a body without a shape (`0x6AF73A`): no record, no broadphase
    /// add, no pair; the listeners still run.
    pub fn add_entity(&mut self, e: usize, activation: u32, l: &mut dyn EntityListener) -> bool {
        if self.lock_count != 0 {
            self.queue(Operation::AddEntity { entity: e, activation });
            return false;
        }
        if self.entities.bodies[e].in_world {
            panic!("FUN_008D65A0: entity {e} is already in the world");
        }
        self.reset_bounding_volume(e);
        let body = &mut self.entities.bodies[e];
        set_time_words(&mut body.motion, 0.0, 0.0);
        body.motion.deactivation_num_inactive_frames = [0, 0];
        self.last_entity_uid = self.last_entity_uid.wrapping_add(1);
        body.uid = self.last_entity_uid;
        body.references += 1;
        self.add_entity_to_island(e, activation);
        stamp_world_select_flags(&mut self.entities.bodies[e].motion, &self.world.solver_info);
        self.lock_count += 1;
        if self.has_shape(e) {
            let motion = self.entities.bodies[e].motion.clone();
            self.narrowphase.update_aabb(e, &motion);
            let record = self.narrowphase.body(e).entity_aabb.unwrap_or_else(|| panic!("FUN_008EF520 wrote no record for entity {e}"));
            let pairs = self.broadphase.add(BroadphaseHandle::Entity(e), &record.unexpanded());
            self.add_pairs(&pairs, l);
        }
        l.entity_added(self, e);
        self.unlock(l);
        true
    }

    /// The batch add `FUN_008DA450(world; entities, n, activation)`. With the world locked it is
    /// queued (operation 6) and answers false. Else, under the lock: one new island for every
    /// non-fixed body of the batch, flagged for a split check, in the active array when `activation`
    /// is 1 and else in the inactive one with place bits and mark 0 (`0x8DA570`–`0x8DA5E0`); per
    /// entity in order its uid, the world's reference, the time words, the inactive counts, its
    /// world, the select-flag stamp, its island (the fixed island for motion type 7), its shape's
    /// getAabb at the motion state's transform with f32(tolerance·0.5) for the broadphase,
    /// `FUN_008DD7D0`, and the invalid bounding-volume record (`0x8DA78C`, `0x8DA793`); the island's
    /// `+0x24` the low byte of its first entity's uid and its push (an island that got no entity is
    /// deleted); the broadphase's batch add and addPairs; the entity-added listeners of every entity
    /// in order; the unlock. An entity without a shape takes no getAabb, no place in the broadphase's batch
    /// and no `FUN_008DD7D0` (`0x8DA736`); its record is still invalidated and the batch add is made with
    /// whatever is left, also with none.
    pub fn add_entities(&mut self, entities: &[usize], activation: u32, l: &mut dyn EntityListener) -> bool {
        if self.lock_count != 0 {
            self.queue(Operation::AddEntityBatch { entities: entities.to_vec(), activation });
            return false;
        }
        if let Some(&e) = entities.iter().find(|&&e| self.entities.bodies[e].in_world) {
            panic!("FUN_008DA450: entity {e} is already in the world");
        }
        self.lock_count += 1;
        let active = activation == ACTIVATE;
        let mut isl = Island::new();
        isl.request_split();
        if active {
            isl.flags26 = (isl.flags26 & !0xA) | 5;
            isl.storage_index = self.active.len() as u16;
        } else {
            isl.flags26 &= 0xF0;
            isl.storage_index = self.inactive.len() as u16;
        }
        let g = self.islands.insert(isl);
        let half_tol = st(ld(self.narrowphase.input.tolerance) * HALF);
        let mut objects = Vec::with_capacity(entities.len());
        let mut any = false;
        for &e in entities {
            self.last_entity_uid = self.last_entity_uid.wrapping_add(1);
            let body = &mut self.entities.bodies[e];
            body.uid = self.last_entity_uid;
            body.references += 1;
            set_time_words(&mut body.motion, 0.0, 0.0);
            body.motion.deactivation_num_inactive_frames = [0, 0];
            body.in_world = true;
            stamp_world_select_flags(&mut body.motion, &self.world.solver_info);
            if self.fixed(e) {
                let f = self.fixed_island;
                self.islands[f].add_entity(f, &mut self.entities, e);
            } else {
                self.islands[g].add_entity(g, &mut self.entities, e);
                any = true;
            }
            if let Some(shape) = &self.narrowphase.body(e).shape {
                let aabb = shape.get_aabb(&motion_transform(&self.entities.bodies[e].motion), half_tol);
                objects.push((BroadphaseHandle::Entity(e), FloatAabb { min: aabb.min, max: aabb.max }));
            }
            self.reset_bounding_volume(e);
        }
        if any {
            let first = self.islands[g].entities[0];
            self.islands[g].split_counter = self.entities.bodies[first].uid as u8;
            (if active { &mut self.active } else { &mut self.inactive }).push(g);
        } else {
            self.islands.remove(g);
        }
        let pairs = self.broadphase.add_batch(&objects);
        self.add_pairs(&pairs, l);
        for &e in entities {
            l.entity_added(self, e);
        }
        self.unlock(l);
        true
    }

    /// Whether entity `e`'s collidable has a shape (entity `+0x10`).
    fn has_shape(&self, e: usize) -> bool {
        self.narrowphase.body(e).shape.is_some()
    }

    /// `FUN_008DD7D0(entity; world, shape)` and the batch add's stores `0x8DA78C` / `0x8DA793`: the
    /// child-shape AABB array re-allocated (its records are `FUN_008EF520`'s to write) and the
    /// invalid bounding-volume record `[+0x30]` = 1, `[+0x40]` = 0.
    fn reset_bounding_volume(&mut self, e: usize) {
        let c = self.narrowphase.body_mut(e);
        c.child_aabbs = None;
        if let Some(record) = &mut c.entity_aabb {
            record.invalidate();
        }
    }

    // ---- pairs ---------------------------------------------------------------------------------

    /// A collidable's filter info (collidable `+0x1C`): an entity's, or a phantom's `+0x2C`.
    fn filter_info(&self, h: BroadphaseHandle) -> u32 {
        match h {
            BroadphaseHandle::Entity(e) => self.narrowphase.body(e).collision_filter_info,
            BroadphaseHandle::Phantom(p) => self.phantoms[p].collision_filter_info(),
        }
    }

    /// A collidable's shape type (its shape's `+0x0C`); `None` for a null shape (an AABB phantom's).
    fn shape_type(&self, h: BroadphaseHandle) -> Option<u8> {
        match h {
            BroadphaseHandle::Entity(e) => self.narrowphase.body(e).shape.as_ref().map(RootShape::shape_type),
            BroadphaseHandle::Phantom(p) => self.phantoms[p].shape().map(RootShape::shape_type),
        }
    }

    /// addPairs `FUN_008CD7A0` in array order: the filter's collidable test (`filter->vtbl[+4]`,
    /// `0x6AF0B0`: `FUN_006AF040` with ECX = collB's filter info and the pushed one collA's), then the
    /// dispatcher's listener `[typeA·8 + typeB]` slot `+4` (`0x8CD7DD`..`0x8CD7F6`, the types the handles'
    /// bytes `+4`): two entities the entity listener ([`Self::pair_added`]); a pair holding a phantom the
    /// phantom listener `0x8F6950`, which for side A and then side B, each that is a phantom (type byte 2,
    /// `0x8F6957`, `0x8F697F`), calls that phantom's slot 7 (`+0x1C`) with the other side's collidable
    /// ([`CachingShapePhantom::add_overlapping_collidable`], [`AabbPhantom::add_overlapping_collidable`]).
    fn add_pairs(&mut self, pairs: &[(BroadphaseHandle, BroadphaseHandle)], l: &mut dyn EntityListener) {
        for &(a, b) in pairs {
            if !self.narrowphase.filter.is_collision_enabled(self.filter_info(b), self.filter_info(a)) {
                continue;
            }
            match (a, b) {
                (BroadphaseHandle::Entity(x), BroadphaseHandle::Entity(y)) => self.pair_added(x, y, l),
                _ => {
                    for (this, other) in [(a, b), (b, a)] {
                        if let BroadphaseHandle::Phantom(p) = this {
                            let t = self.shape_type(other);
                            self.phantoms[p].add_overlapping_collidable(other, t);
                        }
                    }
                }
            }
        }
    }

    /// removePairs `FUN_008CD810` in array order, with no filter (`0x8CD822`..`0x8CD83B`), through the
    /// listener's slot `+8`: two entities the entity listener ([`Self::pair_removed`]); a pair holding a
    /// phantom `0x8F69B0`, which for side A and then side B, each that is a phantom, calls its slot 9
    /// (`+0x24`) with the other side's collidable ([`CachingShapePhantom::remove_overlapping_collidable`],
    /// [`AabbPhantom::remove_overlapping_collidable`]).
    fn remove_pairs(&mut self, pairs: &[(BroadphaseHandle, BroadphaseHandle)], l: &mut dyn EntityListener) {
        for &(a, b) in pairs {
            match (a, b) {
                (BroadphaseHandle::Entity(x), BroadphaseHandle::Entity(y)) => self.pair_removed(x, y, l),
                _ => {
                    for (this, other) in [(a, b), (b, a)] {
                        if let BroadphaseHandle::Phantom(p) = this {
                            self.phantoms[p].remove_overlapping_collidable(other);
                        }
                    }
                }
            }
        }
    }

    /// The entity listener's new overlap `FUN_008F70A0` of entities (`a`, `b`): during a step
    /// (simulation `+0x68`) a pair of two bodies of motion type other than 7 in different islands is
    /// deferred to the finish (`0x8F70C9`–`0x8F711D`); otherwise the pair's collision quality
    /// (`0x8F712D`–`0x8F7143`), and unless it is 0 the agent ([`Self::create_agent`]).
    pub fn pair_added(&mut self, a: usize, b: usize, l: &mut dyn EntityListener) {
        if self.stepping && !self.fixed(a) && !self.fixed(b) && self.entities.bodies[a].island != self.entities.bodies[b].island {
            self.deferred_adds.push((a, b));
            return;
        }
        if self.narrowphase.pair_quality(a, b) != 0 {
            self.create_agent(a, b, l);
        }
    }

    /// The entity listener's ended overlap `FUN_008F7170`: the same deferral (`0x8F7198`–`0x8F71F2`),
    /// else the pair's entry found by `FUN_00908DA0` is destroyed ([`Self::destroy_agent`]); no entry
    /// does nothing (`0x8F7206`).
    pub fn pair_removed(&mut self, a: usize, b: usize, l: &mut dyn EntityListener) {
        if self.stepping && !self.fixed(a) && !self.fixed(b) && self.entities.bodies[a].island != self.entities.bodies[b].island {
            self.deferred_removes.push((a, b));
            return;
        }
        if let Some(id) = self.narrowphase.find_entry(a, b) {
            self.destroy_agent(id, a, b, l);
        }
    }

    /// `FUN_008EB300(collA, collB, input)`: two bodies of motion type other than 7 in different
    /// islands are merged first, or the merge is queued (`FUN_006B1200` at `0x8EB33F`); the entry goes
    /// on the track of A's island, or of B's when A's is the fixed island and B's is not
    /// (`0x8EB347`–`0x8EB368`, the islands read again after the call); then the dispatch, the manager
    /// and the entry ([`Narrowphase::create_entry`]). Answers the island and the entry's place on its
    /// track.
    fn create_agent(&mut self, a: usize, b: usize, l: &mut dyn EntityListener) -> (usize, usize) {
        if !self.fixed(a) && !self.fixed(b) && self.entities.bodies[a].island != self.entities.bodies[b].island {
            self.merge_request(a, b, l);
        }
        let (ia, ib) = (self.island_of(a), self.island_of(b));
        let t = if self.islands[ia].storage_index == NO_INDEX && self.islands[ib].storage_index != NO_INDEX { ib } else { ia };
        let place = self.narrowphase.create_entry(&mut self.entities, &mut self.islands[t].track, a, b);
        (t, place)
    }

    /// The island whose track holds entry `id` of entities (`a`, `b`), as `FUN_008EB3E0` picks it:
    /// their island when they share one; the other's when one has motion type 7; else the one of the
    /// two whose track holds the entry (`0x8EB140`).
    fn entry_island(&self, id: u64, a: usize, b: usize) -> usize {
        let (ia, ib) = (self.island_of(a), self.island_of(b));
        if ia == ib {
            ia
        } else if self.fixed(a) {
            ib
        } else if self.fixed(b) {
            ia
        } else if self.islands[ia].track.iter().any(|e| e.id == id) {
            ia
        } else {
            ib
        }
    }

    /// `FUN_008EB3E0(entry)` for the entry `id` of entities (`a`, `b`): the split request on the
    /// island when both are in one (`0x8EB405`), on both islands when both bodies are non-fixed and
    /// in two (`0x8EB433`), on none when one body has motion type 7; `FUN_00909A20`
    /// ([`Narrowphase::destroy_entry`]), whose removed points' owner is the island (each call at
    /// once); then the manager's deletion (`vtbl[+0x24]` → `0x8D46E0`): a manager that still holds
    /// points takes its constraint out through `0x6B0270` (the split request on the constraint's
    /// island, then `FUN_008E0BF0`). `FUN_008EB480`, the finish's form, first drops the manager's ToI
    /// events (`0x92B480`), of which the port has none.
    fn destroy_agent(&mut self, id: u64, a: usize, b: usize, l: &mut dyn EntityListener) {
        let (ia, ib) = (self.island_of(a), self.island_of(b));
        let t = self.entry_island(id, a, b);
        if ia == ib {
            self.islands[ia].request_split();
        } else if !self.fixed(a) && !self.fixed(b) {
            self.islands[ia].request_split();
            self.islands[ib].request_split();
        }
        let manager = self.narrowphase.destroy_entry(&mut self.entities, &mut self.islands[t].track, id);
        self.play_owner_calls(l);
        if self.entities.managers[manager].atom.num_contact_points() != 0 {
            let i = self.entities.managers[manager].island.unwrap_or_else(|| panic!("0x8D46E0: contact manager {manager} holds points and is in no island"));
            self.islands[i].request_split();
            self.remove_constraint(ConstraintRef::Contact(manager));
        }
        self.entities.managers.remove(manager);
    }

    // ---- constraints ---------------------------------------------------------------------------

    /// `FUN_008E1030(world, instance)` for constraint `c`, a contact manager's or a joint: the master is the instance's entity A
    /// unless A's motion type is 7, then B (`0x8E1099`–`0x8E10D9`); two bodies of motion type other
    /// than 7 in different islands are merged first or the merge is queued (`FUN_006B1200` at
    /// `0x8E10BD`); the instance's owner is the master's island, whose `+0x1C` counts it
    /// (`0x8E10DD`–`0x8E10E6`); the record's callback request starts at 0 (`0x8E10F0`: a contact
    /// atom, type 0x16, takes neither special case) and takes the modifier chain's flags when the instance's
    /// `+0x10` is set (`0x8FB1D0`, `0x8E1140`–`0x8E1155`, [`chain_callback_flags`]); the record is inserted in the master's list
    /// before the first record whose key (priority, uid of A, uid of B, each unsigned) is greater, so
    /// after its equals (`0x8E117D`–`0x8E120E`); the slave's list gets the instance at its end and the
    /// record that index (`0x8E1383`–`0x8E13C2`). A joint's stream starts with neither type that asks for a callback
    /// (1 and 0x14, `0x8E10F1`, `0x8E1136`); its runtime is made in the master's `+0xAC` memory and zeroed
    /// (`0x8E1238`–`0x8E1381`).
    fn add_constraint(&mut self, c: ConstraintRef, l: &mut dyn EntityListener) {
        let ConstraintLink { body_a: a, body_b: b, .. } = self.entities.link(c);
        let master_is_b = self.fixed(a);
        if !master_is_b && !self.fixed(b) && self.entities.bodies[a].island != self.entities.bodies[b].island {
            self.merge_request(a, b, l);
        }
        let (master, slave) = if master_is_b { (b, a) } else { (a, b) };
        let island = self.island_of(master);
        self.islands[island].num_constraints += 1;
        let key = |w: &HavokWorld, m: ConstraintRef| {
            let x = w.entities.link(m);
            (x.priority, w.entities.bodies[x.body_a].uid, w.entities.bodies[x.body_b].uid)
        };
        let k = key(self, c);
        let pos = master_position(self.entities.bodies[master].constraints_master.iter().map(|&x| key(self, x)), &k);
        self.entities.bodies[master].constraints_master.insert(pos, c);
        let slave_index = self.entities.bodies[slave].constraints_slave.len();
        self.entities.bodies[slave].constraints_slave.push(c);
        let (owner, master_byte, index) = self.entities.link_mut(c);
        *owner = Some(island);
        *master_byte = master_is_b;
        *index = u16::try_from(slave_index).unwrap_or_else(|_| panic!("0x8E1391: {slave_index} slave constraints do not fit the u16 record +0x22"));
        match c {
            ConstraintRef::Contact(c) => {
                let m = &mut self.entities.managers[c];
                m.callback_request_flags = chain_callback_flags(&m.modifiers);
            }
            ConstraintRef::Joint(c) => self.entities.joints[c].runtime = Runtime::ZERO,
            ConstraintRef::Chain(c) => self.entities.chains[c].runtime.fill(0.0),
        }
    }

    /// `FUN_008E0BF0(instance)` for constraint `c`: the split request on its island
    /// (`0x8E0BF5`), the island's `+0x1C` less one, the owner cleared (`0x4B6586`); the slave's list
    /// loses the instance by swap-with-last, the moved instance's record taking the index
    /// (`0x8E0C43`–`0x8E0C77`); the master's list loses the record by an ordered erase
    /// (`0x8E0CC8`–`0x8E0D13`).
    fn remove_constraint(&mut self, c: ConstraintRef) {
        let m = self.entities.link(c);
        let island = m.island.unwrap_or_else(|| panic!("FUN_008E0BF0: constraint {c:?} is in no island"));
        let (master, slave) = if m.master_is_b { (m.body_b, m.body_a) } else { (m.body_a, m.body_b) };
        let k = usize::from(m.slave_index);
        self.islands[island].request_split();
        self.islands[island].num_constraints -= 1;
        let list = &mut self.entities.bodies[slave].constraints_slave;
        if list.get(k) != Some(&c) {
            panic!("FUN_008E0BF0 0x8E0C43: constraint {c:?} holds the slave index {k}, where entity {slave}'s list holds {:?}", list.get(k));
        }
        list.swap_remove(k);
        if let Some(&moved) = list.get(k) {
            *self.entities.link_mut(moved).2 = k as u16;
        }
        let list = &mut self.entities.bodies[master].constraints_master;
        let pos = list.iter().position(|&x| x == c).unwrap_or_else(|| panic!("FUN_008E0BF0 0x8E0CC8: constraint {c:?} is not in the master list of entity {master}"));
        list.remove(pos);
        *self.entities.link_mut(c).0 = None;
    }

    /// removeReference on a joint; at 0 it is deleted, with its references on its bodies.
    pub fn release_joint(&mut self, joint: usize) {
        for e in self.entities.release_joint(joint).into_iter().flatten() {
            self.release_entity(e);
        }
    }

    /// addConstraint `FUN_008DBFC0(world; instance)` for a joint outside the world, both of whose bodies are in it.
    /// With the world locked it is queued (operation 8) and answers false. Else `0x6B0210` (body `0x2488C20`) adds it
    /// under the lock as a contact constraint is added ([`Self::add_constraint`]: the two bodies share an island from then on), and the operations
    /// that queued (the island merge) run. It wakes nothing itself: an island that merges with an active one wakes.
    ///
    /// Not here: the arms for constraint data of type 0xC (`0x8DC004`, a breakable one's wrapper) and for an instance
    /// with an action (`0x8DC05F`), neither of which a joint of [`super::joint`] is; a null body, for which the exe takes
    /// the world's fixed one (`0x8E4B80`), has no handle to name it by; the constraint-added listeners
    /// (`world + 0x114`), of which the captures have none.
    pub fn add_joint(&mut self, joint: usize, l: &mut dyn EntityListener) -> bool {
        if self.lock_count != 0 {
            self.queue(Operation::AddConstraint { joint });
            return false;
        }
        let j = &self.entities.joints[joint];
        let (a, b) = (j.body_a, j.body_b);
        if j.island.is_some() || a == b || (self.fixed(a) && self.fixed(b)) || [a, b].iter().any(|&e| self.entities.bodies[e].island().is_none()) {
            say_once(&ADD_REFUSED, || format!("0x8DBFC0: joint {joint} between entities {a} and {b} is left out: it is in the world already, or its bodies are not both in it, or neither moves"));
            return false;
        }
        self.lock_count += 1;
        self.entities.joints[joint].references += 1;
        self.add_constraint(ConstraintRef::Joint(joint), l);
        self.unlock(l);
        true
    }

    /// removeConstraint `FUN_008DC110(world; result, instance)` for a joint in the world. With the world locked it is
    /// queued (operation 9) and answers false. Else `0x6B0270`: the split request on its island, then
    /// [`Self::remove_constraint`]; the world's reference dropped (`0x8E0D22`); the unlock. Nothing is woken.
    pub fn remove_joint(&mut self, joint: usize, l: &mut dyn EntityListener) -> bool {
        if self.lock_count != 0 {
            self.queue(Operation::RemoveConstraint { joint });
            return false;
        }
        if self.entities.joints[joint].island.is_none() {
            say_once(&REMOVE_REFUSED, || format!("0x8DC110: joint {joint} is in no island, so it is not taken out"));
            return false;
        }
        self.lock_count += 1;
        self.remove_constraint(ConstraintRef::Joint(joint));
        self.release_joint(joint);
        self.unlock(l);
        true
    }

    /// removeReference on a chain; at 0 it is deleted, with its references on its entities and its action.
    pub fn release_chain(&mut self, chain: usize) {
        if let Some((entities, action)) = self.entities.release_chain(chain) {
            if let Some(a) = action {
                self.release_action(a);
            }
            for e in entities {
                self.release_entity(e);
            }
        }
    }

    /// addConstraint `FUN_008DBFC0(world; instance)` for a chain instance outside the world whose entities A and B are
    /// in it: queued while the world is locked (operation 8), else added under the lock as [`Self::add_joint`] adds a
    /// joint (`0x6B0210`), then the chain's arm (`0x8DC05F`: the instance's type answer, vtable `+0x18`, is 1): its
    /// action `+0x38` over all its entities (vtable `0xB59994`, applyAction `0x8FC3B0` empty) added when it is in no
    /// world (`0x8DC067`, `0x8DAE30`), which holds them in one island; the data's slot `+0x30` (`0x8DC07F`) is not read.
    pub fn add_chain(&mut self, chain: usize, l: &mut dyn EntityListener) -> bool {
        if self.lock_count != 0 {
            self.queue(Operation::AddChain { chain });
            return false;
        }
        let c = &self.entities.chains[chain];
        let (a, b) = (c.entities[0], c.entities[1]);
        if c.island.is_some() || a == b || (self.fixed(a) && self.fixed(b)) || [a, b].iter().any(|&e| self.entities.bodies[e].island().is_none()) {
            say_once(&ADD_REFUSED, || format!("0x8DBFC0: chain {chain} between entities {a} and {b} is left out: it is in the world already, or its bodies are not both in it, or neither moves"));
            return false;
        }
        self.lock_count += 1;
        self.entities.chains[chain].references += 1;
        self.add_constraint(ConstraintRef::Chain(chain), l);
        let action = match self.entities.chains[chain].action {
            Some(a) => a,
            None => {
                let a = self.create_action(self.entities.chains[chain].entities.clone());
                self.entities.chains[chain].action = Some(a);
                a
            }
        };
        if !self.actions[action].in_world {
            self.add_action(action, l);
        }
        self.unlock(l);
        true
    }

    /// removeConstraint `FUN_008DC110` for a chain in the world, as [`Self::remove_joint`]; its action leaves the world
    /// with it (the instance's removal of its action, `0x8DAFB0`).
    pub fn remove_chain(&mut self, chain: usize, l: &mut dyn EntityListener) -> bool {
        if self.lock_count != 0 {
            self.queue(Operation::RemoveChain { chain });
            return false;
        }
        if self.entities.chains[chain].island.is_none() {
            say_once(&REMOVE_REFUSED, || format!("0x8DC110: chain {chain} is in no island, so it is not taken out"));
            return false;
        }
        self.lock_count += 1;
        self.remove_constraint(ConstraintRef::Chain(chain));
        if let Some(a) = self.entities.chains[chain].action {
            if self.actions[a].in_world {
                self.remove_action(a, l);
            }
        }
        self.release_chain(chain);
        self.unlock(l);
        true
    }

    /// Whether `action` is a chain's (its applyAction `0x8FC3B0` does nothing).
    pub fn is_chain_action(&self, action: usize) -> bool {
        self.entities.chains.iter().any(|(_, c)| c.action == Some(action))
    }

    /// The constraint owner calls recorded since the last play, each at once: the island as owner
    /// (vtable `0xB59BB8`): slot `+0x0C` `0x8EB4C0` → `FUN_006B01C0` (`FUN_008E1030`, then the
    /// constraint-added listeners of `world + 0x114`, none here), `+0x10` `0x8EB4E0` → `FUN_006B01E0`
    /// → `FUN_008E0BF0`, `+0x14` `0x8EB500` (the record's callback request, which needs the record).
    fn play_owner_calls(&mut self, l: &mut dyn EntityListener) {
        for call in std::mem::take(&mut self.entities.owner_calls) {
            match call {
                OwnerCall::Add(c) => self.add_constraint(ConstraintRef::Contact(c), l),
                OwnerCall::Remove(c) => self.remove_constraint(ConstraintRef::Contact(c)),
                OwnerCall::RequestCallback(c, flags) => {
                    let m = &mut self.entities.managers[c];
                    if !m.in_island() {
                        panic!("0x8EB500: contact manager {c} asks its island for callback {flags} with no internal record (the exe writes through a null pointer)");
                    }
                    m.callback_request_flags |= flags;
                }
            }
        }
    }

    /// addContactPoint ([`Entities::add_contact_point`]) with the island as the constraint owner.
    pub fn add_contact_point(&mut self, manager: usize, cd_a: usize, point: ContactPoint, l: &mut dyn EntityListener) -> Option<u16> {
        let id = self.entities.add_contact_point(manager, cd_a, point);
        self.play_owner_calls(l);
        id
    }

    /// removeContactPoint ([`Entities::remove_contact_point`]) with the island as the constraint
    /// owner.
    pub fn remove_contact_point(&mut self, manager: usize, id: u16, l: &mut dyn EntityListener) {
        self.entities.remove_contact_point(manager, id);
        self.play_owner_calls(l);
    }

    // ---- the merge -----------------------------------------------------------------------------

    /// `FUN_006B1200(world, A, B)` (moved code `0x32B0000`–`0x32B009A`): with the world locked the
    /// merge is queued (operation 0x0C, `0x32B0026`–`0x32B0042`), else the islands of A and B merge at
    /// once (`0x32B0074`–`0x32B0081`).
    fn merge_request(&mut self, a: usize, b: usize, l: &mut dyn EntityListener) {
        if self.lock_count != 0 {
            self.queue(Operation::MergeIslands { a, b });
        } else {
            let (x, y) = (self.island_of(a), self.island_of(b));
            self.merge_islands(x, y, l);
        }
    }

    /// The merge `0x6B1260(world, X, Y)`; answers the surviving island. The island with more
    /// entities survives, on a tie X when its `+0x20` is below or equal to Y's (unsigned u16, whatever
    /// arrays they are in; `0x6B1262`–`0x6B1285`). Under the world lock: when either is in the active
    /// array, the one that is not is marked and activated now (`0x6B12BC`–`0x6B12E6`, the marks
    /// sampled before); the sparse bits are joined; the absorbed island's track is merged into the
    /// survivor's ([`merge_tracks`]); its entities are appended in their order with their `+0xB8` and
    /// `+0x94` (`0x6B1332`–`0x6B13A1`), its actions that are not null in theirs, the constraints of
    /// its entities' master records re-owned, the constraint counts summed; it leaves its world array
    /// by swap-with-last (`0x6B1473`–`0x6B14BA`); the survivor's split-request and null-action bits
    /// are either island's, its mark the sampled one; a dirty absorbed island hands its place on the
    /// dirty list over as a new slot and its own slot is nulled (`0x6B1514`–`0x6B156B`); the absorbed
    /// island is deleted; a survivor in the active array that now outnumbers `active[0]` takes its
    /// place (`0x6B157A`–`0x6B15A7`); the unlock.
    pub fn merge_islands(&mut self, x: usize, y: usize, l: &mut dyn EntityListener) -> usize {
        let (nx, ny) = (self.islands[x].entities.len(), self.islands[y].entities.len());
        let (big, small) = if nx > ny {
            (x, y)
        } else if nx < ny {
            (y, x)
        } else if self.islands[x].storage_index <= self.islands[y].storage_index {
            (x, y)
        } else {
            (y, x)
        };
        self.lock_count += 1;
        let either_active = self.islands[big].is_active() || self.islands[small].is_active();
        let either_marked = self.islands[big].is_marked_active() || self.islands[small].is_marked_active();
        if either_active {
            if !self.islands[big].is_active() {
                self.islands[big].mark_active();
                self.activate_island(big, l);
            } else if !self.islands[small].is_active() {
                self.islands[small].mark_active();
                self.activate_island(small, l);
            }
        }
        let small_sparse = self.islands[small].flags25 & 0xC;
        self.islands[big].flags25 |= small_sparse;
        let mut absorbed = self.islands.remove(small);
        merge_tracks(&mut self.islands[big].track, &mut absorbed.track);
        let old = self.islands[big].entities.len();
        for (i, &e) in absorbed.entities.iter().enumerate() {
            let body = &mut self.entities.bodies[e];
            body.island = Some(big);
            body.storage_index = u16::try_from(old + i).unwrap_or_else(|_| panic!("0x6B1332: an island of {} entities does not fit the u16 entity +0x94", old + i));
            self.islands[big].entities.push(e);
        }
        for a in absorbed.actions.iter().flatten() {
            self.actions[*a].island = Some(big);
            self.islands[big].actions.push(Some(*a));
        }
        for &e in &absorbed.entities {
            for k in 0..self.entities.bodies[e].constraints_master.len() {
                let m = self.entities.bodies[e].constraints_master[k];
                *self.entities.link_mut(m).0 = Some(big);
            }
        }
        self.islands[big].num_constraints += absorbed.num_constraints;
        let arr = if absorbed.is_active() { &mut self.active } else { &mut self.inactive };
        let idx = usize::from(absorbed.storage_index);
        if arr.get(idx) != Some(&small) {
            panic!("0x6B1473: island {small} holds the index {idx}, where its world array holds {:?}", arr.get(idx));
        }
        arr.swap_remove(idx);
        if let Some(&moved) = arr.get(idx) {
            self.islands[moved].storage_index = idx as u16;
        }
        let isl = &mut self.islands[big];
        let split = u8::from(isl.flags25 & 3 != 0 || absorbed.flags25 & 3 != 0);
        let nulls = u8::from(isl.flags25 & 0x30 != 0 || absorbed.flags25 & 0x30 != 0);
        isl.flags25 = (isl.flags25 & 0xCC) | split | (nulls << 4);
        isl.flags26 = (isl.flags26 & 0xF3) | (u8::from(either_marked) << 2);
        if absorbed.dirty_index != NO_INDEX {
            if isl.dirty_index == NO_INDEX {
                isl.dirty_index = self.dirty.len() as u16;
                self.dirty.push(Some(big));
            }
            self.dirty[usize::from(absorbed.dirty_index)] = None;
        }
        let k = usize::from(self.islands[big].storage_index);
        if self.islands[big].is_active() && k != 0 && self.islands[big].entities.len() > self.islands[self.active[0]].entities.len() {
            let first = self.active[0];
            self.islands[big].storage_index = 0;
            self.islands[first].storage_index = k as u16;
            self.active[0] = big;
            self.active[k] = first;
        }
        self.unlock(l);
        big
    }

    // ---- activation ----------------------------------------------------------------------------

    /// `FUN_008DDA50(entity)`: for a body of motion type other than 7 that is in the world and whose
    /// island is not marked active: both inactive counts to 0, the island marked and put on the dirty
    /// list (`0x6B20C0`, body `0x28E7000`: no lock), and the select-flag stamp `FUN_006AF2D0`. The
    /// island moves to the active array at the next stepBegin's cleanup.
    pub fn activate(&mut self, e: usize) {
        let body = &self.entities.bodies[e];
        let unmarked = body.island.is_none_or(|i| (self.islands[i].flags26 >> 2) & 3 == 0);
        if !unmarked || body.is_fixed() || !body.in_world {
            return;
        }
        let island = self.island_of(e);
        self.entities.bodies[e].motion.deactivation_num_inactive_frames = [0, 0];
        self.islands[island].mark_active();
        self.push_dirty(island);
        stamp_world_select_flags(&mut self.entities.bodies[e].motion, &self.world.solver_info);
    }

    /// The wrapper `0x8DDAC0` of [`Self::activate`]: with the world locked the call is queued
    /// (operation 0x20).
    pub fn activate_when_unlocked(&mut self, e: usize) {
        if self.entities.bodies[e].in_world && self.lock_count != 0 {
            self.queue(Operation::ActivateEntity { entity: e });
        } else {
            self.activate(e);
        }
    }

    /// The dirty-list push of `0x6B2050`, `0x6B2000` and `0x6B20C0`: an island that is not on the
    /// list takes its end (`0x2486286`).
    fn push_dirty(&mut self, island: usize) {
        let isl = &mut self.islands[island];
        if isl.dirty_index == NO_INDEX {
            isl.dirty_index = self.dirty.len() as u16;
            self.dirty.push(Some(island));
        }
    }

    /// The deactivation request `0x6B2050(world, island)` (body `0x2486260`; `0x6B2000`, body
    /// `0x6116C0`, is the same without the lock on `world + 0xB0`): the active mark off
    /// (`0x248626A`) and the island on the dirty list. It moves and zeroes nothing.
    fn request_deactivation(&mut self, island: usize) {
        self.islands[island].flags26 &= 0xF3;
        self.push_dirty(island);
    }

    /// `FUN_008DD660(entity)`, the entity's deactivation request: nothing for a body in no island or
    /// in one that is not marked active; an island with a split request or sparse bits is split now
    /// (`0x6B10C0`, with `world + 0xA4` forced to 0, the sparse bits cleared and the request set,
    /// `0x8DD68D`–`0x8DD6D2`); then, in the island the entity is in after that, every body's two
    /// energy maxima are set to `f32 [0xBEAB40]` (`0x8DD6E8`) and the island's deactivation is
    /// requested (`0x6B2000`).
    pub fn deactivate_entity(&mut self, e: usize) {
        let Some(island) = self.entities.bodies[e].island else { return };
        if (self.islands[island].flags26 >> 2) & 3 == 0 {
            return;
        }
        if self.islands[island].flags25 & 0x0F != 0 {
            self.islands[island].flags25 &= 0xF3;
            self.islands[island].request_split();
            self.split_in_world(island);
        }
        let island = self.island_of(e);
        for k in 0..self.islands[island].entities.len() {
            let m = self.islands[island].entities[k];
            let motion = &mut self.entities.bodies[m].motion;
            motion.deactivation_ref_position[0][3] = f32::from_bits(ENERGY_MAXIMUM_BITS);
            motion.deactivation_ref_position[1][3] = f32::from_bits(ENERGY_MAXIMUM_BITS);
        }
        self.request_deactivation(island);
    }

    /// The wrapper `0x8DD720` of [`Self::deactivate_entity`]: with the world locked the call is
    /// queued (operation 0x21).
    pub fn deactivate_entity_when_unlocked(&mut self, e: usize) {
        if self.entities.bodies[e].in_world && self.lock_count != 0 {
            self.queue(Operation::DeactivateEntity { entity: e });
        } else {
            self.deactivate_entity(e);
        }
    }

    /// The uid of an island's first entity, the key of the dirty-list sort (`0x6B1C40`) and of the
    /// finish's sort of new islands (`0x8F6F30`). An island with no entity (the fixed island, whose last cell has gone, stays
    /// on the dirty list: only a moving island is deleted when it empties, `0x6AFD40`) is read past its count, as the exe
    /// does: slot 0 of its array still holds the last entity removed, so its uid is the key (INFERRED: the entity's memory
    /// is not read after its release); none removed answers 0. Logged once.
    fn first_uid(&self, island: usize) -> u32 {
        if let Some(&e) = self.islands[island].entities.first() {
            return self.entities.bodies[e].uid;
        }
        static ANNOUNCED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !ANNOUNCED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            eprintln!("[havok] LOG: island {island} holds no entity and is on the dirty list; the sort key is the uid of the last entity it held ({:?}), as the exe reads slot 0 of the emptied array", self.islands[island].last_removed_uid);
        }
        self.islands[island].last_removed_uid.unwrap_or(0)
    }

    /// The dirty-island cleanup `0x6B1C80(world)` (body `0x248A400`), at stepBegin (`0x8F73C7`): the
    /// dirty list sorted by `FUN_0092F040` with `0x6B1C40` when it holds several (nulls first, then
    /// ascending uid of the first entity; `hi` = n − 1, the dword `0x2460768` being −1 in both
    /// captures), then taken from the back until it is empty: a null is skipped; the island leaves
    /// the list; a list of actions with nulls is compacted in order (`+0x25` bits 4–5); an island
    /// whose mark differs from its place is activated or deactivated. An island a callback puts back
    /// on the list is taken again by the same loop.
    fn cleanup(&mut self, l: &mut dyn EntityListener) {
        let n = self.dirty.len();
        if n > 1 {
            let mut keyed: Vec<(Option<usize>, Option<u32>)> = self.dirty.iter().map(|&d| (d, d.map(|i| self.first_uid(i)))).collect();
            hoare_quicksort(&mut keyed, &|a: &(Option<usize>, Option<u32>), b: &(Option<usize>, Option<u32>)| dirty_less(a.1, b.1), 0, n as i32 - 1);
            self.dirty = keyed.into_iter().map(|(d, _)| d).collect();
        }
        while let Some(slot) = self.dirty.pop() {
            let Some(island) = slot else { continue };
            let isl = &mut self.islands[island];
            isl.dirty_index = NO_INDEX;
            if isl.flags25 & 0x30 != 0 {
                isl.actions.retain(Option::is_some);
                isl.flags25 &= 0xCF;
            }
            let (mark, place) = ((isl.flags26 >> 2) & 3, isl.flags26 & 3);
            if mark == place {
                continue;
            }
            if mark != 0 {
                self.activate_island(island, l);
            } else {
                self.deactivate_island(island, l);
            }
        }
    }

    /// The deactivation `0x6B1F00(world; island)`: the final energy test `FUN_008EBD70`
    /// ([`final_energy_test`]) refuses it by setting the mark again (`0x6B1F26`); else the island is
    /// pushed on the inactive array and leaves the active one by swap-with-last, its place bits 0
    /// and its `+0x20` its new index; its `+0x44` is the step's start (`world + 0x190`); every entity
    /// in order has its motion state collapsed at that time (`FUN_008978E0`,
    /// [`collapse_motion_state`]) and both velocities set to 0 (the motion's slots `+0x40`, `+0x44`
    /// with the zero vector `0xB132F0`); then the deactivation listeners `FUN_008EAA90`.
    fn deactivate_island(&mut self, island: usize, l: &mut dyn EntityListener) {
        let passes = final_energy_test(self.islands[island].entities.iter().map(|&e| &self.entities.bodies[e].motion));
        if !passes {
            self.islands[island].mark_active();
            return;
        }
        self.inactive.push(island);
        let k = usize::from(self.islands[island].storage_index);
        if self.active.get(k) != Some(&island) {
            panic!("0x6B1F00: island {island} holds the index {k}, where the active array holds {:?}", self.active.get(k));
        }
        self.active.swap_remove(k);
        if let Some(&moved) = self.active.get(k) {
            self.islands[moved].storage_index = k as u16;
        }
        let start = self.narrowphase.input.step_info.start_time;
        let isl = &mut self.islands[island];
        isl.flags26 &= 0xFC;
        isl.storage_index = (self.inactive.len() - 1) as u16;
        isl.time_of_deactivation = start;
        for k in 0..self.islands[island].entities.len() {
            let e = self.islands[island].entities[k];
            let m = &mut self.entities.bodies[e].motion;
            collapse_motion_state(start, m);
            m.set_linear_velocity([0.0; 4]);
            m.set_angular_velocity([0.0; 4]);
        }
        self.lock_count += 1;
        let mut k = 0;
        while k < self.islands[island].entities.len() {
            let e = self.islands[island].entities[k];
            l.entity_deactivated(self, e);
            k += 1;
        }
        self.unlock(l);
    }

    /// The activation `0x6B1D80(world; island)`: the island leaves the inactive array by
    /// swap-with-last and is pushed on the active one, its `+0x20` its new index, its place bit set;
    /// every entity in order has its time words set to +0.0 (`FUN_00896A20`), both inactive counts
    /// to 0 and the select-flag stamp (`0x6B1E1E`..); the agents' times are walked with (the island's
    /// `+0x44`, the step's start `world + 0x190`) (`FUN_008EB290`, `0x6B1E9D`–`0x6B1EB5`); an island
    /// that is not first and outnumbers `active[0]` takes its place; then the activation listeners
    /// `FUN_008EA8E0`.
    fn activate_island(&mut self, island: usize, l: &mut dyn EntityListener) {
        let k = usize::from(self.islands[island].storage_index);
        if self.inactive.get(k) != Some(&island) {
            panic!("0x6B1D80: island {island} holds the index {k}, where the inactive array holds {:?}", self.inactive.get(k));
        }
        self.inactive.swap_remove(k);
        if let Some(&moved) = self.inactive.get(k) {
            self.islands[moved].storage_index = k as u16;
        }
        self.active.push(island);
        let start = self.narrowphase.input.step_info.start_time;
        let isl = &mut self.islands[island];
        isl.storage_index = (self.active.len() - 1) as u16;
        isl.flags26 = (isl.flags26 & !2) | 1;
        let slept_at = isl.time_of_deactivation;
        for k in 0..self.islands[island].entities.len() {
            let e = self.islands[island].entities[k];
            let m = &mut self.entities.bodies[e].motion;
            set_time_words(m, 0.0, 0.0);
            m.deactivation_num_inactive_frames = [0, 0];
            stamp_world_select_flags(m, &self.world.solver_info);
        }
        narrowphase::shift_times(&mut self.islands[island].track, slept_at, start);
        let k = usize::from(self.islands[island].storage_index);
        if k != 0 && self.islands[island].entities.len() > self.islands[self.active[0]].entities.len() {
            let first = self.active[0];
            self.islands[island].storage_index = 0;
            self.islands[first].storage_index = k as u16;
            self.active[0] = island;
            self.active[k] = first;
        }
        self.lock_count += 1;
        let mut k = 0;
        while k < self.islands[island].entities.len() {
            let e = self.islands[island].entities[k];
            l.entity_activated(self, e);
            k += 1;
        }
        self.unlock(l);
    }

    // ---- actions -------------------------------------------------------------------------------

    /// An action on `entities`, outside the world, held by its maker's one reference.
    pub fn create_action(&mut self, entities: Vec<usize>) -> usize {
        self.actions.insert(Action { entities, in_world: false, island: None, references: 1 })
    }

    /// removeReference on an action; at 0 it is deleted.
    pub fn release_action(&mut self, action: usize) {
        let a = &mut self.actions[action];
        a.references -= 1;
        if a.references == 0 {
            if a.in_world {
                panic!("action {action} lost its last reference while it is in the world");
            }
            self.actions.remove(action);
        }
    }

    /// addAction `FUN_008DAE30(world; action)`. With the world locked it is queued (operation 0x0A,
    /// `0x8DAE39`–`0x8DAE59`) and answers false. Else the world's reference, and under the lock: the
    /// action's world; each of its entities in order gets the action at the end of its list
    /// (`+0x1F8`); the first entity outside the fixed island gives the action its island
    /// (`0x8EB8C0`: the island's list gets it at its end); a later entity in another island is merged
    /// with that first one or the merge is queued (`FUN_006B1200` at `0x8DAF1B`); an action with no
    /// entity outside the fixed island goes to the island of its first entity (`0x8DAF34`); the
    /// unlock. The action-added listeners of `FUN_008E9E90` are the world's, none here.
    pub fn add_action(&mut self, action: usize, l: &mut dyn EntityListener) -> bool {
        if self.lock_count != 0 {
            self.queue(Operation::AddAction { action });
            return false;
        }
        self.actions[action].references += 1;
        self.lock_count += 1;
        self.actions[action].in_world = true;
        let entities = self.actions[action].entities.clone();
        let mut first = None;
        for &e in &entities {
            self.entities.bodies[e].actions.push(action);
            let isl = self.island_of(e);
            if self.islands[isl].storage_index == NO_INDEX {
                continue;
            }
            match first {
                None => {
                    first = Some(e);
                    self.islands[isl].actions.push(Some(action));
                    self.actions[action].island = Some(isl);
                }
                Some(f) => {
                    if self.entities.bodies[f].island != Some(isl) {
                        self.merge_request(f, e, l);
                    }
                }
            }
        }
        if first.is_none() {
            let e = *entities.first().unwrap_or_else(|| panic!("FUN_008DAE30 0x8DAF34: action {action} has no entity (the exe reads the island of a null entity)"));
            let isl = self.island_of(e);
            self.islands[isl].actions.push(Some(action));
            self.actions[action].island = Some(isl);
        }
        self.unlock(l);
        true
    }

    /// removeAction `FUN_008DAFB0(world; action)`, which does not test the lock (its queueing form is
    /// the wrapper `FUN_008DC1C0`, operation 0x0B, case `0x8F8E58`, which is not ported): under the
    /// lock each of the action's entities loses it from its list by swap-with-last (`0x8DB010`); its
    /// island's slot is nulled and the island gets the split request and the null-actions bits
    /// (`0x8EB590`: `(b & 0xDD) | 0x11`); the action's island and world are cleared and the world's
    /// reference dropped; the island goes on the dirty list (`0x8DB09A`, its mark untouched); the
    /// unlock.
    pub fn remove_action(&mut self, action: usize, l: &mut dyn EntityListener) {
        if !self.actions[action].in_world {
            panic!("FUN_008DAFB0: action {action} is not in the world");
        }
        self.lock_count += 1;
        for e in self.actions[action].entities.clone() {
            let list = &mut self.entities.bodies[e].actions;
            let k = list.iter().position(|&a| a == action).unwrap_or_else(|| panic!("FUN_008DAFB0 0x8DB010: action {action} is not in the list of its entity {e} (the exe writes slot −1)"));
            list.swap_remove(k);
        }
        let island = self.actions[action].island.unwrap_or_else(|| panic!("FUN_008DAFB0 0x8DB06F: action {action} is in no island"));
        let isl = &mut self.islands[island];
        let k = isl.actions.iter().position(|&a| a == Some(action)).unwrap_or_else(|| panic!("0x8EB590: action {action} is not in the list of its island {island}"));
        isl.actions[k] = None;
        isl.flags25 = (isl.flags25 & 0xDD) | 0x11;
        self.actions[action].island = None;
        self.actions[action].in_world = false;
        self.release_action(action);
        self.push_dirty(island);
        self.unlock(l);
    }

    // ---- removal -------------------------------------------------------------------------------

    /// The single removal `FUN_008D75D0(world; result, entity)`. With the world locked it is queued
    /// (operation 2) and answers false. Else, under the lock: `0x6AFB20` (the simulation's reset,
    /// which writes the invalid bounding-volume record `0x8EF4F0`; the broadphase's removal and its
    /// delete pairs (removed, other) through removePairs, each ending its agent entry); the
    /// entity-removed listeners, then `FUN_008F49E0`'s loops over what the entity still holds
    /// (constraints, each body list from its front, `0x8F4A8F`–`0x8F4B8E`: its joints, the contact constraints
    /// having gone with their managers; actions:
    /// each removed, `0x8E8330` → `FUN_008DAFB0`); `0x6AFD40` (the entity's world cleared, the
    /// island's swap-remove `0x8EB530`, and an island other than the fixed one that is left empty
    /// leaves its world array by swap-with-last with its dirty slot nulled, `0x6B0140`, and is
    /// deleted); the child-AABB array freed; the world's reference dropped; the unlock. Nothing is
    /// woken. `0x6AFB20` does nothing for a body without a shape (`0x6AFB32`): it is in no broadphase and has no
    /// record to reset.
    pub fn remove_entity(&mut self, e: usize, l: &mut dyn EntityListener) -> bool {
        if self.lock_count != 0 {
            self.queue(Operation::RemoveEntity { entity: e });
            return false;
        }
        if !self.entities.bodies[e].in_world {
            panic!("FUN_008D75D0: entity {e} is not in the world");
        }
        self.lock_count = 1;
        if self.has_shape(e) {
            if let Some(record) = &mut self.narrowphase.body_mut(e).entity_aabb {
                record.invalidate();
            }
            let pairs = self.broadphase.remove(BroadphaseHandle::Entity(e));
            if !pairs.is_empty() {
                self.remove_pairs(&pairs, l);
            }
        }
        // 0x8F49EF: slot +8 of the listeners of +0xCC. A character proxy's is 0x94EB20, which first takes itself out
        // of the block (0x8DDEB0); the rest of its work is the proxy's (`take_proxy_removals`).
        let mut heard = Vec::new();
        self.entities.bodies[e].each_entity_listener(|proxy| heard.push(proxy));
        for proxy in heard {
            self.entities.bodies[e].remove_entity_listener(proxy);
            self.proxy_removals.push((proxy, BroadphaseHandle::Entity(e)));
        }
        l.entity_removed(self, e);
        loop {
            let body = &self.entities.bodies[e];
            let Some(&c) = body.constraints_master.first().or(body.constraints_slave.first()) else { break };
            self.remove_constraint(c);
            match c {
                ConstraintRef::Joint(j) => self.release_joint(j),
                ConstraintRef::Chain(j) => self.release_chain(j),
                ConstraintRef::Contact(_) => {}
            }
        }
        while let Some(&a) = self.entities.bodies[e].actions.first() {
            self.remove_action(a, l);
        }
        self.remove_from_island(e);
        self.narrowphase.body_mut(e).child_aabbs = None;
        self.release_entity(e);
        self.unlock(l);
        true
    }

    /// `0x6AFD40(world, entity)` (body `0x4F1653`): the entity's world cleared, the island's swap-remove
    /// (`0x8EB530`), and an island other than the fixed one that is left empty is deleted
    /// ([`Self::delete_empty_island`]) when `+0xB8` is set (`0x6AFD6C`).
    fn remove_from_island(&mut self, e: usize) {
        let island = self.island_of(e);
        self.entities.bodies[e].in_world = false;
        self.islands[island].remove_entity(&mut self.entities, e);
        if self.islands[island].storage_index != NO_INDEX && self.islands[island].entities.is_empty() && self.want_simulation_islands {
            self.delete_empty_island(island);
        }
    }

    /// `0x6B0140(island, world)` and the deletion that follows it (`0x6AFD77`–`0x6AFD82`): the island
    /// leaves the active or inactive array (by its place bits) by swap-with-last, the moved island
    /// taking its index; its dirty slot is nulled, the list's size kept. The "largest island first"
    /// order is not restored.
    fn delete_empty_island(&mut self, island: usize) {
        let isl = self.islands.remove(island);
        let arr = if isl.is_active() { &mut self.active } else { &mut self.inactive };
        let k = usize::from(isl.storage_index);
        if arr.get(k) != Some(&island) {
            panic!("0x6B0140: island {island} holds the index {k}, where its world array holds {:?}", arr.get(k));
        }
        arr.swap_remove(k);
        if let Some(&moved) = arr.get(k) {
            self.islands[moved].storage_index = k as u16;
        }
        if isl.dirty_index != NO_INDEX {
            self.dirty[usize::from(isl.dirty_index)] = None;
        }
        if !isl.track.is_empty() || isl.actions.iter().any(Option::is_some) {
            panic!("0x6AFD82: island {island} is deleted with {} agent entries and actions {:?}", isl.track.len(), isl.actions);
        }
    }

    // ---- the motion type ----------------------------------------------------------------------

    /// setMotionType `0x8D50D0(entity; type, activation, mode)` (`ret 0xC`). For a body in a locked world it is
    /// queued (operation 4, body `0x501736` behind the slot) and answers [`MotionTypeChange::Queued`]; else
    /// `0x6B15E0` runs. `activation` is the add-to-island's ([`ACTIVATE`] or not). `full_check` is the collision
    /// filter update's mode, true for the exe's 0.
    ///
    /// `0x6B15E0`: the same type changes nothing (`0x6B15FC`); a dynamic type asked of a fixed or keyframed body
    /// with no saved motion changes nothing (`0x6B1645`). Else a reference is held over the change (`0x8DC740`,
    /// `0x8DC750`). A body in no world, or one that stays on its side of type 7, has its motion swapped
    /// ([`Self::swap_motion_of`]) and, in a world, its collision filter updated
    /// ([`Self::update_collision_filter_on_entity`], `0x6B19E6`). A body in a world that crosses type 7 changes
    /// island ([`Self::cross_fixed`]).
    pub fn set_motion_type(&mut self, e: usize, new_type: u8, activation: u32, full_check: bool, l: &mut dyn EntityListener) -> MotionTypeChange {
        if self.entities.bodies[e].in_world && self.lock_count != 0 {
            self.queue(Operation::SetMotionType { entity: e, motion_type: new_type, activation, full_check });
            return MotionTypeChange::Queued;
        }
        let body = &self.entities.bodies[e];
        let old_type = body.motion.motion_type;
        if old_type == new_type || (is_dynamic_type(new_type) && !is_dynamic_type(old_type) && body.saved_motion.is_none()) {
            return MotionTypeChange::Unchanged;
        }
        let in_world = body.in_world;
        self.add_reference(e);
        let change = if in_world && (old_type == MOTION_FIXED) != (new_type == MOTION_FIXED) {
            self.cross_fixed(e, new_type, activation, full_check, l)
        } else {
            let change = self.swap_motion_of(e, new_type, in_world);
            if in_world {
                self.update_collision_filter_on_entity(e, full_check, true, l);
            }
            change
        };
        self.release_entity(e);
        change
    }

    /// `0x6B2140` on entity `e` ([`RigidBody::swap_motion`]), with this world as its fourth argument when
    /// `with_world`: then a motion that was saved or restored re-makes the child boxes, `0x8DD7D0` (`0x6B21FF`,
    /// `0x6B2536`): the array freed and, for a shape that is a collection, a new one with the invalid record
    /// (`[+0x30]` = 1, `[+0x40]` = 0; `0x8DD82C`, `0x8DD887`). A convex shape or none gets neither.
    ///
    /// The current time (`0x8D60F0`, simulation `+0x14`) is the world's current psi time. The simulation writes
    /// `+0x14` at the end of its step (`0x92B250`, called through vtable `+0x18` at `0x8F804E`), after the finish's
    /// unlock runs the queue (`0x8F7F46`) and after psi advances (`0x8F7F4B`): a queued change reads the value of
    /// the step before, which the port's psi time still holds at its unlock ([`Self::step_finish`]). The clock's
    /// reset moves `+0x14` by the same shift as it moves the step (`0x8FA4E4`–`0x8FA4F4`).
    fn swap_motion_of(&mut self, e: usize, new_type: u8, with_world: bool) -> MotionTypeChange {
        let HavokWorld { entities, narrowphase, world, .. } = self;
        let body = &mut entities.bodies[e];
        let had_saved = body.saved_motion.is_some();
        let was_dynamic = is_dynamic_type(body.motion.motion_type);
        let collidable = narrowphase.body_mut(e);
        let change = body.swap_motion(&mut collidable.quality_type, new_type, with_world.then_some((&world.solver_info, world.current_psi_time)));
        let saved_now = was_dynamic && !is_dynamic_type(new_type);
        let restored = !was_dynamic && is_dynamic_type(new_type) && had_saved;
        if with_world && (saved_now || restored) {
            collidable.child_aabbs = None;
            if matches!(collidable.shape, Some(RootShape::List(_))) {
                if let Some(record) = &mut collidable.entity_aabb {
                    record.invalidate();
                }
            }
        }
        change
    }

    /// The path of `0x6B15E0` for a body in a world whose change crosses type 7 (`0x6B167D`–`0x6B1917`), with
    /// `+0x8C` set (the queue held back to the end):
    ///
    /// 1. the body's constraints off their island (`0x6B1A00`, [`Self::take_constraints`]);
    /// 2. its actions off theirs: leaving type 7 those on the fixed island (`0x6AFD90`), becoming fixed those
    ///    with no moving partner (`0x6AFE70`);
    /// 3. its agent entries onto a track of their own (`0x6B1BA0`, [`Self::take_tracks`]);
    /// 4. leaving a type other than 7, the split request when its island holds more than 2 (`0x6B173A`);
    /// 5. out of the island (`0x6AFD40`), the motion swapped, into the island of the new type (`0x6AF9A0`);
    /// 6. the actions onto that island (`0x6AFFE0`), the constraints added again (`0x8E1030`, each under the
    ///    lock);
    /// 7. becoming moving, its island merged with each moving partner's (`0x6B1200`);
    /// 8. the track of step 3 merged into the island it is in now (`0x909B50`);
    /// 9. becoming fixed, under the lock: the motion collapsed at the step's start (`0x8978E0`,
    ///    `[world+0x190]`), the simulation's reset of its collision information (vtable `+0x20` `0x92C660`),
    ///    the boxes and pairs recalculated (`0x8F3A50`), the listeners of `world+0x138` (`0x8EB070`, none
    ///    registered: the captured array is empty);
    /// 10. the collision filter update (`0x8D9FE0`), `+0x8C` cleared and the queue run.
    fn cross_fixed(&mut self, e: usize, new_type: u8, activation: u32, full_check: bool, l: &mut dyn EntityListener) -> MotionTypeChange {
        let old_type = self.entities.bodies[e].motion.motion_type;
        self.operations_held = true;
        let constraints = self.take_constraints(e);
        let actions = if new_type == MOTION_FIXED { self.take_lone_actions(e) } else { self.take_fixed_island_actions(e) };
        let mut track = self.take_tracks(e, new_type);
        if old_type != MOTION_FIXED {
            let island = self.island_of(e);
            if self.islands[island].entities.len() > 2 {
                self.islands[island].request_split();
            }
        }
        self.remove_from_island(e);
        let change = self.swap_motion_of(e, new_type, true);
        self.add_entity_to_island(e, activation);
        self.readd_actions(e, &actions, l);
        for c in constraints {
            self.lock_count += 1;
            self.add_constraint(c, l);
            self.unlock(l);
        }
        if new_type != MOTION_FIXED {
            let mut k = 0;
            while k < self.narrowphase.body(e).collision_entries.len() {
                let other = self.narrowphase.body(e).collision_entries[k].1;
                if !self.fixed(e) && !self.fixed(other) && self.entities.bodies[e].island != self.entities.bodies[other].island {
                    self.merge_request(e, other, l);
                }
                k += 1;
            }
        }
        let island = self.island_of(e);
        merge_tracks(&mut self.islands[island].track, &mut track);
        if new_type == MOTION_FIXED {
            collapse_motion_state(self.narrowphase.input.step_info.start_time, &mut self.entities.bodies[e].motion);
            self.lock_count += 1;
            self.reset_collision_information(e);
            self.recalc_aabbs(&[e], l);
            self.lock_count -= 1;
        }
        self.update_collision_filter_on_entity(e, full_check, true, l);
        self.operations_held = false;
        if self.lock_count == 0 {
            self.run_pending(l);
        }
        change
    }

    /// `0x6B1A00` (`edi` = the list, `(entity)`): the master records from the last to the first, then the slave
    /// list from its end, each taken off its island ([`Self::remove_constraint`], which requests the split) and
    /// listed in that order. The exe holds a reference on each until it is added again.
    fn take_constraints(&mut self, e: usize) -> Vec<ConstraintRef> {
        let mut taken = Vec::new();
        for k in (0..self.entities.bodies[e].constraints_master.len()).rev() {
            let c = self.entities.bodies[e].constraints_master[k];
            self.remove_constraint(c);
            taken.push(c);
        }
        for k in (0..self.entities.bodies[e].constraints_slave.len()).rev() {
            let c = self.entities.bodies[e].constraints_slave[k];
            self.remove_constraint(c);
            taken.push(c);
        }
        taken
    }

    /// One action taken off island `island` for a change of motion type: a reference held, its slot nulled
    /// (`0x8EB590`: `+0x25` = `(b & 0xDD) | 0x11`), then `+0x25` = `(b & 0xDF) | 0x10` and the island onto the
    /// dirty list (`0x519123`–`0x519171`).
    fn take_action(&mut self, action: usize, island: usize) {
        self.actions[action].references += 1;
        let isl = &mut self.islands[island];
        match isl.actions.iter().position(|&a| a == Some(action)) {
            Some(k) => isl.actions[k] = None,
            None => eprintln!("[havok] 0x008EB590: action {action} is not in the list of island {island}; the exe writes slot -1"),
        }
        isl.flags25 = (((isl.flags25 & 0xDD) | 0x11) & 0xDF) | 0x10;
        self.actions[action].island = None;
        self.push_dirty(island);
    }

    /// `0x6AFD90` (body `0x519090`; `edi` = the world): each of the entity's actions, in list order, whose island
    /// is the fixed one, taken off it.
    fn take_fixed_island_actions(&mut self, e: usize) -> Vec<usize> {
        let fixed = self.fixed_island;
        let mut taken = Vec::new();
        for k in 0..self.entities.bodies[e].actions.len() {
            let action = self.entities.bodies[e].actions[k];
            if self.actions[action].island == Some(fixed) {
                taken.push(action);
                self.take_action(action, fixed);
            }
        }
        taken
    }

    /// `0x6AFE70(world, entity, list)`: each of the entity's actions, in list order, taken off the entity's island
    /// when every entity in the list is then fixed or is this one. One list serves every action (`0x6AFE9B` sets
    /// its count once) and each action's `vtbl[+0x10]` writes to it: a unary action appends its entity
    /// (`0x8E8410`), a chain's copies its entities over the list (`0x8FC3E0`). So after an appending action with a
    /// moving partner no later appending one is taken.
    fn take_lone_actions(&mut self, e: usize) -> Vec<usize> {
        let island = self.island_of(e);
        let mut listed = Vec::new();
        let mut taken = Vec::new();
        for k in 0..self.entities.bodies[e].actions.len() {
            let action = self.entities.bodies[e].actions[k];
            if self.is_chain_action(action) {
                listed.clear();
            }
            listed.extend_from_slice(&self.actions[action].entities);
            if listed.iter().all(|&other| other == e || self.fixed(other)) {
                taken.push(action);
                self.take_action(action, island);
            }
        }
        taken
    }

    /// `0x6AFFE0` (`edi` = the entity; `(world, list)`): each taken action onto the entity's island
    /// (`0x8EB8C0`) and its reference dropped; on an island other than the fixed one, the entity's island is then
    /// merged with that of each of the action's other moving entities (`0x6B00B6`). The exe reads the entity's
    /// island once, before the loop; the port reads it for each action, so a merge never leaves it adding to a
    /// deleted island.
    fn readd_actions(&mut self, e: usize, actions: &[usize], l: &mut dyn EntityListener) {
        for &action in actions {
            let island = self.island_of(e);
            self.islands[island].actions.push(Some(action));
            self.actions[action].island = Some(island);
            self.release_action(action);
            if island == self.fixed_island {
                continue;
            }
            for other in self.actions[action].entities.clone() {
                if !self.fixed(other) && other != e && !self.fixed(e) && self.entities.bodies[other].island != self.entities.bodies[e].island {
                    self.merge_request(other, e, l);
                }
            }
        }
    }

    /// `0x6B1BA0(track, entity, list, type)` (body `0x2476230`), before the motion is swapped: of the entity's
    /// agent entries, in its own list's order, those with a fixed partner go onto the returned track
    /// (`0x9093D0`, then `0x909230`: the source's last entry takes the place); when the entity is becoming fixed,
    /// one with a moving partner that the entity's island holds (`0x8EB140`) goes onto the partner's island's
    /// track. The others stay.
    fn take_tracks(&mut self, e: usize, new_type: u8) -> Vec<AgentEntry> {
        let src = self.island_of(e);
        let mut taken = Vec::new();
        for (id, other) in self.narrowphase.body(e).collision_entries.clone() {
            let fixed_partner = self.fixed(other);
            let dst = self.island_of(other);
            if !fixed_partner && (new_type != MOTION_FIXED || dst == src) {
                // A partner in the same island: the move to the end of the same track and the removal that brings it
                // back leave the order as it was.
                continue;
            }
            let Some(k) = self.islands[src].track.iter().position(|x| x.id == id) else {
                if fixed_partner {
                    eprintln!("[havok] 0x00909230: agent entry {id} of entity {e} with a fixed partner is not on its island's track");
                }
                continue;
            };
            let entry = self.islands[src].track.swap_remove(k);
            if fixed_partner {
                taken.push(entry);
            } else {
                self.islands[dst].track.push(entry);
            }
        }
        taken
    }

    /// setPositionAndRotation `0x8D5C30(entity; position, rotation)`: for a body in a locked world, queued
    /// (operation 0x17); else the motion's (vtable `+0x38`) and [`Self::entity_moved`] (`0x8D5BD0`). No velocity is
    /// touched.
    pub fn set_entity_position_and_rotation(&mut self, e: usize, position: Vec4, rotation: Vec4, l: &mut dyn EntityListener) {
        if self.entities.bodies[e].in_world && self.is_locked() {
            self.queue(Operation::SetPositionAndRotation { entity: e, position, rotation });
            return;
        }
        self.motion_mut(e).set_position_and_rotation(position, rotation);
        self.entity_moved(e, l);
    }

    /// The update after a body's place was written, `0x8D5AA0(entity)` (its middle at `0x8D5ABB`): nothing outside a
    /// world; in a locked world queued (operation 0x15); else, under the lock, the reset of its collision information
    /// (`0x92C660`, one entity) and the update of its box and pairs (`0x8F3A50`, which has no expansion; the port
    /// passes over a body without a shape, as `0x8D5B02` does). The body is not woken: for an island not marked
    /// active (`0x8DD630`) the exe activates a moving body only with the byte `world + 0xC6` set (`0x8D5B25`), which
    /// the game's world has clear (the five captures), and then runs the listeners of `world + 0x138` (`0x8EB070`),
    /// of which it has none (the array's count is 0 in the capture).
    pub fn entity_moved(&mut self, e: usize, l: &mut dyn EntityListener) {
        if !self.entities.bodies[e].in_world {
            return;
        }
        if self.is_locked() {
            self.queue(Operation::EntityMoved { entity: e });
            return;
        }
        self.lock_count += 1;
        self.reset_collision_information(e);
        self.recalc_aabbs(&[e], l);
        self.unlock(l);
    }

    /// The simulation's reset of one entity's collision information (vtable `+0x20` `0x92C660(entities, 1, world,
    /// 0)` → `0x8F42F0`): the times of each of its agents invalidated (`0x8F3050` with `0x8F2300` → `0x908C60`,
    /// [`AgentEntry::invalidate_times`]) and its bounding-volume record made invalid (`0x8EF4F0`). Its events of the
    /// continuous step are dropped: for a count of 1 by `0x92B740` (called at `0x92C694`), for any other count by
    /// `0x92B650`. They have no counterpart: the port keeps none.
    fn reset_collision_information(&mut self, e: usize) {
        for (id, other) in self.narrowphase.body(e).collision_entries.clone() {
            let islands = [self.island_of(e), self.island_of(other)];
            let found = islands.into_iter().find_map(|i| self.islands[i].track.iter().position(|a| a.id == id).map(|k| (i, k)));
            match found {
                Some((i, k)) => self.islands[i].track[k].invalidate_times(),
                None => eprintln!("[havok] 0x008F3050: agent entry {id} of entity {e} is on neither its island's track nor its partner's"),
            }
        }
        if let Some(record) = &mut self.narrowphase.body_mut(e).entity_aabb {
            record.invalidate();
        }
    }

    /// `0x8F3A50(entities, n, world)` (body `0x4C0CA4`): each entity's record, one that is invalid written first
    /// (`0x8EF520`, `0x8F3C1B`–`0x8F3C31`), its 0x20 bytes at `+0x30` copied as they are, without the expansion the
    /// broadphase job applies (`0x8F3C39`–`0x8F3C71`); the broadphase's update in entity order; removeDuplicates
    /// `0x8CD850`; removePairs, then addPairs. It has no shape test: for a body without a shape the exe faults in
    /// `0x8EF520`; here it is passed over, having no record and no broadphase node.
    fn recalc_aabbs(&mut self, entities: &[usize], l: &mut dyn EntityListener) {
        let mut objects: Vec<(BroadphaseHandle, Aabb32)> = Vec::with_capacity(entities.len());
        for &e in entities {
            if !self.has_shape(e) {
                continue;
            }
            if self.narrowphase.body(e).entity_aabb.is_none_or(|r| r.needs_update()) {
                let motion = self.entities.bodies[e].motion.clone();
                self.narrowphase.update_aabb(e, &motion);
            }
            let Some(record) = self.narrowphase.body(e).entity_aabb else {
                eprintln!("[havok] 0x008F3A50: 0x8EF520 wrote no record for entity {e}; it is left out of the broadphase's update");
                continue;
            };
            objects.push((BroadphaseHandle::Entity(e), record.unexpanded()));
        }
        let (mut new, mut del) = self.broadphase.update(&objects);
        remove_duplicates(&mut new, &mut del);
        self.remove_pairs(&del, l);
        self.add_pairs(&new, l);
    }

    // ---- phantoms -----------------------------------------------------------------------------

    /// A phantom outside the world, with the maker's reference; its handle.
    pub fn create_phantom(&mut self, phantom: CachingShapePhantom) -> usize {
        self.phantoms.insert(WorldPhantom::CachingShape(phantom))
    }

    /// An AABB phantom outside the world, with the maker's reference; its handle.
    pub fn create_aabb_phantom(&mut self, phantom: AabbPhantom) -> usize {
        self.phantoms.insert(WorldPhantom::Aabb(phantom))
    }

    /// The caching shape phantom of handle `p`. Handle `p` naming an AABB phantom is a caller's error.
    pub fn phantom(&self, p: usize) -> &CachingShapePhantom {
        match &self.phantoms[p] {
            WorldPhantom::CachingShape(ph) => ph,
            WorldPhantom::Aabb(_) => panic!("phantom {p} is an hkpAabbPhantom, not a caching shape phantom"),
        }
    }

    /// The AABB phantom of handle `p`. Handle `p` naming a caching shape phantom is a caller's error.
    pub fn aabb_phantom(&self, p: usize) -> &AabbPhantom {
        match &self.phantoms[p] {
            WorldPhantom::Aabb(ph) => ph,
            WorldPhantom::CachingShape(_) => panic!("phantom {p} is a caching shape phantom, not an hkpAabbPhantom"),
        }
    }

    fn aabb_phantom_mut(&mut self, p: usize) -> &mut AabbPhantom {
        match &mut self.phantoms[p] {
            WorldPhantom::Aabb(ph) => ph,
            WorldPhantom::CachingShape(_) => panic!("phantom {p} is a caching shape phantom, not an hkpAabbPhantom"),
        }
    }

    fn caching_phantom_mut(&mut self, p: usize) -> &mut CachingShapePhantom {
        match &mut self.phantoms[p] {
            WorldPhantom::CachingShape(ph) => ph,
            WorldPhantom::Aabb(_) => panic!("phantom {p} is an hkpAabbPhantom, not a caching shape phantom"),
        }
    }

    /// The character proxy's registration `0x42CB90(add)` (`eax` = the object, `esi` = the proxy, `ret 4`; under the
    /// critical section `0xE79248`, here the one thread): `listener` goes into, or out of, the listener array of
    /// `owner`. An entity: its `+0xCC` block (`0x42CC60` / `0x42CD40`, [`RigidBody::add_entity_listener`] /
    /// [`RigidBody::remove_entity_listener`], the exe's listener the proxy's `+8`); a phantom: its `+0x8C` array
    /// (`0x42CDF0` / `0x42CE30`, [`CachingShapePhantom::add_phantom_listener`] /
    /// [`CachingShapePhantom::remove_phantom_listener`], the listener the proxy's `+0xC`). Handle `owner` naming an
    /// AABB phantom is a caller's error: it has no shape, so a caching phantom never takes it up (`0x8E7BE0`,
    /// `WorldPhantom::add_overlapping_collidable`), and no contact of a proxy names it.
    pub fn register_proxy(&mut self, owner: BroadphaseHandle, listener: u32, add: bool) {
        match owner {
            BroadphaseHandle::Entity(e) if add => self.entities.bodies[e].add_entity_listener(listener),
            BroadphaseHandle::Entity(e) => self.entities.bodies[e].remove_entity_listener(listener),
            BroadphaseHandle::Phantom(p) if add => self.caching_phantom_mut(p).add_phantom_listener(listener),
            BroadphaseHandle::Phantom(p) => self.caching_phantom_mut(p).remove_phantom_listener(listener),
        }
    }

    /// Takes the removals the proxy of listener id `listener` has not heard, oldest first.
    pub fn take_proxy_removals(&mut self, listener: u32) -> Vec<BroadphaseHandle> {
        let mut heard = Vec::new();
        self.proxy_removals.retain(|&(l, removed)| {
            if l == listener {
                heard.push(removed);
            }
            l != listener
        });
        heard
    }

    /// Whether handle `p` names a phantom: false once its last removeReference (`0x8DC750`) deleted it.
    pub fn phantom_exists(&self, p: usize) -> bool {
        self.phantoms.get(p).is_some()
    }

    /// `+0xE4`: the phantoms in the world, in array order.
    pub fn world_phantoms(&self) -> &[usize] {
        &self.world_phantoms
    }

    /// addReference (`0x8DC740`): one more holder of the phantom (its `+6`).
    pub fn reference_phantom(&mut self, p: usize) {
        let r = self.phantoms[p].references_mut();
        *r = r.checked_add(1).unwrap_or_else(|| panic!("0x8DC740: phantom {p} has 0xFFFF references"));
    }

    /// removeReference (`0x8DC750`): the phantom's count drops, and at 0 it is deleted. A phantom
    /// still in the world cannot reach 0 (the world holds a reference).
    pub fn release_phantom(&mut self, p: usize) {
        let ph = &mut self.phantoms[p];
        let r = ph.references_mut();
        *r = r.checked_sub(1).unwrap_or_else(|| panic!("0x8DC750: phantom {p} released with no reference"));
        if *r == 0 {
            if ph.in_world() {
                panic!("0x8DC750: phantom {p} deleted while in the world");
            }
            self.phantoms.remove(p);
        }
    }

    /// The phantom operations' lock test (`[world + 0x84] + [world + 0x88] != 0`, `0x8D7766`..`0x8D7774`,
    /// `0x8D66D6`..`0x8D66E4`, `0x8FA079`).
    fn phantoms_locked(&self) -> bool {
        self.lock_count + self.phantom_lock_count != 0
    }

    /// addPhantom `FUN_008D7760(world; phantom)`. Locked, it is queued (operation 0x0D) and answers
    /// false. Else, under the lock: the phantom's world (its collidable's motion is already its motion
    /// state), the world's reference (`FUN_008DC740`), the push onto `+0xE4`; `FUN_006AF880`: the
    /// phantom's calcAabb (slot 6) and the broadphase's float add (`+0x10`, [`Broadphase::add_f32`]) of
    /// its handle, then addPairs when it reported any; the phantom-added listeners (`FUN_008EA200` of
    /// the world, empty; `FUN_008F9CC0` of the phantom, whose listeners are the character proxies, their slot
    /// `+4` empty, `0x848E30`); the unlock.
    pub fn add_phantom(&mut self, p: usize, l: &mut dyn EntityListener) -> bool {
        if self.phantoms_locked() {
            self.queue(Operation::AddPhantom { phantom: p });
            return false;
        }
        if self.phantoms[p].in_world() {
            panic!("FUN_008D7760: phantom {p} is already in the world");
        }
        self.lock_count += 1;
        let ph = &mut self.phantoms[p];
        ph.set_in_world(true);
        *ph.references_mut() += 1;
        self.world_phantoms.push(p);
        let aabb = self.phantoms[p].calc_aabb(self.narrowphase.input.tolerance);
        let pairs = self.broadphase.add_f32(BroadphaseHandle::Phantom(p), &aabb);
        if !pairs.is_empty() {
            self.add_pairs(&pairs, l);
        }
        self.unlock(l);
        true
    }

    /// removePhantom `FUN_008D66D0(world; phantom)`. Locked, it is queued (operation 0x0E) and answers
    /// false. Else, under the lock: the phantom-removed listeners (`FUN_008EA2B0` of the world, empty;
    /// `FUN_008F9C80` of the phantom, the character proxies); `FUN_006AFC40`: the broadphase's removal (`+0x1C`) and removePairs of its pairs, which
    /// empties the phantom's cached agents; the phantom leaves `+0xE4` by swap-with-last
    /// (`0x8D673B`..`0x8D6768`; a phantom not found is a hard error where the exe writes index −1);
    /// its world cleared; the world's reference dropped; the unlock.
    pub fn remove_phantom(&mut self, p: usize, l: &mut dyn EntityListener) -> bool {
        if self.phantoms_locked() {
            self.queue(Operation::RemovePhantom { phantom: p });
            return false;
        }
        if !self.phantoms[p].in_world() {
            panic!("FUN_008D66D0: phantom {p} is not in the world");
        }
        self.lock_count += 1;
        // 0x8F9C80: slot +8 of the phantom listeners. A character proxy's is 0x94EE80, which first takes itself out of
        // the array (0x8F9D40); the rest of its work is the proxy's (`take_proxy_removals`).
        if let WorldPhantom::CachingShape(ph) = &mut self.phantoms[p] {
            let mut heard = Vec::new();
            ph.removed_from_world(|proxy| heard.push(proxy));
            for proxy in heard {
                ph.remove_phantom_listener(proxy);
                self.proxy_removals.push((proxy, BroadphaseHandle::Phantom(p)));
            }
        }
        let pairs = self.broadphase.remove(BroadphaseHandle::Phantom(p));
        if !pairs.is_empty() {
            self.remove_pairs(&pairs, l);
        }
        let i = self.world_phantoms.iter().position(|&q| q == p).unwrap_or_else(|| panic!("FUN_008D66D0 0x8D674F: phantom {p} is not in the world's phantom array; the exe writes its index -1"));
        self.world_phantoms.swap_remove(i);
        self.phantoms[p].set_in_world(false);
        self.release_phantom(p);
        self.unlock(l);
        true
    }

    /// setPosition `0x8E7860(position, extraTolerance)` of phantom `p`: the translation, and in the
    /// world the AABB set of the box it answers ([`Self::set_phantom_aabb`]).
    pub fn set_phantom_position(&mut self, p: usize, position: Vec4, extra_tolerance: f32, l: &mut dyn EntityListener) {
        let tol = self.narrowphase.input.tolerance;
        if let Some(aabb) = self.caching_phantom_mut(p).set_position(position, tol, extra_tolerance) {
            self.set_phantom_aabb(p, &aabb, l);
        }
    }

    /// setTransform `0x8E7800(transform)` of phantom `p`: the motion state's transform, and in the
    /// world the AABB set of the box it answers ([`Self::set_phantom_aabb`]).
    pub fn set_phantom_transform(&mut self, p: usize, transform: &Transform, l: &mut dyn EntityListener) {
        let tol = self.narrowphase.input.tolerance;
        if let Some(aabb) = self.caching_phantom_mut(p).set_transform(transform, tol) {
            self.set_phantom_aabb(p, &aabb, l);
        }
    }

    /// The AABB set `FUN_008FA060(phantom; aabb)` (its body behind the SecuROM split at `0x8FA073` is
    /// `0x8FA079`..`0x8FA2E1`). Locked, it is queued (operation 0x11, with a copy of the box). Else,
    /// under the lock (and the broadphase's critical section `0x907C90` / `0x907CA0`): the broadphase's
    /// float update of the one phantom (`+0x28`, [`Broadphase::update_f32`]); when it reports a new or a
    /// deleted pair, removeDuplicates `FUN_008CD850`, removePairs, addPairs, and the phantom's overlap
    /// listeners `FUN_008F9C00` (empty); the unlock.
    pub fn set_phantom_aabb(&mut self, p: usize, aabb: &FloatAabb, l: &mut dyn EntityListener) {
        if self.phantoms_locked() {
            self.queue(Operation::SetPhantomAabb { phantom: p, aabb: *aabb });
            return;
        }
        self.lock_count += 1;
        let (mut new, mut del) = self.broadphase.update_f32(&[(BroadphaseHandle::Phantom(p), *aabb)]);
        if !new.is_empty() || !del.is_empty() {
            remove_duplicates(&mut new, &mut del);
            self.remove_pairs(&del, l);
            self.add_pairs(&new, l);
        }
        self.unlock(l);
    }

    /// The AABB phantom's setAabb `0x8DE700(aabb)` of phantom `p`: the box stored by `fld`/`fstp`
    /// ([`AabbPhantom::store_aabb`]), then `jmp 0x8FA060` with the stored box as its argument
    /// (`0x8DE70E`, [`Self::set_phantom_aabb`]). `0x8FA060` takes no world test before the lock test
    /// (`0x8FA079`): the AABB phantoms the port makes are in the world whenever this runs (the car's box
    /// move `0x432940` requires owner `+0x68`, set only by the create arm's add).
    pub fn set_aabb_phantom_aabb(&mut self, p: usize, aabb: &FloatAabb, l: &mut dyn EntityListener) {
        let ph = self.aabb_phantom_mut(p);
        ph.store_aabb(aabb);
        let stored = ph.aabb;
        self.set_phantom_aabb(p, &stored, l);
    }

    /// The AABB phantom `p`'s box words `+0xA0`..`+0xBC` written as they are, with no broadphase
    /// update: a memory write, not an exe routine (no exe code stores the box without `0x8FA060`). It
    /// is the store of the wheel-cast gate's clip rows (the notes repo's `car_wheel_cast.py` writes
    /// `+0xA0` over the capture), which the owner raycast `0x432A30` reads; the overlap array stays.
    pub fn store_aabb_phantom_box(&mut self, p: usize, aabb: &FloatAabb) {
        self.aabb_phantom_mut(p).aabb = *aabb;
    }

    /// The store the game's setLayerAndGroup `FUN_0041ECC0` makes for a phantom's single shape: the
    /// collidable's filter info `+0x1C`, phantom `+0x2C`. Nothing else changes; the world re-filters
    /// the phantom only through [`Self::update_collision_filter_on_phantom`].
    pub fn set_phantom_filter_info(&mut self, p: usize, filter_info: u32) {
        self.phantoms[p].set_collision_filter_info(filter_info);
    }

    /// updateCollisionFilterOnPhantom `0x8D9DA0(phantom, updateShapeCollectionFilter)`. The PC entry is
    /// split at `0x8D9DA9`, and its body resumes readable at `0x8D9DAF`. The x360 twin `FUN_82626698`
    /// (monitor labels LtUpdateFilterOnPhantom / Stbroadphase / StUpdateOverlaps / StcollectionFilter)
    /// reads whole.
    ///
    /// - With `+0x84` set, it queues operation 0x13 with the mode (`0x8D9DC4`). The x360 twin tests
    ///   `+0x84` alone; the PC test sits inside the split.
    /// - Otherwise it runs with `+0x84` = 1 (`0x8D9DE1`):
    ///   1. The broadphase re-query `+0x44` ([`Broadphase::requery`]) of the phantom's handle.
    ///   2. For each pair whose other side is not the phantom itself, `0x8D6010` (x360 `FUN_82621950`,
    ///      [`Self::update_phantom_overlap`]).
    ///   3. With the mode set, the phantom's slot 11 `0x8E7B50`
    ///      ([`Self::update_phantom_shape_collection_filter`]).
    ///   4. The unlock.
    ///
    /// A phantom in no world is a hard error: the exe reads its world `+8` and goes through null.
    pub fn update_collision_filter_on_phantom(&mut self, p: usize, update_shape_collection_filter: bool, l: &mut dyn EntityListener) {
        if !self.phantoms[p].in_world() {
            panic!("0x8D9DA0: phantom {p} is in no world; the exe reads through its null world pointer");
        }
        if self.lock_count != 0 {
            self.queue(Operation::UpdateFilterOnPhantom { phantom: p, update_shape_collection_filter });
            return;
        }
        self.lock_count = 1;
        let me = BroadphaseHandle::Phantom(p);
        for (_, other) in self.broadphase.requery(me) {
            if other != me {
                self.update_phantom_overlap(p, other);
            }
        }
        if update_shape_collection_filter {
            self.update_phantom_shape_collection_filter(p);
        }
        self.unlock(l);
    }

    /// The store of a body's collision filter info `+0x2C` (the winch's `mov [body+0x2C], …`, `0x443CA4`, `0x4433EB`,
    /// `0x44491B`); the world re-filters it only through [`Self::update_collision_filter_on_entity`].
    pub fn set_entity_filter_info(&mut self, e: usize, filter_info: u32) {
        self.narrowphase.body_mut(e).collision_filter_info = filter_info;
    }

    /// updateCollisionFilterOnEntity `0x8D9FE0(entity, mode, collection)` (`ws-release1/w5_dis_8d9fe0.txt`). Locked,
    /// it is queued (operation 0x12). Else under the lock:
    /// 1. mode 0 (`full_check`): the broadphase re-query of the entity's handle; each pair whose other side is a phantom
    ///    goes to `0x8D6010` ([`Self::update_phantom_overlap`]) and, with the collection flag, the phantom's slot
    ///    `+0x2C`, and leaves the list by the last pair taking its place; removeDuplicates `0x8CD850` of the entity's
    ///    agent pairs against what is left;
    /// 2. each agent of the entity's collisionEntries: refused by the filter or of collision quality 0
    ///    (`[world+0x74] + 0x1BB0`), destroyed (`0x8EB480`) with its island's split request (`+0x25` &= 0xFD, |= 1);
    ///    else, with the collection flag, `0x908C00` ([`Narrowphase::update_entry_filter`]);
    /// 3. the pairs left of step 1 through addPairs `0x8CD7A0`; the unlock.
    ///
    /// The exe has no shape test here. For a body without a shape, which the broadphase never took, step 1
    /// re-queries whatever node the handle's id word names; the port keeps no id for such a body, leaves step 1
    /// out and says so once. Steps 2 and 3 find nothing: it has no agent.
    pub fn update_collision_filter_on_entity(&mut self, e: usize, full_check: bool, update_shape_collection_filter: bool, l: &mut dyn EntityListener) {
        if self.lock_count != 0 {
            self.queue(Operation::UpdateFilterOnEntity { entity: e, full_check, update_shape_collection_filter });
            return;
        }
        self.lock_count += 1;
        let me = BroadphaseHandle::Entity(e);
        let mut pairs: Vec<(BroadphaseHandle, BroadphaseHandle)> = Vec::new();
        if full_check && !self.has_shape(e) {
            static SAID: std::sync::Once = std::sync::Once::new();
            say_once(&SAID, || format!("0x008D9FE0: the filter update of entity {e}, which has no shape, re-queries a broadphase handle the port does not keep; no re-query"));
        } else if full_check {
            pairs = self.broadphase.requery(me).into_iter().collect();
            let mut i = 0;
            while i < pairs.len() {
                if let BroadphaseHandle::Phantom(p) = pairs[i].1 {
                    self.update_phantom_overlap(p, me);
                    if update_shape_collection_filter {
                        self.update_phantom_shape_collection_filter(p);
                    }
                    pairs.swap_remove(i);
                    continue;
                }
                i += 1;
            }
            let mut existing: Vec<(BroadphaseHandle, BroadphaseHandle)> = self.narrowphase.body(e).collision_entries.iter().map(|&(_, other)| (me, BroadphaseHandle::Entity(other))).collect();
            remove_duplicates(&mut existing, &mut pairs);
        }
        let mut i = 0;
        while i < self.narrowphase.body(e).collision_entries.len() {
            let (id, other) = self.narrowphase.body(e).collision_entries[i];
            let enabled = self.narrowphase.filter.is_collision_enabled(self.filter_info(BroadphaseHandle::Entity(other)), self.filter_info(me));
            if !enabled || self.narrowphase.pair_quality(e, other) == 0 {
                let own = self.island_of(e);
                self.destroy_agent(id, e, other, l);
                self.islands[own].request_split();
                continue;
            }
            if update_shape_collection_filter {
                let t = self.entry_island(id, e, other);
                let k = self.islands[t].track.iter().position(|x| x.id == id).unwrap_or_else(|| panic!("0x908C00: agent entry {id} of entity {e} is on no track"));
                let HavokWorld { narrowphase, entities, islands, .. } = self;
                narrowphase.update_entry_filter(entities, &mut islands[t].track[k]);
                self.play_owner_calls(l);
            }
            i += 1;
        }
        if !pairs.is_empty() {
            self.add_pairs(&pairs, l);
        }
        self.unlock(l);
    }

    /// updateCollisionFilterOnWorld `0x8DBC46(scan_tracks, collection)` (entry `0x8DBC40`, through the stub `0x544266`).
    /// The exe's two stack arguments are `scan_tracks` (`[esp+0xB0]` at `0x8DBCBA`: 0 takes the entity form) and
    /// `collection` (`[esp+0xB4]`, pushed as the third argument of each entity call at `0x8DBCF5`).
    ///
    /// Locked (`+0x84`), it is queued as operation 0x14 (`0x8DBC6B`). Else `+0x8C` is set (`0x8DBC83`) and:
    /// - `scan_tracks` clear: for each island of the active array `+0x28`, then of the inactive array `+0x34`, for each
    ///   entity of the island, `0x8D9FE0(entity, 0, collection)` ([`Self::update_collision_filter_on_entity`] with
    ///   `full_check`; the third argument is the caller's, not the loop index the decompiler shows); then for each phantom
    ///   of `+0xE4`, `0x8D9DA0(phantom, collection)`.
    /// - `scan_tracks` set: `+0x84` rises; for each island of the active then the inactive array, each agent entry of its
    ///   track in order whose collidables (`+0x10`, `+0x14`) the filter refuses, or whose collision quality
    ///   (`[world+0x74] + 0x1BB0`, [`Narrowphase::pair_quality`]) is 0, is collected and its island's split check is
    ///   requested (`0x8DBEDF`–`0x8DBEE8`); any other entry, with `collection` = 1, goes to `0x908C00`
    ///   ([`Narrowphase::update_entry_filter`]). The collected entries are destroyed (`0x8EB480`), last collected first,
    ///   when that island's walk ends. The lock count drops by one without running the queue.
    ///
    /// Then `+0x8C` is cleared (`0x8DBD8A`) and, with the lock count 0, the pending operations run (`0x8DBD9F`).
    pub fn update_collision_filter_on_world(&mut self, scan_tracks: bool, collection: u8, l: &mut dyn EntityListener) {
        if self.lock_count != 0 {
            self.queue(Operation::UpdateFilterOnWorld { scan_tracks, collection });
            return;
        }
        self.operations_held = true;
        if !scan_tracks {
            for inactive in [false, true] {
                let mut i = 0;
                while i < if inactive { self.inactive.len() } else { self.active.len() } {
                    let island = if inactive { self.inactive[i] } else { self.active[i] };
                    let mut k = 0;
                    while k < self.islands[island].entities.len() {
                        let e = self.islands[island].entities[k];
                        self.update_collision_filter_on_entity(e, true, collection != 0, l);
                        k += 1;
                    }
                    i += 1;
                }
            }
            let mut i = 0;
            while i < self.world_phantoms.len() {
                let p = self.world_phantoms[i];
                self.update_collision_filter_on_phantom(p, collection != 0, l);
                i += 1;
            }
        } else {
            self.lock_count += 1;
            for inactive in [false, true] {
                let mut i = 0;
                while i < if inactive { self.inactive.len() } else { self.active.len() } {
                    let island = if inactive { self.inactive[i] } else { self.active[i] };
                    let mut destroyed: Vec<(u64, usize, usize)> = Vec::new();
                    for k in 0..self.islands[island].track.len() {
                        let (id, a, b) = {
                            let e = &self.islands[island].track[k];
                            (e.id, e.a, e.b)
                        };
                        let enabled = self.narrowphase.filter.is_collision_enabled(self.filter_info(BroadphaseHandle::Entity(a)), self.filter_info(BroadphaseHandle::Entity(b)));
                        if !enabled || self.narrowphase.pair_quality(a, b) == 0 {
                            destroyed.push((id, a, b));
                            self.islands[island].request_split();
                        } else if collection == 1 {
                            let HavokWorld { narrowphase, entities, islands, .. } = self;
                            narrowphase.update_entry_filter(entities, &mut islands[island].track[k]);
                            self.play_owner_calls(l);
                        }
                    }
                    while let Some((id, a, b)) = destroyed.pop() {
                        self.destroy_agent(id, a, b, l);
                    }
                    i += 1;
                }
            }
            self.lock_count -= 1;
        }
        self.operations_held = false;
        if self.lock_count == 0 {
            self.run_pending(l);
        }
    }

    /// setCollisionFilter `0x8DC490(filter, update_filter, scan_tracks, collection)`: the world's filter `+0x70` is the
    /// new one (the old one's reference dropped, the new one's raised) and the collision input's filter `+0x6C → +8`
    /// points at it; with `update_filter` set, then updateCollisionFilterOnWorld through the stub `0x544266` with the
    /// caller's two arguments. The exe's null-filter branch (a new `hkpNullCollisionFilter`) has no counterpart: the
    /// port's filter is a value.
    pub fn set_collision_filter(&mut self, filter: GroupFilter, update_filter: bool, scan_tracks: bool, collection: u8, l: &mut dyn EntityListener) {
        self.narrowphase.filter = filter;
        if update_filter {
            self.update_collision_filter_on_world(scan_tracks, collection, l);
        }
    }

    /// `0x8D6010(phantom, collidable, filter)`, read from its x360 twin `FUN_82621950`, for the
    /// collidable `other` that the phantom's node overlaps.
    ///
    /// It asks the phantom's slot 8 whether `other` is cached, then the world filter's collidable test
    /// (`filter + 8`, slot `+4`) with the phantom's collidable first. In the port that is
    /// [`GroupFilter::is_collision_enabled`] with `other`'s filter info first and the phantom's second,
    /// the order [`Self::add_pairs`] passes.
    ///
    /// - Enabled: a collidable not yet cached is added (slot 7). When `other` is a phantom (collidable
    ///   type byte `+0x18` = 2) that does not hold this one, it adds this one.
    /// - Disabled: a cached collidable is removed (slot 9). When `other` is a phantom that holds this
    ///   one, it removes this one.
    fn update_phantom_overlap(&mut self, p: usize, other: BroadphaseHandle) {
        let me = BroadphaseHandle::Phantom(p);
        let had = self.phantoms[p].is_overlapping_collidable_added(other);
        if self.narrowphase.filter.is_collision_enabled(self.filter_info(other), self.filter_info(me)) {
            if !had {
                let t = self.shape_type(other);
                self.phantoms[p].add_overlapping_collidable(other, t);
            }
            if let BroadphaseHandle::Phantom(q) = other {
                if !self.phantoms[q].is_overlapping_collidable_added(me) {
                    let t = self.shape_type(me);
                    self.phantoms[q].add_overlapping_collidable(me, t);
                }
            }
        } else {
            if had {
                self.phantoms[p].remove_overlapping_collidable(other);
            }
            if let BroadphaseHandle::Phantom(q) = other {
                if self.phantoms[q].is_overlapping_collidable_added(me) {
                    self.phantoms[q].remove_overlapping_collidable(me);
                }
            }
        }
    }

    /// The caching phantom's slot 11 updateShapeCollectionFilter `0x8E7B50`. It takes a copy of the
    /// world's collision input (`[world + 0x6C]`, 0x50 bytes) and a constraint owner. Then, for each
    /// cached agent in order, it calls the agent's slot `+0x20` with (phantom collidable, other
    /// collidable, input, owner). By agent2 type:
    ///
    /// - #29 (vtable `0xB5875C`) and #38 (`0xB57724`): slot `+0x20` is `0x8C1FA0`, `ret 0x10`.
    /// - #19 (`0xB57254`, capsule against the game's list): slot `+0x20` is `0x8AE720`. It calls
    ///   `0x90BB20(agent + 0x10, …)`, the 1n track walk `0x90B6D0` with the per-entry update
    ///   `0x90BA10` over the agent's child agents. The port's #19 agent holds no 1n track and no child
    ///   agent: the port runs none of the agent's own collision calls, the only things that make child
    ///   agents. So there is no child to re-filter.
    ///
    /// Any other agent2 type is a hard error naming its slot to read.
    ///
    /// The AABB phantom's slot 11 (`0xB594F4`) is `0x6C8210`, a bare `ret`.
    fn update_phantom_shape_collection_filter(&self, p: usize) {
        let WorldPhantom::CachingShape(ph) = &self.phantoms[p] else {
            return;
        };
        for d in ph.collision_details() {
            match d.agent2_type {
                19 | 29 | 38 => {}
                t => panic!("0x8E7B50: phantom {p} caches an agent of agent2 type {t}, whose slot +0x20 (updateShapeCollectionFilter) is not read"),
            }
        }
    }

    // ---- the step ------------------------------------------------------------------------------

    /// stepBegin `FUN_008F72C0(dt)` up to its actions: the deferral flag (simulation `+0x68`,
    /// `0x8F7300`), the world lock (`0x8F7307`), the queue's defer flag (`0x8F7314`); the step's
    /// times and the world-time reset `FUN_008FA410` over the active islands (each body's com0.w
    /// moved, each island's agent times walked with the step's end before and after the reset,
    /// `0x8FA54B`–`0x8FA565`); the step info into the collision input; the dirty-island cleanup
    /// ([`Self::cleanup`], `0x8F73C7`); the solver info's step fields.
    pub fn step_begin(&mut self, dt: f32, l: &mut dyn EntityListener) -> Step {
        if self.stepping {
            panic!("FUN_008F72C0: the world's step began twice");
        }
        self.stepping = true;
        self.lock_count += 1;
        self.defer_merges = true;
        let (info, time_reset) = if self.world.time_reset_due(self.world.current_psi_time) {
            let handles: Vec<usize> = self.active.iter().flat_map(|&i| self.islands[i].entities.iter().copied()).collect();
            let world = &mut self.world;
            with_motions(&mut self.entities, &handles, |motions| world.step_times(dt, motions))
        } else {
            self.world.step_times(dt, &mut [])
        };
        if let Some((old_end, new_end)) = time_reset {
            for k in 0..self.active.len() {
                let i = self.active[k];
                narrowphase::shift_times(&mut self.islands[i].track, old_end, new_end);
            }
        }
        self.narrowphase.input.step_info = info;
        self.cleanup(l);
        self.world.step_of(info, time_reset)
    }

    /// `FUN_008F2650`, the actions of stepBegin (`0x8F74FB`, `world + 0xA0` set): for each active
    /// island in array order, each of its actions in list order (`vtbl[+0xC]` with the step info, no
    /// null test: a null is a hard error where the exe calls through it), `apply` being the caller's
    /// application of an action by its handle. The pass runs only when the world has an active
    /// island (`0x8F74E5`: `[world + 0x2C]` > 0). Then the deactivation frame flags
    /// (`0x8F753E`–`0x8F758B`) and the active array's size for the finish (simulation `+0xF4`).
    pub fn apply_actions(&mut self, step: &Step, apply: &mut dyn FnMut(&mut HavokWorld, usize, &Step)) {
        if !self.active.is_empty() {
            // 0x8F74E9..0x8F7503: with processActionsInSingleThread set the phantom lock count is
            // lowered around the pass, so a phantom operation an action makes is not queued.
            self.phantom_lock_count -= 1;
            let mut i = 0;
            while i < self.active.len() {
                let island = self.active[i];
                let mut k = 0;
                while k < self.islands[island].actions.len() {
                    let action = self.islands[island].actions[k].unwrap_or_else(|| panic!("FUN_008F2650: island {island}'s action list holds a null at {k}; the exe calls through it"));
                    apply(self, action, step);
                    k += 1;
                }
                i += 1;
            }
            self.phantom_lock_count += 1;
        }
        self.world.advance_deactivation_flags();
        self.active_at_step_begin = self.active.len();
    }

    /// The integrate job `FUN_009001B0` of `island`: the per-step counter and the split decision
    /// (`0x9002CC`–`0x900330`: with no sparse bit, a requested split on every eighth count); the
    /// single-object integrator `FUN_008EC5B0` for an island without a constraint, else the
    /// single-CPU solver `FUN_008FD040` ([`solve_island`]), each followed by `FUN_008EF520` over the
    /// island's entities (`0x90039E`, `0x8FD717`); the header's deactivation flag kept only when the
    /// integrators answer more than 5 (`0x900425`); then the split (`FUN_008FE740`, `0x900431`).
    pub fn integrate_job(&mut self, island: usize, step: &Step) -> (StepOutcome, TaskHeader) {
        let isl = &mut self.islands[island];
        isl.split_counter = isl.split_counter.wrapping_add(1);
        if isl.flags25 & 0x0C != 0 {
            panic!("FUN_009001B0 0x9002FE: island {island} has its sparse bits set (+0x25 = 0x{:02X}); that branch of the split decision is not ported (no setter of those bits is reachable with world+0xA4 = 1)", isl.flags25);
        }
        let split = isl.flags25 & 3 != 0 && isl.split_counter & 7 == 0;
        let entities = isl.entities.clone();
        let outcome = if isl.num_constraints == 0 {
            let inactive_frames = with_motions(&mut self.entities, &entities, |motions| integrate_single_object(&self.world.solver_info, step, motions));
            StepOutcome { inactive_frames, solved: false, impulse_limit_breaches: Vec::new() }
        } else {
            let (inactive_frames, impulse_limit_breaches) = solve_island(&mut self.entities, &self.islands[island], island, &self.world, step);
            StepOutcome { inactive_frames, solved: true, impulse_limit_breaches }
        };
        for &e in &entities {
            let motion = self.entities.bodies[e].motion.clone();
            self.narrowphase.update_aabb(e, &motion);
        }
        let mut header = TaskHeader { island, may_deactivate: outcome.inactive_frames > DEACTIVATION_FRAMES, new_islands: Vec::new() };
        if split {
            self.split_in_job(island, &mut header.new_islands);
        }
        (outcome, header)
    }

    /// The broadphase job `FUN_008FE2E0` of `island` under the header `may_deactivate` flag of its
    /// integrate job (a split-off island's job reads its parent's header): the deactivation request
    /// when the flag is set, the island is marked active and has no sparse bit (`0x8FE323`–`0x8FE349`,
    /// `world + 0xC5` set); the broadphase's update with every entity's expanded record, in entity
    /// order (`FUN_0092CB10`; a record that is invalid is written first, `0x92CCBB`); removeDuplicates
    /// `FUN_008CD850`; removePairs, then addPairs. `FUN_0092CB10` has no shape test: an entity without a shape
    /// would fault it in `0x8EF520` ([`CollisionBody::update_aabb`]); here it is passed over, having no record
    /// and no broadphase node.
    pub fn broadphase_job(&mut self, island: usize, may_deactivate: bool, l: &mut dyn EntityListener) {
        let isl = &self.islands[island];
        if may_deactivate && isl.is_marked_active() && isl.flags25 & 0x0C == 0 {
            self.request_deactivation(island);
        }
        let entities = self.islands[island].entities.clone();
        let mut objects: Vec<(BroadphaseHandle, Aabb32)> = Vec::with_capacity(entities.len());
        for &e in &entities {
            if !self.has_shape(e) {
                continue;
            }
            if self.narrowphase.body(e).entity_aabb.is_none_or(|r| r.needs_update()) {
                let motion = self.entities.bodies[e].motion.clone();
                self.narrowphase.update_aabb(e, &motion);
            }
            let record = self.narrowphase.body(e).entity_aabb.unwrap_or_else(|| panic!("FUN_008EF520 wrote no record for entity {e}"));
            objects.push((BroadphaseHandle::Entity(e), record.expanded()));
        }
        let (mut new, mut del) = self.broadphase.update(&objects);
        remove_duplicates(&mut new, &mut del);
        self.remove_pairs(&del, l);
        self.add_pairs(&new, l);
    }

    /// The narrowphase job `FUN_008FDA80` over `island`'s track in order (one job or several of
    /// `world + 0xD4` sectors each: for one thread the same sequence, `narrowphase_jobs.md` §5): per
    /// entry [`Narrowphase::process_entry`], then the job's constraint owner (vtable `0xB5A058`)
    /// turns what the entry's manager asked for into at most one command: the first-point calls less
    /// the last-point calls (`0x8FD9F0`, `0x8FDA00`), positive an add with the callback flags asked
    /// of a manager without a record (`0x8FDA10`), negative a remove; the flags are cleared after a
    /// zero count or an add (`0x8FDC9A`–`0x8FDD09`). After the walk the commands run in order
    /// (`FUN_009010F0`): an add is `FUN_008E1030` and then the record's flags, a remove
    /// `FUN_008E0BF0`.
    pub fn narrowphase_job(&mut self, island: usize, l: &mut dyn EntityListener) {
        enum Command {
            Add(usize, u8),
            Remove(usize),
        }
        let mut track = std::mem::take(&mut self.islands[island].track);
        let mut commands = Vec::new();
        let mut flags = 0u8;
        for e in &mut track {
            self.entities.counting_owner = true;
            self.narrowphase.process_entry(&mut self.entities, e);
            self.entities.counting_owner = false;
            let (mut count, mut constraint) = (0i32, None);
            for call in std::mem::take(&mut self.entities.owner_calls) {
                match call {
                    OwnerCall::Add(c) => {
                        count += 1;
                        constraint = Some(c);
                    }
                    OwnerCall::Remove(c) => {
                        count -= 1;
                        constraint = Some(c);
                    }
                    OwnerCall::RequestCallback(c, f) => {
                        let m = &mut self.entities.managers[c];
                        if m.in_island() {
                            m.callback_request_flags |= f;
                        } else {
                            flags |= f;
                        }
                    }
                }
            }
            if count > 0 {
                commands.push(Command::Add(constraint.expect("a counted call names its constraint"), flags));
                flags = 0;
            } else if count < 0 {
                commands.push(Command::Remove(constraint.expect("a counted call names its constraint")));
            } else {
                flags = 0;
            }
        }
        if !self.islands[island].track.is_empty() {
            panic!("FUN_008FDA80: island {island}'s track got entries during its narrowphase job");
        }
        self.islands[island].track = track;
        for command in commands {
            match command {
                Command::Add(c, f) => {
                    self.add_constraint(ConstraintRef::Contact(c), l);
                    self.entities.managers[c].callback_request_flags |= f;
                }
                Command::Remove(c) => self.remove_constraint(ConstraintRef::Contact(c)),
            }
        }
    }

    /// The finish `FUN_008F7B60`: the islands appended to the active array since stepBegin are
    /// sorted by the uid of their first entity (`FUN_0092F040` with `0x8F6F30`, when there are
    /// several) and take their indices (`0x8F7BA6`–`0x8F7BF7`); the deferred pairs lose their
    /// duplicates and are ordered ([`finish_deferred`]); each deferred add, in order, merges the two
    /// islands directly when they differ (`0x8F7D2F`), then, unless its quality is 0, gets its agent
    /// (`FUN_008EB300`) and is collided at once with the island as its constraint owner
    /// (`0x8F7DE4`, `0x8F7E0E`); each deferred remove whose entry exists ends it (`FUN_008EB480`);
    /// the deferral flag and the queue's defer flag are cleared and the world unlocked, where the
    /// queued operations run (`0x8F7F1A`–`0x8F7F46`); then the simulation's time advances
    /// (`0x8F7F4B`–`0x8F7F54`).
    pub fn step_finish(&mut self, l: &mut dyn EntityListener) {
        if !self.stepping {
            panic!("FUN_008F7B60: the world's step did not begin");
        }
        let first = self.active_at_step_begin;
        if self.active.len() > first + 1 {
            let mut keyed: Vec<(usize, u32)> = self.active[first..].iter().map(|&i| (i, self.first_uid(i))).collect();
            let hi = keyed.len() as i32 - 1;
            hoare_quicksort(&mut keyed, &|a: &(usize, u32), b: &(usize, u32)| a.1 < b.1, 0, hi);
            for (k, (i, _)) in keyed.into_iter().enumerate() {
                self.active[first + k] = i;
            }
        }
        for i in first..self.active.len() {
            let h = self.active[i];
            self.islands[h].storage_index = i as u16;
        }
        if !self.deferred_adds.is_empty() || !self.deferred_removes.is_empty() {
            let (mut adds, mut removes) = (std::mem::take(&mut self.deferred_adds), std::mem::take(&mut self.deferred_removes));
            finish_deferred(&mut adds, &mut removes, |e| self.entities.bodies[e].uid as i32);
            for (a, b) in adds {
                let (ia, ib) = (self.island_of(a), self.island_of(b));
                if ia != ib {
                    self.merge_islands(ia, ib, l);
                }
                if self.narrowphase.pair_quality(a, b) == 0 {
                    continue;
                }
                let (t, place) = self.create_agent(a, b, l);
                let mut entry = self.islands[t].track.remove(place);
                self.narrowphase.process_entry(&mut self.entities, &mut entry);
                self.islands[t].track.insert(place, entry);
                self.play_owner_calls(l);
            }
            for (a, b) in removes {
                if let Some(id) = self.narrowphase.find_entry(a, b) {
                    self.destroy_agent(id, a, b, l);
                }
            }
        }
        self.stepping = false;
        self.defer_merges = false;
        self.unlock(l);
        self.world.step_end();
    }

    /// One step of the game's `dt` (see the module doc for the order): [`Self::step_begin`],
    /// [`Self::apply_actions`] with the caller's `apply`, the integrate job of every active island in
    /// ascending index, then per island in descending index its broadphase and narrowphase jobs, the
    /// islands its split made being appended to the active array when its broadphase job is taken
    /// (`0x901140`: each its `+0x20` there) and run right after it in their order under its header,
    /// then [`Self::step_finish`]. Answers each island's integrate outcome, in job order.
    pub fn step(&mut self, dt: f32, l: &mut dyn EntityListener, apply: &mut dyn FnMut(&mut HavokWorld, usize, &Step)) -> Vec<(usize, StepOutcome)> {
        let step = self.step_begin(dt, l);
        self.apply_actions(&step, apply);
        let mut outcomes = Vec::new();
        let mut headers = Vec::new();
        for i in 0..self.active_at_step_begin {
            let island = self.active[i];
            let (outcome, header) = self.integrate_job(island, &step);
            outcomes.push((island, outcome));
            headers.push(header);
        }
        for header in headers.into_iter().rev() {
            for &n in &header.new_islands {
                self.islands[n].storage_index = self.active.len() as u16;
                self.active.push(n);
            }
            self.broadphase_job(header.island, header.may_deactivate, l);
            self.narrowphase_job(header.island, l);
            for &n in &header.new_islands {
                self.broadphase_job(n, header.may_deactivate, l);
                self.narrowphase_job(n, l);
            }
        }
        self.step_finish(l);
        outcomes
    }
}

#[cfg(test)]
mod fn_vectors_settype_a {
    //! The functions of setMotionType in a world against the exe's runs. The structures are the harness's: each row
    //! builds the port's world from the row's memory and compares what the port does with what the exe wrote and which
    //! callees it called.

    use super::*;
    use crate::hkp::chain::BallSocketChain;
    use crate::hkp::entity::fn_vectors_world_ops::motion_at;
    use crate::hkp::entity::{Material, MotionTypeChange, RigidBody, RESPONSE_SIMPLE_CONTACT};
    use crate::hkp::joint::{JointData, RagdollLimits};
    use crate::hkp::motion::{Motion, MOTION_FIXED};
    use crate::hkp::shape::{CapsuleShape, ChildShape, Convex, ListChild, ListShape};
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    fn half(b: &[u8], off: usize) -> u16 {
        u16::from_le_bytes([b[off], b[off + 1]])
    }

    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}: {}", c.index, c.detail);
        }
        v
    }

    fn a_body(motion: Motion) -> RigidBody {
        RigidBody::new(motion, Material { response_type: RESPONSE_SIMPLE_CONTACT, friction: 1.0, restitution: 0.0 }, 2, 0xFFFF)
    }

    fn a_list() -> RootShape {
        let child = Convex::Capsule(CapsuleShape { radius: 0.4, vertex_a: [0.0, 1.4, 0.0, 0.4], vertex_b: [0.0, 0.4, 0.0, 0.4] });
        RootShape::List(ListShape::new(vec![ListChild { shape: ChildShape::Convex(child), collision_filter_info: 0 }]))
    }

    /// `0x6B2140` with a world, through [`HavokWorld::swap_motion_of`]: the motion, the quality type and the saved
    /// motion as the exe left them, and the child boxes of a collection re-made exactly when the exe called
    /// `0x8DD7D0`. Inputs: [0] the entity, [1] the type, [5] the saved block, [6] the world, [7] the simulation.
    #[test]
    fn fn_006b2140_world_swaps_the_motion() {
        let v = load(include_str!("../../tests/fn_vectors/006b2140_world.vec"), "0x006b2140");
        let (mut collapsed, mut remade, mut restored) = (0, 0, 0);
        for c in &v.cases {
            let (e_in, e_out, world, sim) = (&c.inputs[0], &c.outputs[0], &c.inputs[6], &c.inputs[7]);
            let (t, old_dyn) = (c.input_u32(1) as u8, c.input_u32(3) != 0);
            let mut w = HavokWorld::default();
            let sane = Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2);
            let e = w.create_entity(a_body(sane.clone()), a_list(), 0, half(e_in, 0x2A));
            w.narrowphase.update_aabb(e, &sane);
            w.entities.bodies[e].motion = motion_at(e_in, 0xD0);
            if !old_dyn {
                w.entities.bodies[e].saved_motion = Some(Box::new(motion_at(&c.inputs[5], 0)));
                w.entities.bodies[e].saved_quality = half(e_in, 0x1EC);
            }
            w.world.solver_info.deactivation_select_flags = [world[0x2C5], world[0x2C6]];
            w.world.solver_info.deactivation_integrate_counter = world[0x2C7];
            w.world.current_psi_time = f32::from_bits(word(sim, 0x14));
            w.swap_motion_of(e, t, true);
            assert_eq!(w.entities.bodies[e].motion, motion_at(e_out, 0xD0), "case {}: the motion", c.index);
            assert_eq!(w.narrowphase.body(e).quality_type, half(e_out, 0x2A), "case {}: the quality type", c.index);
            let calls = v.calls(c.index as usize, 2).expect("calls decode");
            let record = w.narrowphase.body(e).entity_aabb.expect("a record");
            assert_eq!(record.needs_update(), calls.len() == 1, "case {}: 0x8DD7D0", c.index);
            assert!(calls.len() <= 1 && calls.iter().all(|x| x.stub == "boxes"), "case {}", c.index);
            collapsed += usize::from(t == 7 && word(e_in, 0x13C) != 0);
            remade += calls.len();
            restored += usize::from(!old_dyn && t == 4);
        }
        assert!(collapsed > 30 && remade > 30 && restored >= 1, "{collapsed} collapsed, {remade} re-made, {restored} restored");
    }

    /// A dynamic body with a box motion, added to the world.
    fn a_mover(w: &mut HavokWorld) -> usize {
        let e = w.create_entity(a_body(Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2)), None, 0, 3);
        assert!(w.add_entity(e, ACTIVATE, &mut NoListener));
        e
    }

    /// A body outside the world's arrays, on island `island`, of motion type 7 or 6 (or the box type it is made with).
    fn a_loose(w: &mut HavokWorld, island: Option<usize>, motion_type: u8) -> usize {
        let e = w.create_entity(a_body(Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2)), a_list(), 0, 3);
        w.entities.bodies[e].motion.motion_type = motion_type;
        w.entities.bodies[e].island = island;
        e
    }

    /// An action of `entities` on island `island`, in the world, with `references`.
    fn an_action(w: &mut HavokWorld, entities: Vec<usize>, island: usize, references: u16) -> usize {
        let a = w.create_action(entities);
        w.actions[a].in_world = true;
        w.actions[a].island = Some(island);
        w.actions[a].references = references;
        a
    }

    /// `0x8D50D0`: with the world locked, the record the exe queued is the port's queued operation; else both apply the
    /// change. Inputs: [1] the type, [2] the activation, [3] the mode, [4] the world.
    #[test]
    fn fn_008d50d0_queues_the_change_under_the_lock() {
        let v = load(include_str!("../../tests/fn_vectors/008d50d0.vec"), "0x008d50d0");
        let (mut queued, mut applied) = (0, 0);
        for c in &v.cases {
            let lock = word(&c.inputs[4], 0x84) as i32;
            let (t, activation, mode) = (c.input_u32(1), c.input_u32(2), c.input_u32(3));
            assert!((0..=2).contains(&lock) && (4..=7).contains(&t), "case {}", c.index);
            let mut w = HavokWorld::default();
            let e = a_mover(&mut w);
            w.lock_count = lock;
            let answer = w.set_motion_type(e, t as u8, activation, mode == 0, &mut NoListener);
            let calls = v.calls(c.index as usize, 0).expect("calls decode");
            assert_eq!(calls.len(), 1, "case {}", c.index);
            if lock != 0 {
                let record = &calls[0].args[1].bytes;
                assert_eq!((calls[0].stub.as_str(), record[0], answer), ("queue", 4, MotionTypeChange::Queued), "case {}", c.index);
                let op = Operation::SetMotionType { entity: e, motion_type: record[8], activation: u32::from(record[9]), full_check: record[0xA] == 0 };
                assert_eq!(w.operations, vec![op], "case {}: the record's bytes", c.index);
                queued += 1;
            } else {
                assert_eq!(calls[0].stub, "apply", "case {}", c.index);
                assert!(answer != MotionTypeChange::Queued && w.operations.is_empty(), "case {}", c.index);
                if t >= 6 {
                    assert_eq!(w.motion(e).motion_type, t as u8, "case {}", c.index);
                }
                applied += 1;
            }
        }
        assert!(queued > 5 && applied > 5, "{queued} queued, {applied} applied");
    }

    /// `0x8D50D0` for an entity in no world (`0x8D50D8`): `0x6B15E0` at once. Inputs: [1] the type, [2] the
    /// activation, [3] the mode.
    #[test]
    fn fn_008d50d0_noworld_runs_at_once() {
        let v = load(include_str!("../../tests/fn_vectors/008d50d0_noworld.vec"), "0x008d50d0");
        let mut changed = 0;
        for c in &v.cases {
            let (t, activation, mode) = (c.input_u32(1), c.input_u32(2), c.input_u32(3));
            assert!((4..=7).contains(&t), "case {}", c.index);
            let mut w = HavokWorld::default();
            let e = w.create_entity(a_body(Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2)), None, 0, 3);
            w.lock_count = 1;
            let answer = w.set_motion_type(e, t as u8, activation, mode == 0, &mut NoListener);
            let calls = v.calls(c.index as usize, 0).expect("calls decode");
            let names: Vec<&str> = calls.iter().map(|x| x.stub.as_str()).collect();
            assert_eq!(names, ["apply"], "case {}", c.index);
            assert_eq!((calls[0].args[1].word, calls[0].args[3].word), (t, mode), "case {}: the arguments passed on", c.index);
            assert!(answer != MotionTypeChange::Queued && w.operations.is_empty(), "case {}: applied, whatever the lock", c.index);
            changed += usize::from(answer == MotionTypeChange::Changed);
        }
        assert!(changed > 3, "{changed}");
    }

    /// `0x6B15E0` with its callees recorded: the port changes nothing exactly when the exe calls nothing, moves the
    /// body between the fixed island and a moving one exactly when the exe takes the crossing path, and the exe's calls
    /// are in the order [`HavokWorld::cross_fixed`] makes them. The stubbed swap leaves the type byte, so the exe's
    /// joins after a body leaves type 7 (`0x6B1819`) do not run in these rows. Inputs: [0] the entity, [1] the type,
    /// [3] the filter update's mode; output: [3] the calls.
    #[test]
    fn fn_006b15e0_takes_the_path_and_calls_in_order() {
        let v = load(include_str!("../../tests/fn_vectors/006b15e0.vec"), "0x006b15e0");
        let (mut unchanged, mut swapped, mut to_fixed, mut from_fixed) = (0, 0, 0, 0);
        for c in &v.cases {
            let entity = &c.inputs[0];
            let (old, new, saved) = (entity[0xD8], c.input_u32(1) as u8, word(entity, 0x1E8) != 0);
            let mode = c.input_u32(3);
            assert!((4..=7).contains(&old) && (4..=7).contains(&new), "case {}", c.index);
            let mut w = HavokWorld::default();
            let motion = match old {
                MOTION_FIXED => Motion::new_fixed([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1),
                6 => Motion::new_keyframed([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1),
                _ => Motion { motion_type: old, ..Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2) },
            };
            let e = w.create_entity(a_body(motion), a_list(), 0, 3);
            assert!(w.add_entity(e, DO_NOT_ACTIVATE, &mut NoListener));
            if saved {
                w.entities.bodies[e].saved_motion = Some(Box::new(Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2)));
                w.entities.bodies[e].saved_quality = 3;
            }
            let was_fixed_island = w.island_of(e) == w.fixed_island;
            let references = w.entities.bodies[e].references;
            let answer = w.set_motion_type(e, new, c.input_u32(2), mode == 0, &mut NoListener);
            // The reference held over the change is returned, and `+0x8C` is left clear.
            assert_eq!((w.entities.bodies[e].references, half(&c.outputs[2], 6)), (references, half(entity, 6)), "case {}: the references", c.index);
            assert_eq!((w.operations_held, c.outputs[1][0x8C]), (false, 0), "case {}: +0x8C", c.index);
            let calls = v.calls(c.index as usize, 3).expect("calls decode");
            if let Some(collapse) = calls.iter().find(|x| x.stub == "collapse") {
                assert_eq!(collapse.args[0].word, word(&c.inputs[4], 0x190), "case {}: the collapse's time is world+0x190", c.index);
            }
            let names: Vec<&str> = calls.iter().map(|x| x.stub.as_str()).collect();
            assert_eq!(answer == MotionTypeChange::Unchanged, names.is_empty(), "case {}: {old} to {new}", c.index);
            let crossed = (w.island_of(e) == w.fixed_island) != was_fixed_island;
            assert_eq!(crossed, names.contains(&"constraints_off"), "case {}: {old} to {new}", c.index);
            if names.is_empty() {
                unchanged += 1;
                continue;
            }
            let want: Vec<&str> = if !crossed {
                swapped += 1;
                vec!["swap", "filter"]
            } else if new == MOTION_FIXED {
                to_fixed += 1;
                vec!["constraints_off", "actions_lone", "tracks", "out_of_island", "swap", "into_island", "actions_back", "merge_tracks", "collapse", "reset_info", "boxes", "listeners", "filter"]
            } else {
                from_fixed += 1;
                vec!["constraints_off", "actions_fixed", "tracks", "out_of_island", "swap", "into_island", "actions_back", "merge_tracks", "filter"]
            };
            assert_eq!(names, want, "case {}: {old} to {new}", c.index);
            let filter = calls.last().expect("the filter update");
            assert_eq!((filter.args[2].word, filter.args[3].word), (mode, 1), "case {}: the filter update's arguments", c.index);
        }
        assert!(unchanged > 5 && swapped > 5 && to_fixed > 5 && from_fixed > 3, "{unchanged} unchanged, {swapped} swapped, {to_fixed} to fixed, {from_fixed} from fixed");
    }

    /// `0x6B15E0` for a fixed body made dynamic, with its swap and its constraint take-off run as the exe's code: the
    /// constraints are added again (`0x6B17B0`) and the island merges asked for are the exe's (`0x6B1819`), in its order.
    /// Inputs: [0] the entity, [9] its collision entries, [10], [11] the partners.
    #[test]
    fn fn_006b15e0_joins_and_constraints() {
        let v = load(include_str!("../../tests/fn_vectors/006b15e0_joins.vec"), "0x006b15e0");
        let (mut joins, mut both_constraints, mut kept_apart) = (0, 0, 0);
        for c in &v.cases {
            let (entity, entries, partners) = (&c.inputs[0], &c.inputs[9], [&c.inputs[10], &c.inputs[11]]);
            let (n, nm, ns) = (word(entity, 0x60) as usize, usize::from(half(entity, 0x9C)), usize::from(half(entity, 0xA4)));
            assert!(n <= 2 && nm <= 1 && ns <= 1, "case {}", c.index);
            let mut w = HavokWorld::default();
            // Each body stands 100 m from the last, so that the broadphase makes no pair of its own.
            let mut placed = 0.0f32;
            let mut body = |w: &mut HavokWorld, motion_type: u8| {
                placed += 100.0;
                let at = [placed, 0.0, 0.0, 0.0];
                let motion = match motion_type {
                    MOTION_FIXED => Motion::new_fixed(at, [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1),
                    6 => Motion::new_keyframed(at, [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1),
                    _ => Motion::new(at, [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2),
                };
                // The collision quality by motion type: fixed 1, keyframed 2, a moving one 3.
                let quality = match motion_type {
                    MOTION_FIXED => 1,
                    6 => 2,
                    _ => 3,
                };
                let e = w.create_entity(a_body(motion), a_list(), 0, quality);
                assert!(w.add_entity(e, DO_NOT_ACTIVATE, &mut NoListener));
                e
            };
            // The constraints are added while the body moves (a constraint between two fixed bodies is left out), and
            // the body made fixed by hand afterwards: the record on its master list is one where it is body A.
            let e = body(&mut w, 4);
            // Each constraint's partner with the exe's instance: the first of the master records (input 12), of the
            // slave list (input 13).
            let mut constrained = Vec::new();
            for (count, is_master, instance) in [(nm, true, word(&c.inputs[12], 0)), (ns, false, word(&c.inputs[13], 0))] {
                for _ in 0..count {
                    let other = body(&mut w, 4);
                    constrained.push((other, instance));
                    let (a, b) = if is_master { (e, other) } else { (other, e) };
                    let joint = w.entities.create_joint(a, b, JointData::RagdollLimits(RagdollLimits::new()), 1);
                    assert!(w.add_joint(joint, &mut NoListener));
                }
            }
            let mut named = Vec::new();
            for (k, p) in partners.iter().take(n).enumerate() {
                let other = body(&mut w, p[0xD8]);
                // As a fixed body's agents are held: on the moving partner's island.
                let island = if p[0xD8] == MOTION_FIXED { w.island_of(e) } else { w.island_of(other) };
                let HavokWorld { narrowphase, entities, islands, .. } = &mut w;
                narrowphase.create_entry(entities, &mut islands[island].track, e, other);
                named.push((other, word(entries, 8 * k + 4) - 0x10));
            }
            w.entities.bodies[e].motion = Motion::new_fixed([100.0, 0.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1);
            w.entities.bodies[e].saved_motion = Some(Box::new(Motion::new([100.0, 0.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2)));
            w.entities.bodies[e].saved_quality = 3;
            w.narrowphase.body_mut(e).quality_type = 1;
            assert_eq!((w.entities.bodies[e].constraints_master.len(), w.entities.bodies[e].constraints_slave.len()), (nm, ns), "case {}", c.index);
            w.lock_count = 1;
            w.cross_fixed(e, c.input_u32(1) as u8, c.input_u32(2), c.input_u32(3) == 0, &mut NoListener);
            let calls = v.calls(c.index as usize, 2).expect("calls decode");
            let added = calls.iter().filter(|x| x.stub == "add").count();
            assert_eq!(added, nm + ns, "case {}: 0x8E1030", c.index);
            assert_eq!(w.entities.bodies[e].constraints_master.len() + w.entities.bodies[e].constraints_slave.len(), added, "case {}: the constraints are back", c.index);
            // Under the lock each re-add queues the merge with its partner, which gives the order of the re-adds.
            let exe_added: Vec<u32> = calls.iter().filter(|x| x.stub == "add").map(|x| x.args[1].word).collect();
            let port_added: Vec<u32> = w
                .operations
                .iter()
                .filter_map(|op| match op {
                    Operation::MergeIslands { a, b } => constrained.iter().find(|(h, _)| (h == a && *b == e) || (h == b && *a == e)).map(|(_, instance)| *instance),
                    _ => None,
                })
                .collect();
            assert_eq!(port_added, exe_added, "case {}: the order of the re-adds", c.index);
            let exe: Vec<u32> = calls.iter().filter(|x| x.stub == "join").map(|x| x.args[2].word).collect();
            let port: Vec<u32> = w
                .operations
                .iter()
                .filter_map(|op| match op {
                    Operation::MergeIslands { a, b } if *a == e => named.iter().find(|(h, _)| h == b).map(|(_, address)| *address),
                    _ => None,
                })
                .collect();
            assert_eq!(port, exe, "case {}: the merges", c.index);
            joins += exe.len();
            both_constraints += usize::from(nm == 1 && ns == 1);
            kept_apart += n - exe.len();
        }
        assert!(joins > 10 && both_constraints > 1 && kept_apart > 1, "{joins} joins, {both_constraints} with both constraints, {kept_apart} fixed partners");
    }

    /// `0x6AFD40`: the entity out of the world, and its island deleted exactly when the exe called `0x6B0140` and the
    /// island's destructor. Inputs: [0] the world, [2] the island.
    #[test]
    fn fn_006afd40_removes_from_the_island() {
        let v = load(include_str!("../../tests/fn_vectors/006afd40.vec"), "0x006afd40");
        let (mut deleted, mut kept_by_the_byte) = (0, 0);
        for c in &v.cases {
            let wanted = c.inputs[0][0xB8] != 0;
            let (index, others) = (half(&c.inputs[2], 0x20), word(&c.inputs[2], 0x4C) as usize);
            assert!(others <= 2, "case {}", c.index);
            let mut w = HavokWorld::default();
            let e = if index == NO_INDEX {
                let add = |w: &mut HavokWorld| {
                    let e = w.create_entity(a_body(Motion::new_fixed([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1)), None, 0, 1);
                    assert!(w.add_entity(e, DO_NOT_ACTIVATE, &mut NoListener));
                    e
                };
                let e = add(&mut w);
                for _ in 0..others {
                    add(&mut w);
                }
                e
            } else {
                let e = a_mover(&mut w);
                for _ in 0..others {
                    let other = a_mover(&mut w);
                    let (x, y) = (w.island_of(e), w.island_of(other));
                    w.merge_islands(x, y, &mut NoListener);
                }
                e
            };
            let island = w.island_of(e);
            w.want_simulation_islands = wanted;
            w.remove_from_island(e);
            let calls = v.calls(c.index as usize, 1).expect("calls decode");
            let names: Vec<&str> = calls.iter().map(|x| x.stub.as_str()).collect();
            let exe_deletes = names.contains(&"delete");
            assert_eq!(names, if exe_deletes { vec!["remove", "unlist", "delete"] } else { vec!["remove"] }, "case {}", c.index);
            assert_eq!(w.islands.get(island).is_none(), exe_deletes, "case {}: the island", c.index);
            assert_eq!((w.entities.bodies[e].in_world, word(&c.outputs[0], 8)), (false, 0), "case {}", c.index);
            deleted += usize::from(exe_deletes);
            kept_by_the_byte += usize::from(!wanted && index != NO_INDEX && others == 0);
        }
        assert!(deleted >= 3 && kept_by_the_byte >= 1, "{deleted} deleted, {kept_by_the_byte} kept by +0xB8");
    }

    /// `0x6AF9A0` with `+0xB8` clear: the body joins `active[0]`, whose `+0x24` takes the low byte of its uid, whatever
    /// the activation. Inputs: [1] the entity, [2] the activation; outputs: [0] the entity, [1] the island.
    #[test]
    fn fn_006af9a0_noislands_joins_the_first_island() {
        let v = load(include_str!("../../tests/fn_vectors/006af9a0_noislands.vec"), "0x006af9a0");
        for c in &v.cases {
            let (entity, island_out) = (&c.inputs[1], &c.outputs[1]);
            let mut w = HavokWorld::default();
            let first = a_mover(&mut w);
            let island = w.island_of(first);
            w.want_simulation_islands = false;
            let motion = Motion { motion_type: entity[0xD8], ..Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2) };
            let e = w.create_entity(a_body(motion), None, 0, 3);
            w.entities.bodies[e].uid = word(entity, 0xC0);
            w.add_entity_to_island(e, c.input_u32(2));
            let calls = v.calls(c.index as usize, 2).expect("calls decode");
            assert_eq!(calls.len(), 1, "case {}: one add", c.index);
            assert_eq!(calls[0].stub, "add", "case {}", c.index);
            assert_eq!((w.entities.bodies[e].island, w.active.len()), (Some(island), 1), "case {}: the island", c.index);
            assert_eq!(w.islands[island].split_counter, island_out[0x24], "case {}: +0x24", c.index);
            assert!(w.entities.bodies[e].in_world && word(&c.outputs[0], 8) != 0, "case {}: the world", c.index);
        }
        assert!(v.cases.len() > 10);
    }

    /// `0x6B1A00`: the constraints listed and taken off in the exe's order. Inputs: [1] the entity, [3] the master
    /// records, [4] the slave list; outputs: [1] the list's elements, then the calls of `0x8E0BF0`.
    #[test]
    fn fn_006b1a00_takes_the_constraints() {
        let v = load(include_str!("../../tests/fn_vectors/006b1a00.vec"), "0x006b1a00");
        let mut both = 0;
        for c in &v.cases {
            let (entity, masters, slaves) = (&c.inputs[1], &c.inputs[3], &c.inputs[4]);
            let (nm, ns) = (usize::from(half(entity, 0x9C)), usize::from(half(entity, 0xA4)));
            assert!(nm <= 3 && ns <= 3, "case {}", c.index);
            let mut w = HavokWorld::default();
            let e = a_mover(&mut w);
            let mut named = Vec::new();
            for (k, address) in (0..nm).map(|k| (k, word(masters, 0x30 * k))).chain((0..ns).map(|k| (nm + k, word(slaves, 4 * k)))) {
                let other = a_mover(&mut w);
                let (a, b) = if k < nm { (e, other) } else { (other, e) };
                let joint = w.entities.create_joint(a, b, JointData::RagdollLimits(RagdollLimits::new()), 1);
                assert!(w.add_joint(joint, &mut NoListener));
                named.push((ConstraintRef::Joint(joint), address));
            }
            assert_eq!((w.entities.bodies[e].constraints_master.len(), w.entities.bodies[e].constraints_slave.len()), (nm, ns), "case {}", c.index);
            let island = w.island_of(e);
            w.islands[island].flags25 = 0;
            let taken: Vec<u32> = w.take_constraints(e).iter().map(|x| named.iter().find(|(c, _)| c == x).expect("a row's constraint").1).collect();
            let count = word(&c.outputs[0], 4) as usize;
            assert!(count <= 6, "case {}", c.index);
            let exe: Vec<u32> = (0..count).map(|k| word(&c.outputs[1], 4 * k)).collect();
            assert_eq!(taken, exe, "case {}: the list", c.index);
            let removed: Vec<u32> = v.calls(c.index as usize, 4).expect("calls decode").iter().map(|x| x.args[0].word).collect();
            assert_eq!(removed, exe, "case {}: 0x8E0BF0's order", c.index);
            assert_eq!(w.islands[island].split_requested(), !exe.is_empty(), "case {}: the split request", c.index);
            assert!(w.entities.bodies[e].constraints_master.is_empty() && w.entities.bodies[e].constraints_slave.is_empty(), "case {}", c.index);
            both += usize::from(nm > 1 && ns > 1);
        }
        assert!(both >= 2, "{both} rows with several of each");
    }

    /// The world of an action row: its three actions and the island holding them all.
    struct Actions {
        w: HavokWorld,
        island: usize,
        handles: [usize; 3],
    }

    /// The island flags, dirty index and list, the dirty array's count, the list of taken actions and each action's
    /// words, against `0x6AFD90`'s and `0x6AFE70`'s outputs: [0] the world, [1] the island, [2] its action list, [3] the
    /// taken list, [4] its elements, [6..9] the actions.
    fn check_taken(s: &Actions, c: &mercs2_formats::fn_vectors::Case, taken: &[usize], addresses: [u32; 3], inputs: [usize; 3]) {
        let (out_w, out_isl, out_list_array) = (&c.outputs[0], &c.outputs[1], &c.outputs[2]);
        let count = word(&c.outputs[3], 4) as usize;
        assert!(count <= 3, "case {}", c.index);
        let exe: Vec<u32> = (0..count).map(|k| word(&c.outputs[4], 4 * k)).collect();
        let port: Vec<u32> = taken.iter().map(|a| addresses[s.handles.iter().position(|h| h == a).expect("a row's action")]).collect();
        assert_eq!(port, exe, "case {}: the taken list", c.index);
        let isl = &s.w.islands[s.island];
        assert_eq!(isl.flags25, out_isl[0x25], "case {}: the island's +0x25", c.index);
        assert_eq!(isl.dirty_index, half(out_isl, 0x22), "case {}: its dirty slot", c.index);
        assert_eq!(s.w.dirty.len(), word(out_w, 0x44) as usize, "case {}: the dirty count", c.index);
        for (k, (&input, &handle)) in inputs.iter().zip(&s.handles).enumerate() {
            assert_eq!(isl.actions[k].is_none(), word(out_list_array, 4 * k) == 0, "case {}: list slot {k}", c.index);
            let (before, after) = (&c.inputs[input], &c.outputs[6 + k]);
            let action = &s.w.actions[handle];
            assert_eq!(action.island.is_none(), word(after, 0xC) == 0, "case {}: action {k}'s island", c.index);
            // An object whose +4 is 0 is not counted by the exe; every object of the port is.
            if half(before, 4) != 0 {
                assert_eq!(action.references, half(after, 6), "case {}: action {k}'s references", c.index);
            }
        }
    }

    fn set_dirty(w: &mut HavokWorld, island: usize, index: u16, count: u32, case: u32) {
        assert!(count <= 2, "case {case}");
        w.dirty = vec![None; count as usize];
        w.islands[island].dirty_index = index;
    }

    /// `0x6AFE70` over a unary action on a partner, a chain's on two and a unary one on the entity. Inputs: [0] the
    /// world, [1] the entity, [5] the island, [6] the entity's actions, [8..11] the actions, [11] the chain's list,
    /// [13..16] the partners.
    #[test]
    fn fn_006afe70_takes_the_actions_without_a_moving_partner() {
        let v = load(include_str!("../../tests/fn_vectors/006afe70.vec"), "0x006afe70");
        let (mut all, mut after_the_chain, mut none) = (0, 0, 0);
        for c in &v.cases {
            let (entity, island_in) = (&c.inputs[1], &c.inputs[5]);
            let n = usize::from(half(entity, 0x1FC));
            let listed = word(&c.inputs[11], 0x30) as usize;
            assert!(n <= 3 && (1..=2).contains(&listed), "case {}", c.index);
            let mut w = HavokWorld::default();
            let e = a_mover(&mut w);
            let island = w.island_of(e);
            let types = [13, 14, 15].map(|i| c.inputs[i][0xD8]);
            let [p0, p1, p3] = types.map(|t| a_loose(&mut w, None, t));
            let mut chained = vec![p1, p3];
            chained.truncate(listed);
            let inputs = [8, 9, 10];
            let refs = inputs.map(|i| half(&c.inputs[i], 6));
            let handles = [
                an_action(&mut w, vec![p0], island, refs[0]),
                an_action(&mut w, chained.clone(), island, refs[1]),
                an_action(&mut w, vec![e], island, refs[2]),
            ];
            let chain = w.entities.create_chain(vec![p1, p3], BallSocketChain::new(), 1);
            w.entities.chains[chain].action = Some(handles[1]);
            w.entities.bodies[e].actions = handles[..n].to_vec();
            w.islands[island].actions = handles.map(Some).to_vec();
            w.islands[island].flags25 = island_in[0x25];
            set_dirty(&mut w, island, half(island_in, 0x22), word(&c.inputs[0], 0x44), c.index);
            let taken = w.take_lone_actions(e);
            let addresses = [0, 4, 8].map(|k| word(&c.inputs[6], k));
            let chain_and_after = [handles[1], handles[2]];
            after_the_chain += usize::from(n == 3 && types[0] == 6 && taken == chain_and_after);
            check_taken(&Actions { w, island, handles }, c, &taken, addresses, inputs);
            all += usize::from(n == 3 && taken.len() == 3);
            none += usize::from(n > 0 && taken.is_empty());
        }
        assert!(all >= 2 && after_the_chain >= 1 && none >= 2, "{all} all, {after_the_chain} after the chain, {none} none");
    }

    /// `0x6AFD90` over three actions, the second on another island. Inputs: [0] the entity, [2] the world, [5] the
    /// fixed island, [7] the entity's actions, [9..12] the actions.
    #[test]
    fn fn_006afd90_takes_the_fixed_island_actions() {
        let v = load(include_str!("../../tests/fn_vectors/006afd90.vec"), "0x006afd90");
        let mut taken_rows = 0;
        for c in &v.cases {
            let (entity, island_in) = (&c.inputs[0], &c.inputs[5]);
            let n = usize::from(half(entity, 0x1FC));
            assert!(n <= 3, "case {}", c.index);
            let mut w = HavokWorld::default();
            let e = a_mover(&mut w);
            let other = w.island_of(e);
            let island = w.fixed_island;
            let inputs = [9, 10, 11];
            let refs = inputs.map(|i| half(&c.inputs[i], 6));
            let handles = [
                an_action(&mut w, vec![e], island, refs[0]),
                an_action(&mut w, vec![e], other, refs[1]),
                an_action(&mut w, vec![e], island, refs[2]),
            ];
            w.entities.bodies[e].actions = handles[..n].to_vec();
            // The exe's list of the fixed island holds all three; the port's likewise.
            w.islands[island].actions = handles.map(Some).to_vec();
            w.islands[island].flags25 = island_in[0x25];
            set_dirty(&mut w, island, half(island_in, 0x22), word(&c.inputs[2], 0x44), c.index);
            let taken = w.take_fixed_island_actions(e);
            let addresses = [0, 4, 8].map(|k| word(&c.inputs[7], k));
            check_taken(&Actions { w, island, handles }, c, &taken, addresses, inputs);
            taken_rows += usize::from(taken.len() == 2);
        }
        assert!(taken_rows >= 3, "{taken_rows}");
    }

    /// `0x6AFFE0`: the actions onto the entity's island and the merges it asks for, the latter seen as the port's
    /// queued merges under the lock. Inputs: [0] the entity, [2] the list, [4] a0, [7] the chain's entities, [8], [9]
    /// the partners.
    #[test]
    fn fn_006affe0_adds_the_actions_back() {
        let v = load(include_str!("../../tests/fn_vectors/006affe0.vec"), "0x006affe0");
        let (mut joined, mut on_fixed) = (0, 0);
        for c in &v.cases {
            let (entity, list, a0, cents, p0, p1) = (&c.inputs[0], &c.inputs[2], &c.inputs[4], &c.inputs[7], &c.inputs[8], &c.inputs[9]);
            let count = word(list, 4) as usize;
            assert!(count <= 2, "case {}", c.index);
            let mut w = HavokWorld::default();
            let islands = [w.islands.insert(Island::new()), w.fixed_island, w.islands.insert(Island::new())];
            let island_of = |w: u32| islands[(w - 0x1000) as usize];
            let e = a_loose(&mut w, Some(island_of(word(entity, 0xB8))), entity[0xD8]);
            let others = [p0, p1].map(|p| a_loose(&mut w, Some(island_of(word(p, 0xB8))), p[0xD8]));
            let addresses = [word(a0, 0x18), word(cents, 0), word(cents, 4)];
            let handle = |address: u32| [others[0], others[1], e][addresses.iter().position(|&a| a == address).expect("a row's entity")];
            let refs = [half(&c.inputs[4], 6), half(&c.inputs[5], 6)];
            let actions = [an_action(&mut w, vec![others[0]], islands[0], refs[0]), an_action(&mut w, vec![others[1], e], islands[0], refs[1])];
            w.lock_count = 1;
            w.readd_actions(e, &actions[..count], &mut NoListener);
            let calls = v.calls(c.index as usize, 2).expect("calls decode");
            let onto: Vec<u32> = calls.iter().filter(|x| x.stub == "onto").map(|x| x.args[0].word).collect();
            assert_eq!(onto.len(), count, "case {}", c.index);
            for (k, &word_of_island) in onto.iter().enumerate() {
                assert_eq!(w.actions[actions[k]].island, Some(island_of(word_of_island)), "case {}: action {k}'s island", c.index);
                assert!(w.islands[island_of(word_of_island)].actions.contains(&Some(actions[k])), "case {}", c.index);
            }
            for (k, &action) in actions.iter().enumerate() {
                assert_eq!(w.actions[action].references, half(&c.outputs[k], 6), "case {}: action {k}'s references", c.index);
            }
            let exe: Vec<Operation> = calls.iter().filter(|x| x.stub == "join").map(|x| Operation::MergeIslands { a: handle(x.args[1].word), b: handle(x.args[2].word) }).collect();
            assert_eq!(w.operations, exe, "case {}: the merges", c.index);
            joined += exe.len();
            on_fixed += usize::from(count > 0 && word(entity, 0xB8) == 0x1001);
        }
        assert!(joined >= 3 && on_fixed >= 1, "{joined} merges, {on_fixed} on the fixed island");
    }

    /// `0x6B1BA0`: which agent entries leave the entity's track, and for where. Inputs: [1] the entity, [3] the type,
    /// [5..8] the partners; output: the calls. The holder the exe is told each time decides which track the port's
    /// entry starts on.
    #[test]
    fn fn_006b1ba0_moves_the_agent_entries() {
        let v = load(include_str!("../../tests/fn_vectors/006b1ba0.vec"), "0x006b1ba0");
        let (mut listed, mut given, mut left) = (0, 0, 0);
        for c in &v.cases {
            let (entity, t) = (&c.inputs[1], c.input_u32(3) as u8);
            let n = word(entity, 0x60) as usize;
            assert!(n <= 3, "case {}", c.index);
            let types = [5, 6, 7].map(|i| c.inputs[i][0xD8]);
            let calls = v.calls(c.index as usize, 0).expect("calls decode");
            let mut w = HavokWorld::default();
            let e = a_loose(&mut w, None, 4);
            let (mine, theirs) = (w.islands.insert(Island::new()), w.islands.insert(Island::new()));
            w.entities.bodies[e].island = Some(mine);
            let mut answers = [0x1000u32, 0x2000, 0x1000].into_iter();
            let mut ids = Vec::new();
            for &partner_type in types.iter().take(n) {
                let p = a_loose(&mut w, Some(theirs), partner_type);
                let holder = if partner_type != 7 && t == 7 { answers.next().expect("three answers") } else { 0x1000 };
                let track = if holder == 0x1000 { mine } else { theirs };
                let HavokWorld { narrowphase, entities, islands, .. } = &mut w;
                let place = narrowphase.create_entry(entities, &mut islands[track].track, e, p);
                ids.push(islands[track].track[place].id);
            }
            // The exe's entry words are 0xE0 + the entry's place in the entity's list.
            let id_of = |entry: u32| ids[(entry - 0xE0) as usize];
            let put = |to: u32| -> Vec<u64> { calls.iter().filter(|x| x.stub == "put" && x.args[0].word == to).map(|x| id_of(x.args[1].word)).collect() };
            let (to_list, to_partner) = (put(0x6000), put(0x2000 + 0x58));
            let before: Vec<u64> = w.islands[theirs].track.iter().map(|x| x.id).collect();
            let taken: Vec<u64> = w.take_tracks(e, t).iter().map(|x| x.id).collect();
            assert_eq!(taken, to_list, "case {}: the entries on the returned track", c.index);
            let after: Vec<u64> = w.islands[theirs].track.iter().map(|x| x.id).collect();
            assert_eq!(after, [before, to_partner.clone()].concat(), "case {}: the partner's track", c.index);
            let gone: Vec<u64> = calls.iter().filter(|x| x.stub == "take").map(|x| id_of(x.args[1].word)).collect();
            for &id in &gone {
                assert!(!w.islands[mine].track.iter().any(|x| x.id == id), "case {}: entry off the entity's track", c.index);
            }
            listed += to_list.len();
            given += to_partner.len();
            left += n - gone.len();
        }
        assert!(listed > 5 && given > 2 && left > 2, "{listed} listed, {given} given, {left} left");
    }
}

#[cfg(test)]
mod settype_a_scenes {
    //! setMotionType `0x8D50D0` / `0x6B15E0` on a world: a body changes its type while it has a contact, a joint and
    //! actions, the world steps, and it changes back. No capture holds such a change, so these are not exe gates:
    //! each expectation is what the exe's functions, cited at [`HavokWorld::cross_fixed`], give. The functions' own
    //! runs of the exe's bytes are `tests/fnv_settype_a.rs` and the modules `fn_vectors_settype_a`.

    use super::*;
    use crate::hkp::entity::{Deactivator, MotionTypeChange, RigidBody};
    use crate::hkp::input::{CollisionInput, QualityInputs};
    use crate::hkp::joint::{JointData, RagdollLimits};
    use crate::hkp::motion::{Motion, MOTION_FIXED, MOTION_KEYFRAMED};
    use crate::hkp::narrowphase::{GroupFilter, OPENING_LEVEL_LAYER_TABLE};
    use crate::hkp::narrowphase_scenes::{box_hull, material};
    use crate::hkp::shape::{Convex, RootShape};

    const DT: f32 = 1.0 / 60.0;
    /// The cubes' filter info: layer 0x15, which collides with the floor's 0x0B.
    const CUBE_FILTER: u32 = 0x0063_0015;

    struct Scene {
        w: HavokWorld,
        floor: usize,
        a: usize,
        b: usize,
        joint: usize,
        /// On A alone.
        lone: usize,
        /// On A and B.
        pair: usize,
    }

    fn cube(w: &mut HavokWorld, x: f32) -> usize {
        cube_filtered(w, x, CUBE_FILTER)
    }

    fn cube_filtered(w: &mut HavokWorld, x: f32, filter_info: u32) -> usize {
        let mut m = Motion::new([x, 0.95, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2);
        m.set_mass(100.0);
        m.set_inertia_local([100.0 / 6.0; 3]);
        let mut body = RigidBody::new(m, material(), 0xFFFF_FFFF, 0);
        body.set_deactivator(Deactivator::Spatial, None);
        let c = w.create_entity(body, RootShape::Convex(Convex::Vertices(box_hull([0.0; 3], [0.5; 3]))), filter_info, 3);
        assert!(w.add_entity(c, ACTIVATE, &mut NoListener));
        c
    }

    /// A floor, two cubes lying on it (their contacts made by two steps), a limits joint between the cubes, and two
    /// actions: `first_pair` adds the action on both before the action on A alone.
    fn scene(first_pair: bool) -> Scene {
        scene_at(first_pair, 1.02)
    }

    /// [`scene`] with the second cube's centre at `x`.
    fn scene_at(first_pair: bool, x: f32) -> Scene {
        let filter = GroupFilter { layer_table: OPENING_LEVEL_LAYER_TABLE };
        let mut w = HavokWorld::new(World::default(), CollisionInput::opening_level(), QualityInputs::opening_level(), filter, Broadphase::opening_level());
        let floor = w.create_entity(RigidBody::new(Motion::new_fixed([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1), material(), 2, 0xFFFF), RootShape::Convex(Convex::Vertices(box_hull([0.0; 3], [4.0, 0.5, 4.0]))), 0x000B_0003, 1);
        assert!(w.add_entity(floor, DO_NOT_ACTIVATE, &mut NoListener));
        let a = cube(&mut w, 0.0);
        let b = cube(&mut w, x);
        let joint = w.entities.create_joint(a, b, JointData::RagdollLimits(RagdollLimits::new()), 1);
        assert!(w.add_joint(joint, &mut NoListener));
        let (lone, pair);
        if first_pair {
            pair = w.create_action(vec![a, b]);
            assert!(w.add_action(pair, &mut NoListener));
            lone = w.create_action(vec![a]);
            assert!(w.add_action(lone, &mut NoListener));
        } else {
            lone = w.create_action(vec![a]);
            assert!(w.add_action(lone, &mut NoListener));
            pair = w.create_action(vec![a, b]);
            assert!(w.add_action(pair, &mut NoListener));
        }
        let mut s = Scene { w, floor, a, b, joint, lone, pair };
        s.step(2);
        assert!(s.contact_with_floor(s.a) && s.contact_with_floor(s.b), "both cubes have their contact constraint");
        s.check();
        s
    }

    impl Scene {
        fn step(&mut self, n: usize) {
            for _ in 0..n {
                self.w.step(DT, &mut NoListener, &mut |_, _, _| {});
            }
        }

        fn island(&self, e: usize) -> usize {
            self.w.entities.bodies[e].island.expect("in an island")
        }

        fn contact_with_floor(&self, e: usize) -> bool {
            let b = &self.w.entities.bodies[e];
            b.constraints_master.iter().chain(&b.constraints_slave).any(|&c| matches!(c, ConstraintRef::Contact(_)) && {
                let l = self.w.entities.link(c);
                l.body_a == self.floor || l.body_b == self.floor
            })
        }

        /// The invariants every change and step leaves: each body in its island's array at its storage index, each
        /// island at its array index, each constraint owned by its master's island and counted there, each agent
        /// entry on the track of an island of one of its two bodies and on one track only, nothing queued or held.
        fn check(&self) {
            let w = &self.w;
            assert_eq!((w.lock_count, w.pending_count, w.operations_held, w.operations.len()), (0, 0, false, 0));
            for e in [self.floor, self.a, self.b] {
                let body = &w.entities.bodies[e];
                if !body.in_world {
                    continue;
                }
                let i = self.island(e);
                assert_eq!(w.islands[i].entities[usize::from(body.storage_index)], e, "body {e} at its storage index");
                assert_eq!(body.is_fixed(), i == w.fixed_island, "body {e} is in the fixed island exactly when fixed");
                for &c in &body.constraints_master {
                    assert_eq!(w.entities.link(c).island, Some(i), "constraint {c:?} is owned by its master's island");
                }
            }
            for (arr, active) in [(&w.active, true), (&w.inactive, false)] {
                for (k, &i) in arr.iter().enumerate() {
                    assert_eq!((usize::from(w.islands[i].storage_index), w.islands[i].is_active()), (k, active), "island {i}");
                }
            }
            let mut counts = std::collections::HashMap::new();
            for e in [self.floor, self.a, self.b] {
                let i = w.entities.bodies[e].island;
                if let Some(i) = i {
                    *counts.entry(i).or_insert(0) += w.entities.bodies[e].constraints_master.len() as i32;
                }
            }
            for (i, n) in counts {
                assert_eq!(w.islands[i].num_constraints, n, "island {i} counts its master records");
            }
            let tracks: Vec<usize> = w.islands.iter().flat_map(|(i, isl)| isl.track.iter().map(move |x| (i, x))).map(|(i, x)| {
                assert!([x.a, x.b].iter().any(|&e| w.entities.bodies[e].island == Some(i)), "agent ({}, {}) is on island {i}, which holds neither body", x.a, x.b);
                x.id as usize
            }).collect();
            let mut named: Vec<usize> = [self.floor, self.a, self.b].iter().flat_map(|&e| w.narrowphase.body(e).collision_entries.iter().map(|&(id, _)| id as usize)).collect();
            named.sort_unstable();
            named.dedup();
            let mut on_tracks = tracks.clone();
            on_tracks.sort_unstable();
            assert_eq!(on_tracks, named, "every collision entry is on exactly one track");
        }

        /// The lock, the count and the queue at rest.
        fn nothing_queued(&self) {
            let w = &self.w;
            assert_eq!((w.lock_count, w.pending_count, w.operations_held, w.operations.len()), (0, 0, false, 0));
        }

        fn set(&mut self, e: usize, t: u8) -> MotionTypeChange {
            self.w.set_motion_type(e, t, ACTIVATE, true, &mut NoListener)
        }
    }

    /// Box inertia, the cubes' type.
    fn box_type(s: &Scene) -> u8 {
        s.w.motion(s.a).motion_type
    }

    /// Dynamic to fixed and back. Fixed: A on the fixed island; its contact with the floor gone (both fixed, quality
    /// 0); the joint kept, now mastered by B and on B's island; the action on A alone moved with A, the one on both
    /// left on B's island (`0x6AFE70`); the velocities zero. Back: A with B again in one island, both actions on it,
    /// the velocities the saved ones, the floor contact made again by the steps.
    #[test]
    fn a_body_made_fixed_and_dynamic_again() {
        let mut s = scene(false);
        let dynamic = box_type(&s);
        assert_eq!(s.island(s.a), s.island(s.b), "the joint holds them in one island");
        s.w.motion_mut(s.a).set_linear_velocity([0.0, 0.0, 0.25, 0.0]);
        let before = s.w.motion(s.a).linear_velocity;
        let quality = s.w.narrowphase.body(s.a).quality_type;
        let (uid, refs) = (s.w.entities.bodies[s.a].uid, s.w.entities.bodies[s.a].references);

        assert_eq!(s.set(s.a, MOTION_FIXED), MotionTypeChange::Changed);
        s.check();
        assert_eq!(s.island(s.a), s.w.fixed_island);
        assert_eq!(s.w.motion(s.a).motion_type, MOTION_FIXED);
        assert_eq!((s.w.motion(s.a).linear_velocity, s.w.motion(s.a).angular_velocity), ([0.0; 4], [0.0; 4]));
        assert_eq!(s.w.narrowphase.body(s.a).quality_type, 1);
        assert_eq!((s.w.entities.bodies[s.a].uid, s.w.entities.bodies[s.a].references), (uid, refs), "no new uid, the reference returned");
        assert!(s.w.entities.bodies[s.a].saved_motion.is_some());
        assert!(!s.contact_with_floor(s.a) && s.w.narrowphase.find_entry(s.a, s.floor).is_none(), "fixed on fixed has no agent");
        assert_eq!(s.w.entities.joints[s.joint].island, Some(s.island(s.b)));
        assert!(s.w.entities.joints[s.joint].master_is_b);
        assert_eq!(s.w.action(s.lone).island(), Some(s.w.fixed_island));
        assert_eq!(s.w.action(s.pair).island(), Some(s.island(s.b)));
        s.step(3);
        s.check();
        assert_eq!(s.island(s.a), s.w.fixed_island, "a fixed body stays where it is");

        assert_eq!(s.set(s.a, dynamic), MotionTypeChange::Changed);
        s.check();
        assert_ne!(s.island(s.a), s.w.fixed_island);
        assert_eq!(s.island(s.a), s.island(s.b), "the joint merged the islands again");
        assert_eq!(s.w.action(s.lone).island(), Some(s.island(s.a)));
        assert_eq!(s.w.action(s.pair).island(), Some(s.island(s.a)));
        assert_eq!(s.w.motion(s.a).linear_velocity, before, "the saved motion's velocity is back");
        assert_eq!(s.w.narrowphase.body(s.a).quality_type, quality);
        assert!(s.w.entities.bodies[s.a].saved_motion.is_none());
        assert!(s.w.narrowphase.find_entry(s.a, s.floor).is_some(), "the filter update's re-query made the agent again");
        s.step(3);
        s.check();
        assert!(s.contact_with_floor(s.a));
    }

    /// `0x6AFE70` does not clear its entity list between actions: after the action on both (a moving partner), the
    /// action on A alone is not taken either and stays on the island A leaves.
    #[test]
    fn an_action_after_one_with_a_moving_partner_stays() {
        let mut s = scene(true);
        assert_eq!(s.set(s.a, MOTION_FIXED), MotionTypeChange::Changed);
        assert_eq!(s.w.action(s.pair).island(), Some(s.island(s.b)));
        assert_eq!(s.w.action(s.lone).island(), Some(s.island(s.b)));
        s.check();
        s.step(2);
        s.check();
    }

    /// Box inertia to keyframed and back stays off type 7: the same island, the same tracks, the filter update only.
    /// The world is not stepped while the body is keyframed: the port's integrators do not take motion type 6
    /// (`FUN_008EC5B0` case `0x8ED256`, `FUN_008EDCF0` case `0x8EE1EE`, both in `integrate.rs`).
    #[test]
    fn a_body_made_keyframed_stays_in_its_island() {
        let mut s = scene_at(false, 3.0);
        let dynamic = box_type(&s);
        let island = s.island(s.a);
        assert_eq!(s.set(s.a, MOTION_KEYFRAMED), MotionTypeChange::Changed);
        s.check();
        assert_eq!((s.island(s.a), s.w.motion(s.a).motion_type, s.w.narrowphase.body(s.a).quality_type), (island, MOTION_KEYFRAMED, 2));
        assert_eq!(s.w.entities.joints[s.joint].island, Some(island));
        // The filter update drops the pair with the floor: a keyframed body on a fixed one has quality 0.
        assert_eq!(s.w.narrowphase.pair_quality(s.a, s.floor), 0);
        assert!(!s.contact_with_floor(s.a) && s.w.narrowphase.find_entry(s.a, s.floor).is_none());
        assert_eq!(s.set(s.a, dynamic), MotionTypeChange::Changed);
        s.check();
        assert_eq!(s.w.motion(s.a).motion_type, dynamic);
        assert!(s.w.narrowphase.find_entry(s.a, s.floor).is_some(), "the re-query makes the pair again");
        assert_eq!(s.set(s.a, dynamic), MotionTypeChange::Unchanged);
        s.step(3);
        s.check();
    }

    /// Under the world lock the call is queued (operation 4) with a reference and runs at the unlock.
    #[test]
    fn a_change_under_the_lock_is_queued() {
        let mut s = scene(false);
        let refs = s.w.entities.bodies[s.a].references;
        s.w.lock_count = 1;
        assert_eq!(s.set(s.a, MOTION_FIXED), MotionTypeChange::Queued);
        assert_eq!((s.w.pending_count, s.w.entities.bodies[s.a].references), (1, refs + 1));
        assert_eq!(s.w.operations, vec![Operation::SetMotionType { entity: s.a, motion_type: MOTION_FIXED, activation: ACTIVATE, full_check: true }]);
        assert_ne!(s.island(s.a), s.w.fixed_island);
        s.w.unlock(&mut NoListener);
        assert_eq!(s.island(s.a), s.w.fixed_island);
        assert_eq!(s.w.entities.bodies[s.a].references, refs);
        s.check();
    }

    /// A mover lying on the floor at x = −2 with a cube over it, and a second cube over x = +2: the scene, the mover,
    /// the cube at the old place and the cube at the new one. The mover has its agent with the first alone.
    fn move_scene() -> (Scene, usize, usize, usize) {
        let mut s = scene_at(false, 1.02);
        let mover = cube(&mut s.w, -2.5);
        let over = |w: &mut HavokWorld, x: f32| {
            // No system group, so it meets the mover (the scene's cubes share one, which the filter rejects).
            let c = cube_filtered(w, x, CUBE_FILTER & 0xFFFF);
            w.motion_mut(c).set_position_and_rotation([x, 1.9, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0]);
            w.entity_moved(c, &mut NoListener);
            c
        };
        let old = over(&mut s.w, -2.5);
        let new = over(&mut s.w, 2.5);
        let met = (s.w.narrowphase.find_entry(mover, old).is_some(), s.w.narrowphase.find_entry(mover, new).is_some());
        assert_eq!(met, (true, false), "the mover meets the cube at its place alone");
        (s, mover, old, new)
    }

    const NEW_PLACE: Vec4 = [2.5, 0.95, 0.0, 0.0];
    const UNTURNED: Vec4 = [0.0, 0.0, 0.0, 1.0];

    /// setPositionAndRotation under the world lock is queued (operation 0x17) with a reference and does nothing until
    /// the unlock, which moves the body, its box and its pairs.
    #[test]
    fn a_transform_set_under_the_lock_is_queued() {
        let (mut s, mover, old, new) = move_scene();
        let refs = s.w.entities.bodies[mover].references;
        let before = s.w.motion(mover).transform();
        s.w.lock_count = 1;
        s.w.set_entity_position_and_rotation(mover, NEW_PLACE, UNTURNED, &mut NoListener);
        assert_eq!(s.w.operations, vec![Operation::SetPositionAndRotation { entity: mover, position: NEW_PLACE, rotation: UNTURNED }]);
        assert_eq!((s.w.pending_count, s.w.entities.bodies[mover].references), (1, refs + 1));
        assert_eq!(s.w.motion(mover).transform(), before, "nothing moves under the lock");
        assert!(s.w.narrowphase.find_entry(mover, old).is_some() && s.w.narrowphase.find_entry(mover, new).is_none());
        s.w.unlock(&mut NoListener);
        assert_eq!(s.w.motion(mover).transform().0.to_array(), [2.5, 0.95, 0.0]);
        assert!(s.w.narrowphase.find_entry(mover, new).is_some(), "it is met at the new place");
        assert!(s.w.narrowphase.find_entry(mover, old).is_none(), "and not at the old one");
        assert_eq!(s.w.entities.bodies[mover].references, refs);
        s.nothing_queued();
    }

    /// The update after a place was written is queued under the lock (operation 0x15): the box and the pairs stay
    /// until the unlock.
    #[test]
    fn a_moved_bodys_update_under_the_lock_is_queued() {
        let (mut s, mover, old, new) = move_scene();
        let refs = s.w.entities.bodies[mover].references;
        s.w.lock_count = 1;
        s.w.motion_mut(mover).set_position_and_rotation(NEW_PLACE, UNTURNED);
        s.w.entity_moved(mover, &mut NoListener);
        assert_eq!(s.w.operations, vec![Operation::EntityMoved { entity: mover }]);
        assert_eq!((s.w.pending_count, s.w.entities.bodies[mover].references), (1, refs + 1));
        assert!(s.w.narrowphase.find_entry(mover, old).is_some() && s.w.narrowphase.find_entry(mover, new).is_none());
        s.w.unlock(&mut NoListener);
        assert!(s.w.narrowphase.find_entry(mover, new).is_some() && s.w.narrowphase.find_entry(mover, old).is_none());
        assert_eq!(s.w.entities.bodies[mover].references, refs);
        s.nothing_queued();
    }

    /// A body taken out of the world while its move is pending, before the move in the queue or after it: the queue
    /// runs through, the place is written, and each reference comes back (the world's own goes with the removal).
    #[test]
    fn a_body_removed_with_a_move_pending() {
        for removal_first in [true, false] {
            let (mut s, mover, _, new) = move_scene();
            let refs = s.w.entities.bodies[mover].references;
            s.w.lock_count = 1;
            if removal_first {
                assert!(!s.w.remove_entity(mover, &mut NoListener));
            }
            s.w.set_entity_position_and_rotation(mover, NEW_PLACE, UNTURNED, &mut NoListener);
            s.w.entity_moved(mover, &mut NoListener);
            if !removal_first {
                assert!(!s.w.remove_entity(mover, &mut NoListener));
            }
            assert_eq!(s.w.entities.bodies[mover].references, refs + 3, "removal first: {removal_first}");
            s.w.unlock(&mut NoListener);
            let body = &s.w.entities.bodies[mover];
            assert_eq!((body.in_world, body.references), (false, refs - 1), "removal first: {removal_first}");
            assert_eq!(s.w.motion(mover).transform().0.to_array(), [2.5, 0.95, 0.0]);
            assert!(s.w.narrowphase.find_entry(mover, new).is_none());
            s.nothing_queued();
        }
    }

    /// A fixed body without a shape (a prop's part with no geometry) made keyframed, without activation, and fixed
    /// again. It is not stepped while it moves: the exe faults there (`0x8EF56D`).
    #[test]
    fn a_body_without_a_shape_changes_island() {
        let mut s = scene(false);
        let body = RigidBody::new(Motion::new_fixed([9.0, 0.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1), material(), 2, 0xFFFF);
        let n = s.w.create_entity(body, None, 0, 1);
        assert!(s.w.add_entity(n, DO_NOT_ACTIVATE, &mut NoListener));
        // No motion is saved on a body made fixed by its constructor, so a dynamic type is refused and keyframed is not.
        assert_eq!(s.w.set_motion_type(n, 4, DO_NOT_ACTIVATE, true, &mut NoListener), MotionTypeChange::Unchanged);
        assert_eq!(s.w.set_motion_type(n, MOTION_KEYFRAMED, DO_NOT_ACTIVATE, true, &mut NoListener), MotionTypeChange::Changed);
        let island = s.island(n);
        assert_ne!(island, s.w.fixed_island);
        assert!(!s.w.islands[island].is_active() && s.w.inactive.contains(&island));
        assert_eq!(s.w.motion(n).motion_type, MOTION_KEYFRAMED);
        assert!(s.w.narrowphase.body(n).collision_entries.is_empty());
        s.step(2);
        s.check();
        // Fixed again: the exe would fault writing its box (`0x8F3A50` has no shape test); the port passes it over.
        assert_eq!(s.w.set_motion_type(n, MOTION_FIXED, DO_NOT_ACTIVATE, true, &mut NoListener), MotionTypeChange::Changed);
        assert_eq!(s.island(n), s.w.fixed_island);
        assert!(!s.w.inactive.contains(&island), "the emptied island is deleted");
        s.check();
    }

    /// With `+0xB8` clear the removal deletes no emptied island (`0x6AFD6C`) and an add takes `active[0]`
    /// (`0x247F131`).
    #[test]
    fn without_simulation_islands_an_emptied_island_stays() {
        let mut s = scene(false);
        s.w.want_simulation_islands = false;
        let lone = cube(&mut s.w, -3.0);
        assert_eq!(s.island(lone), s.w.active[0]);
        let mut w = scene(false).w;
        let c = cube(&mut w, -3.0);
        let island = w.entities.bodies[c].island.expect("its own island");
        w.want_simulation_islands = false;
        assert!(w.remove_entity(c, &mut NoListener));
        assert!(w.active.contains(&island) && w.islands[island].entities.is_empty());
    }
}

/// The agent entry views of [`super::narrowphase`] on the track that holds the entry of entities
/// (a, b).
impl HavokWorld {
    /// The contact manager of the entry of entities (a, b).
    pub fn entry_manager(&self, a: usize, b: usize) -> usize {
        narrowphase::entry_manager(self.track_of(a, b), a, b)
    }

    /// The command and agent3 type of the entry of entities (a, b).
    pub fn entry_kind(&self, a: usize, b: usize) -> (u8, u8) {
        narrowphase::entry_kind(self.track_of(a, b), a, b)
    }

    /// The time, separating normal and numContactPoints of the command-4 entry of entities (a, b).
    pub fn convex_entry(&self, a: usize, b: usize) -> (f32, Vec4, u8) {
        narrowphase::convex_entry(self.track_of(a, b), a, b)
    }

    /// The child entries of the list-vs-list entry of entities (a, b).
    pub fn child_entries(&self, a: usize, b: usize) -> Vec<(u32, u32, u8)> {
        narrowphase::child_entries(self.track_of(a, b), a, b)
    }

    /// The triangle entries under a bv-tree child of the list-vs-list entry of entities (a, b).
    pub fn triangle_entries(&self, a: usize, b: usize, key_a: u32, key_b: u32) -> Vec<(u32, u8, u8)> {
        narrowphase::triangle_entries(self.track_of(a, b), a, b, key_a, key_b)
    }

    /// The entries under a nested list-vs-list child of the list-vs-list entry of entities (a, b).
    pub fn nested_entries(&self, a: usize, b: usize, key_a: u32, key_b: u32) -> Vec<(u32, u32, u8, u8)> {
        narrowphase::nested_entries(self.track_of(a, b), a, b, key_a, key_b)
    }

    /// The 1n entries of the shape-vs-list entry of entities (a, b).
    pub fn list_entries(&self, a: usize, b: usize) -> Vec<(u32, u8, u8)> {
        narrowphase::list_entries(self.track_of(a, b), a, b)
    }
}

/// The game's casts against given bodies of the world (the notes page `n12_world_raycast/README.md`
/// §16.4): the followed-object cast and the body box cast. Each body's root shape and its motion state's
/// transform (the entity's `+0x10` and `+0xE0`, which `0x41DC50` reads through the body's link).
impl HavokWorld {
    /// `0x4B9ED0` with flag 1 (the camera's `0x432C70`): `0x41C960` on the object of each of `links` in
    /// the object's list order (`+0x4C`), the first that hits answering — not the closest. The index in
    /// `links` and the hit.
    ///
    /// Each link's object gives its collidable's root shape (`[[link + 0x34] + 0x10]`) and the matrix of
    /// `0x41DC50`: a body's hkTransform (`[link + 0x38] + 0xE0`, `movss` copies), or, for a link with no
    /// body whose object's handle type byte is 2 and whose slot `+0x14` answers non-zero (the caching
    /// shape phantom's `0x8E7980`: 2), the phantom's motion state transform ([`phantom_link_transform`]).
    ///
    /// `0x41C960` rewrites the world's group filter before each cast ([`object_cast_filter`]), and the
    /// rewrite stays in the filter the narrowphase reads; it is the same on every call, so a list of any
    /// length leaves the filter rewritten once, and an empty list (no call) leaves it as it was. A link whose
    /// body has no shape is a miss (`0x41CBBE`).
    pub fn object_ray(&mut self, links: &[BroadphaseHandle], from: [f32; 3], to: [f32; 3]) -> Result<Option<(usize, ObjectRayHit)>, String> {
        if links.is_empty() {
            return Ok(None);
        }
        self.narrowphase.filter = object_cast_filter(&self.narrowphase.filter);
        let filter = &self.narrowphase.filter;
        for (i, &h) in links.iter().enumerate() {
            if let Some((shape, t)) = self.link_collidable(h) {
                if let Some(hit) = object_cast(shape, &t, filter, from, to)? {
                    return Ok(Some((i, hit)));
                }
            }
        }
        Ok(None)
    }

    /// What the game's box gather `0x404160` takes from the broadphase: the handles of everything whose box there meets
    /// `lo`..`hi`.
    pub fn in_aabb(&self, lo: [f32; 3], hi: [f32; 3]) -> Result<Vec<BroadphaseHandle>, String> {
        self.broadphase.query_aabb([lo[0], lo[1], lo[2], 0.0], [hi[0], hi[1], hi[2], 0.0])
    }

    /// Whether entity `e` is fixed (motion type 7).
    pub fn is_fixed(&self, e: usize) -> bool {
        self.entities.bodies[e].is_fixed()
    }

    /// `0x41CCF0` on `body`: the fraction along from → to of the box over its root shape's local AABB,
    /// 1.0 on a miss ([`body_box_cast`]) and for a body without a shape (`0x41CD24` → `0x41CF7C`, `[0xB9B664]`).
    pub fn body_ray(&self, body: usize, from: [f32; 3], to: [f32; 3]) -> Result<f32, String> {
        let Some(shape) = &self.narrowphase.body(body).shape else { return Ok(1.0) };
        body_box_cast(shape, &motion_transform(self.motion(body)), from, to)
    }

    /// `FUN_00431370(object, &box, in_world)`: the union of the boxes `0x41E6A0(link, key 0xEEEEFFFF,
    /// in_world)` gives over the object's `links` in list order, (min x, y, z, max x, y, z); all zeros for an
    /// object without links. Each link's box is its root shape's getAabb (vtable `+0x1C`) with tolerance 0
    /// under the identity `[0xBF65A0]` (`in_world` false) or under `0x893010` of the link's `0x41DC50`
    /// matrix (the body's transform, or a phantom's motion state). The first box is copied; each later one
    /// is ignored when it lies inside the union (`0x40B220`: every new min ≥ the union's and every union
    /// max ≥ the new one, ordered), else min = (new > union) ? union : new, max = (union > new) ? union : new.
    /// A link whose body has no shape gives no box and is passed over (`0x4313DF`).
    pub fn object_box(&self, links: &[BroadphaseHandle], in_world: bool) -> [f32; 6] {
        let mut union: Option<[f32; 6]> = None;
        for &h in links {
            let Some((shape, t)) = self.link_collidable(h) else { continue };
            let t = if in_world { transform_matrix(&t) } else { IDENTITY_TRANSFORM };
            let a = shape.get_aabb(&t, 0.0);
            let new = [a.min[0], a.min[1], a.min[2], a.max[0], a.max[1], a.max[2]];
            union = Some(match union {
                None => new,
                Some(u) => {
                    let inside = (0..3).all(|k| new[k] >= u[k]) && (3..6).all(|k| u[k] >= new[k]);
                    if inside {
                        u
                    } else {
                        std::array::from_fn(|k| if k < 3 { if new[k] > u[k] { u[k] } else { new[k] } } else if u[k] > new[k] { u[k] } else { new[k] })
                    }
                }
            });
        }
        union.unwrap_or([0.0; 6])
    }

    /// The world ray cast over this world's broadphase (`+0x54`): `hkpWorldRayCaster::castRay`
    /// `0x6B2890` with the game's layer-mask filter and the per-handle cast `0x6B26D0`
    /// ([`world_cast_ray`]; the notes page's §4 and §16.6), each handle's collidable as [`Self::collidable`]
    /// gives it.
    pub fn cast_ray(&self, input: &WorldRayCastInput, cache: Option<&AabbCache>, collector: &mut dyn WorldRayHitCollector<BroadphaseHandle>) -> Result<(), String> {
        world_cast_ray(&self.broadphase, input, cache, collector, &mut |h| Ok(self.collidable(h)))
    }

    /// The game's world ray `0x4157C0` over this world ([`game_ray`]; the notes page's §16.9), each
    /// handle's collidable as [`Self::collidable`] gives it and each one's `0x2001` link owner's guid as
    /// `owner_of` answers it (`None`: no link).
    pub fn game_ray(&self, ray: &GameRay, owner_of: &dyn Fn(BroadphaseHandle) -> Option<u32>) -> Result<Option<GameRayHit<BroadphaseHandle>>, String> {
        game_ray(&self.broadphase, ray, &mut |h| Ok(self.collidable(h)), owner_of)
    }

    /// The car's world shape cast `0x414CD0` over this world ([`world_shape_cast`]; the notes page's §16.13):
    /// this broadphase (`+0x54`), the agent config of its collision input (`+0x6C` → `+0x6C`; the world does not
    /// hold it, so the caller passes it: [`AgentConfig::opening_level`] is the captures'), each handle's
    /// collidable as [`Self::collidable`] gives it, and `collector` (its ignore keys, any-hit byte and each
    /// struck object's owner).
    pub fn shape_cast(&self, cast: &WorldShapeCast, config: &AgentConfig, collector: &mut GameCastCollector<'_, BroadphaseHandle>) -> Result<Option<WorldShapeCastHit<BroadphaseHandle>>, String> {
        world_shape_cast(&self.broadphase, config, cast, &mut |h| Ok(self.collidable(h)), collector)
    }

    /// The game's box query `0x404630` over this world ([`box_query`]; the notes page's §16.10): this
    /// broadphase (`+0x54`), this collision input's tolerance (`+0x6C`), each handle's collidable as
    /// [`Self::collidable`] gives it and each one's owner as `owner_of` answers it (`None`: userData 0).
    /// A nonzero mask's rewrite of the group filter stays in the filter the narrowphase reads, as the
    /// exe leaves it in the world's filter (`0x403EC0` restores nothing); it is written back before an
    /// error is returned as well, since the exe rewrites before it queries.
    pub fn box_query<O: PartialEq>(&mut self, q: &BoxQuery, owner_of: &dyn Fn(BroadphaseHandle) -> Option<O>) -> Result<BoxQueryAnswer<BroadphaseHandle, O>, String> {
        let mut filter = self.narrowphase.filter.clone();
        let answer = box_query(&self.broadphase, &mut filter, self.narrowphase.input.tolerance, q, &mut |h| Ok(self.collidable(h)), owner_of);
        self.narrowphase.filter = filter;
        answer
    }

    /// The game's capsule query `0x4047E0` over this world ([`capsule_query`]), as [`Self::box_query`] asks the box one: the
    /// group filter's rewrite for a nonzero mask stays in the narrowphase's filter, also when the query fails.
    pub fn capsule_query<O: PartialEq>(&mut self, q: &CapsuleQuery, owner_of: &dyn Fn(BroadphaseHandle) -> Option<O>) -> Result<BoxQueryAnswer<BroadphaseHandle, O>, String> {
        let mut filter = self.narrowphase.filter.clone();
        let answer = capsule_query(&self.broadphase, &mut filter, self.narrowphase.input.tolerance, q, &mut |h| Ok(self.collidable(h)), owner_of);
        self.narrowphase.filter = filter;
        answer
    }

    /// The game's sphere query `0x4046E0` over this world ([`sphere_query`]), as [`Self::capsule_query`] asks its own.
    pub fn sphere_query<O: PartialEq>(&mut self, position: [f32; 3], radius: f32, layer_mask: u32, owner_of: &dyn Fn(BroadphaseHandle) -> Option<O>) -> Result<BoxQueryAnswer<BroadphaseHandle, O>, String> {
        let mut filter = self.narrowphase.filter.clone();
        let q = super::penetrations::SphereQuery { position, radius, layer_mask };
        let answer = sphere_query(&self.broadphase, &mut filter, self.narrowphase.input.tolerance, &q, &mut |h| Ok(self.collidable(h)), owner_of);
        self.narrowphase.filter = filter;
        answer
    }

    /// A link's root shape and `0x41DC50` matrix; `None` for a body without a shape.
    fn link_collidable(&self, h: BroadphaseHandle) -> Option<(&RootShape, Transform)> {
        match h {
            BroadphaseHandle::Entity(b) => self.narrowphase.body(b).shape.as_ref().map(|s| (s, motion_transform(self.motion(b)))),
            BroadphaseHandle::Phantom(p) => Some(self.link_phantom(p)),
        }
    }

    /// A phantom link's shape and `0x41DC50` matrix. Only a caching shape phantom is ever an object's
    /// link (the game's links hold bodies and the human's shape phantom); an AABB phantom has no shape for
    /// `[[link + 0x34] + 0x10]`, so naming one is a caller's error.
    fn link_phantom(&self, p: usize) -> (&RootShape, Transform) {
        let ph = self.phantom(p);
        (&ph.shape, phantom_link_transform(&ph.motion.transform()))
    }

    /// What `0x6B26D0` reads of a handle's collidable (`handle + (i8)handle[+5]`): an entity's
    /// collidable (its root shape, collisionFilterInfo and motion state's transform, entity `+0xE0`), a
    /// caching shape phantom's (its shape, `+0x2C` filterInfo and motion state `+0xA0`), or an AABB
    /// phantom's (no shape, `+0x2C`). Every reader of a collidable tests its shape before its motion
    /// (`0x6B26F0`, `0x8DE7D4`, `0x8DE9CB`), so an AABB phantom's motion is never read; it is the zero
    /// matrix here. The key `[collidable+4]` is `0xFFFFFFFF` on every collidable of both captures (the
    /// notes page's §16.6).
    pub fn collidable(&self, h: BroadphaseHandle) -> Collidable<'_> {
        match h {
            BroadphaseHandle::Entity(e) => {
                let b = self.narrowphase.body(e);
                Collidable { shape: b.shape.as_ref(), key: NO_KEY, motion: motion_transform(self.motion(e)), filter_info: b.collision_filter_info }
            }
            BroadphaseHandle::Phantom(p) => match &self.phantoms[p] {
                WorldPhantom::CachingShape(ph) => Collidable { shape: Some(&ph.shape), key: NO_KEY, motion: ph.motion.transform(), filter_info: ph.collision_filter_info },
                WorldPhantom::Aabb(ph) => Collidable { shape: None, key: NO_KEY, motion: [0.0; 16], filter_info: ph.collision_filter_info },
            },
        }
    }
}

/// The world's AABB phantom `phantom` as the owner raycast casts it: castRay `0x8DE750`
/// ([`aabb_phantom_cast_ray`]) over its overlap array, each member's collidable as
/// [`HavokWorld::collidable`] gives it and the world's group filter as `[world + 0x70]` while the phantom
/// is in the world.
pub struct WorldAabbPhantomCast<'w> {
    pub world: &'w HavokWorld,
    pub phantom: usize,
}

impl PhantomRayCast<BroadphaseHandle> for WorldAabbPhantomCast<'_> {
    fn cast_ray(&mut self, input: &WorldRayCastInput, collector: &mut dyn WorldRayHitCollector<BroadphaseHandle>) -> Result<(), String> {
        let ph = self.world.aabb_phantom(self.phantom);
        let world_filter = ph.in_world.then_some(&self.world.narrowphase.filter);
        aabb_phantom_cast_ray(&ph.overlapping, input, world_filter, collector, &mut |h| Ok(self.world.collidable(h)))
    }
}

#[cfg(test)]
impl HavokWorld {
    /// A step of the world's jobs without the broadphase jobs, for scenes that report their pairs
    /// themselves ([`Self::pair_added`]) and whose bodies are not in the broadphase: stepBegin, no
    /// action, every active island's integrate job in ascending index, every island's narrowphase job
    /// in descending index, the finish. With no broadphase job no island asks to be deactivated.
    pub(crate) fn step_without_broadphase(&mut self, dt: f32) -> Vec<(usize, StepOutcome)> {
        self.step_with_collide(dt, &mut |w, island| w.narrowphase_job(island, &mut NoListener))
    }

    /// [`Self::step_without_broadphase`] with `collide` in the narrowphase job's place.
    pub(crate) fn step_with_collide(&mut self, dt: f32, collide: &mut dyn FnMut(&mut HavokWorld, usize)) -> Vec<(usize, StepOutcome)> {
        let l = &mut NoListener;
        let step = self.step_begin(dt, l);
        self.apply_actions(&step, &mut |_, _, _| {});
        let mut outcomes = Vec::new();
        for i in 0..self.active_at_step_begin {
            let island = self.active[i];
            let (outcome, _) = self.integrate_job(island, &step);
            outcomes.push((island, outcome));
        }
        for i in (0..self.active_at_step_begin).rev() {
            let island = self.active[i];
            collide(self, island);
        }
        self.step_finish(l);
        outcomes
    }
}

#[cfg(test)]
mod fn_028e7000_tests {
    //! `0x028E7000`, the island body of the activation (`activate` above; the exe's `0x8DDA50` family calls it):
    //! `flags26 = (flags26 & 0xF7) | 4`, then the island goes on the world's dirty list unless it is listed already. The
    //! spec `tests/fn_vectors/028e7000.yaml` has the listing. The port's body is `mark_active` then `push_dirty`, the two
    //! calls `activate` makes.
    //!
    //! Values. The island is `islands[k]`; the exe stores the island's own address at `data[count]` and the port stores the
    //! slab key `k` at `dirty[count]`: both name the island. The port's dirty list is a `Vec` whose length is the exe's
    //! count; its entries before the count are not read here, so the test fills them with `None`. The exe's world and
    //! island bytes that the port does not model (the count and the dirty index it writes, the rest) are checked as the
    //! exe leaves them.
    //!
    //! Branches. The returned cases cover a listed island (dirty index set: no push) and an island not listed (dirty index
    //! `0xFFFF`: pushed), each with the mask `0x3FFFFFFF` and with a mask that keeps the high bits of `cap`. The grow branch
    //! (`cap & mask == count`) calls the exe's grow helper `0x88CF20`, which calls the allocator's `TlsGetValue`; the harness
    //! cannot run that import, so those cases end `left`. A listed island returns before the grow check (`JNZ 0x28E705D`),
    //! so only an island not on the list can reach it. The test checks the two `left` cases are such grow cases and no
    //! more: the port's `Vec` grows by itself, so the grow branch is open (not compared).

    use super::*;
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";
    /// The harness's pool addresses (`fn_vectors.rs:772-777`: the world at `POOL_BASE + 0x100`, each later buffer after the
    /// last one, aligned to 16). The island is the second buffer, the dirty array the third; the vectors' world data
    /// pointer names `DIRTY_ADDR`, which checks the rule.
    const ISLAND_ADDR: u32 = 0x0E00_0250;
    const DIRTY_ADDR: u32 = 0x0E00_0380;

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    fn half(b: &[u8], off: usize) -> u16 {
        u16::from_le_bytes([b[off], b[off + 1]])
    }

    /// Every byte of `after` equals `before` except at the indices `changed` names.
    fn assert_unchanged_outside(name: &str, before: &[u8], after: &[u8], changed: impl Fn(usize) -> bool) {
        assert_eq!(before.len(), after.len(), "{name}: length");
        for (i, (b, a)) in before.iter().zip(after).enumerate() {
            if !changed(i) {
                assert_eq!(b, a, "{name}: byte {i:#x} changed outside the bytes the exe writes");
            }
        }
    }

    #[test]
    fn fn_028e7000_marks_the_island_and_lists_it_once() {
        let text = include_str!("../../tests/fn_vectors/028e7000.vec");
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x028e7000"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        let (ok, open): (Vec<&Case>, Vec<&Case>) = v.cases.iter().partition(|c| c.end == End::Returned);
        assert_eq!((ok.len(), open.len()), (45, 2), "45 returned cases; the 2 grow cases end `left` at the allocator import");
        for c in &open {
            let (count, cap, mask) = (word(&c.inputs[0], 0x44), word(&c.inputs[0], 0x48), word(&c.inputs[3], 0));
            assert_eq!(half(&c.inputs[1], 0x22), NO_INDEX, "a grow case is an island not on the list");
            assert_eq!(cap & mask, count, "the cases that do not return are the grow branch's (cap & mask == count)");
        }
        let mut pushed = 0usize;
        for c in ok {
            let (world_in, island_in, dirty_in) = (&c.inputs[0], &c.inputs[1], &c.inputs[2]);
            let mask = word(&c.inputs[3], 0);
            assert_eq!(word(world_in, 0x40), DIRTY_ADDR, "the world's data pointer names the dirty array");
            let count = word(world_in, 0x44);
            let cap = word(world_in, 0x48);
            let listed = half(island_in, 0x22) != NO_INDEX;

            // The port's body: the mark, then the push onto the dirty list.
            let mut port = HavokWorld::default();
            let mut isl = Island::new();
            isl.flags26 = island_in[0x26];
            isl.dirty_index = half(island_in, 0x22);
            let k = port.islands.insert(isl);
            port.dirty = (0..count).map(|_| None).collect();
            port.islands[k].mark_active();
            port.push_dirty(k);

            let island_out = &c.outputs[1];
            let world_out = &c.outputs[0];
            let dirty_out = &c.outputs[2];
            assert_eq!(island_out[0x26], port.islands[k].flags26, "flags26 after the mark");
            assert_eq!(half(island_out, 0x22), port.islands[k].dirty_index, "dirty index after the push");
            assert_eq!(word(world_out, 0x44) as usize, port.dirty.len(), "the dirty count");
            if listed {
                assert_eq!(word(world_out, 0x44), count, "a listed island is not pushed again");
                assert_eq!(port.dirty.len(), count as usize, "a listed island leaves the list as it was");
                assert_eq!(half(island_out, 0x22), half(island_in, 0x22), "a listed island keeps its dirty index");
                assert_unchanged_outside("dirty array", dirty_in, dirty_out, |_| false);
                assert_unchanged_outside("world", world_in, world_out, |_| false);
                assert_unchanged_outside("island", island_in, island_out, |i| i == 0x26);
            } else {
                pushed += 1;
                assert_ne!(cap & mask, count, "an island not on the list takes the no-grow store");
                let at = 4 * count as usize;
                assert_eq!(word(world_out, 0x44), count + 1, "the push adds one to the count");
                assert_eq!(half(island_out, 0x22), count as u16, "the dirty index is the count before the push");
                assert_eq!(word(dirty_out, at), ISLAND_ADDR, "the island's own address is stored at data[count]");
                assert_eq!(port.dirty[count as usize], Some(k), "the port stores the island at dirty[count]");
                assert_unchanged_outside("dirty array", dirty_in, dirty_out, |i| (at..at + 4).contains(&i));
                assert_unchanged_outside("world", world_in, world_out, |i| (0x44..0x48).contains(&i));
                assert_unchanged_outside("island", island_in, island_out, |i| (0x22..0x24).contains(&i) || i == 0x26);
            }
        }
        assert!(pushed > 0, "some returned case pushes an island");
    }
}

#[cfg(test)]
mod fn_vectors_i1_physics_world {
    //! `0x8F84B0` / `0x8F84B5` removeReference against [`HavokWorld::release_entity`]. The exe's destructor in the
    //! vectors is `0x8F99F0`, which writes `0xB59EF0` into the object's first word, so a row that deleted shows it.
    //! Rows whose `+4` word is 0 (a statically allocated object: the exe returns at once) have no port counterpart
    //! and are not compared against the port; the test checks the exe left them unchanged.

    use super::*;
    use crate::hkp::entity::{Material, RigidBody, RESPONSE_SIMPLE_CONTACT};
    use crate::hkp::input::{CollisionInput, QualityInputs};
    use crate::hkp::motion::Motion;
    use crate::hkp::narrowphase::{GroupFilter, OPENING_LEVEL_LAYER_TABLE};
    use crate::hkp::shape::{BoxShape, Convex};
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";
    /// What the exe's destructor stand-in `0x8F99F0` stores at `[ecx]` (`mov dword [eax], 0xB59EF0`).
    const DELETED_MARK: u32 = 0x00B5_9EF0;

    fn half(b: &[u8], off: usize) -> u16 {
        u16::from_le_bytes([b[off], b[off + 1]])
    }

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    #[test]
    fn fn_008f84b0_remove_reference_counts_and_deletes() {
        let text = include_str!("../../tests/fn_vectors/008f84b0.vec");
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x008f84b0"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        let (mut compared, mut skipped, mut deleted_rows) = (0usize, 0usize, 0usize);
        for (i, c) in v.cases.iter().enumerate() {
            assert_eq!(c.end, End::Returned, "row {i} returned");
            let (before, after) = (&c.inputs[0], &c.outputs[0]);
            let (flags, refs) = (half(before, 4), half(before, 6));
            if flags == 0 {
                assert_eq!(before, after, "row {i}: the exe leaves a +4 == 0 object as it is");
                skipped += 1;
                continue;
            }
            let bp = crate::hkp::broadphase::Broadphase::opening_level();
            let mut w = HavokWorld::new(World::default(), CollisionInput::opening_level(), QualityInputs::opening_level(), GroupFilter { layer_table: OPENING_LEVEL_LAYER_TABLE }, bp);
            let material = Material { response_type: RESPONSE_SIMPLE_CONTACT, friction: 1.0, restitution: 0.0 };
            let body = RigidBody::new(Motion::new_fixed([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1), material, 2, 0xFFFF);
            let e = w.create_entity(body, RootShape::Convex(Convex::Box(BoxShape::new([1.0, 1.0, 1.0, 0.0], 0.0))), 0x1, 1);
            w.entities.bodies[e].references = refs;
            w.release_entity(e);
            let exe_deleted = word(after, 0) == DELETED_MARK;
            assert_eq!(w.entities.bodies.get(e).is_none(), exe_deleted, "row {i}: refs {refs}: deleted");
            if exe_deleted {
                deleted_rows += 1;
            } else {
                assert_eq!(w.entities.bodies[e].references, half(after, 6), "row {i}: refs {refs}: the count after");
            }
            compared += 1;
        }
        assert!(compared > 40 && skipped > 0 && deleted_rows > 0, "{compared} compared, {skipped} skipped, {deleted_rows} deleted");
    }
}

#[cfg(test)]
mod fn_vectors_listeners_g1 {
    //! `0x42CB90`, the character proxy's registration, against [`HavokWorld::register_proxy`], the exe's four callees
    //! run as its own code.

    use super::*;
    use crate::hkp::entity::{Material, RigidBody, RESPONSE_SIMPLE_CONTACT};
    use crate::hkp::motion::Motion;
    use crate::hkp::shape::{CapsuleShape, Convex};
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";
    /// The array slots each case's buffers hold; no count is read past them.
    const SLOTS: usize = 4;

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// A removal made while the world is locked tells the proxy when it runs, at the unlock.
    #[test]
    fn a_queued_removal_tells_the_proxy_when_it_runs() {
        let mut w = HavokWorld::default();
        let material = Material { response_type: RESPONSE_SIMPLE_CONTACT, friction: 1.0, restitution: 0.0 };
        let body = RigidBody::new(Motion::new_fixed([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1), material, 2, 0xFFFF);
        let shape = RootShape::Convex(Convex::Capsule(CapsuleShape { radius: 0.4, vertex_a: [0.0, 1.4, 0.0, 0.4], vertex_b: [0.0, 0.4, 0.0, 0.4] }));
        let e = w.create_entity(body, shape, 0x1, 1);
        assert!(w.add_entity(e, DO_NOT_ACTIVATE, &mut NoListener));
        w.register_proxy(BroadphaseHandle::Entity(e), 7, true);
        w.lock_count = 1;
        assert!(!w.remove_entity(e, &mut NoListener), "queued");
        assert_eq!(w.take_proxy_removals(7), vec![]);
        w.unlock(&mut NoListener);
        assert_eq!(w.take_proxy_removals(8), vec![], "another proxy's id");
        assert_eq!(w.take_proxy_removals(7), vec![BroadphaseHandle::Entity(e)]);
        assert_eq!(w.take_proxy_removals(7), vec![], "heard once");
        assert_eq!(w.entities.bodies[e].entity_listeners, Some(vec![0]));
    }

    /// Inputs: [0] = the object (0x100), [1] = the proxy, [2] = the add flag, [3] = the entity's block, [4] = its array
    /// buffer, [5] = the phantom array buffer (both arrays 4 bytes into their buffers); outputs: the object, the block
    /// and the two buffers. For a phantom listener that is not there the exe writes the word before the array, which the
    /// port does not hold. An object that is neither an entity nor a phantom has no handle in the port: its rows check
    /// that the exe wrote nothing.
    #[test]
    fn fn_0042cb90_register_proxy() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/0042cb90.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x0042cb90"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        let (mut added, mut removed, mut absent, mut neither) = (0, 0, 0, 0);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let object = &c.inputs[0];
            let (kind, proxy, add) = (object[0x28], word(&c.inputs[1], 0), word(&c.inputs[2], 0) & 0xFF != 0);
            let mut want = [c.inputs[0].clone(), c.inputs[3].clone(), c.inputs[4].clone(), c.inputs[5].clone()];
            let mut w = HavokWorld::default();
            let material = Material { response_type: RESPONSE_SIMPLE_CONTACT, friction: 1.0, restitution: 0.0 };
            let shape = RootShape::Convex(Convex::Capsule(CapsuleShape { radius: 0.4, vertex_a: [0.0, 1.4, 0.0, 0.4], vertex_b: [0.0, 0.4, 0.0, 0.4] }));
            if kind == 1 || kind == 2 {
                let offset = if kind == 1 { 8 } else { 0xC };
                let listener = if proxy == 0 { 0 } else { proxy + offset };
                let (count, data) = if kind == 1 { (usize::from(u16::from_le_bytes([c.inputs[3][0xC], c.inputs[3][0xD]])), &c.inputs[4]) } else { (word(object, 0x90) as usize, &c.inputs[5]) };
                assert!(count <= SLOTS, "case {}: count {count}", c.index);
                let entries: Vec<u32> = (0..count).map(|k| word(data, 4 + 4 * k)).collect();
                let kept = if kind == 1 {
                    let mut body = RigidBody::new(Motion::new_fixed([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1), material, 2, 0xFFFF);
                    body.entity_listeners = Some(entries.clone());
                    let e = w.create_entity(body, shape, 0x1, 1);
                    w.register_proxy(BroadphaseHandle::Entity(e), listener, add);
                    let kept = w.entities.bodies[e].entity_listeners.clone().expect("the block stays");
                    want[1][0xC..0xE].copy_from_slice(&(kept.len() as u16).to_le_bytes());
                    kept
                } else {
                    let identity: Transform = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0];
                    let mut phantom = CachingShapePhantom::new(shape, &identity, 0);
                    phantom.phantom_listeners = entries.clone();
                    let p = w.create_phantom(phantom);
                    w.register_proxy(BroadphaseHandle::Phantom(p), listener, add);
                    let kept = w.phantom(p).phantom_listeners.clone();
                    want[0][0x90..0x94].copy_from_slice(&(kept.len() as u32).to_le_bytes());
                    if !add && !entries.contains(&listener) {
                        want[3][0..4].copy_from_slice(&entries[0].to_le_bytes());
                    }
                    kept
                };
                let buffer = if kind == 1 { 2 } else { 3 };
                for (k, l) in kept.iter().enumerate() {
                    want[buffer][4 + 4 * k..8 + 4 * k].copy_from_slice(&l.to_le_bytes());
                }
                added += usize::from(add);
                removed += usize::from(!add && entries.contains(&listener));
                absent += usize::from(!add && !entries.contains(&listener));
            } else {
                neither += 1;
            }
            for (k, w) in want.iter().enumerate() {
                assert_eq!(&c.outputs[k], w, "case {} output {k}", c.index);
            }
        }
        assert!(added >= 6 && removed >= 4 && absent >= 2 && neither >= 2, "added {added}, removed {removed}, absent {absent}, neither {neither}");
    }
}

#[cfg(test)]
mod world_ops_scenes {
    //! The operations of the world that change what a body is: updateCollisionFilterOnWorld `0x8DBC46` on a
    //! small world (a fixed floor and a cube on it). No exe gate for the whole world: the captures hold no
    //! update's before and after; the pieces it calls are gated where they are ported.

    use super::*;
    use crate::hkp::entity::{Deactivator, RigidBody};
    use crate::hkp::input::{CollisionInput, QualityInputs};
    use crate::hkp::motion::Motion;
    use crate::hkp::narrowphase::{GroupFilter, OPENING_LEVEL_LAYER_TABLE};
    use crate::hkp::narrowphase_scenes::{box_hull, material};
    use crate::hkp::shape::{Convex, RootShape};

    const HALF: [f32; 3] = [1.0, 0.5, 1.5];
    const STEP: f32 = 1.0 / 60.0;
    /// The layers of `world_scenes::an_entitys_new_filter_info_refilters_its_agents`: the cube on layer 0x15 collides
    /// with the ground's 0x0B; layer 0x19 does not.
    const COLLIDES: u32 = 0x0063_0015;
    const SEPARATED: u32 = 0x0000_0019;

    /// The floor at the origin and a cube lying on it, both in the world; their agent exists.
    fn scene() -> (HavokWorld, usize, usize) {
        let filter = GroupFilter { layer_table: OPENING_LEVEL_LAYER_TABLE };
        let mut w = HavokWorld::new(World::default(), CollisionInput::opening_level(), QualityInputs::opening_level(), filter, Broadphase::opening_level());
        let ground = w.create_entity(RigidBody::new(Motion::new_fixed([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1), material(), 2, 0xFFFF), RootShape::Convex(Convex::Vertices(box_hull([0.0; 3], HALF))), 0x000B_0003, 1);
        assert!(w.add_entity(ground, DO_NOT_ACTIVATE, &mut NoListener));
        let mut m = Motion::new([0.0, 0.95, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2);
        m.set_mass(100.0);
        m.set_inertia_local([100.0 / 6.0; 3]);
        let mut body = RigidBody::new(m, material(), 0xFFFF_FFFF, 0);
        body.set_deactivator(Deactivator::Spatial, None);
        let c = w.create_entity(body, RootShape::Convex(Convex::Vertices(box_hull([0.0; 3], [0.5; 3]))), 0, 3);
        w.set_entity_filter_info(c, COLLIDES);
        assert!(w.add_entity(c, DO_NOT_ACTIVATE, &mut NoListener));
        assert!(w.narrowphase.find_entry(c, ground).is_some(), "the add's pair made the agent");
        (w, ground, c)
    }

    /// `scan_tracks` clear (`0x8D9FE0` on every body): a layer the ground refuses destroys the pair's agent, the old
    /// layer back makes it again from the broadphase re-query.
    #[test]
    fn the_world_update_by_entities_refilters_every_pair() {
        let (mut w, ground, c) = scene();
        w.set_entity_filter_info(c, SEPARATED);
        w.update_collision_filter_on_world(false, 1, &mut NoListener);
        assert!(w.narrowphase.find_entry(c, ground).is_none(), "the refused pair's agent is destroyed");
        assert_eq!((w.is_locked(), w.pending_operations(), w.operations_held), (false, 0, false));
        w.set_entity_filter_info(c, COLLIDES);
        w.update_collision_filter_on_world(false, 1, &mut NoListener);
        assert!(w.narrowphase.find_entry(c, ground).is_some(), "the re-query's pair makes the agent again");
    }

    /// `scan_tracks` set: the entries of each island's track the filter refuses are destroyed and their island's split
    /// check is requested; the allowed ones stay. There is no re-query, so a pair the filter allows again is not
    /// made.
    #[test]
    fn the_world_update_by_tracks_destroys_what_the_filter_refuses() {
        let (mut w, ground, c) = scene();
        w.update_collision_filter_on_world(true, 1, &mut NoListener);
        assert!(w.narrowphase.find_entry(c, ground).is_some(), "an allowed pair stays");
        w.set_entity_filter_info(c, SEPARATED);
        let island = w.island_of(c);
        w.update_collision_filter_on_world(true, 1, &mut NoListener);
        assert!(w.narrowphase.find_entry(c, ground).is_none(), "the refused pair's agent is destroyed");
        assert!(w.islands[island].split_requested());
        assert_eq!((w.is_locked(), w.operations_held), (false, false));
        w.set_entity_filter_info(c, COLLIDES);
        w.update_collision_filter_on_world(true, 1, &mut NoListener);
        assert!(w.narrowphase.find_entry(c, ground).is_none(), "the track scan makes no pair");
    }

    /// Under the world lock the update is queued (operation 0x14, no object named so no reference taken) and runs at
    /// the unlock.
    #[test]
    fn the_world_update_is_queued_under_the_lock() {
        let (mut w, ground, c) = scene();
        let step = w.step_begin(STEP, &mut NoListener);
        w.apply_actions(&step, &mut |_, _, _| {});
        let refs = w.entities.bodies[c].references;
        w.set_entity_filter_info(c, SEPARATED);
        w.update_collision_filter_on_world(false, 1, &mut NoListener);
        assert_eq!((w.pending_operations(), w.entities.bodies[c].references), (1, refs));
        assert!(w.narrowphase.find_entry(c, ground).is_some());
        w.step_finish(&mut NoListener);
        assert_eq!(w.pending_operations(), 0);
        assert!(w.narrowphase.find_entry(c, ground).is_none());
    }

    /// setCollisionFilter `0x8DC490` with the update flag: the filter changes, then the world is re-filtered.
    #[test]
    fn set_collision_filter_refilters_the_world_when_asked() {
        let (mut w, ground, c) = scene();
        w.set_entity_filter_info(c, SEPARATED);
        w.set_collision_filter(GroupFilter { layer_table: OPENING_LEVEL_LAYER_TABLE }, false, false, 1, &mut NoListener);
        assert!(w.narrowphase.find_entry(c, ground).is_some(), "no update asked: the agent stays");
        w.set_collision_filter(GroupFilter { layer_table: OPENING_LEVEL_LAYER_TABLE }, true, false, 1, &mut NoListener);
        assert!(w.narrowphase.find_entry(c, ground).is_none());
    }
}

#[cfg(test)]
mod fn_vectors_world_ops {
    //! `0x8DBC46` updateCollisionFilterOnWorld (through its stub `0x544266`) on worlds whose islands hold no entity,
    //! no track and no phantom: the lock test and the queue form (the record of type 0x14 appended by `0x8D6390` →
    //! `0x8F8530`), the hold byte `+0x8C`, the lock count of the track form, and the pending run at the end. The
    //! per-entity `0x8D9FE0`, per-phantom `0x8D9DA0` and per-entry `0x8EB480` / `0x908C00` calls are not run by these
    //! vectors (an island with entries needs the exe's filter object and agents).

    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn word(b: &[u8], off: usize) -> i32 {
        i32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// `0x8D6390` (`mov ecx,[ecx+0x7C]; jmp 0x8F8530`) against [`HavokWorld::queue`]: the pending count and the
    /// queue's length rise by one, an entity record (type 0x12) takes a reference on a body whose `+4` word is not 0
    /// (the port counts every body, `entity.rs` `references`: those rows only check the exe's counts), and a world
    /// record (type 0x14) takes none. A phantom record (type 0x13) has no port object a test can build here: its rows
    /// check the exe's counts only.
    #[test]
    fn fn_008d6390_queue_appends_the_record_and_takes_the_reference() {
        use crate::hkp::entity::{Material, RigidBody, RESPONSE_SIMPLE_CONTACT};
        use crate::hkp::motion::Motion;
        use crate::hkp::shape::{BoxShape, Convex};
        let text = include_str!("../../tests/fn_vectors/008d6390.vec");
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x008d6390"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        let (mut entity_rows, mut world_rows, mut phantom_rows) = (0, 0, 0);
        for (i, c) in v.cases.iter().enumerate() {
            assert_eq!(c.end, End::Returned, "row {i} returned");
            let (this, rec, q, ent) = (&c.inputs[0], &c.inputs[1], &c.inputs[2], &c.inputs[4]);
            let (after, q_after, ent_after) = (&c.outputs[0], &c.outputs[1], &c.outputs[3]);
            assert_eq!(word(q_after, 4), word(q, 4) + 1, "row {i}: the exe's queue count rises");
            assert_eq!(word(after, 0x80), word(this, 0x80) + 1, "row {i}: the exe's pending count rises");
            let mut w = HavokWorld { pending_count: word(this, 0x80), ..HavokWorld::default() };
            let material = Material { response_type: RESPONSE_SIMPLE_CONTACT, friction: 1.0, restitution: 0.0 };
            let body = RigidBody::new(Motion::new_fixed([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1), material, 2, 0xFFFF);
            let e = w.create_entity(body, RootShape::Convex(Convex::Box(BoxShape::new([1.0, 1.0, 1.0, 0.0], 0.0))), 0x1, 1);
            let refs = u16::from_le_bytes([ent[6], ent[7]]);
            w.entities.bodies[e].references = refs;
            let op = match rec[0] {
                0x12 => Operation::UpdateFilterOnEntity { entity: e, full_check: rec[1] != 0, update_shape_collection_filter: rec[2] != 0 },
                0x14 => Operation::UpdateFilterOnWorld { scan_tracks: rec[1] != 0, collection: rec[2] },
                _ => {
                    phantom_rows += 1;
                    continue;
                }
            };
            w.queue(op);
            assert_eq!(w.pending_count, word(after, 0x80), "row {i}: pending count");
            assert_eq!(w.operations.len(), 1, "row {i}: one record queued");
            if rec[0] == 0x12 {
                entity_rows += 1;
                if u16::from_le_bytes([ent[4], ent[5]]) != 0 {
                    assert_eq!(w.entities.bodies[e].references, u16::from_le_bytes([ent_after[6], ent_after[7]]), "row {i}: the reference taken");
                } else {
                    assert_eq!(ent, ent_after, "row {i}: the exe leaves a +4 == 0 object as it is");
                }
            } else {
                world_rows += 1;
                assert_eq!(w.entities.bodies[e].references, refs, "row {i}: a world record takes no reference");
                assert_eq!(ent, ent_after, "row {i}: the exe touches no object for a world record");
            }
        }
        assert!(entity_rows > 5 && world_rows > 5 && phantom_rows > 0, "{entity_rows} entity, {world_rows} world, {phantom_rows} phantom rows");
    }

    #[test]
    fn fn_008dbc46_world_update_lock_queue_and_hold_on_empty_islands() {
        let text = include_str!("../../tests/fn_vectors/008dbc46.vec");
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x00544266"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        let (mut queued, mut ran_pending, mut tracks) = (0, 0, 0);
        for (i, c) in v.cases.iter().enumerate() {
            assert_eq!(c.end, End::Returned, "row {i} returned");
            let (this, q) = (&c.inputs[0], &c.inputs[3]);
            let (scan, coll) = (c.input_u32(1), c.input_u32(2));
            let (n_act, n_ina, pending, lock) = (word(this, 0x2C), word(this, 0x38), word(this, 0x80), word(this, 0x84));
            let cnt = word(q, 4);
            let mut w = HavokWorld::default();
            for _ in 0..n_act {
                let island = w.islands.insert(Island::new());
                w.active.push(island);
            }
            for _ in 0..n_ina {
                let island = w.islands.insert(Island::new());
                w.inactive.push(island);
            }
            w.lock_count = lock;
            w.pending_count = pending;
            w.operations_held = this[0x8C] != 0;
            for _ in 0..cnt {
                w.operations.push(Operation::UpdateFilterOnWorld { scan_tracks: false, collection: 0 });
            }
            w.update_collision_filter_on_world(scan != 0, coll as u8, &mut NoListener);
            let (after, q_after, qa_after) = (&c.outputs[0], &c.outputs[1], &c.outputs[2]);
            assert_eq!(w.lock_count, word(after, 0x84), "row {i}: lock count");
            assert_eq!(w.pending_count, word(after, 0x80), "row {i}: pending count");
            assert_eq!(w.operations_held, after[0x8C] != 0, "row {i}: hold byte");
            assert_eq!(w.operations.len() as i32, word(q_after, 4), "row {i}: queue length");
            if lock != 0 {
                let rec = cnt as usize * 20;
                assert_eq!(qa_after[rec], 0x14, "row {i}: the exe's record type");
                assert_eq!(w.operations.last(), Some(&Operation::UpdateFilterOnWorld { scan_tracks: qa_after[rec + 1] != 0, collection: qa_after[rec + 2] }), "row {i}: the record's two bytes");
                queued += 1;
            } else {
                ran_pending += (pending != 0) as i32;
                tracks += (scan != 0) as i32;
            }
        }
        assert!(queued > 5 && ran_pending > 3 && tracks > 5, "{queued} queued, {ran_pending} ran pending, {tracks} track rows");
    }
}
