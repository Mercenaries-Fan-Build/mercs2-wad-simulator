//! The game's side of the Havok world (`mercs2_physics::hkp::HavokWorld`): the bodies the streamer
//! builds through `mercs2_physics::hkp::body` (pc-v10's `FUN_0041B0D0` and CreatePhysics
//! `FUN_00430E90`) when a unit wakes, the game's add queue, the link each game body carries with its
//! two listeners, and the frame's physics step.
//!
//! Sources: the notes repo's [`docs/reverse_engineer/havok_contact/body_construction.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/body_construction.md) (§0 the call
//! chain, §2.2 the layer records, §4 fixed bodies), `README.md` §1.5 (the filter),
//! [`islands_followup.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/islands_followup.md)
//! §5 with `n9/game/game_side_activation.md` (the add queue, the link's listeners, the actions'
//! "may sleep"), and the captures they read (`20261103_new-game-first-mission-start`,
//! `20261021_chris-jacobs-flying-winch`).
//!
//! **The add queue** ([`HavokGame`]; the game's `[0x117504C]`): an owner's "physics on" (slot 7,
//! `0x4301A0`) queues each of its links' bodies once (the enqueue `0x413260` → `0x2912000` first
//! cancels a pending add of the same body, `0x413190`); a queue that holds 64 is flushed by the
//! enqueue itself (`0x291203E`: `cmp [queue+4], 0x40; jl`, else a call of the flush); the flush
//! (`0x413E90` → `0x247EDB0`), which the frame runs once before its physics step (`0x403694`), adds
//! what is queued with activation 0: each body by the single add when there are 6 or fewer
//! (`0x247EF19`), else all in one batch add (`0x247EEEA`). "Physics off" (slot 8, `0x430280` → `0x41D630`, body `0x51DA80`)
//! cancels a pending add (`0x41D580`, moved code `0x247EC40`: `0x413190`) or takes a body that is in
//! the world out at once (`FUN_008D75D0`). The queue's remove list (`queue + 0x10C`), which the flush
//! empties first, has no enqueuer among these paths (`0x60D294` is not read) and is not kept.
//!
//! **The link** ([`Link`]; 0x68 bytes, ctor `0x41C530`) is on every game body as its entity listener
//! and its activation listener ([`Links`]): when its body is added it adds its actions and wakes the
//! body if its `+0x5A` is set or the body moves (`0x41C190`); when the body's island is put to sleep
//! it asks each action whether the body may sleep and wakes it again on a no (`0x41C270`).
//!
//! **Bodies on this path**: the fixed bodies of streamed units, the boats, and the bodies of the
//! dynamic props: an entity whose physics component is `_PropPhysics` gets the dynamic prop's owner
//! ([`prop_unit`]), each of whose link bodies carries a buoyancy action
//! (`mercs2_physics::hkp::buoyancy`). The owner classes of the other physics components are not
//! built ([`placed_owner`]). The hero, the camera, wheel rays and bullets query the engine's
//! `StaticCollision` triangles, and cars, tanks and helicopters keep their own drive models.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

use mercs2_core::glam::{Quat, Vec3};
use mercs2_core::{BoxOwner, BoxPenetrations, CastShape, Entity, ShapeCastHit, World, WorldBox, WorldBoxQuery, WorldRay, WorldRayHit, WorldRayQuery, WorldShapeCast, WorldShapeCastQuery};
use mercs2_physics::hkp::input::AgentConfig;
use mercs2_physics::hkp::shape::{Convex, SphereShape};
use mercs2_physics::hkp::shape_cast::{CastOwner, GameCastCollector, WorldShapeCast as HkpShapeCast};
use mercs2_physics::hkp::penetrations::BoxQuery;
use mercs2_physics::hkp::raycast::{phantom_game_ray, GameRay, GameRayHit, PhantomRayCast};
use mercs2_physics::hkp::body::{
    build_bodies, create_physics, d3dx_matrix_multiply, d3dx_matrix_rotation_quaternion, first_link_mass, first_link_sets_motion_type, matrix_to_transform, node_layer, selector, BodyShape, BuildArgs, BuiltBody, EnableBits, Matrix,
    ModelPhysics, Selected, SystemGroups, WorldBody, ATTACHMENT_LAYER, DISABLED_LAYER, GROUP_SLOTS, IDENTITY_MATRIX, IDENTITY_TRANSFORM, OWNER_LAYER_RECORDS,
};
use mercs2_physics::hkp::broadphase::{BroadphaseHandle, FloatAabb};
use mercs2_physics::hkp::havok_world::WorldAabbPhantomCast;
use mercs2_physics::hkp::phantom::AabbPhantom;
use mercs2_physics::hkp::buoyancy::{BuoyancyAction, BuoyancyLink, BuoyancyWater, LinkOwner, SplashRecord, SunkRecord, WorldTarget};
use mercs2_physics::hkp::gravity_scaler::{self, GravityScalerAction};
use mercs2_physics::hkp::dispatch::{agent3_record, agent3_type, AGENT_BRIDGE, AGENT_BV_TREE, AGENT_BV_TREE_FLIPPED, AGENT_CONVEX, AGENT_LIST_LIST, AGENT_SHAPE_LIST, FLIP};
use mercs2_physics::hkp::narrowphase::{GroupFilter, OPENING_LEVEL_LAYER_TABLE};
use mercs2_physics::hkp::ground::{ground_query, CellTable, GroundAnswer, GroundTrace};
use mercs2_formats::car_physics::CarWheel;
use mercs2_formats::orchestrator::HierNode;
use mercs2_physics::hkp::shape::{motion_transform, Aabb, RootShape, Transform, SHAPE_BOX, SHAPE_CONVEX_TRANSFORM, SHAPE_CONVEX_TRANSLATE, SHAPE_CONVEX_VERTICES, SHAPE_LIST, SHAPE_MOPP, SHAPE_TRANSFORM, SHAPE_TRIANGLE};
use mercs2_physics::hkp::{EntityListener, HavokWorld, DO_NOT_ACTIVATE};
use mercs2_vehicle::boat::Boat;
use mercs2_vehicle::boat_havok::{BoatHavok, LINK_WAKES_ON_ADD};

/// The boat owner's vtable (`0xBA9200`, written by the owner ctor `0x435460` at `0x435493`).
pub const BOAT_OWNER: u32 = 0x00BA_9200;
/// The car owner's vtable (`PgPhysicsActorCar`): its build slot `+0x120` is `0x436CC0` ([`car`]).
pub const CAR_OWNER: u32 = 0x00BA_94A0;
/// The static / building owner's vtable.
pub const STATIC_OWNER: u32 = 0x00BA_9368;
/// The terrain cell owner's vtable.
pub const TERRAIN_OWNER: u32 = 0x00BA_A0A0;
/// The dynamic prop owner's vtable: the owner of every non-fixed prop body of the two captures.
pub const DYNAMIC_PROP_OWNER: u32 = 0x00BA_9C28;

/// The buoyancy action's vtable (`mercs2_physics::hkp::buoyancy`).
pub const BUOYANCY_ACTION: u32 = mercs2_physics::hkp::buoyancy::VTABLE;
/// The gravity scaler action's vtable (`mercs2_physics::hkp::gravity_scaler`), which the common owner
/// setup `0x431760` attaches to every link of an entity that has a `PhysicsPropertyGravityScaler` row
/// (`0x4318C4`).
pub const GRAVITY_SCALER_ACTION: u32 = gravity_scaler::VTABLE;
/// The type id the dynamic prop owner's vtable slot `+0xE0` answers (`0x6D5640`: `xor eax, eax; ret` in
/// the flying-winch capture; the unpacked image holds SecuROM stub bytes there).
pub const DYNAMIC_PROP_TYPE: i32 = 0;
/// The type id the terrain cell owner's vtable slot `+0xE0` answers (`0x79F0A0`: `mov eax, 0xD; ret`).
pub const TERRAIN_TYPE: i32 = 0xD;
/// The layer mask of the ray [`HavokGame::surface_under`] casts: the car class's collision mask (`0x2230051A`, as the
/// camera's vehicle mask), the one mask the port holds that a terrain cell's layer passes. Not read from the human class.
pub const GROUND_SURFACE_MASK: u32 = 0x2230_051A;
/// The human physics actor's vtable (`PgPhysicsActorHuman`, `mercs2_physics::hkp::character`), the
/// owner of every human's phantom link.
pub const HUMAN_OWNER: u32 = 0x00BA_8D90;
/// The type id the human actor's vtable slot `+0xE0` answers (`0x63EF20`: `mov eax, 1; ret`).
pub const HUMAN_TYPE: i32 = 1;
/// The type id the car owner's vtable slot `+0xE0` answers (`0x646200`), which the contact listener's car arm
/// compares (`cmp eax, 2`, `0x44907D`, `0x44920F`).
pub const CAR_KIND: i32 = 2;

/// Why a [`ClassRecord`] slot of [`CLASS_RECORDS`] is unset.
const NOT_IN_THE_CAPTURES: &str = "the captures do not establish";

/// One owner class's arguments to body construction: the 8-dword layer record CreatePhysics passes at
/// `[ebp+0xC]` (REQ `+0x00`..`+0x1F`) and the quality at `[ebp+0x10]`. `None` is a slot or a quality
/// that is not known ([`Self::unset`] says why); construction reading one is an error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClassRecord {
    pub owner_vtable: u32,
    pub name: &'static str,
    pub layer_record: [Option<i32>; 8],
    /// What an unset slot of [`Self::layer_record`] is, for the refusal that names it.
    pub unset: &'static str,
    pub quality: Option<i32>,
    /// What the owner vtable's slot `+0xA4` answers, read from the image: `0x772570`
    /// (`mov al, 1; ret`) or `0x4F2900` (`xor al, al; ret`). `0x431080(owner)` asks it (the slot load
    /// is a SecuROM split at `0x431088` whose stolen instruction `mov edx, [eax+0xA4]` is at
    /// `0x585FEB`) and, on a yes, gives every link of the owner that has a body a buoyancy action
    /// ([`BUOYANCY_ACTION`]: `0x43112A` calls its constructor), which it adds to the world when the
    /// body is in it (`0x431188`).
    pub attaches_buoyancy: bool,
    /// What the owner vtable's slot `+0xE0` answers, read from the image (`mov eax, imm32; ret`, or
    /// the shared `0x6D5640` that returns 0): the owner's type id, which the link's readers compare.
    pub kind: i32,
    /// The two-pass flag the class's build slot passes CreatePhysics (`[ebp+0x20]`,
    /// `BuildArgs::two_pass`), read at the slot's push: boat `push ebx` = 1 at `0x4355E9`, car
    /// `push 0x1` at `0x436F60`, aircraft (slot `0x4393C0`) `push 0x1` at `0x4394B1`, static `push 0` at
    /// `0x435EF6`, dynamic prop `push 0` at `0x43CDD7`, terrain `push 0` (`FUN_0041B0D0`'s eighth
    /// argument) at `0x441FB3`. `None` for the rope/hook, whose slot `+0x120` (`0x430E70`) does not call
    /// CreatePhysics and whose builder is not read; construction under it is an error.
    pub two_pass: Option<bool>,
}

/// The owner classes' layer records and qualities. They are **reconstructed from the two captures**
/// (`body_construction.md` §2.2, LAYERTAB of `v2_*.txt`): every captured (class, slot) pair the layer
/// selector read maps to one layer, and the quality is the captured bodies' `+0x2A` before the
/// rigid-body ctor's fixed rule. **The code that supplies them (the callers of CreatePhysics' second-
/// vtable slot) is not determined** (§7 item 1). The exceptions the captures show are left out as
/// unset: dynamic props' `+0x08` is 18 or 13 by template, unset; the rope's quality 4 comes from a
/// setter that is not determined, unset.
///
/// The dynamic prop's row, the static owner's, the boat's and the car's are not from the captures:
/// their build slots `0x43CCD0` ([`prop_record`]), `0x435E30` ([`static_record`]), `0x435530`
/// ([`BOAT_LAYER_RECORD`]) and `0x436CC0` ([`CAR_LAYER_RECORD`]) are read, and the rows here are the
/// dynamic prop's first layer record, the static owner's record for an entity without a
/// `_BuildingPhysics` row, the boat's record and the car's.
///
/// The kinds are the slot `+0xE0` functions of the image: boat `0x68EAE0` (10), static `0x424260` (6),
/// dynamic prop `0x6D5640` (0), car `0x646200` (2), aircraft `0x7A3100` (4), terrain `0x79F0A0` (0xD),
/// rope/hook `0x722A30` (9); every captured owner of these classes answers the same (the owner census of
/// the five captures).
pub const CLASS_RECORDS: [ClassRecord; 7] = [
    ClassRecord { owner_vtable: BOAT_OWNER, name: "boat", layer_record: BOAT_LAYER_RECORD, unset: RECORD_MINUS_ONE, quality: Some(3), attaches_buoyancy: false, kind: 10, two_pass: Some(true) },
    ClassRecord { owner_vtable: STATIC_OWNER, name: "static/building", layer_record: STATIC_LAYER_RECORD, unset: RECORD_MINUS_ONE, quality: Some(STATIC_QUALITY), attaches_buoyancy: false, kind: 6, two_pass: Some(false) },
    ClassRecord { owner_vtable: DYNAMIC_PROP_OWNER, name: "dynamic prop", layer_record: PROP_LAYER_RECORDS[0], unset: RECORD_MINUS_ONE, quality: Some(3), attaches_buoyancy: true, kind: DYNAMIC_PROP_TYPE, two_pass: Some(false) },
    ClassRecord { owner_vtable: CAR_OWNER, name: "car", layer_record: CAR_LAYER_RECORD, unset: RECORD_MINUS_ONE, quality: Some(CAR_QUALITY), attaches_buoyancy: true, kind: CAR_KIND, two_pass: Some(true) },
    ClassRecord { owner_vtable: 0x00BA_9720, name: "aircraft", layer_record: [None, None, Some(8), None, None, None, None, None], unset: NOT_IN_THE_CAPTURES, quality: Some(3), attaches_buoyancy: true, kind: 4, two_pass: Some(true) },
    ClassRecord { owner_vtable: TERRAIN_OWNER, name: "terrain", layer_record: [None, None, Some(1), None, None, None, None, None], unset: NOT_IN_THE_CAPTURES, quality: Some(1), attaches_buoyancy: false, kind: TERRAIN_TYPE, two_pass: Some(false) },
    ClassRecord { owner_vtable: 0x00BA_A1D8, name: "rope/hook", layer_record: [None, None, Some(27), None, None, None, None, None], unset: NOT_IN_THE_CAPTURES, quality: None, attaches_buoyancy: false, kind: 9, two_pass: None },
];

/// The owner record of the placed entity `guid` whose owner class is `owner_vtable`: its guid, its
/// class's kind ([`ClassRecord::kind`]) and `u8 [owner + 0x15]`, the merge byte CreatePhysics reads
/// ([`build_args`]' `owner_merges`), 0 as the port builds every owner. The captures hold owners with
/// it set (two static owners in mid-mission, five dynamic props in flying-winch); its writer is not
/// read. `uncrushable`: the entity's `PhysicsPropertyUncrushable` answer
/// ([`crate::worldutil::PlacedCatalog::uncrushable`]). A class the table does not cover is an error naming it.
pub fn link_owner(guid: u32, owner_vtable: u32, uncrushable: bool) -> Result<LinkOwner, String> {
    Ok(LinkOwner { guid, type_id: class_record(owner_vtable)?.kind, flag_15: false, uncrushable: Some(uncrushable) })
}

/// Why a slot of a layer record `FUN_00417A10` writes ([`PROP_LAYER_RECORDS`], [`STATIC_LAYER_RECORD`])
/// is unset.
const RECORD_MINUS_ONE: &str = "FUN_00417A10 sets to -1 (what construction does with a layer of -1 is not read)";

/// The layer record the static owner's build slot `0x435E30` (owner vtable `0xBA9368` `+0x120`) passes
/// CreatePhysics: the record `FUN_00417A10` writes for index 3 (`mov ecx, 3` at `0x435EAE`;
/// [`OWNER_LAYER_RECORDS`]): 4, 7, 3, 6, 2, 5, 19, −1. The mid-mission capture's body of the fence
/// `0x000FEDB5` (`_global_fencechainlong`, `0x1EB5FA00`) carries filter info `0xF9A10006`: layer 6 from
/// `+0x0C`.
pub const STATIC_LAYER_RECORD: [Option<i32>; 8] = OWNER_LAYER_RECORDS[3];

/// The layer record the boat owner's build slot `0x435530` (owner vtable `0xBA9200` `+0x120`) passes
/// CreatePhysics: the record `FUN_00417A10` writes for index 4 (`mov ecx, 4` at `0x4355A1`;
/// [`OWNER_LAYER_RECORDS`]): 29, 29, 8, 9, 28, 28, 11, 11. Its quality is 3 (`push 0x3` at `0x4355F2`).
pub const BOAT_LAYER_RECORD: [Option<i32>; 8] = OWNER_LAYER_RECORDS[4];

/// The layer record the car owner's build slot `0x436CC0` (owner vtable `0xBA94A0` `+0x120`) passes
/// CreatePhysics: the record `FUN_00417A10` writes for index 0 (`xor ecx, ecx` at `0x436F39`;
/// [`OWNER_LAYER_RECORDS`]): 8, 9, 8, 9, 8, 9, 11, 11.
pub const CAR_LAYER_RECORD: [Option<i32>; 8] = OWNER_LAYER_RECORDS[0];

/// The quality the car owner's build slot passes CreatePhysics (`push 0x3` at `0x436F69`).
const CAR_QUALITY: i32 = 3;

/// The quality the static owner's build slot passes CreatePhysics (`push 0x3` at `0x435F02`). A fixed
/// body's cinfo takes quality 1 whatever is passed (`0x4186EA`); the mid-mission capture's moving
/// body of the gate `0x000F9A63` (`0x1E344800`) carries `+0x2A` = 3.
const STATIC_QUALITY: i32 = 3;

/// The layer `0x435E30` writes to the record's slots `+0x08`, `+0x0C`, `+0x10` and `+0x14`
/// (`0x435ED8`–`0x435EE4`, EBX = 1) for an owner whose `_BuildingPhysics` row has `UseTerrainLayer`
/// = 1.
const TERRAIN_LAYER: i32 = 1;

/// The class record the static owner's build slot `0x435E30` passes CreatePhysics for an entity whose
/// `_BuildingPhysics` row is `building`: [`STATIC_LAYER_RECORD`] and [`STATIC_QUALITY`], and, when the
/// row's lookup (`FUN_005857E0` on the container `0x17BC408` with the owner's guid `[owner + 0x10]`,
/// `0x435EC2`–`0x435ECA`) finds a row whose `UseTerrainLayer` (`+0x04`) is 1 (`cmp [eax + 4], ebx` at
/// `0x435ED3`), slots `+0x08`..`+0x14` set to [`TERRAIN_LAYER`].
pub fn static_record(building: Option<&mercs2_formats::physics_components::BuildingPhysics>) -> Result<ClassRecord, String> {
    let base = *class_record(STATIC_OWNER)?;
    Ok(match building {
        Some(row) if row.use_terrain_layer == 1 => {
            let mut layer_record = base.layer_record;
            layer_record[2..6].fill(Some(TERRAIN_LAYER));
            ClassRecord { layer_record, ..base }
        }
        _ => base,
    })
}

/// The two layer records the dynamic prop's build slot `0x43CCD0` passes CreatePhysics: the record
/// `FUN_00417A10` writes for index 1 (`0x417A3E`: 14, 17, 13, 16, 12, 15, 19, −1) and, when the owner's
/// `+0x132` is set (`0x43CD87`), for index 2 (`0x417A76`: 14, 17, 18 and five −1)
/// ([`OWNER_LAYER_RECORDS`]).
pub const PROP_LAYER_RECORDS: [[Option<i32>; 8]; 2] = [OWNER_LAYER_RECORDS[1], OWNER_LAYER_RECORDS[2]];

/// The quality the dynamic prop's build slot passes CreatePhysics (`push 0x3` at `0x43CDE3`).
const PROP_QUALITY: i32 = 3;
/// `f32 [0xBEB690]`: 56.0, which the dynamic prop's build slot writes, as an `hkUFloat8`
/// (`FUN_0043D080`), to the motion's maxLinearVelocity (`body + 0x18C`) of every link body
/// (`0x43CE2F`–`0x43CE48`).
const PROP_MAX_LINEAR_VELOCITY: f32 = 56.0;

/// The class record of a dynamic prop whose `_PropPhysics` row is `row`: the record of
/// [`CLASS_RECORDS`] with the layer record its build slot `0x43CCD0` picks by the owner's `+0x132`,
/// which the common owner setup takes from `FUN_00405F50` (`0x431804`). With `[0xD2E804]` = 1 and
/// `u8 [0xDFBD75]` = 0, as in the image and in both captures, that function answers by the row alone
/// (`0x405F7E`–`0x405FC4`): 0 for a `Mass` of 0, 0 for `HasRealPhysics` = 1, and 1 otherwise.
pub fn prop_record(row: &mercs2_formats::physics_components::PropPhysics) -> Result<ClassRecord, String> {
    let second = row.mass != 0.0 && row.has_real_physics != 1;
    Ok(ClassRecord { layer_record: PROP_LAYER_RECORDS[usize::from(second)], quality: Some(PROP_QUALITY), ..*class_record(DYNAMIC_PROP_OWNER)? })
}

/// The class record of the owner class whose vtable is `owner_vtable`; a class the table does not
/// cover is an error naming it.
pub fn class_record(owner_vtable: u32) -> Result<&'static ClassRecord, String> {
    CLASS_RECORDS.iter().find(|r| r.owner_vtable == owner_vtable).ok_or_else(|| format!("owner class vtable 0x{owner_vtable:08X} has no layer record in CLASS_RECORDS"))
}

/// The class's quality; one the table leaves unset is an error naming the class.
fn quality(record: &ClassRecord) -> Result<i32, String> {
    record.quality.ok_or_else(|| format!("owner class {} (vtable 0x{:08X}) has no quality in CLASS_RECORDS", record.name, record.owner_vtable))
}

/// `[0x2460574]`: 30 in both captures (0 in the image file, so written at run time by code not read),
/// the layer the selector gives a non-mesh shape whose flags have `0x40`.
pub const LAYER_GLOBAL: i32 = 30;

/// `WpMeshShape16` getCollisionFilterInfo (container slot 4, `0x811D30`): 0 for every triangle key.
const TRIANGLE_COLLISION_FILTER_INFO: u32 = 0;

/// The world's pair filter: the captured layer table ([`OPENING_LEVEL_LAYER_TABLE`]).
pub fn opening_level_filter() -> GroupFilter {
    GroupFilter { layer_table: OPENING_LEVEL_LAYER_TABLE }
}

/// A model's physics as the streamer keeps it: its `PHY2` records and shapes, and its intact node-enable
/// table.
pub struct UnitModel {
    pub physics: ModelPhysics,
    /// The model's activation node-enable table (`mercs2_formats::render_node::activation_enable`, the
    /// table the render-node sphere is posed with): the machine's `InitState` targets when it has a
    /// state machine, else every HIER node enabled.
    pub intact: Vec<bool>,
    /// The model's `HIER` nodes: the node table the car actor's wheel bones are looked up in and posed
    /// by (`0x470B00`, `0x470620`).
    pub hier: Vec<HierNode>,
}

impl UnitModel {
    /// The physics of the model container `container` (`PHY2`, `HIER`, the `SWIT` machine); `None` for
    /// a container without a `PHY2`.
    pub fn from_container(container: &[u8]) -> Result<Option<UnitModel>, String> {
        let Some(body) = mercs2_formats::ucfx::extract_chunk_body(container, b"PHY2") else { return Ok(None) };
        let physics = ModelPhysics::from_phy2(&body)?;
        let intact = mercs2_formats::render_node::activation_enable(container)?;
        let hier = mercs2_formats::orchestrator::parse_hier(container);
        Ok(Some(UnitModel { physics, intact, hier }))
    }

    /// The node-enable bitset CreatePhysics copies from `[[owner+0xB0]+0x30]` (`0x430F8D`–`0x430FB7`:
    /// `+0x10` the bit count, `+0x14` the words) for an instance whose node-enable table is `table`
    /// (the instance's `Destructible::node_enable` when it has one, else [`Self::intact`]): bit K set
    /// when HIER node K is enabled, and set for every K past the table. The opening boat's is
    /// 0xFFFFFC1F, 0xFFFFFF87 and then all ones over its 0x400 bits (`0x1EBC0000` in
    /// `20261103_new-game-first-mission-start`): its break-piece nodes clear, the bits past its HIER
    /// set. The words cover the table and every node index of the `PHY2` records.
    pub fn enable_bits(&self, table: &[bool]) -> EnableBits {
        let top = self.physics.records.nodes.iter().map(|n| usize::try_from(n.hier_index).map_or(0, |k| k + 1)).max().unwrap_or(0);
        let bits = table.len().max(top);
        let words = (0..bits.div_ceil(32))
            .map(|w| (0..32).fold(0u32, |acc, b| if table.get(32 * w + b).copied().unwrap_or(true) { acc | 1 << b } else { acc }))
            .collect();
        EnableBits { words }
    }
}

/// The D3DX matrix the owners' build slots form for an entity whose transform read `0x433C90` answers
/// `pos` and the quaternion `quat` (x, y, z, w): D3DXQuaternionNormalize (thunk `0x96BC7C`), then
/// D3DXMatrixRotationQuaternion (`0x96BC82`) in rows 0–2, the translation in row 3 and `[0xB9B664]` 1.0.
/// The same calls in the static owner's slot (`0x435E66`–`0x435EB7`), the boat's (`0x435559`–
/// `0x435574`), the car's (`0x436E4A`–`0x436E65`), the dynamic prop's (`0x43CCE6`–`0x43CD04`) and the
/// terrain owner's (`0x441ED6`–`0x441EF1`).
pub fn entity_matrix(pos: [f32; 3], quat: [f32; 4]) -> Matrix {
    let mut m = d3dx_matrix_rotation_quaternion(mercs2_physics::hkp::body::d3dx_quaternion_normalize(quat));
    m[12..15].copy_from_slice(&pos);
    m
}

/// [`entity_matrix`] of a placed entity at `pos` whose placement's quaternion is `quat`: the turn the
/// transform read `0x433C90` answers from the entity's SceneObject row (`0x665AF0`: no RuntimeSceneObject
/// row (`0xDF9C90`) → the SceneObject container `0x17C02D8`, read back by `0x434F80`), which stores the
/// placement's quaternion × 32000 truncated to i16s
/// ([`mercs2_core::hibernation::scene_object_quat`], [`mercs2_core::hibernation::scene_object_rotation`]).
/// PROVEN on the six static bodies of `20261021_chris-jacobs-mid-mission` whose owners are on the car
/// phantoms' arrays (their motion transforms bit for bit; the placement's f32 quaternion gives other
/// rotation words on all six); the arms of `0x433C90` that read the owner's pose record (`owner + 0xA4`)
/// or a RuntimeSceneObject row are INFERRED not taken at a placed entity's first wake.
pub fn placed_entity_matrix(pos: [f32; 3], quat: [f32; 4]) -> Matrix {
    use mercs2_core::hibernation::{scene_object_quat, scene_object_rotation};
    entity_matrix(pos, scene_object_rotation(scene_object_quat(quat)))
}

/// CreatePhysics' arguments for an owner of class `record`: the entity matrix. CreatePhysics passes
/// `inverse(M0) · entity` (`0x430F5C`–`0x430F88`: `FUN_004017A0`, the rigid inverse, of M0 =
/// `FUN_0068FBC0`, the rotation and translation of the 0x20-byte pose record `[pose + 4] + 0x20 · [pose +
/// 0x2A4]`, pose = `[[owner + 0xB0] + 0x30]`); the port does not hold the pose record and passes the
/// entity matrix alone, which is `inverse(M0) · entity` when that record is the identity. Every body
/// the captures can test against its owner's entity (five of the new-game capture: the boat, two
/// static owners, two props; one owner of class `0xBA95E8` in the mid-mission one) sits at its
/// entity's transform. No extra shape (whether any
/// class passes one is not determined, §7 item 10), subsystem bits 0, no merge (`owner+0x15` and the
/// owner vtable `+0x104` value are 0 on every captured owner), no quality promotion (`[0x117502A]` is
/// 0 in both captures), the stabilized flag 0 (CreatePhysics' `push 0` at `0x430FE1`) and the class's
/// two-pass flag ([`ClassRecord::two_pass`]; a class without one is an error naming it).
fn build_args(record: &ClassRecord, matrix: Matrix, enable: EnableBits) -> Result<BuildArgs, String> {
    let two_pass = record.two_pass.ok_or_else(|| format!("owner class {} (vtable 0x{:08X}): the two-pass flag its build slot passes CreatePhysics is not read", record.name, record.owner_vtable))?;
    Ok(BuildArgs {
        matrix,
        layer_record: record.layer_record,
        quality: quality(record)?,
        extra_shape: None,
        subsystem_bits: 0,
        owner_merges: false,
        enable,
        quality_promotion: false,
        layer_global: LAYER_GLOBAL,
        stabilized: false,
        two_pass,
    })
}

/// The world object property the crash test reads as the object's energy (`0x412DE1`, `0x44D147`).
pub const PROPERTY_CRASH_ENERGY: u32 = 0x2003;
/// The world object property the crash test reads as the least mass that crashes the object (`0x44D173`).
pub const PROPERTY_CRASH_MASS: u32 = 0x2007;
/// `f32 [0xBEB4C0]` 30000.0, `[0xDFDDC8]` 1000.0 and `[0xB9C5D0]` 20000.0: the [`PROPERTY_CRASH_ENERGY`] value
/// `0x432060` gives a `CrashResistivity` of 1, of 2, and of any other value (`0x4320DD`–`0x432105`). `.data`
/// words, equal in the image and in all five captures (`ws-vehicles26/crash_consts.txt`), as is `[0xB9B690]` 0.0,
/// the bound `MinMassForCrashing` is compared with.
const CRASH_ENERGY_RESISTIVITY_1: f32 = 30000.0;
const CRASH_ENERGY_RESISTIVITY_2: f32 = 1000.0;
const CRASH_ENERGY_OTHER: f32 = 20000.0;

/// The `PhysicsPropertyCrashable` row `0x432060` takes for a link whose body's root node is named `root` (link
/// `+0x4C`, the root node `0x41AB23` stores; its `+0x20`): `0x649440(root, 0xDF7408, guid)`, the first row of
/// `rows` whose `NAME` is `root`, else (`0x4320CF`) the first whose `NAME` is 0 (looked up once, `0x432076`).
/// `rows` are the guid's rows in the cursor `0x6499F0`'s order: its own, then its template's (the cursor's climb
/// byte is `~([0xDF7410] >> 3) & [0x245D7FC]` = 1 in all five captures: `0x64944E` and its SecuROM slot
/// `[0x244FA08]` → `0x50026C`); the cursor skips a template row whose `NAME` an earlier row had
/// (`0x649B44`–`0x649B76`), which changes no first match.
pub fn crashable_row(rows: &[mercs2_formats::physics_components::Crashable], root: u32) -> Option<&mercs2_formats::physics_components::Crashable> {
    rows.iter().find(|r| r.name == root).or_else(|| rows.iter().find(|r| r.name == 0))
}

/// The property writer `0x432060(owner)` of the common owner setup `0x431760` (called at `0x4318B9`, after the
/// class's build slot `+0x120` has built the owner's links): for every link with a body, in the owner's link
/// order, the row [`crashable_row`] picks by the body's root node name, and with one:
/// - [`PROPERTY_CRASH_ENERGY`] = 30000.0 / 1000.0 / 20000.0 for a `CrashResistivity` of 1 / 2 / other, as an f32 in
///   the low dword, the high dword 0: setProperty `0x8DC8B0` when the body has the key (`0x432112`), else
///   addProperty `0x8DC7A0`;
/// - when `MinMassForCrashing` is above 0.0 (`comiss`/`jbe` `0x432143`: not for a NaN), [`PROPERTY_CRASH_MASS`] =
///   it, by setProperty or addProperty as `0x407660` answers whether the key is there.
///
/// `bodies` are the owner's built bodies with their roots' names; the next call of the setup, `0x4321E0`, writes
/// property `0x200A` alone (its body `0x248E530`, SecuROM slot `[0x245A330]`), not ported.
pub fn crash_properties<'a>(bodies: impl IntoIterator<Item = (&'a mut mercs2_physics::hkp::RigidBody, u32)>, rows: &[mercs2_formats::physics_components::Crashable]) {
    for (body, root) in bodies {
        let Some(row) = crashable_row(rows, root) else { continue };
        let energy = match row.resistivity {
            1 => CRASH_ENERGY_RESISTIVITY_1,
            2 => CRASH_ENERGY_RESISTIVITY_2,
            _ => CRASH_ENERGY_OTHER,
        };
        let put = |body: &mut mercs2_physics::hkp::RigidBody, key: u32, value: f32| {
            if body.has_property(key) {
                body.set_property(key, u64::from(value.to_bits()));
            } else {
                body.add_property(key, u64::from(value.to_bits()));
            }
        };
        put(body, PROPERTY_CRASH_ENERGY, energy);
        if row.min_mass_for_crashing > 0.0 {
            put(body, PROPERTY_CRASH_MASS, row.min_mass_for_crashing);
        }
    }
}

/// [`crash_properties`] on the bodies body construction built from `model`, each named by its root node
/// ([`BuiltBody::node`]'s hash). [`fixed_unit`], [`prop_unit`] and [`boat`] call it; a car's caller calls it on
/// [`CarBuild::bodies`] after [`car`] (the slot), as the setup does.
pub fn built_crash_properties(model: &ModelPhysics, built: &mut [mercs2_physics::hkp::body::BuiltBody], rows: &[mercs2_formats::physics_components::Crashable]) -> Result<(), String> {
    let mut named = Vec::with_capacity(built.len());
    for b in built.iter_mut() {
        let root = model.records.nodes.get(b.node).ok_or_else(|| format!("built body of node {}, which the model's PHY2 does not hold", b.node))?.hash;
        named.push((&mut b.body, root));
    }
    crash_properties(named, rows);
    Ok(())
}

/// What a unit's model gives the Havok world.
pub enum FixedUnit {
    /// Its bodies (a body without a shape has no collidable and is not among them) and the instance's
    /// system-group slots.
    Bodies { bodies: Vec<WorldBody>, groups: [u16; GROUP_SLOTS] },
    /// The port cannot build or collide its bodies yet ([`interim_unsupported`]): the reason.
    Interim(String),
}

/// `f32 [0xDFDB5C]`: −1.0 in the image and in the mid-mission capture, the mass the static owner's
/// build slot `0x435E30` passes CreatePhysics (`fld [0xDFDB5C]` at `0x435EE8`). Below 0, CreatePhysics'
/// mass step leaves the first link's body as built (`0x431021`–`0x431066`).
const STATIC_MASS: f32 = -1.0;

/// The bodies of one awake instance of `model` whose owner's build slot passes the class record
/// `record` ([`static_record`] for a static owner, the terrain owner's of [`CLASS_RECORDS`]), at
/// `matrix`, with the node-enable bitset `enable`, with the instance's 17 system-group slots `groups`
/// (`FUN_0041AF50`), each body with a shape in the world's form ([`BuiltBody::into_world_body`]):
///
/// - a static owner's: its build slot `0x435E30` calls CreatePhysics ([`create_physics`]) with the
///   record's layer record and quality and the mass [`STATIC_MASS`]; a root whose mass record's mass
///   is above 0 builds a body that moves, under that quality;
/// - a terrain owner's: its slot `0x441EB0` builds them with `FUN_0041B0D0` ([`build_bodies`]).
///
/// A model [`interim_unsupported`] refuses before the build, or whose built bodies hold an
/// `hkpTransformShape` ([`interim_transform_shape`]), is not in the world; nor is one that builds more
/// than one body that moves, or a body that moves and could meet another in a pair the port does not
/// collide ([`interim_unsupported_prop`]). A fixed body's pairs with the boats are the boats' to answer
/// for ([`interim_unsupported_boat`]).
///
/// The common owner setup `0x431760` then writes the bodies' crash properties from the entity's
/// `PhysicsPropertyCrashable` rows `crashable` ([`crash_properties`]).
pub fn fixed_unit(model: &UnitModel, record: &ClassRecord, matrix: Matrix, enable: EnableBits, groups: SystemGroups, crashable: &[mercs2_formats::physics_components::Crashable]) -> Result<FixedUnit, String> {
    if let Some(reason) = interim_unsupported(&model.physics, record, &enable)? {
        return Ok(FixedUnit::Interim(reason));
    }
    let args = build_args(record, matrix, enable)?;
    let (mut built, slots) = if record.owner_vtable == TERRAIN_OWNER { build_bodies(&model.physics, &args, groups)? } else { create_physics(&model.physics, &args, groups, STATIC_MASS)? };
    built_crash_properties(&model.physics, &mut built, crashable)?;
    if let Some(reason) = interim_transform_shape(&built) {
        return Ok(FixedUnit::Interim(reason));
    }
    if let Some(reason) = interim_shapeless_first_link(&built) {
        return Ok(FixedUnit::Interim(reason));
    }
    let mut out = Vec::new();
    for b in built {
        out.extend(b.into_world_body()?);
    }
    for b in out.iter().filter(|b| !b.body.is_fixed()) {
        if let Some(why) = interim_unsupported_prop(b).first() {
            return Ok(FixedUnit::Interim(format!("a body that moves could meet another in a pair the port does not collide: {why}")));
        }
    }
    Ok(FixedUnit::Bodies { bodies: out, groups: slots })
}

/// The owner vtable each physics component's Activate builds
/// ([spec §3.8](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n10/buoyancy_action_spec.md)),
/// by the component's data class (`mercs2_formats::physics_components::OWNER_COMPONENTS`).
pub const COMPONENT_OWNERS: [(&str, u32); 12] = [
    ("_PropPhysics", DYNAMIC_PROP_OWNER),
    ("_BuildingPhysics", STATIC_OWNER),
    ("_DebrisPhysics", 0x00BA_95E8),
    ("_BoatPhysics", BOAT_OWNER),
    ("_CarPhysicsV2", CAR_OWNER),
    ("_TankPhysics", 0x00BA_9F68),
    ("_HelicopterPhysics", 0x00BA_9720),
    ("_JetPhysics", 0x00BA_9880),
    ("_HumanPhysics", 0x00BA_8D90),
    ("Winch", 0x00BA_A1D8),
    ("TerrainObject", TERRAIN_OWNER),
    ("LowResTerrainObject", 0x00BA_99B8),
];

/// The owner a streamed prop entity gets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlacedOwner {
    /// The static owner's fixed bodies ([`fixed_unit`] with [`STATIC_OWNER`]).
    Static,
    /// The dynamic prop's owner ([`prop_unit`]).
    Prop,
    /// No bodies in the world: the reason.
    Out(String),
}

/// The owner of a streamed prop entity from its physics components (`physics`, the entity's own and
/// its template's): `_PropPhysics` gives the dynamic prop's owner and `_BuildingPhysics` the static
/// one. An entity with another physics component, whose owner class the streamer does not build, or
/// with several, stays out of the world. An entity with none is given the static owner: that a
/// placed entity without a physics component has one is INFERRED from the captures, where every such
/// fixed owner is one.
pub fn placed_owner(physics: &crate::worldutil::EntityPhysics) -> PlacedOwner {
    match physics.owner_classes().as_slice() {
        [] | ["_BuildingPhysics"] => PlacedOwner::Static,
        ["_PropPhysics"] => PlacedOwner::Prop,
        [class] => {
            let vtable = COMPONENT_OWNERS.iter().find(|(c, _)| c == class).map_or(0, |(_, v)| *v);
            PlacedOwner::Out(format!("its physics component {class} builds the owner class 0x{vtable:08X}, which the streamer does not build"))
        }
        many => PlacedOwner::Out(format!("it carries the physics components {many:?}: which component's Activate builds its owner is not read")),
    }
}

/// The bodies of one dynamic prop's owner, built: what [`HavokGame::insert_owner`] takes.
pub struct UnitBuild {
    /// The bodies with a shape, in the order body construction built them.
    pub bodies: Vec<WorldBody>,
    /// The instance's system-group slots.
    pub groups: [u16; GROUP_SLOTS],
    /// Each body's buoyancy action, in the bodies' order.
    pub buoyancy: Vec<BuoyancyAction>,
    /// Each body's gravity scaler, in the bodies' order: `None` for an entity without a
    /// `PhysicsPropertyGravityScaler` row and for a body the attach loop skips.
    pub gravity: Vec<Option<GravityScalerAction>>,
    /// The owner its bodies' links point at.
    pub owner: LinkOwner,
    /// The links' `+0x5A`.
    pub wake_on_add: bool,
}

/// What a dynamic prop's model gives the Havok world.
pub enum PropUnit {
    Built(UnitBuild),
    /// The port cannot build or collide its bodies yet: the reason.
    Interim(String),
}

/// The bodies of one awake entity `guid` whose owner is the dynamic prop's (vtable `0xBA9C28`, built by
/// the `PropPhysics` component's Activate `0x669AF0`), an instance of `model` at `matrix` with the
/// node-enable bitset `enable`, from the entity's physics rows `physics`:
///
/// - the owner's constructor `0x43CBE0`: its `+0x144` is the `_PropPhysics` row's `Mass`;
/// - the build slot `0x43CCD0`: CreatePhysics ([`create_physics`]) with the layer record of
///   [`prop_record`], quality 3 and that mass (a negative mass leaves the model's own; a mass of 0 on
///   a body that moves calls `FUN_0041D490`, which is `hkpRigidBody::setMotionType(7)` `0x8D50D0`
///   and is not ported: refused); then every link body's maxLinearVelocity is the `hkUFloat8` of 56.0
///   (`0x43CE2F`);
/// - `0x431080`: a buoyancy action on every link body, constructed and initialised with the entity's
///   guid, the body's mass and inertia as CreatePhysics left them, and the entity's `Buoyancy` row
///   ([`BuoyancyAction::init`]);
/// - the common owner setup `0x431760`: the links' `+0x5A` is set when the entity's
///   `PhysicsDefaultActivator` byte is not 0 (`0x43184E`–`0x4318AF`; its other source, bit 3 of the
///   guid's row in the container `0xDF9C10`, is not read and taken as clear, as on every prop link
///   of the two captures); an entity with a `PhysicsPropertyGravityScaler` row gets a gravity scaler
///   of that scale on every link whose body is neither fixed nor keyframed (`0x4318C4`–`0x431A37`,
///   [`GravityScalerAction`]), after the buoyancy action on the link's list; and the bodies' crash properties
///   from the entity's `PhysicsPropertyCrashable` rows `crashable` ([`crash_properties`], `0x4318B9`).
///
/// The interim refusals of [`interim_unsupported`], [`interim_transform_shape`] and
/// [`interim_shapeless_first_link`] apply, and one of its own: a body that could meet another in a pair
/// whose agent is not ported ([`interim_unsupported_prop`]). The first link's body places the unit's
/// entity ([`HavokGame::insert_unit`]).
pub fn prop_unit(model: &UnitModel, guid: u32, physics: &crate::worldutil::EntityPhysics, matrix: Matrix, enable: EnableBits, groups: SystemGroups, crashable: &[mercs2_formats::physics_components::Crashable]) -> Result<PropUnit, String> {
    let row = physics.prop.ok_or_else(|| format!("entity 0x{guid:08X} is built as a dynamic prop without a _PropPhysics row (the owner constructor 0x43CBE0 reads one)"))?;
    let record = prop_record(&row)?;
    if let Some(reason) = interim_unsupported(&model.physics, &record, &enable)? {
        return Ok(PropUnit::Interim(reason));
    }
    let (mut built, slots) = build_bodies(&model.physics, &build_args(&record, matrix, enable)?, groups)?;
    if first_link_sets_motion_type(&built, row.mass) {
        return Ok(PropUnit::Interim(format!("node {}: the _PropPhysics Mass is 0 on the first link's body, which moves, for which CreatePhysics calls FUN_0041D490 (hkpRigidBody::setMotionType(7), 0x8D50D0), which is not ported", built[0].node)));
    }
    first_link_mass(&model.physics, &mut built, row.mass)?;
    if let Some(reason) = interim_transform_shape(&built) {
        return Ok(PropUnit::Interim(reason));
    }
    if let Some(reason) = interim_shapeless_first_link(&built) {
        return Ok(PropUnit::Interim(reason));
    }
    let mut bodies = Vec::new();
    for b in &mut built {
        b.body.motion.max_linear_velocity = mercs2_physics::hkp::ufloat8::encode(PROP_MAX_LINEAR_VELOCITY);
    }
    built_crash_properties(&model.physics, &mut built, crashable)?;
    for b in built {
        bodies.extend(b.into_world_body()?);
    }
    for b in &bodies {
        if let Some(why) = interim_unsupported_prop(b).first() {
            return Ok(PropUnit::Interim(format!("a body could meet another in a pair the port does not collide: {why}")));
        }
    }
    let component = physics.buoyancy.map(|b| b.floats());
    let buoyancy = bodies
        .iter()
        .map(|b| {
            let mut a = BuoyancyAction::new();
            a.init(guid, Some(&b.shape.get_aabb(&IDENTITY_TRANSFORM, 0.0)), &b.body.motion.get_inertia_local(), b.body.motion.mass(), component, Some(DYNAMIC_PROP_TYPE));
            a
        })
        .collect();
    let gravity = bodies.iter().map(|b| physics.gravity_scale.filter(|_| gravity_scaler::attaches_to(b.body.motion.motion_type)).map(GravityScalerAction::new)).collect();
    let owner = link_owner(guid, DYNAMIC_PROP_OWNER, physics.uncrushable)?;
    Ok(PropUnit::Built(UnitBuild { bodies, groups: slots, buoyancy, gravity, owner, wake_on_add: physics.default_activate.is_some_and(|a| a != 0) }))
}

/// The convex shape types the per-root build path (`FUN_00418000`) gives the shipped `PHY2` records
/// (`pair_order_and_broadphase.md` §6.1, the census of every chunk of `vz.wad`): bare
/// `hkpConvexVerticesShape` and `hkpBoxShape`, and the `hkpConvexTranslateShape` /
/// `hkpConvexTransformShape` `FUN_00417C60` wraps boxes, capsules and spheres in. No capsule or sphere
/// is bare there. The retail census `every_placed_model_builds_or_is_refused_by_the_interim_check`
/// checks every built fixed body's kinds against [`world_fixed_sides`].
const FIXED_CONVEX_TYPES: [u8; 4] = [SHAPE_CONVEX_VERTICES, SHAPE_BOX, SHAPE_CONVEX_TRANSLATE, SHAPE_CONVEX_TRANSFORM];

/// The owner classes whose bodies the streamer puts in the world as fixed bodies ([`fixed_unit`]'s
/// callers: placed props as static owners, terrain tiles as terrain owners).
const FIXED_OWNERS: [u32; 2] = [STATIC_OWNER, TERRAIN_OWNER];

/// What a fixed body of the world can bring to a pair with a boat, from the world's rules: for each
/// fixed owner class, every layer its record sets, the global layer ([`LAYER_GLOBAL`]) and the disabled
/// layer ([`DISABLED_LAYER`]), less layer 19 (refused, [`interim_unsupported`]); on each, any convex
/// shape construction builds ([`FIXED_CONVEX_TYPES`]) as a bare root or as a list child, and a MOPP as
/// a list child; a list root on any of them or on layer 0 (the body layer of children that disagree,
/// `FUN_0041ACD0`) with any one child kind of its class (each child pair is dispatched on its own).
fn world_fixed_sides() -> Vec<Side> {
    let mut sides = Vec::new();
    for owner in FIXED_OWNERS {
        record_sides(&class_record(owner).unwrap_or_else(|e| panic!("{e}")).layer_record, &mut sides);
    }
    sides
}

/// What a body that moves can bring to a pair with another body of the world, by the same rules as
/// [`world_fixed_sides`]: the sides of the dynamic prop's two layer records ([`PROP_LAYER_RECORDS`]),
/// of the boat's and of the car's ([`CAR_LAYER_RECORD`], `0x417A10(0)`). The world filter decides a
/// car's pairs as any body's (`0x6AF0B0`, `0x6AF0D0`, `0x6AF110` → `FUN_006AF040`), from the car's
/// filter infos; G4 (`the_mid_mission_cars_pairs_are_filtered_as_the_exe_filters_them`) gates them.
fn world_moving_sides() -> Vec<Side> {
    let mut sides = Vec::new();
    let class = |owner| &class_record(owner).unwrap_or_else(|e| panic!("{e}")).layer_record;
    for record in PROP_LAYER_RECORDS.iter().chain([class(BOAT_OWNER), class(CAR_OWNER)]) {
        record_sides(record, &mut sides);
    }
    sides
}

/// The sides of one layer record ([`world_fixed_sides`]), appended to `sides`.
fn record_sides(layer_record: &[Option<i32>; 8], sides: &mut Vec<Side>) {
    let mut layers: BTreeSet<u32> = layer_record.iter().flatten().map(|&l| l as u32).collect();
    layers.insert(LAYER_GLOBAL as u32);
    layers.insert(DISABLED_LAYER);
    layers.remove(&ATTACHMENT_LAYER);
    let kinds: Vec<u8> = FIXED_CONVEX_TYPES.iter().copied().chain([SHAPE_MOPP]).collect();
    let children: Vec<(u8, u32)> = layers.iter().flat_map(|&l| kinds.iter().map(move |&t| (t, l))).collect();
    for &l in &layers {
        for t in FIXED_CONVEX_TYPES {
            sides.push(Side { ty: t, info: l, children: Vec::new() });
        }
    }
    for l in std::iter::once(0).chain(layers.iter().copied()) {
        for &c in &children {
            sides.push(Side { ty: SHAPE_LIST, info: l, children: vec![c] });
        }
    }
}

/// **INTERIM, with [`interim_unsupported`].** Whether the port can collide the boat body `c`
/// against the world's fixed bodies ([`world_fixed_sides`]), decided from the boat's shapes and filter
/// infos with the dispatcher's agent3 table (`mercs2_physics::hkp::dispatch`) and the filter: every
/// unported pair it could meet, or none.
///
/// A pair is tested in either order the broadphase may report it: at the top level the filter's
/// collidable test on the body infos (`0x6AF0B0`) and the dispatch of `FUN_00909000` with its flip,
/// where the bridge #1 (`0x8D20E0`) and every type but #8, #9 and #10 are refused (`FUN_009090C0`'s
/// create); under #9 each child pair the child filter admits (`FUN_006AF0D0`), under #8 each list
/// child against the convex root (`FUN_006AF110` on the root's info); a child agent #10 is ported, #3
/// and #2 (convex vs MOPP) descend to the triangles (their filter: info 0 against the convex's,
/// `0x811D30`) where #10 is ported and the capsule-triangle agent #14/#13 (`0x907720`) is not; MOPP vs
/// MOPP (#9 under #9, the tree branch of `FUN_00927710`) descends to the pairs of the two meshes'
/// triangles ([`nested`]); box vs box (#12, `0x902C40`), the bridge #1 and a flipped TIM entry
/// (command 5, `0x90D570`, `0x90C812`) are refused. The narrowphase's own hard errors stay behind this
/// for any pair it misses.
pub fn interim_unsupported_boat(c: &WorldBody) -> Vec<String> {
    unported_pairs(c, &world_fixed_sides())
}

/// **INTERIM, with [`interim_unsupported`].** Whether the port can collide a dynamic prop's body `c`
/// with what it can meet: every unported pair, or none, by [`interim_unsupported_boat`]'s walk. A
/// body that moves is tested against the world's fixed bodies ([`world_fixed_sides`]) and against
/// the bodies that move ([`world_moving_sides`]: other props, the boats and the cars); a prop's fixed body
/// against the bodies that move only.
pub fn interim_unsupported_prop(c: &WorldBody) -> Vec<String> {
    let mut against = world_moving_sides();
    if !c.body.is_fixed() {
        against.extend(world_fixed_sides());
    }
    unported_pairs(c, &against)
}

/// The body `c` as a [`Side`].
fn side_of(c: &WorldBody) -> Side {
    let children = match &c.shape {
        RootShape::List(l) => l.children.iter().map(|k| (k.shape.shape_type(), k.collision_filter_info)).collect(),
        RootShape::Convex(_) => Vec::new(),
    };
    Side { ty: c.shape.shape_type(), info: c.collision_filter_info, children }
}

/// Every pair of the body `c` with a side of `against`, in either order, that [`walk_top`] refuses.
fn unported_pairs(c: &WorldBody, against: &[Side]) -> Vec<String> {
    unported_side_pairs(&side_of(c), against)
}

/// [`unported_pairs`] of the side `body`.
fn unported_side_pairs(body: &Side, against: &[Side]) -> Vec<String> {
    let filter = opening_level_filter();
    let mut out = BTreeSet::new();
    for other in against {
        for (a, b) in [(other, body), (body, other)] {
            if let Err(why) = walk_top(a, b, &filter) {
                out.insert(why);
            }
        }
    }
    out.into_iter().collect()
}

/// **INTERIM, with [`interim_unsupported`].** A first link whose body has no shape while another body
/// moves: the entity sync places the entity by the first link's body ([`HavokGame::insert_unit`]),
/// and the port keeps no body without a collidable.
fn interim_shapeless_first_link(built: &[BuiltBody]) -> Option<String> {
    let first = built.first()?;
    (first.shape.is_none() && built.iter().any(|b| !b.body.is_fixed()))
        .then(|| format!("node {}: the first link's body has no shape and another body moves; the port keeps no body without a collidable, and the first link's body places the entity (0x42FE80)", first.node))
}

/// **INTERIM, with [`interim_unsupported`].** An `hkpTransformShape` (type 28) anywhere in a built body:
/// only the merged-model path `FUN_00417DD0` (owner `+0x15` set) builds one around a MOPP, and its
/// agent2 agents (#25/#26 through the bridge `0x8D20E0`) are not ported.
pub fn interim_transform_shape(built: &[BuiltBody]) -> Option<String> {
    built.iter().find(|b| b.shape.as_ref().is_some_and(contains_transform_shape)).map(|b| {
        format!("node {}: an hkpTransformShape (type {SHAPE_TRANSFORM}): only the merged-model path FUN_00417DD0 builds one, and its agent2 agents (#25/#26 through the bridge 0x8D20E0) are not ported", b.node)
    })
}

/// **INTERIM, deleted when the remaining agents and shapes are ported.** Whether the port can build the
/// fixed bodies an instance of `model` gets under `record` and `enable`, decided from the model's
/// records before the build: the reason it cannot, or `None`. In each enabled root's body (the root's
/// own shape and those of its subtree down to the next node with a mass record, as `FUN_00418000`
/// gathers them):
///
/// - a root whose mass record's mass is above 0 is a dynamic body. Under the terrain class it is
///   refused: its build slot `0x441EB0` is not read, so what it does for a body that moves is not
///   known. The static class's build slot `0x435E30` builds it through CreatePhysics ([`fixed_unit`]),
///   and the dynamic prop class takes it ([`prop_unit`]);
/// - a shape whose layer the selector takes from a slot of the class's layer record that the captures
///   do not establish (left unset in [`CLASS_RECORDS`]);
/// - a shape on layer 19: the attachment `0x41B670` (SecuROM-moved) is not ported (body construction
///   refuses it).
///
/// The built bodies then go through [`interim_transform_shape`]. The pairs whose agents are not ported
/// are kept out on the boats' side: [`boat`] refuses a boat whose body could meet a fixed body of the
/// world in one ([`interim_unsupported_boat`]).
pub fn interim_unsupported(model: &ModelPhysics, record: &ClassRecord, enable: &EnableBits) -> Result<Option<String>, String> {
    let nodes = &model.records.nodes;
    for root in model.records.roots() {
        let k = nodes[root].hier_index;
        let word = usize::try_from(k >> 5).ok().and_then(|w| enable.words.get(w)).ok_or_else(|| format!("node {root}: HIER index {k} outside the enable bitset"))?;
        if word & (1 << (k & 31)) == 0 {
            continue;
        }
        let mass = model.records.masses[nodes[root].mass.expect("a root carries a mass record")].mass;
        if mass > 0.0 && record.owner_vtable == TERRAIN_OWNER {
            return Ok(Some(format!(
                "node {root} (0x{:08X}, mass {mass}): a dynamic body under the {} class (vtable 0x{:08X}), whose build slot 0x441EB0 is not read for a body that moves",
                nodes[root].hash, record.name, record.owner_vtable
            )));
        }
        let mut shapes = Vec::new();
        gather(model, root, true, &mut shapes);
        for n in shapes {
            let unset = |off: usize| record.layer_record[off / 4].is_none();
            let read = match selector(model, n)? {
                Selected::Slot { offset, .. } => Some(offset),
                Selected::Zero | Selected::Global | Selected::Disabled => None,
            };
            if let Some(off) = [Some(0x08), read].into_iter().flatten().find(|&off| unset(off)) {
                return Ok(Some(format!("node {n}: the layer selector reads the {} class's layer record slot +0x{off:02X}, which {}", record.name, record.unset)));
            }
            if node_layer(model, &record.layer_record, LAYER_GLOBAL, n)? as u32 == ATTACHMENT_LAYER {
                return Ok(Some(format!("node {n}: layer {ATTACHMENT_LAYER} takes the attachment 0x41B670 (SecuROM-moved), which is not ported")));
            }
        }
    }
    Ok(None)
}

/// Whether `shape` is or holds an `hkpTransformShape`.
fn contains_transform_shape(shape: &BodyShape) -> bool {
    match shape {
        BodyShape::Transform { .. } => true,
        BodyShape::List(l) => l.children.iter().any(|c| contains_transform_shape(&c.shape)),
        BodyShape::Convex(_) | BodyShape::Mopp(_) => false,
    }
}

/// One body of a pair as the dispatch sees it: its root's shape type and filter info, and a list's
/// children (shape type, filter info).
struct Side {
    ty: u8,
    info: u32,
    children: Vec<(u8, u32)>,
}

/// The agent3 type `t` named for a refusal: its create and process, and what the spec names it.
fn unported(t: u8) -> String {
    let r = agent3_record(t);
    let what = match t {
        AGENT_BRIDGE => "the bridge to the agent2 table",
        12 => "box vs box",
        13 | 14 => "capsule vs triangle",
        _ => "an agent",
    };
    format!("agent3 #{t} ({what}; create 0x{:06X}, process 0x{:06X}), which is not ported", r.create, r.process)
}

/// The top level of a pair (a, b) in the broadphase's order (see [`interim_unsupported_boat`]).
fn walk_top(a: &Side, b: &Side, filter: &GroupFilter) -> Result<(), String> {
    if !filter.is_collision_enabled(b.info, a.info) {
        return Ok(());
    }
    let t = agent3_type(a.ty, b.ty);
    if t == AGENT_BRIDGE {
        return Err(format!("shape types ({}, {}) dispatch to {}", a.ty, b.ty, unported(t)));
    }
    let flip = agent3_record(t).flip == FLIP;
    let (a, b, t) = if flip { (b, a, agent3_type(b.ty, a.ty)) } else { (a, b, t) };
    match t {
        AGENT_LIST_LIST => {
            for &ca in &a.children {
                for &cb in &b.children {
                    if filter.is_collision_enabled(cb.1, ca.1) {
                        walk_child(ca, cb, filter)?;
                    }
                }
            }
            Ok(())
        }
        AGENT_SHAPE_LIST => {
            for &cb in &b.children {
                if filter.is_collision_enabled(cb.1, a.info) {
                    walk_child((a.ty, a.info), cb, filter)?;
                }
            }
            Ok(())
        }
        AGENT_CONVEX => Ok(()),
        _ => Err(format!("shape types ({}, {}) dispatch at the top level to {}", a.ty, b.ty, unported(t))),
    }
}

/// A child pair (a, b), each (shape type, the filter info of its cdBody), as `FUN_0090CF30` or
/// `FUN_0090C290` creates it.
fn walk_child(a: (u8, u32), b: (u8, u32), filter: &GroupFilter) -> Result<(), String> {
    let t = agent3_type(a.0, b.0);
    let r = agent3_record(t);
    let (la, lb) = (a.1 & 31, b.1 & 31);
    if r.flip == FLIP && r.sep_normal != 0 {
        return Err(format!("child shape types ({}, {}) on layers ({la}, {lb}) dispatch to agent3 #{t}, a flipped TIM entry (command 5, 0x90D570 / 0x90C812), which is not ported", a.0, b.0));
    }
    match t {
        AGENT_CONVEX => Ok(()),
        AGENT_BV_TREE => triangles(a, filter),
        AGENT_BV_TREE_FLIPPED => triangles(b, filter),
        AGENT_LIST_LIST => nested(a, b, filter),
        _ => Err(format!("child shape types ({}, {}) on layers ({la}, {lb}) dispatch to {}", a.0, b.0, unported(t))),
    }
}

/// A child pair (a, b) that dispatches to agent3 #9 again (`FUN_00927710` on the two child cdBodies:
/// the narrowphase's nested list-vs-list entry, whose tree branch queries one side and enumerates the
/// other): the pairs of the two sides' container children. The narrowphase has the container of a
/// MOPP, its `WpMeshShape16`'s: triangles, each of filter info 0 (`0x811D30`); a side of another shape
/// type is refused. A triangle pair the child filter admits (`FUN_006AF0D0`) is dispatched as any
/// child pair.
fn nested(a: (u8, u32), b: (u8, u32), filter: &GroupFilter) -> Result<(), String> {
    let (ta, tb) = (a.0, b.0);
    let child = |s: (u8, u32)| -> Result<(u8, u32), String> {
        match s.0 {
            SHAPE_MOPP => Ok((SHAPE_TRIANGLE, TRIANGLE_COLLISION_FILTER_INFO)),
            t => Err(format!("child shape types ({ta}, {tb}) on layers ({}, {}) dispatch to agent3 #{AGENT_LIST_LIST} (process 0x{:06X}) with a side of shape type {t}, whose container the port does not have", a.1 & 31, b.1 & 31, agent3_record(AGENT_LIST_LIST).process)),
        }
    };
    let (ca, cb) = (child(a)?, child(b)?);
    if !filter.is_collision_enabled(cb.1, ca.1) {
        return Ok(());
    }
    walk_child(ca, cb, filter)
}

/// A convex (shape type, its cdBody's filter info) against a MOPP's triangles: the 1n filter (the
/// triangle's info 0 against the convex's) and the agent of (convex, triangle).
fn triangles(c: (u8, u32), filter: &GroupFilter) -> Result<(), String> {
    if !filter.is_collision_enabled(TRIANGLE_COLLISION_FILTER_INFO, c.1) {
        return Ok(());
    }
    let t = agent3_type(c.0, SHAPE_TRIANGLE);
    let r = agent3_record(t);
    let l = c.1 & 31;
    if r.flip == FLIP && r.sep_normal != 0 {
        return Err(format!("shape types ({}, {SHAPE_TRIANGLE}) under a MOPP, the convex on layer {l}, dispatch to agent3 #{t}, a flipped TIM entry (command 5, 0x90C812), which is not ported", c.0));
    }
    match t {
        AGENT_CONVEX => Ok(()),
        _ => Err(format!("shape types ({}, {SHAPE_TRIANGLE}) under a MOPP, the convex on layer {l}, dispatch to {}", c.0, unported(t))),
    }
}

/// The nodes whose shapes `FUN_00418000` gathers for node `n`: a non-top node with a mass record gives
/// none; the children first (first-child, next-sibling), then the node's own shape record whose pass
/// bit is 0.
fn gather(model: &ModelPhysics, n: usize, top: bool, out: &mut Vec<usize>) {
    let node = &model.records.nodes[n];
    if !top && node.mass.is_some() {
        return;
    }
    let mut c = node.first_child;
    while let Some(i) = c {
        gather(model, i, false, out);
        c = model.records.nodes[i].next_sibling;
    }
    if let Some(s) = node.shape {
        if model.records.shapes[s].pass_flags() & 1 == 0 {
            out.push(n);
        }
    }
}

/// The boat of `physics` on `model` at `matrix`: CreatePhysics (`create_physics`) with the record's
/// `Mass` (the owner's `+0x144`, 8000 in the capture as the Speed Boat record's is; that the owner takes
/// it from the record is INFERRED), the boat class's layer record and quality, the node-enable bitset
/// `enable` and the system groups `groups` (the slots it took are left in `slots`); then the hull setup
/// ([`Boat::from_body`]). A boat model that builds other than one body is an error, and so is a body
/// that could meet a fixed body of the world in a pair whose agent is not ported
/// ([`interim_unsupported_boat`], the first such pair named). The common owner setup `0x431760` writes the body's
/// crash properties from the entity's `PhysicsPropertyCrashable` rows `crashable` ([`crash_properties`]).
pub fn boat(physics: mercs2_formats::boat_physics::BoatPhysics, model: &UnitModel, matrix: Matrix, enable: EnableBits, groups: SystemGroups, slots: &mut Option<[u16; GROUP_SLOTS]>, crashable: &[mercs2_formats::physics_components::Crashable]) -> Result<(Boat, WorldBody), String> {
    let (b, body) = build_boat(physics, model, matrix, enable, groups, slots, crashable)?;
    if let Some(why) = interim_unsupported_boat(&body).first() {
        return Err(format!("the boat's body could meet a fixed body of the world in a pair the port does not collide: {why}"));
    }
    Ok((b, body))
}

/// [`boat`] before its interim check: CreatePhysics, the crash properties and the hull setup.
fn build_boat(physics: mercs2_formats::boat_physics::BoatPhysics, model: &UnitModel, matrix: Matrix, enable: EnableBits, groups: SystemGroups, slots: &mut Option<[u16; GROUP_SLOTS]>, crashable: &[mercs2_formats::physics_components::Crashable]) -> Result<(Boat, WorldBody), String> {
    let record = class_record(BOAT_OWNER)?;
    let (mut bodies, taken) = create_physics(&model.physics, &build_args(record, matrix, enable)?, groups, physics.mass)?;
    built_crash_properties(&model.physics, &mut bodies, crashable)?;
    *slots = Some(taken);
    let n = bodies.len();
    let [built]: [_; 1] = bodies.try_into().map_err(|_| format!("the boat's model builds {n} bodies"))?;
    Boat::from_body(physics, built)
}

/// `_CarPhysicsV2` record offsets the car build slot reads (the version-0x66 schema's field offsets,
/// `mercs2_formats::car_physics`): `Mass`.
const CAR_MASS: usize = 0x000;
/// `UseIkarugaShape` (a `BoolEnum`).
pub const CAR_USE_IKARUGA_SHAPE: usize = 0x174;
/// The front wheel's `Radius`, which the hull `0x4363A0` takes for a wheel whose `Axle` is 0
/// (`cmp [esi+0x10], 0` at `0x436475`; `movss xmm0, [ebx+0x50]`).
const CAR_FRONT_RADIUS: usize = 0x050;
/// The rear wheel's `Radius`, taken for any other `Axle` (`0x436482`).
const CAR_REAR_RADIUS: usize = 0x078;
/// `f32 [0xB92B58]` = 0.1: the hull's step either side of a wheel along x (`0x4365A2`, `0x436616`), and
/// the convex radius it gives the hull's ctor `0x8BBAF0` (`0x436BC9`).
const CAR_HULL_X_PAD: u32 = 0x3DCC_CCCD;
/// `f32 [0xDFDDC4]` = 0.95: the share of the model box's z extremes the wheel corners take (`0x436709`).
const CAR_HULL_Z_SHARE: u32 = 0x3F73_3333;
/// `f32 [0xBBC7EC]` = 0.25: the share of the model box's x extremes the end corners take (`0x436734`).
const CAR_HULL_X_SHARE: u32 = 0x3E80_0000;
/// `f32 [0xBBB99C]` = 0.5: the share of the model box's max y the upper level takes at least (`0x43678C`).
const CAR_HULL_Y_SHARE: u32 = 0x3F00_0000;
/// The record words the slot copies to the owner's `+0x1C8`, `+0x1CC`, `+0x1D0` and `+0x1D4`
/// (`0x437047`–`0x43706B`): the rear wheel's `SuspCmpLength` and `SuspExpLength`, the front wheel's
/// `SuspCmpLength` and `SuspExpLength`.
const CAR_SUSPENSION_COPIES: [usize; 4] = [0x088, 0x084, 0x060, 0x05C];
/// `f32 [0xBEB694]` = `0x3B5A740E` (1/300 rounded): the factor of the first link's mass that the slot
/// gives every other link (`fmul` at `0x436FB2`).
const CAR_LINK_MASS_FACTOR: u32 = 0x3B5A_740E;
/// `InertiaTensorX`, `Y`, `Z` (`+0x114`..`+0x11C`), which the actor ctor copies to its `+0x1D0`..`+0x1D8`
/// (`0x449752`–`0x449770`).
const CAR_INERTIA_TENSOR: usize = 0x114;
/// `CenterOfMassOffset` (`+0x120`..`+0x128`), copied to the actor's `+0x1DC`..`+0x1E4`
/// (`0x449782`–`0x44979A`).
const CAR_CENTER_OF_MASS_OFFSET: usize = 0x120;
/// The front wheel's `SuspCmpLength`, which the wheel ctor `0x44DF60` takes for a wheel whose `Axle` is 0
/// (`cmp [eax+0x10], 0` at `0x44DF82`; `0x44DFF3`).
const CAR_FRONT_SUSP_CMP_LENGTH: usize = 0x060;
/// The rear wheel's `SuspCmpLength`, taken for any other `Axle` (`0x44E07F`).
const CAR_REAR_SUSP_CMP_LENGTH: usize = 0x088;
/// The wheels the actor's pointer array `+0x54` (up to its gearbox block `+0x94`) and the owner's
/// `SuspBone` words `+0x1D8` (up to `+0x218`) hold. The ctor's walk stores each wheel at its count
/// (`0x44993E`, `0x449960`) with no bound.
const CAR_ACTOR_WHEELS: usize = 16;
/// The transform the ctor's box volume takes (`0x449B7D`–`0x449BC8`): `0x41BDE0` zeroes the 3×4
/// rotation, the three diagonal lanes are set to 1.0 and the four translation lanes to 0 (w 0, unlike
/// the `hkTransform` identity's 1.0).
const CAR_VOLUME_TRANSFORM: Transform = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0];
/// The car actor's vtable (`CarPhysicsV2`, written at `0x437125`; applyAction `0x44DB60`).
pub const CAR_ACTOR: u32 = 0x00BA_A360;
/// `MaxSpeed` (km/h), which the ctor copies to the actor's `+0x180` (`fld`/`fstp` at `0x4495B5`).
const CAR_MAX_SPEED: usize = 0x040;
/// `MaxSlope` (an enum): 0 gives the actor's `+0x200` 45°, anything else 60° (`cmp [eax+0x178], 0` at
/// `0x449624`).
const CAR_MAX_SLOPE: usize = 0x178;
/// `PitAttack`, which the ctor copies to the contact listener's `+0x18` (`movss` at `0x449B0D`, `0x449B5D`).
const CAR_PIT_ATTACK: usize = 0x17C;
/// `CanCrush` (an enum): the actor's byte `+0x258` is whether it equals 1 (`cmp [eax+0x170], 1; sete` at
/// `0x4494F6`).
const CAR_CAN_CRUSH: usize = 0x170;
/// `f32 [0xBEB5DC]` = 625: the body's squared speed (m²/s²) above which the wheel cast schedule `0x44D9B0`
/// casts a wheel (`comiss`/`ja` at `0x44DA1C`).
const CAR_CAST_SPEED_SQUARED: u32 = 0x441C_4000;
/// `f32 [0xDFDDC4]` = 0.95: the cosine between a wheel's ground normal and the first wheel's below which
/// the schedule casts a wheel (`comiss`/`jbe` at `0x44DA76`).
const CAR_CAST_NORMAL_COS: u32 = 0x3F73_3333;
/// `f32 [0xD69C00]` = π/180 (`0x3C8EFA35`): the degree the ctor's slope angles are multiplied from
/// (`0x44957F`).
const CAR_DEGREE: u32 = 0x3C8E_FA35;
/// `f32 [0xD1E430]` = 45 and `f32 [0xD2D898]` = 60: the slope at which the traction factor reaches 0, for
/// `MaxSlope` 0 and otherwise (`0x44962D`, `0x449637`).
const CAR_SLOPE_END_DEGREES: [u32; 2] = [0x4234_0000, 0x4270_0000];
/// `f32 [0xB9B980]` = 20: the span over which the traction factor falls (`0x449647`).
const CAR_SLOPE_RANGE_DEGREES: u32 = 0x41A0_0000;
/// `f32 [0xBEA9B0]` = 10000: the ctor's `+0x26C` (`0x449C1D`).
const CAR_AGE_START: u32 = 0x461C_4000;
/// `f32 [0xB9B688]` = 0.3: the body's friction while its up axis does not point up (`0x44DC4F`).
const CAR_OVERTURNED_FRICTION: u32 = 0x3E99_999A;
/// `f32 [0xBA8734]` = 3.6: m/s to km/h (`fmul` at `0x44DD42`).
const CAR_KMH_PER_MS: u32 = 0x4066_6666;
/// `f32 [0xB9B700]` = 5: the body speed (m/s) above which the contact listener zeroes a new point's
/// restitution (`0x4490DE`).
const CAR_CONTACT_SPEED: u32 = 0x40A0_0000;
/// `f32 [0xB9B664]` = 1.0.
const ONE: f32 = 1.0;
/// The record words the actor ctor copies for the steering and the tyres (`0x449506`–`0x4497B8`):
/// `SteerMaxAngle` (to each wheel's `+0x10C`, `0x44E087`), `SteerSpeed`, `SteeringInertia`,
/// `SteerNoInputInertia`, `SteerDiffSignInertia`, `LowSpeedSteerSpeed`, `LowSpeedLimit`,
/// `HighSpeedSteerLoss` (and its two multipliers after it), `HiSpeedGrip`, `ExtraInvisibleSpringLength`,
/// `SuspSteerSwayAmp`, `PitNearWheelFrictionMulit`, `PitFarWheelFrictionMulit`.
const CAR_STEER_MAX_ANGLE: usize = 0x004;
const CAR_STEER_SPEED: usize = 0x00C;
const CAR_STEERING_INERTIA: usize = 0x010;
const CAR_STEER_NO_INPUT_INERTIA: usize = 0x014;
const CAR_STEER_DIFF_SIGN_INERTIA: usize = 0x018;
const CAR_LOW_SPEED_STEER_SPEED: usize = 0x01C;
const CAR_LOW_SPEED_LIMIT: usize = 0x020;
const CAR_HIGH_SPEED_STEER_LOSS: usize = 0x024;
const CAR_HI_SPEED_GRIP: usize = 0x048;
const CAR_EXTRA_INVISIBLE_SPRING_LENGTH: usize = 0x10C;
const CAR_SUSP_STEER_SWAY_AMP: usize = 0x110;
const CAR_PIT_WHEEL_FRICTION: usize = 0x184;
/// `PitDefence` (`+0x180`, INFERRED name by the record's order), which the ctor copies to the actor's `+0x214`
/// (`0x4497BE`).
const CAR_PIT_DEFENCE: usize = 0x180;
/// `f32 [0xBA8990]` = 3.0: the ctor turns `SteerMaxAngle` from degrees into radians for its `+0x1A4` when it
/// is above this (`comiss`/`jbe` at `0x449594`).
const CAR_STEER_DEGREES_ABOVE: u32 = 0x4040_0000;
/// The record words the AI's record `0x4360C0(eax = record)` writes over its copy of the template's
/// (`0x4360C0`–`0x43625A`), each a `movss` of a constant (offset, bits): `.rdata` words, `+0x24` the `xorps` 0,
/// `+0xD8` `[0xDFDDC8]` = 1000 and `+0x10` `[0xDFDB5C]` = −1, two `.data` words whose bytes in the exe file equal
/// the mid-mission capture's and which no instruction of the image stores to (objdump scan for `ds:0xdfddc8` /
/// `ds:0xdfdb5c` as a destination; block or indirect stores not searched). It leaves `+0x14`..`+0x20`,
/// `+0x28`..`+0x3C`, `+0x50`, `+0x5C`, `+0x60`, `+0x74`, `+0x78`, `+0x84`, `+0x88`, `+0x9C`, `+0xBC`..`+0xD0`,
/// `+0xF8` and on as the template's; of those the reload reads `+0xF8` (`RearToFrontTorqueDistrib`, by
/// `0x44FC10`) only.
const CAR_AI_RECORD: [(usize, u32); 38] = [
    (0x000, 0x451C_4000), // 2500  [0xBEAB3C]
    (0x004, 0x3F80_0000), // 1     [0xB9B664]
    (0x008, 0x3F80_0000),
    (0x00C, 0x3F80_0000),
    (0x010, MINUS_ONE), //   −1    [0xDFDB5C]
    (0x024, 0),         //   0     xorps
    (0x040, 0x4348_0000), // 200   [0xB984A8]
    (0x044, 0x4396_0000), // 300   [0xBAD270]
    (0x048, 0x3FC0_0000), // 1.5   [0xB9C650]
    (0x04C, 0x4248_0000), // 50    [0xB984AC]
    (0x054, 0x4248_0000),
    (0x058, TWO), //         2     [0xB92874]
    (0x064, 0x3D4C_CCCD), // 0.05  [0xB98748]
    (0x068, TWO),
    (0x06C, 0x3F80_0000),
    (0x070, 0x40A0_0000), // 5     [0xB9B700]
    (0x07C, 0x4248_0000),
    (0x080, TWO),
    (0x08C, 0x3D4C_CCCD),
    (0x090, TWO),
    (0x094, 0x3F80_0000),
    (0x098, 0x40A0_0000),
    (0x0A0, 0x40A0_0000),
    (0x0A4, 0x3F80_0000),
    (0x0A8, TWO),
    (0x0AC, 0x3FB3_3333), // 1.4   [0xBEAB38]
    (0x0B0, 0x3F80_0000),
    (0x0B4, 0x3F19_999A), // 0.6   [0xD2D840]
    (0x0B8, CAR_CONTACT_TIME), // 0.4 [0xBA8724]
    (0x0D4, 0x45FA_0000), // 8000  [0xBEAB34]
    (0x0D8, 0x447A_0000), // 1000  [0xDFDDC8]
    (0x0DC, 0x459C_4000), // 5000  [0xBEAB30]
    (0x0E0, 0x45DA_C000), // 7000  [0xBEAB2C]
    (0x0E4, 0x453B_8000), // 3000  [0xBEAAAC]
    (0x0E8, 0x44FA_0000), // 2000  [0xD2D8BC]
    (0x0EC, 0x3F80_0000),
    (0x0F0, 0x3F80_0000),
    (0x0F4, HALF), //        0.5   [0xBBB99C]
];
/// The record words `0x437F90` copies with integer moves (`0x43831E`–`0x43833C`); it copies every other word
/// of `+0x000`..`+0x188` by an x87 `fld`/`fstp`, in offset order.
const CAR_RECORD_INTEGER_WORDS: [usize; 3] = [0x170, 0x174, 0x178];
/// The player table the owner update `0x437E90` scans: five entries (`cmp eax, 5; jl`) at `[0x11761B0]` + 0x200,
/// 0x620 bytes apart, each a pointer whose `+0x20` it compares with the owner's guid (`0x437EA9`–`0x437EE3`).
/// Entry 0's `+0x20` in the five captures (PROVEN, read from each, `handoff/parity/ws-vehicles21/players_all.txt`):
/// new game the opening boat `0x000B378F` (the hero seated in it), 7 % and the Mattias capture the hero, mid-mission
/// the player's car `0x40049FBC`, flying winch `0x000F9A2A`; entries 1–4 null in all five. INFERRED: the object
/// the local player controls (the vehicle he drives, else his character); its writer is not read.
pub const CAR_PLAYER_SLOTS: usize = 5;
/// `bIsDriverSeat`, bit 0 of a `SeatParameters` record's word 0 (the class's version-91 schema): the bit `0x5362E0`
/// tests (`test byte [edi], 1` at `0x2466835`).
pub const SEAT_IS_DRIVER: u32 = 1;
/// The front and rear wheel blocks (`Axle` 0 and other, `0x44DF82`), and in each `Radius`, `SuspStrength`,
/// `SuspDamp`, `SuspExpLength`, `SuspCmpLength`, `FrictionFwd`, `FrictionSide`, `EmergencyBrake`, `Brake`,
/// `Rev180FrictionMulti` at these offsets.
const CAR_WHEEL_BLOCKS: [usize; 2] = [0x050, 0x078];
const WHEEL_RADIUS: usize = 0x00;
const WHEEL_SUSP_STRENGTH: usize = 0x04;
const WHEEL_SUSP_DAMP: usize = 0x08;
const WHEEL_SUSP_EXP_LENGTH: usize = 0x0C;
const WHEEL_SUSP_CMP_LENGTH: usize = 0x10;
const WHEEL_FRICTION_FWD: usize = 0x14;
const WHEEL_FRICTION_SIDE: usize = 0x18;
const WHEEL_EMERGENCY_BRAKE: usize = 0x1C;
const WHEEL_BRAKE: usize = 0x20;
const WHEEL_REV180_FRICTION: usize = 0x24;
/// `f32 [0xBA8724]` = 0.4: a wheel's contact time on a hit (`0x44E7F4`), which `0x44A550` counts.
const CAR_CONTACT_TIME: u32 = 0x3ECC_CCCD;
/// `f32 [0xDFDB5C]` = −1 (a `.data` word; the exe file's and every capture's): the ctor's
/// `+0x118` and the spring's down axis.
const MINUS_ONE: u32 = 0xBF80_0000;
/// `f32 [0xBEAA2C]` = −0.0, which the code negates by subtracting from.
const MINUS_ZERO: u32 = 0x8000_0000;
/// `f32 [0xBBB99C]` = 0.5.
const HALF: u32 = 0x3F00_0000;
/// `f32 [0xB977F8]` = 1e-4: the threshold of the spring's cast test, the pit timer test and the steering
/// pedals' tests.
const CAR_SMALL: u32 = 0x38D1_B717;
/// The car owner's command hashes its slot `0x437300` takes ([`CarActor::command`]), by the word it writes. The
/// names are this port's (none of the hashes is in the rainbow table).
pub const CAR_COMMAND_THROTTLE: u32 = 0x7D3B_632C;
/// `0x0490757F`: the brake in a forward gear, the throttle in reverse.
pub const CAR_COMMAND_BRAKE: u32 = 0x0490_757F;
/// `0x460C5913`: one signed axis for both pedals.
pub const CAR_COMMAND_PEDALS: u32 = 0x460C_5913;
/// `0x3483DBF1`: the steering `+0x28`.
pub const CAR_COMMAND_STEER: u32 = 0x3483_DBF1;
/// `0x37086E0A`: the handbrake `+0x34`.
pub const CAR_COMMAND_HANDBRAKE: u32 = 0x3708_6E0A;
/// `0x55B8E0A1`: the brake `+0x30` whatever the gear.
pub const CAR_COMMAND_BRAKE_ONLY: u32 = 0x55B8_E0A1;
/// `0x574220AC`: `+0x38`, which the bike attitude reads.
pub const CAR_COMMAND_PITCH: u32 = 0x5742_20AC;
/// `0x6C5F1491`: every input to 0.
pub const CAR_COMMAND_RELEASE: u32 = 0x6C5F_1491;
/// `0x262E1E47`: link 0's body set upright about its heading and lifted (`0x4373A0`–`0x4374C2`).
pub const CAR_COMMAND_UPRIGHT: u32 = 0x262E_1E47;
/// `f32 [0xBEAF3C]` = −0.01: the pedal axis below which it brakes (forward) or drives (reverse) (`0x437580`).
const CAR_PEDAL_DEAD: u32 = 0xBC23_D70A;
/// The steering shaping `0x436030`'s constants: `[0xBEAD7C]` 0.36 (below this square the steering is halved),
/// `[0xD2D840]` 0.6 and `[0xDFDDD8]` 0.7 (`.data` words; the exe file's and the mid-mission capture's, which the
/// gate's rows read), `[0xBEAD78]` 2.5000002, `[0xB9B688]` 0.3.
const CAR_STEER_SHAPE_KNEE: u32 = 0x3EB8_51EC;
const CAR_STEER_SHAPE_START: u32 = 0x3F19_999A;
const CAR_STEER_SHAPE_SCALE: u32 = 0x4020_0001;
const CAR_STEER_SHAPE_SLOPE: u32 = 0x3F33_3333;
const CAR_STEER_SHAPE_BASE: u32 = 0x3E99_999A;

/// What the car owner's command slot `0x437300` asks of the world after the actor's words
/// ([`CarActor::command`]); [`HavokGame::car_command`] does it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CarCommand {
    /// The wake `0x8DDA50` of the actor's entity (`0x437345`).
    pub wake: bool,
    /// Command `0x262E1E47`: when the owner has a link (`+0x50` > 0), link 0's body (`+0x38`) gets the rotation
    /// about the world's y axis by its current heading (`0x823BC0`, which reads the quaternion `+0x150` and
    /// calls MSVCR80's `atan2` `0xA74B6C`, then `0x823980` through the sine table `0xCF2900`) by its motion's
    /// setRotation (`0x8D5BA0`: vtable `+0x34`, then `0x8D5AA0`), then its position `+0x110` with y + 2.0
    /// (`[0xB92874]`) by setPosition (`0x8D5B70`: vtable `+0x30`, then `0x8D5AA0`). Not ported: no sender
    /// was found (the dword is in MM's image only at the boat, car and tank slots' compares `0x435802`,
    /// `0x4373A1`, `0x441962`; the car/tank ring `0x11C0230`'s one record writer `0x538C90` is called with
    /// immediate ids, none this one; SecuROM VM bytecode not searched).
    pub upright: bool,
}

/// The steering shaping `0x436030(s)` (the command slot's steering with the owner's `+0x40` set): s · 0.5 when
/// 0.36 is above s² (`comiss`, strict; a NaN is not), else ((|s| − 0.6) · 2.5000002 on the x87 at 53 bits, stored
/// as a float: `0x401750` is `fld; fabs`) · 0.7 + 0.3, times −1 when 0 is above s (a NaN takes 1).
pub fn car_steer_shaping(s: f32) -> f32 {
    use mercs2_physics::hkp::sse::{add, mul};
    use mercs2_physics::hkp::x87::{fmul, fsub, ld, st};
    if f32::from_bits(CAR_STEER_SHAPE_KNEE) > mul(s, s) {
        return mul(s, f32::from_bits(HALF));
    }
    let t = st(fmul(fsub(ld(s).abs(), ld(f32::from_bits(CAR_STEER_SHAPE_START))), ld(f32::from_bits(CAR_STEER_SHAPE_SCALE))));
    let sign = if 0.0 > s { f32::from_bits(MINUS_ONE) } else { ONE };
    mul(add(mul(t, f32::from_bits(CAR_STEER_SHAPE_SLOPE)), f32::from_bits(CAR_STEER_SHAPE_BASE)), sign)
}
/// The lerp `0x714D90`'s constants: `[0xB92B3C]` 1e-5 (the rate times it, squared, is its early-out
/// distance), `[0xBEAA78]` 16.666668 (a longer dt jumps), `[0xBEAA74]` 0.9999 (the rate above which the
/// jump keeps the start), `[0xBCD278]` 1/60 (its step), `[0xBEAA70]` 59.999996 (1 over the step).
const LERP_EPS: u32 = 0x3727_C5AC;
const LERP_LONG: u32 = 0x4185_5556;
const LERP_HOLD: u32 = 0x3F7F_F972;
const LERP_STEP: u32 = 0x3C88_8889;
const LERP_RATE: u32 = 0x426F_FFFF;
/// The handbrake ramp: `[0xB9B980]` 20 km/h, below which it eases at rate 0.5; `[0xBEAA88]` 0.925, above
/// which it falls by dt · `[0xB92B58]` 0.1; else it eases at `[0xDFDDE0]` 0.975 with the throttle or the
/// steering above 0.5 and `[0xDFDDC4]` 0.95 without (`0x449ED1`–`0x449F62`).
const CAR_RAMP_SLOW_KMH: u32 = 0x41A0_0000;
const CAR_RAMP_HIGH: u32 = 0x3F6C_CCCD;
const CAR_RAMP_FALL: u32 = 0x3DCC_CCCD;
const CAR_RAMP_RATES: [u32; 2] = [0x3F73_3333, 0x3F79_999A];
/// The spring's `[0xBB3E44]` 0.9: the rate `+0x04` eases at while in contact; also the static's start
/// without the brake.
const CAR_RAMP_04_RATE: u32 = 0x3F66_6666;
/// The tyres' `[0xBA8990]` 3: the lengthwise factor at a standstill (`0x44F10F`); `[0xB9C328]` 0.15:
/// the side loss per steering of a braked wheel that does not steer (`0x44F1D4`); `[0xBD2154]` 25:
/// the squared km/h under which a braked override wheel takes its `Brake` (`0x44F1FB`); `[0xB97EEC]`
/// 0.01: the ramp above which the handbrake arm runs (`0x44F28E`); `[0xB9776C]` 0.75 and `[0xBEAD70]`
/// 0.55: the steering's share of that arm for a wheel that does not steer and one that does;
/// `[0xBEAD6C]` 0.67 and `[0xDFDD74]` 0.33: its scale and floor; `[0xD2D838]` 0.99: the reverse blend's
/// rate unless the target is above it.
const CAR_TYRE_STANDSTILL: u32 = 0x4040_0000;
const CAR_TYRE_STEER_LOSS: u32 = 0x3E19_999A;
const CAR_TYRE_SLOW_KMH2: u32 = 0x41C8_0000;
const CAR_TYRE_RAMP_MIN: u32 = 0x3C23_D70A;
const CAR_TYRE_EBRAKE_STEER: [u32; 2] = [0x3F40_0000, 0x3F0C_CCCD];
const CAR_TYRE_EBRAKE_SCALE: u32 = 0x3F2B_851F;
const CAR_TYRE_EBRAKE_FLOOR: u32 = 0x3EA8_F5C3;
const CAR_TYRE_REV_RATE: u32 = 0x3F7D_70A4;
/// The steering's `[0xB92874]` 2.0 (the rotated axis's factor, `0x44F895`) and `[0xB9B700]` 5 (the shown
/// angle's rate, `0x44FB99`); the axle sums' 5 (the side roll's scale, `0x44F528`).
const TWO: u32 = 0x4000_0000;
const FIVE: u32 = 0x40A0_0000;

/// The gearbox block's record words (`0x44FC10`; the names are INFERRED from the workshop's field order
/// in `mercs2_workshop::drivingdata`, checked only at `+0x40` and `+0xFC`; the exe reads by offset): `+0xA0`
/// `GearRatioPrimary`, `+0xA4` `GearRatioReverse`, `+0xA8`..`+0xB8` `GearRatio1`..`5`, `+0xD4`
/// `GearMaxRPM`, `+0xD8` `GearMinRPM`, `+0xDC` `GearOptRPM`, `+0xE0` `GearUpshiftRPM`, `+0xE4`
/// `GearDownshiftRPM`, `+0xE8` `GearSlipRPM`, `+0xEC` `TorqueFactorAtMinRPM`, `+0xF0`
/// `torqueFactorAtMaxRPM`, `+0xF4` `ClutchDelayTime`, `+0xF8` `RearToFrontTorqueDistrib`, `+0x44`
/// `EngineTorque`.
const CAR_GEAR_RATIO_PRIMARY: usize = 0x0A0;
const CAR_GEAR_RATIO_REVERSE: usize = 0x0A4;
const CAR_GEAR_RATIOS: usize = 0x0A8;
const CAR_GEAR_MAX_RPM: usize = 0x0D4;
const CAR_GEAR_MIN_RPM: usize = 0x0D8;
const CAR_GEAR_OPT_RPM: usize = 0x0DC;
const CAR_GEAR_UPSHIFT_RPM: usize = 0x0E0;
const CAR_GEAR_DOWNSHIFT_RPM: usize = 0x0E4;
const CAR_GEAR_SLIP_RPM: usize = 0x0E8;
const CAR_TORQUE_FACTORS: usize = 0x0EC;
const CAR_CLUTCH_DELAY_TIME: usize = 0x0F4;
const CAR_REAR_TO_FRONT_TORQUE: usize = 0x0F8;
const CAR_ENGINE_TORQUE: usize = 0x044;
/// `+0x184` `ReverseMaxSpeed` (record `+0x4C`, `0x4495BE`); `+0x1E8` `DonutSidePower`, `+0x1EC`
/// `DonutBoost` (record `+0xFC`, `+0x100`, `0x4495DC`–`0x4495EE`).
const CAR_REVERSE_MAX_SPEED: usize = 0x04C;
const CAR_DONUT_SIDE_POWER: usize = 0x0FC;
const CAR_DONUT_BOOST: usize = 0x100;
/// The gearbox's `[0xBEB430]` 9.5492964 (60 / 2π): a wheel's rad/s to rpm (`0x44D43C`).
const CAR_RPM_PER_RAD: u32 = 0x4118_C9EB;
/// `0x44FE20`'s friction curve: `[0xBEAD68]` −0.05 below the optimum, `[0xBEAD64]` 0.2 above it, both
/// on `[0xB92B58]` 0.1 (`0x44FEEE`, `0x44FF5D`); `[0xB9B688]` 0.3 at and past the maximum (`0x44FF8B`).
const CAR_FRICTION_LOW: u32 = 0xBD4C_CCCD;
const CAR_FRICTION_HIGH: u32 = 0x3E4C_CCCE;
const CAR_FRICTION_TOP: u32 = 0x3E99_999A;
/// `0x44A620`'s bounds `[0xB92B58]` 0.1 and `[0xB984B8]` −0.1 of the reverse timer `+0x274`.
const TENTH: u32 = 0x3DCC_CCCD;
const MINUS_TENTH: u32 = 0xBDCC_CCCD;
/// `[0xBB3E44]` 0.9: the drives' pedal threshold (`0x44A6D6`, `0x44AA7A`).
const CAR_PEDAL_FULL: u32 = 0x3F66_6666;
/// The drives' speed scales: `0x44A6A0`'s fade over `[0xB92B58]` 0.1 of `MaxSpeed`, `0x44A970`'s over
/// `[0xB98748]` 0.05 of the gear's top speed; `[0xDFDDD4]` 0.025, `0x44A6A0`'s impulse factor;
/// `[0xB92874]` 2 the km/h below which a car stands, also the push point's distance ahead.
const CAR_DRIVE_FADE_PLAYER: u32 = 0x3D4C_CCCD;
const CAR_DRIVE_AI_SCALE: u32 = 0x3CCC_CCCD;
/// `0x44A970`'s wrong-way speeds along the body's third column: `[0xB9B700]` 5 m/s in reverse,
/// `[0xDFDDCC]` −10 m/s forward.
const CAR_WRONG_WAY_REVERSE: u32 = 0x40A0_0000;
const CAR_WRONG_WAY_FORWARD: u32 = 0xC120_0000;
/// `0x44A970`'s handbrake cut: drive only while `+0x50` is below `[0xD2D838]` 0.99.
const CAR_HANDBRAKE_CUT: u32 = 0x3F7D_70A4;
/// `0x44A970`'s donut: `[0xB97744]` 4 caps `+0x44`; `[0xB977D0]` 30 km/h; `[0xBA904C]` 0.125 the boost's
/// ramp; `[0xBEA9A8]` 8192 / `[0xD69BA4]` 2π × the clock × `[0xBBC7EC]` 0.25 + 0.5 the sine index;
/// `[0xB9854C]` 0.2 the wobble's size; `[0xDFDDE0]` 0.975 the steering lerp's rate.
const CAR_DONUT_RAMP_CAP: u32 = 0x4080_0000;
const CAR_DONUT_KMH: u32 = 0x41F0_0000;
const CAR_DONUT_BOOST_RAMP: u32 = 0x3E00_0000;
const CAR_DONUT_TABLE: u32 = 0x4600_0000;
const CAR_TWO_PI: u32 = 0x40C9_0FDB;
const CAR_DONUT_CLOCK_SCALE: u32 = 0x3E80_0000;
const CAR_DONUT_WOBBLE: u32 = 0x3E4C_CCCD;
const CAR_DONUT_STEER_RATE: u32 = 0x3F79_999A;
/// The attitude's record words (names INFERRED as [`CarBikeTuning`]'s): `+0x30` `LinearDampening` and
/// the three `AngDampening` after it (to `+0x1B8`..`+0x1C4`), `+0x104` `HandBrakeExtraBoost`, `+0x108`
/// `GravityFactor`, `+0x12C` `LowSpeedSteerBoost` (to `+0x1F4`, `+0x1F8`, `+0x1FC`), `+0x130` the
/// `Bike*` block (to `+0x218`).
const CAR_LINEAR_DAMPENING: usize = 0x030;
const CAR_HANDBRAKE_EXTRA_BOOST: usize = 0x104;
const CAR_GRAVITY_FACTOR: usize = 0x108;
const CAR_LOW_SPEED_STEER_BOOST: usize = 0x12C;
const CAR_BIKE_BLOCK: usize = 0x130;
/// The attitudes' `[0xDFDDCC]` −10: the extra gravity per unit of `GravityFactor` − 1 (`0x44B48A`,
/// `0x44BEC6`).
const CAR_GRAVITY: u32 = 0xC120_0000;
/// The player's attitude: `[0xB9B980]` 20, the km/h its braking yaw is capped at (`0x44B6E0`);
/// `[0xDFDDD4]` 0.025, that yaw's and the handbrake yaw's scale; `[0xBBC7EC]` 0.25, the handbrake push's
/// share of the second column (`0x44B812`); `[0xBB3E44]` 0.9 and `[0xDFDDE0]` 0.975, the rates `+0x4C`
/// eases at toward a target of no more and of more size (`0x44BDB1`, `0x44BDBB`).
const CAR_ATTITUDE_YAW_KMH: u32 = 0x41A0_0000;
const CAR_ATTITUDE_YAW_SCALE: u32 = 0x3CCC_CCCD;
const QUARTER: u32 = 0x3E80_0000;
const CAR_LOW_SPEED_STEER_RATES: [u32; 2] = [0x3F66_6666, 0x3F79_999A];
/// The bike attitude `0x44BF00`: `[0xBEB434]` −59.999996, dt times it floored and negated is its step
/// count, clamped to [1, [`CAR_BIKE_STEPS_MAX`]] (`0x44C104`–`0x44C137`); `[0xBBC7EC]` 0.25 and
/// `[0xB9267C]` 1.3333334, the steering's dead zone and scale (`0x44C92B`, `0x44C93C`); `[0xBB3E44]` 0.9,
/// the bike steering's rate toward a bigger target (`0x44C9B3`).
const CAR_BIKE_STEPS_PER_SECOND: u32 = 0xC26F_FFFF;
const CAR_BIKE_STEPS_MAX: i32 = 6;
const CAR_BIKE_STEER_SCALE: u32 = 0x3FAA_AAAB;
const CAR_BIKE_STEER_RATE: u32 = 0x3F66_6666;

/// The car actor (vtable [`CAR_ACTOR`], 0x284 bytes), as the action create `0x437080` and its ctor
/// `0x449460` leave it, as far as this port holds it: its wheels, its box volume, the fields
/// applyAction (`0x44DB60`, [`CarActor::apply_action`]) reads and writes, and its contact listener.
/// Its entity (`+0x18`, `+0x260`) is the first link's body.
///
/// Not held: the record copies no ported code reads (`+0x1A8`, `+0x1AC`, `+0x1D0`..`+0x1E4`,
/// `+0x1F0`, `+0x214`).
#[derive(Clone, Debug, PartialEq)]
pub struct CarActor {
    /// `+0x54` (count `+0x208`): the wheels, in the ctor's walk of the `_CarWheel` container.
    pub wheels: Vec<CarActorWheel>,
    /// `+0x28`, `+0x2C`, `+0x30`, `+0x34`: the driver's steering, throttle, brake and handbrake; 0 from the
    /// ctor (`0x4494A5`–`0x4494B4`). Their writer is the owner's command slot `0x437300` (vtable
    /// `+0x138`, delivered to a class-2 owner by `0x40F000`), by the command's hash with its value
    /// (`+0x08`): `0x7D3B632C` the throttle in a forward gear and the brake in reverse, `0x0490757F` the
    /// other way round, `0x460C5913` one axis for both (pedals by the gear and its sign), `0x3483DBF1`
    /// the steering negated and clamped to [−1, 1] (then `0x436030` with the owner's `+0x40` set),
    /// `0x37086E0A` the handbrake, `0x55B8E0A1` the brake, `0x6C5F1491` all of them and `+0x38` to 0;
    /// any command whose value squared is above 1e-4 resets `+0x26C` (`0x437359`–`0x437368`):
    /// [`CarActor::command`], [`HavokGame::car_command`] (the senders, the player's and the AI's controls, are
    /// not read).
    pub steer_input: f32,
    /// `+0x2C`.
    pub throttle: f32,
    /// `+0x30`.
    pub brake: f32,
    /// `+0x34`.
    pub handbrake: f32,
    /// `+0x50`: the handbrake's ramp, 1 while `+0x34` is not 0, then eased back to 0 by the suspension
    /// `0x449DC0`; 0 from the ctor (`0x4494C6`).
    pub handbrake_ramp: f32,
    /// `+0x3C`: the donut's steering, eased toward `+0x28` by the player's drive `0x44A970`; 0 from the
    /// ctor (`0x4494DD`).
    pub donut_steer: f32,
    /// `+0x40`: the time the donut has run (`0x44A970`'s tail; 0 again when it is not running); 0 from
    /// the ctor (`0x4494D8`).
    pub donut_time: f32,
    /// `+0x44`: the donut's ramp, up by dt while it runs and down by dt / 2 each step; 0 from the ctor
    /// (`0x4494E2`).
    pub donut_ramp: f32,
    /// `+0x94`: the gearbox block (`0x44FC10`).
    pub gearbox: CarGearbox,
    /// `+0x184` `ReverseMaxSpeed` (km/h).
    pub reverse_max_speed: f32,
    /// `+0x1E8` `DonutSidePower`, `+0x1EC` `DonutBoost`.
    pub donut_side_power: f32,
    /// `+0x1EC`.
    pub donut_boost: f32,
    /// `+0x274`: the reverse timer `0x44A620` moves within [−0.1, 0.1]; 0 from the ctor (`0x449C39`).
    pub reverse_timer: f32,
    /// `+0x188` `SteerSpeed`, `+0x18C` `SteeringInertia`, `+0x19C` `SteerNoInputInertia`, `+0x1A0`
    /// `SteerDiffSignInertia` (record `+0x0C`..`+0x18`, `0x449506`–`0x449524`).
    pub steer_speed: f32,
    /// `+0x18C`.
    pub steering_inertia: f32,
    /// `+0x19C`.
    pub steer_no_input_inertia: f32,
    /// `+0x1A0`.
    pub steer_diff_sign_inertia: f32,
    /// `+0x1A4`: the record's `SteerMaxAngle` (`+0x04`); the ctor turns it from degrees to radians when it is
    /// above [`CAR_STEER_DEGREES_ABOVE`] 3.0 (`comiss`/`jbe`, × π/180 by `mulss`, `0x44958F`–`0x4495A1`), the owner's
    /// reload [`CarActor::reload`] copies the record's word as it is (`0x449CA8`). No reader is ported. The
    /// conversion arm is from the bytes only: no mid-mission record's `SteerMaxAngle` is above 3 (0.7, 0.75).
    pub max_steer_angle: f32,
    /// `+0x190`, `+0x194`, `+0x198`: `HighSpeedSteerLoss`, its `BrakeMulti` and `NoThrottleMulti`
    /// (record `+0x24`..`+0x2C`), each clamped to [0, 1] (`comiss`, `0x44952A`–`0x449587`).
    pub high_speed_steer_loss: [f32; 3],
    /// `+0x1B0` `SuspSteerSwayAmp` (record `+0x110`, `0x4495D0`).
    pub susp_steer_sway_amp: f32,
    /// `+0x1B4` `HiSpeedGrip` (record `+0x48`, `0x4495C7`).
    pub hi_speed_grip: f32,
    /// `+0x1C8` `LowSpeedSteerSpeed`, `+0x1CC` `LowSpeedLimit` (km/h) (record `+0x1C`, `+0x20`,
    /// `0x44971C`, `0x449725`).
    pub low_speed_steer_speed: f32,
    /// `+0x1CC`.
    pub low_speed_limit: f32,
    /// `+0x20C` `PitNearWheelFrictionMulit`, `+0x210` `PitFarWheelFrictionMulit` (record `+0x184`, `+0x188`,
    /// `0x4497A6`, `0x4497B2`): the axles' friction multipliers while the pit blend runs.
    pub pit_wheel_friction: [f32; 2],
    /// `+0x214` `PitDefence` (record `+0x180`, `0x4497BE`): what another car's pit test `0x4491F0` scales this
    /// car's velocity by.
    pub pit_defence: f32,
    /// `+0x278`: the span the pit blend's timer [`CarActor::timer`] is measured in; 1.0 from the ctor
    /// (`0x449C52`). The pit message handler `0x44D3B0` copies it to the timer.
    pub pit_blend_span: f32,
    /// `+0x280`: whether the body moved along its third column (`0x44D3B0`, the owner's handler of
    /// message `0x39D42118` at `0x43772A`; `0x44D413` is the only direct byte store to `[reg+0x280]` in
    /// `.text`, block or wider stores not searched). The ctor does not write it, so until a pit
    /// message the suspension reads the allocator block's old byte (retail-defect catalog #53; the
    /// mid-mission capture holds 0x00, 0x0A, 0x14, 0x25, 0x55 and 0xE4 there): the port starts it at 0.
    pub moving_forward: u8,
    /// `+0x25C`: the volume of the body shape's box (`0x449BE9`–`0x449C15`).
    pub volume: f32,
    /// `+0x16C`: the speed's share of `MaxSpeed`, clamped to [0, 1] (`0x44DD48`–`0x44DD8E`); 0 from the
    /// ctor (`0x4494CB`).
    pub speed_ratio: f32,
    /// `+0x174`: the speed in km/h at the body's origin, across the ground plane (`0x44DD65`); 0 from the
    /// ctor (`0x4494BE`).
    pub speed_kmh: f32,
    /// `+0x178`: the ground slope's traction factor (`0x44CC90`, [`CarActor::ground_slope`]). The ctor
    /// leaves it unwritten; applyAction's frame writes it before any reader, so the port starts it at 0.
    pub slope_factor: f32,
    /// `+0x180`: `MaxSpeed` (km/h).
    pub max_speed: f32,
    /// `+0x200`: the slope (radians) at which the traction factor reaches 0: π/180 × 45 or × 60 by
    /// `MaxSlope` (SSE, `0x44962D`/`0x449637`).
    pub slope_end: f32,
    /// `+0x204`: the span (radians) over which it falls, π/180 × 20 (`0x449647`).
    pub slope_range: f32,
    /// `+0x26C`: the time the frame adds each step's dt to (`0x44DC84`–`0x44DC91`); 10000 from the ctor.
    pub age: f32,
    /// `+0x27C`: a timer the frame counts down to 0 (`0x44DD96`–`0x44DDB1`); 0 from the ctor (`0x449C41`).
    /// The pit message handler `0x44D3B0` sets it to [`CarActor::pit_blend_span`]; the suspension blends
    /// the axles' friction toward [`CarActor::pit_wheel_friction`] by 1 − (1 − timer / span)³.
    pub timer: f32,
    /// `+0x264`: the contact listener the ctor adds to the body (`0x449B32`, `0x449B3D`).
    pub listener: CarContactListener,
    /// `+0x170`: the wheel the cast schedule [`CarActor::wheel_casts`] casts next, −1 for every wheel
    /// (the ctor's, `0x4494EC`).
    pub cast_index: i32,
    /// `+0x258`: the record's `CanCrush` is 1 ([`CAR_CAN_CRUSH`], `0x4494F6`–`0x449500`); a wheel cast that
    /// hits then goes on to the crush `0x412710` / `0x4339D0` (`0x44E558`).
    pub can_crush: bool,
    /// `+0x38`: the driver's input of command `0x574220AC` (the owner's command slot `0x437300`, clamped);
    /// 0 from the ctor (`0x4494B9`). The bike attitude `0x44BF00` takes the throttle when it is above 0,
    /// else the brake, and turns it into the wheelie's direction and the air pitch.
    pub pitch_input: f32,
    /// `+0x48`: grows by 2 · throttle² · dt while the handbrake ramp is above 0.1 and shrinks by (1 − dt)
    /// each step (the player's attitude `0x44B4C0`); its square, clamped to [0, 1], scales the
    /// handbrake's extra boost. 0 from the ctor (`0x4494E7`).
    pub handbrake_charge: f32,
    /// `+0x4C`: the low-speed steering push the player's attitude eases ([`car_lerp`]) toward
    /// −(1 − r²) · throttle · steering on level ground; 0 from the ctor (`0x4494D3`).
    pub low_speed_steer: f32,
    /// `+0x1B8` `LinearDampening`, `+0x1BC`..`+0x1C4` `AngDampeningX`, `Y`, `Z` (record `+0x30`..`+0x3C`,
    /// `0x44972E`–`0x44974C`).
    pub linear_dampening: f32,
    /// `+0x1BC`..`+0x1C4`.
    pub ang_dampening: [f32; 3],
    /// `+0x1F4` `HandBrakeExtraBoost`, `+0x1F8` `GravityFactor`, `+0x1FC` `LowSpeedSteerBoost` (record
    /// `+0x104`, `+0x108`, `+0x12C`, `0x4495F4`–`0x44961E`).
    pub handbrake_extra_boost: f32,
    /// `+0x1F8`.
    pub gravity_factor: f32,
    /// `+0x1FC`.
    pub low_speed_steer_boost: f32,
    /// `+0x218`..`+0x254`: the record's `Bike*` block (`+0x130`..`+0x16C`, `0x449657`–`0x449716`), which
    /// the bike attitude `0x44BF00` reads.
    pub bike: CarBikeTuning,
    /// `+0x270`: the bike's steering, eased toward the steering input by `0x44BF00`'s inline lerp; 0 from
    /// the ctor (`0x449C31`).
    pub bike_steer: f32,
}

/// The car actor's `Bike*` record copies (`+0x218`..`+0x254`, record `+0x130`..`+0x16C`, each an x87
/// `fld`/`fstp`, `0x449657`–`0x449716`), which the bike attitude `0x44BF00` reads. The names are INFERRED
/// from the workshop's field order (`mercs2_workshop::drivingdata`, checked at `+0x40`, `+0xFC`, `+0x170`
/// and `+0x17C`); the code reads by offset. At a standstill the roll target is `+0x220`'s and at the top
/// speed `+0x21C`'s, against the order of their names.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CarBikeTuning {
    /// `+0x218` `BikeRollAngVelForMaxRoll`.
    pub roll_ang_vel_for_max_roll: f32,
    /// `+0x21C` `BikeRollAngleAtLoSpeed`.
    pub roll_angle_at_lo_speed: f32,
    /// `+0x220` `BikeRollAngleAtHiSpeed`.
    pub roll_angle_at_hi_speed: f32,
    /// `+0x224` `BikeRollAngleFromInput`.
    pub roll_angle_from_input: f32,
    /// `+0x228` `BikeRollStabilityStrength`.
    pub roll_stability_strength: f32,
    /// `+0x22C` `BikeWheeliePitch`.
    pub wheelie_pitch: f32,
    /// `+0x230` `BikeWheeliePitchStrengthUp`.
    pub wheelie_pitch_strength_up: f32,
    /// `+0x234` `BikeWheeliePitchStrengthDown`.
    pub wheelie_pitch_strength_down: f32,
    /// `+0x238` `BikeWheeliePitchHiSpeedRatio`.
    pub wheelie_pitch_hi_speed_ratio: f32,
    /// `+0x23C` `BikeWheelieSteerAbility`.
    pub wheelie_steer_ability: f32,
    /// `+0x240` `BikeWheelieSideDamp`.
    pub wheelie_side_damp: f32,
    /// `+0x244` `BikeExtraDampRoll`.
    pub extra_damp_roll: f32,
    /// `+0x248` `BikeExtraDampPitch`.
    pub extra_damp_pitch: f32,
    /// `+0x24C` `BikeExtraDampYaw`.
    pub extra_damp_yaw: f32,
    /// `+0x250` `BikeAirControlYaw`.
    pub air_control_yaw: f32,
    /// `+0x254` `BikeAirControlPitch`.
    pub air_control_pitch: f32,
}

impl CarBikeTuning {
    /// The block from the record (`+0x130`..`+0x16C`), each copy an x87 `fld`/`fstp`.
    fn from_record(record: &mercs2_formats::car_physics::CarPhysics) -> Self {
        use mercs2_physics::hkp::x87::{ld, st};
        let f = |k: usize| st(ld(record.f32(CAR_BIKE_BLOCK + 4 * k)));
        CarBikeTuning {
            roll_ang_vel_for_max_roll: f(0),
            roll_angle_at_lo_speed: f(1),
            roll_angle_at_hi_speed: f(2),
            roll_angle_from_input: f(3),
            roll_stability_strength: f(4),
            wheelie_pitch: f(5),
            wheelie_pitch_strength_up: f(6),
            wheelie_pitch_strength_down: f(7),
            wheelie_pitch_hi_speed_ratio: f(8),
            wheelie_steer_ability: f(9),
            wheelie_side_damp: f(10),
            extra_damp_roll: f(11),
            extra_damp_pitch: f(12),
            extra_damp_yaw: f(13),
            air_control_yaw: f(14),
            air_control_pitch: f(15),
        }
    }

    /// The words `0x44BF00` tests before it does anything (`0x44BF06`–`0x44BFAC`, in its order): `+0x254`,
    /// `+0x250`, `+0x248`, `+0x244`, `+0x24C`, `+0x228`, `+0x234`, `+0x230`, `+0x23C`. Each is
    /// `ucomiss` with 0 then `jp`: a NaN counts as not 0.
    fn tested(&self) -> [f32; 9] {
        [
            self.air_control_pitch,
            self.air_control_yaw,
            self.extra_damp_pitch,
            self.extra_damp_roll,
            self.extra_damp_yaw,
            self.roll_stability_strength,
            self.wheelie_pitch_strength_down,
            self.wheelie_pitch_strength_up,
            self.wheelie_steer_ability,
        ]
    }
}

/// One wheel of [`CarActor`] (0x130 bytes, ctor `0x44DF60`).
#[derive(Clone, Debug, PartialEq)]
pub struct CarActorWheel {
    /// The `_CarWheel` record the walk gave.
    pub record: CarWheel,
    /// `+0xB0`: the `hkTransform` (`FUN_00407730`, `matrix_to_transform`, at `0x44E158`) of the
    /// `SuspBone`'s model matrix (`0x470620`) with row 3 moved along row 1 by the axle's
    /// `SuspCmpLength`, row 3 + row 1·L per lane (`0x44E0FA`–`0x44E152`): the rotation through its
    /// quaternion, the translation (`+0xE0`) that point with w 0.
    pub transform: Transform,
    /// `+0x00`: the wheel's contact time; 0 from the ctor (`0x44E21B`). The spring `0x44E600` counts it
    /// down by dt to 0 and sets it to [`CAR_CONTACT_TIME`] 0.4 when the cast's [`CarActorWheel::hit_guid`] is
    /// above 0. [`CarActor::ground_slope`] (`0x44CC90`) takes the wheels whose value is above 0, `0x44A550`
    /// counts the wheels whose value equals 0.4.
    pub state_00: f32,
    /// `+0x04`: 1.0 from the ctor (`0x44E22F`); eased toward 1 at rate 0.9 while in contact, else counted
    /// down by dt to 0 (`0x44E7D3`, `0x44EA0C`). A factor of both tyre coefficients (`0x44F3FB`).
    pub ramp_04: f32,
    /// `+0x08`: the suspension's extension over [`CarActorWheel::cast_length`]: `SuspCmpLength` / the cast
    /// length from the ctor, 1 when that is not above 0 (`0x44E27C`–`0x44E2A6`); the spring's.
    pub extension: f32,
    /// `+0x0C`: the steering angle over [`CarActorWheel::steer_max_angle`] (`0x44FBE5`); 0 from the ctor.
    pub steer_share: f32,
    /// `+0x10`, `+0x14`: the tyre coefficients over [`CarActorWheel::grip`] (`0x44F4A3`, `0x44F4BE`); from the
    /// ctor `FrictionFwd` / grip and `FrictionSide` / grip, 0 when grip is not above 0.
    pub fwd_share: f32,
    /// `+0x14`.
    pub side_share: f32,
    /// `+0x18`: the reverse-turn blend `0x44F050` eases (`0x44F361`); 0 from the ctor.
    pub rev_blend: f32,
    /// `+0x1C`..`+0x24`: the ground normal under the wheel; (0, 1, 0) from the ctor (`0x44E1B2`–`0x44E1BC`).
    /// The cast `0x44E2C0` ([`CarActor::wheel_casts`]) writes it on a hit.
    pub normal: [f32; 3],
    /// `+0x28`..`+0x30`: the cast's hit point; 0 from the ctor.
    pub hit_point: [f32; 3],
    /// `+0x34`: the guid of the owner the cast hit (word `+0x10` of the hit's `0x2001` link's `+0x40`,
    /// `0x44E54C`), 0 for none (the ctor's, the cast's on a miss, and the spring's when it is not above 0).
    /// The spring tests it as a signed int (`cmp`/`jle`, `0x44E7CD`).
    pub hit_guid: u32,
    /// `+0x38`: the hit's surface, the record's two u16 (`0x40E240`, `0x44E53F`); 0xFFFF, 0xFFFF from the
    /// ctor (`0x44E1F2`–`0x44E209`).
    pub surface: [u16; 2],
    /// `+0x3C`: the record's byte `+0x28` (the surface's byte 4, 0 on every hit the cast records), stored as
    /// a word with the record's byte `+0x29` (`0x44E542`); 0 from the ctor. That second byte, the wheel's
    /// `+0x3D`, is a byte of `0x414530`'s stack the record's writers never write (the ctor's likewise a
    /// byte of its own stack, `0x44E204`): an undefined value (retail-defect catalog #56) that no read of
    /// the car code (`0x449000`–`0x451FFF`) takes; it is not held.
    pub surface_flag: u8,
    /// `+0x40`: link `+0x54` of the hit's `0x2001` link, its index in its owner's list (`0x44E555`); 0
    /// from the ctor.
    pub link_index: u32,
    /// `+0x48`..`+0x50`: the suspension's top, the wheel's transform taken into the world (the spring).
    pub hardpoint: [f32; 3],
    /// `+0x54`..`+0x5C`: the wheel's bottom along the body's down axis (the spring).
    pub contact: [f32; 3],
    /// `+0x60`..`+0x68`: the wheel's forward axis (the body's third column, turned by the steering on a
    /// steered wheel, `0x44F680`).
    pub forward: [f32; 3],
    /// `+0x6C`..`+0x74`: the wheel's side axis (the body's first column, turned likewise).
    pub side: [f32; 3],
    /// `+0x78`..`+0x80`: where the wheel's middle is shown, in the world (the exe keeps it in the body's space;
    /// [`CarActorWheel::shown`] takes it there); `0x44EB50`'s.
    pub shown_at: [f32; 3],
    /// `+0x84`: the steering angle shown (eased by min(5·dt, 1), `0x44FBD3`); 0 from the ctor.
    pub shown_steer: f32,
    /// `+0x88`: the wheel's turn (radians, within ±π), `0x44EB50`'s; 0 from the ctor.
    pub spin: f32,
    /// `+0x8C`: the extra turning speed (rad/s) of a driven wheel spinning on the spot, `0x44EB50`'s.
    pub wheelspin: f32,
    /// `+0xF0` − the actor's `+0x1F0` (`ExtraInvisibleSpringLength`, record `+0x10C`), which `0x44EB50` takes
    /// each frame: the spring's length that is shown.
    pub shown_travel: f32,
    /// `+0x90`: the steering angle (radians, `0x44F680`); 0 from the ctor.
    pub steer_angle: f32,
    /// `+0x94`, `+0x98`: the tyre's lengthwise and sideways coefficients (`0x44F050`); `FrictionFwd` and
    /// `FrictionSide` from the ctor (`0x44E249`, `0x44E251`).
    pub fwd_coef: f32,
    /// `+0x98`.
    pub side_coef: f32,
    /// `+0xF0`: the cast length, (`ExtraInvisibleSpringLength` + `SuspExpLength`) + `SuspCmpLength` (SSE,
    /// `0x44DFD9`–`0x44DFEB`).
    pub cast_length: f32,
    /// `+0xF4` `SuspStrength`.
    pub strength: f32,
    /// `+0xF8` `SuspDamp`.
    pub damp: f32,
    /// `+0xFC` `FrictionFwd`.
    pub friction_fwd: f32,
    /// `+0x100` `FrictionSide`.
    pub friction_side: f32,
    /// `+0x104`: the grip `0x44EAC0` (with `HiSpeedGrip`) gives (`0x44E166`).
    pub grip: f32,
    /// `+0x108` `Radius`.
    pub radius: f32,
    /// `+0x10C` `SteerMaxAngle` (record `+0x04`, `0x44E087`).
    pub steer_max_angle: f32,
    /// `+0x110` `EmergencyBrake`.
    pub emergency_brake: f32,
    /// `+0x114` `Brake`.
    pub brake: f32,
    /// `+0x118`: −1 from the ctor (`[0xDFDB5C]`, `0x44DF9E`); a value not below 0 replaces the braking
    /// coefficient (`0x44F1EC`). Its writer is not read.
    pub brake_override: f32,
    /// `+0x11C` `Rev180FrictionMulti`.
    pub rev180_friction: f32,
    /// `+0x120`: the wheel steers: its `Axle` is 0 (`sete`, `0x44DF79`).
    pub steers: bool,
}

/// The wheels of a car's actor as its pose takes them this frame ([`HavokGame::car_wheels`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ShownWheels(pub Vec<crate::pose::ShownWheel>);

impl CarActorWheel {
    /// `0x44EB50(wheel; dt, actor, the body's inverse matrix)`: where the wheel is shown and how far it has
    /// turned.
    /// - The position: from the top of the suspension toward the wheel's bottom, its length less `Radius`, at
    ///   least −0.1 `Radius` and at most [`CarActorWheel::shown_travel`] (not below 0).
    /// - With dt not 0 the turn: the body's speed at the wheel's bottom along the wheel's forward axis over
    ///   `Radius`, plus the spin on the spot, by dt, kept within ±π. The spin on the spot is a wheel's that does
    ///   not steer on a car whose owner's `+0x40` is set (`player`): toward sign · (throttle − brake) · 10 ×
    ///   min(2 · (1 − clamp(0.2 · |speed|)), 1), at least 25 × clamp(`donut_time` / 2), at [`car_lerp`]'s rate
    ///   0.9; 0 for any other.
    ///
    /// `f32` throughout, where the exe's length, clamps and wrap pass over x87 and a `floor` in double.
    fn show(&mut self, body: &mercs2_physics::hkp::Motion, (throttle, brake, donut_time): (f32, f32, f32), player: bool, dt: f32) {
        let down = Vec3::from(self.contact) - Vec3::from(self.hardpoint);
        let length = down.length();
        let dir = if length > 1e-4 { down / length } else { down };
        let reach = (length - self.radius).min(self.shown_travel.max(0.0)).max(-self.radius * 0.1);
        self.shown_at = (Vec3::from(self.hardpoint) + dir * reach).to_array();
        if dt == 0.0 {
            return;
        }
        let [x, y, z] = self.contact;
        let v = body.point_velocity([x, y, z, 0.0]);
        let speed = Vec3::from(self.forward).dot(Vec3::from_slice(&v[..3]));
        self.wheelspin = if !self.steers && player {
            let slow = ((1.0 - (speed.abs() * 0.2).clamp(0.0, 1.0)) * 2.0).min(1.0);
            let sign = if speed < 0.0 { -1.0 } else { 1.0 };
            let target = (sign * slow * (throttle - brake) * 10.0).max((donut_time * 0.5).clamp(0.0, 1.0) * 25.0);
            car_lerp(0.9, dt, self.wheelspin, target)
        } else {
            0.0
        };
        let turn = (speed / self.radius + self.wheelspin) * dt + self.spin;
        self.spin = turn - ((turn + std::f32::consts::PI) / std::f32::consts::TAU).floor() * std::f32::consts::TAU;
    }

    /// `0x6813D0`'s record of the wheel, its position taken into the model's space by the entity's transform `t`.
    /// A `Vis*Bone` word of 0 is the `SuspBone` (`0x44E096`–`0x44E0C0`).
    fn shown(&self, t: &mercs2_core::Transform) -> crate::pose::ShownWheel {
        let r = &self.record;
        let or = |bone: u32| if bone == 0 { r.susp_bone } else { bone };
        crate::pose::ShownWheel {
            position: (t.rotation.inverse() * (Vec3::from(self.shown_at) - t.translation)).to_array(),
            yaw: self.steers.then_some(-self.shown_steer),
            spin: self.spin,
            position_bone: or(r.vis_pos_bone),
            yaw_bone: or(r.vis_yaw_bone),
            spin_bone: or(r.vis_rot_bone),
        }
    }
}

/// The car actor's gearbox block (`+0x94`, 0xD8 bytes) as `0x44FC10` fills it from the record (the
/// actor ctor at `0x449A93`; the owner update's reload `0x449C70` calls it again, [`CarActor::reload`]), the
/// shift `0x44FDA0` and the torque `0x44FE20` keep it. Every float copy is an x87 `fld`/`fstp`.
///
/// `0x44FC10` writes neither [`CarGearbox::drive`] nor [`CarGearbox::torques`]: the actor's allocator
/// block keeps its old bytes there. Their readers (the drives) run `0x44FE20`, which writes both, first
/// (`0x44A79C`, `0x44AB79`), and they read no torque past the block's count, which is the actor's wheel
/// count: no read comes before a write, and the port starts them at 0.
#[derive(Clone, Debug, PartialEq)]
pub struct CarGearbox {
    /// `+0x00`: the clutch timer, `ClutchDelayTime` after each shift; the drives count it down by dt
    /// and drive only while it is below 0. 0 from `0x44FC10` (`0x44FD7C`).
    pub clutch: f32,
    /// `+0x04`: the gear, 0 reverse and 1..5 forward; 1 from `0x44FC10` (`0x44FD86`).
    pub gear: i32,
    /// `+0x08`: the engine's net torque signed by the gear's ratio (`0x45000A`).
    pub drive: f32,
    /// `+0x0C`: the engine's rpm (`0x44FE47`); `GearMinRPM` from `0x44FC10`.
    pub rpm: f32,
    /// `+0x10`: each wheel's drive torque, share × the gearbox's output (`0x44FFD9`); the first
    /// [`CarGearbox::count`] are written.
    pub torques: [f32; 16],
    /// `+0x50`: the wheel count (actor `+0x208`) when `0x44FC10` ran.
    pub count: u32,
    /// `+0x54`: reverse (−0.0 − `GearRatioReverse`, SSE) and `GearRatio1`..`5`.
    pub ratios: [f32; 6],
    /// `+0x6C` `GearUpshiftRPM`, `+0x70` `GearDownshiftRPM`.
    pub upshift_rpm: f32,
    /// `+0x70`.
    pub downshift_rpm: f32,
    /// `+0x74` `GearMinRPM`, `+0x78` `GearOptRPM`, `+0x7C` `GearMaxRPM`.
    pub min_rpm: f32,
    /// `+0x78`.
    pub opt_rpm: f32,
    /// `+0x7C`.
    pub max_rpm: f32,
    /// `+0x80` `GearSlipRPM`.
    pub slip_rpm: f32,
    /// `+0x84` `ClutchDelayTime`.
    pub clutch_delay: f32,
    /// `+0x88` `GearRatioPrimary`.
    pub primary: f32,
    /// `+0x8C`: each wheel's share of the torque: `RearToFrontTorqueDistrib` × 2 over the rear wheels,
    /// (1 − it) × 2 over the steered ones (SSE, `cvtsi2ss` of the count, `0x44FCAB`–`0x44FCD4`).
    pub shares: [f32; 16],
    /// `+0xCC` `EngineTorque`.
    pub engine_torque: f32,
    /// `+0xD0` `TorqueFactorAtMinRPM`, `+0xD4` `torqueFactorAtMaxRPM`.
    pub torque_factors: [f32; 2],
}

/// The function static of the tyre coefficients `0x44F050` (`[0x19C6148]`, guard bit 0 of
/// `[0x19C614C]`), one for the whole process: the share of each wheel's own coefficients kept against
/// the new ones. `None` until the first wheel in contact sets it, to 0.5 when the actor's brake is above
/// 0 and else 0.9 (`0x44F409`–`0x44F43B`); any wheel whose own sideways coefficient is above the new one
/// sets it to 0 for good (`0x44F44B`–`0x44F453`). Retail-defect catalog #54; the mid-mission capture
/// holds it at 0.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CarGripLatch {
    /// The static's value once its guard is set.
    pub value: Option<f32>,
}

/// The body of a car's action (`+0x260`) as the suspension drives it.
pub trait CarBody {
    /// The rigid body.
    fn body(&mut self) -> &mut mercs2_physics::hkp::RigidBody;
    /// The wake `0x8DDA50(body)`, which the suspension calls before each applyPointImpulse.
    fn wake(&mut self);
}

/// The entity `body` of `world` as a car action's body: the rigid body is the world's, and the wake
/// `0x8DDA50` is the world's activate ([`HavokWorld::activate`]: the exe's call, not the queued `0x8DDAC0`),
/// as the boat's body is (`mercs2_vehicle::boat_havok::WorldBoatBody`).
pub struct WorldCarBody<'a> {
    pub world: &'a mut HavokWorld,
    pub body: usize,
}

impl CarBody for WorldCarBody<'_> {
    fn body(&mut self) -> &mut mercs2_physics::hkp::RigidBody {
        &mut self.world.entities.bodies[self.body]
    }

    fn wake(&mut self) {
        self.world.activate(self.body);
    }
}

/// Owner `+0x70`..`+0x8C` as the owner base ctor `0x42F030` (which the car owner's ctor `0x436260` calls
/// first) writes them (`0x42F044`–`0x42F0AD`): `+0x74` = `[0xBEAA58]` −3.0, the others the `xorps` +0;
/// all 19 car owners of the mid-mission capture hold exactly these words. The phantom's box is the main
/// link's AABB plus these, word by word.
pub const CAR_PHANTOM_BOX_OFFSET: [u32; 8] = [0, 0xC040_0000, 0, 0, 0, 0, 0, 0];
/// The create arm's getAabb tolerance: `fldz` (`0x432828`).
const CAR_PHANTOM_CREATE_TOLERANCE: f32 = 0.0;
/// The box move's getAabb tolerance: `fld1` (`0x43296B`).
const CAR_PHANTOM_MOVE_TOLERANCE: f32 = 1.0;
/// The phantom's layer in its filter info (`or ecx, 0x1A`, `0x432911`).
const CAR_PHANTOM_LAYER: u32 = 0x1A;

/// The owner's main link (owner vtable `+0xF4` = `0x42C040`) as the phantom's create arm and box move
/// read it: its body's collidable shape (`[[link + 0x38] + 0x10]`) and the body's transform (`+0xE0`).
#[derive(Clone, Copy, Debug)]
pub struct CarMainLink<'a> {
    pub shape: &'a RootShape,
    pub transform: Transform,
}

/// The owner's main link, owner vtable `+0xF4` = `0x42C040`: with a link count (`+0x50`, signed) above 0,
/// the first link (`+0x54` set: the array `[[+0x4C]]`, else the inline `[+0x4C]`; either is link 0), else
/// none (`xor eax, eax`, `0x42C046`). `links` in the owner's link order.
pub fn car_main_link<T>(links: &[T]) -> Option<&T> {
    links.first()
}

/// The phantom's box from the main link `link` with getAabb tolerance `tolerance` (`0x432828`–`0x4328DB`,
/// `0x43296B`–`0x432A1A`): the body shape's getAabb (vtable `+0x1C`) at the body's transform, then each of
/// the eight words (min, then max, w lanes included) `addss` onto owner `+0x70`..`+0x8C` (`offset`; the
/// owner's word is the destination).
fn car_phantom_box(link: &CarMainLink, tolerance: f32, offset: &[f32; 8]) -> FloatAabb {
    use mercs2_physics::hkp::sse::add;
    let b = link.shape.get_aabb(&link.transform, tolerance);
    FloatAabb { min: std::array::from_fn(|k| add(offset[k], b.min[k])), max: std::array::from_fn(|k| add(offset[4 + k], b.max[k])) }
}

/// What the wheel casts and the box move read and write of the car's owner (vtable [`CAR_OWNER`]): its
/// guid (`+0x10`), the owner raycast's ignore key; its system group (`+0x16`, the first of the owner's
/// group slots, [`CarBuild::groups`]); the box offset `+0x70`..`+0x8C`; and its phantom (`+0x6C`, a
/// world [`AabbPhantom`] handle), `Some` exactly while `+0x68` is set.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CarRayOwner {
    pub guid: u32,
    pub group: u16,
    pub box_offset: [f32; 8],
    pub phantom: Option<usize>,
}

impl CarRayOwner {
    /// The owner as its base ctor `0x42F030` leaves these words: `+0x68` 0 (`0x42F07E`), no phantom, and
    /// [`CAR_PHANTOM_BOX_OFFSET`].
    pub fn new(guid: u32, group: u16) -> CarRayOwner {
        CarRayOwner { guid, group, box_offset: CAR_PHANTOM_BOX_OFFSET.map(f32::from_bits), phantom: None }
    }

    /// The phantom toggle `0x4327D0(esi = owner; on)` as the owner raycast calls it (`push 1`, `0x432A45`):
    /// with the phantom on (`+0x68` equal to the argument, `0x4327E3`) it returns its handle at once. Else
    /// the create arm `0x43281C`: the box at tolerance 0 ([`car_phantom_box`]); a 0xD0-byte phantom
    /// (`0x88CB70`), its ctor `0x8DEEA0(box, 0)` ([`AabbPhantom::new`]); the owner's `+0x6C`; its filter
    /// info `+0x2C` = owner `+0x16` << 16 | 0x1A (`0x432907`–`0x432914`); addPhantom `0x8D7760` (which,
    /// with the world locked, queues the add); `+0x68` = 1. `listener` takes the add's pair reports.
    ///
    /// The create arm reads through the link the vtable call returns with no null test (`mov eax,
    /// [eax+0x38]`, `0x43282A`): an owner without a link is a retail read of address 0x38, a hard error
    /// here (retail-defect catalog #73).
    pub fn phantom_on(&mut self, world: &mut HavokWorld, main_link: Option<CarMainLink>, listener: &mut dyn EntityListener) -> Result<usize, String> {
        if let Some(p) = self.phantom {
            return Ok(p);
        }
        let link = main_link.ok_or_else(|| {
            format!("car 0x{:08X}: the phantom toggle's create arm 0x43281C reads the main link's body at 0x43282A with no link (owner vtable +0xF4 = 0x42C040 answered null): a retail read of address 0x38 (retail-defect catalog #73)", self.guid)
        })?;
        let aabb = car_phantom_box(&link, CAR_PHANTOM_CREATE_TOLERANCE, &self.box_offset);
        let p = world.create_aabb_phantom(AabbPhantom::new(&aabb, 0));
        self.phantom = Some(p);
        world.set_phantom_filter_info(p, (u32::from(self.group) << 16) | CAR_PHANTOM_LAYER);
        world.add_phantom(p, listener);
        Ok(p)
    }

    /// The phantom toggle `0x4327D0(esi = owner; 0)`, as the owner teardown `0x42F340` calls it (`push 0`,
    /// `0x42F3F8`–`0x42F3FC`, after the links' loop): with the phantom off (`+0x68` equal to the argument,
    /// `0x4327E3`) nothing. Else removePhantom `0x8D66D0` on the world `[[0x117504C] + 0x23C]` (which drops
    /// the world's reference; with the world locked it queues the removal), removeReference `0x8DC750` (the
    /// maker's: at 0 the phantom is deleted), `+0x6C` = 0 and `+0x68` = 0 (`0x4327ED`–`0x432811`).
    /// `listener` takes the removal's pair reports.
    pub fn phantom_off(&mut self, world: &mut HavokWorld, listener: &mut dyn EntityListener) {
        let Some(p) = self.phantom.take() else {
            return;
        };
        world.remove_phantom(p, listener);
        world.release_phantom(p);
    }

    /// The box move `0x432940(esi = owner)` (the owner update's last call, [`CarBuild::owner_update`]):
    /// nothing with `+0x68` clear (`0x43294E`) or without a main link (`0x432962`); else the box at
    /// tolerance 1.0 ([`car_phantom_box`]) to the phantom's setAabb `0x8DE700`
    /// ([`HavokWorld::set_aabb_phantom_aabb`], with `listener` taking its pair reports).
    pub fn move_phantom(&self, world: &mut HavokWorld, main_link: Option<CarMainLink>, listener: &mut dyn EntityListener) {
        let (Some(p), Some(link)) = (self.phantom, main_link) else {
            return;
        };
        let aabb = car_phantom_box(&link, CAR_PHANTOM_MOVE_TOLERANCE, &self.box_offset);
        world.set_aabb_phantom_aabb(p, &aabb, listener);
    }
}

/// The world as the owner raycast reaches it: the Havok world that holds the owner's phantom (and the
/// listener of the pair reports its add makes), the castRay `0x8DE750` of a phantom there, and what the
/// wheel cast `0x44E2C0` and its record `0x414530` read of the root collidable a ray hits: its `0x2001`
/// link's owner's guid (`[link + 0x40] + 0x10`, `None` for a root without a link, which the game
/// collector `0x412D70` refuses), the link's `+0x54` (its index in its owner's list) and its shape (the
/// surface `0x40E240`). The cast and the three reads take the world shared: the cast reads the phantom's
/// overlap array and its members while the collector asks for the roots' links and shapes.
pub trait CarRayWorld<H> {
    fn havok(&mut self) -> (&mut HavokWorld, &mut dyn EntityListener);
    fn cast_ray(&self, phantom: usize, input: &mercs2_physics::hkp::raycast::WorldRayCastInput, collector: &mut dyn mercs2_physics::hkp::raycast::WorldRayHitCollector<H>) -> Result<(), String>;
    fn owner_of(&self, root: H) -> Option<u32>;
    fn link_index(&self, root: H) -> Result<u32, String>;
    fn shape(&self, root: H) -> Result<&RootShape, String>;
}

/// The game's [`CarRayWorld`]: the world's AABB phantom cast ([`WorldAabbPhantomCast`]: `0x8DE750` over
/// the phantom's overlap array `+0xC0`, each member as the world holds it), the game's links as the
/// listener and as the roots' links ([`Links::get_handle`], [`Links::link_index`]), and each root's
/// collidable shape as the world holds it ([`HavokWorld::collidable`]).
pub struct CarRayHavok<'a> {
    pub world: &'a mut HavokWorld,
    pub links: &'a mut Links,
}

impl CarRayWorld<BroadphaseHandle> for CarRayHavok<'_> {
    fn havok(&mut self) -> (&mut HavokWorld, &mut dyn EntityListener) {
        (&mut *self.world, &mut *self.links)
    }
    fn cast_ray(&self, phantom: usize, input: &mercs2_physics::hkp::raycast::WorldRayCastInput, collector: &mut dyn mercs2_physics::hkp::raycast::WorldRayHitCollector<BroadphaseHandle>) -> Result<(), String> {
        WorldAabbPhantomCast { world: &*self.world, phantom }.cast_ray(input, collector)
    }
    fn owner_of(&self, root: BroadphaseHandle) -> Option<u32> {
        self.links.get_handle(root).map(|l| l.owner.guid)
    }
    fn link_index(&self, root: BroadphaseHandle) -> Result<u32, String> {
        self.links.link_index(root)
    }
    fn shape(&self, root: BroadphaseHandle) -> Result<&RootShape, String> {
        self.world.collidable(root).shape.ok_or_else(|| format!("the wheel cast's hit root {root:?} has no shape"))
    }
}

/// The castRay of phantom `phantom` of `world`, as the owner raycast hands it to the game ray.
struct CarPhantomCast<'a, H> {
    world: &'a dyn CarRayWorld<H>,
    phantom: usize,
}

impl<H> PhantomRayCast<H> for CarPhantomCast<'_, H> {
    fn cast_ray(&mut self, input: &mercs2_physics::hkp::raycast::WorldRayCastInput, collector: &mut dyn mercs2_physics::hkp::raycast::WorldRayHitCollector<H>) -> Result<(), String> {
        self.world.cast_ray(self.phantom, input, collector)
    }
}

/// The world as the wheel casts see it: the car's owner, its main link (for the phantom's create arm),
/// and the world of its phantom with the hit roots' links.
pub struct CarRays<'a, H> {
    pub owner: &'a mut CarRayOwner,
    pub main_link: Option<CarMainLink<'a>>,
    pub world: &'a mut dyn CarRayWorld<H>,
}

/// The filter info the forward cast `0x44CE10` hands the game shape cast (`mov edi, 0x364D8`, `0x44D0FF`).
pub const CAR_FORWARD_CAST_FILTER: u32 = 0x364D8;
/// `f32 [0xB9C174]` = 10.0: the least speed across the body's up axis at which the forward cast casts
/// (`0x44CF07`).
const CAR_FORWARD_CAST_SPEED: u32 = 0x4120_0000;
/// `f32 [0xB9854C]` = 0.2: the forward cast's length beyond the body's half length (`0x44CFA7`).
const CAR_FORWARD_CAST_MARGIN: u32 = 0x3E4C_CCCD;

/// What the forward cast `0x44CE10` hands the game shape cast `0x414CD0` (`0x44D109`–`0x44D133`): an
/// `hkpSphereShape` (`0x8A92B0`: vtable `0xB56F9C`, type 2) of radius `radius` moved from `start` (the start
/// block: the point, w the dword 1, the quaternion (0, 0, 0, 1)) to `end` (EDX), with the filter info
/// `filter` ([`CAR_FORWARD_CAST_FILTER`]). The other words are fixed (gated, `gate/car_forward_cast.py`): the
/// manager `[0x117504C]`, four zero arguments (the last the any-hit byte), and the EAX block {0, −FLT_MAX,
/// FLT_MAX, the three globals `0x11766F0`..`0x11766F8` (0 in every capture read), flags byte 0} (`0x44D02C`–`0x44D0FB`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CarForwardCastQuery {
    pub radius: f32,
    pub start: [f32; 3],
    pub end: [f32; 3],
    pub filter: u32,
}

/// The owner of the `0x2001` link a forward-cast hit's record names (`+0x18`, its owner `[link + 0x40]`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CarForwardHitLink {
    /// The record's link is 0 (`0x44D1E9`).
    None,
    /// The link's owner is 0 (`0x44D1F4`).
    Ownerless,
    /// The link, with its owner, as the owner's calls read it.
    Owner(CarStruckLink),
}

/// A struck `0x2001` link as the owner's vtable `+0xB0` / `+0xB4` (`0x433770` / `0x433820`) read it: `[link +
/// 0x40]` the owner, `link + 0x54` its index in its owner's list, `link + 0x60` its serial ([`Links::serial`]), and
/// whether `link + 0x38` (the struck body) holds an entry of [`PROPERTY_CRASH_ENERGY`] / [`PROPERTY_CRASH_MASS`]
/// (`0x407660` → SecuROM slot `[0x245DBC8]` → `0x40E910`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CarStruckLink {
    pub owner: LinkOwner,
    pub index: u32,
    pub serial: u32,
    pub has_2003: bool,
    pub has_2007: bool,
}

/// The capacity of the owner message queue `0x1235E80` (`cmp eax, 0x80` at `0x42BF1E`): the post `0x42BEF0`
/// drops a message that finds it full (`jge 0x42BF74`).
pub const OWNER_MESSAGE_CAPACITY: usize = 0x80;

/// A 16-byte message of the owner message queue `0x1235E80` (count `[0x1235E58]`), which the post `0x42BEF0`
/// copies in (`0x42BF25`–`0x42BF3A`) and the pump's arm `0x405538` reads out (`0x406AD0`) for the owner's vtable
/// `+0xE4` ([`HavokGame::owner_message`]). Its subscriber mask `[0x1235E5C]` is 1 in both captures: one reader,
/// the pump's (`0x406BE0`, called once, at `0x404919`; no data word holds its address), so the queue is read in
/// post order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OwnerMessage {
    /// `+0x00`: what `0x433530` does with it (0: take a property off the link's body).
    pub kind: u32,
    /// `+0x04`: the owner's guid (owner `+0x10`).
    pub guid: u32,
    /// `+0x08`: the link's serial (`link + 0x60`).
    pub serial: u32,
    /// `+0x0C`: the property key.
    pub key: u32,
}

/// The owner's vtable `+0xB0`, `0x433770(ecx = owner; dt, link, rec24, rec28, 0, {0xEEEEFFFF, 0})` (`ret 0x1C`;
/// all 15 owner vtables hold it, `ws-vehicles30/vt_e4.txt`), as the car's forward cast calls it on the struck
/// link: nothing for a null link or a link without an object (`+0x38`, `0x433787` / `0x433792`; neither reaches
/// here: every port link has its body); else, for [`PROPERTY_CRASH_ENERGY`] then [`PROPERTY_CRASH_MASS`], when the
/// object holds an entry of the key, the message {0, the owner's guid, the link's serial, the key} through
/// `0x42BEF0` (`0x4337AA`–`0x4337CC`, `0x4337EB`–`0x43380D`: the two posts build the same four words; Ghidra's
/// decompile of the second is wrong). Gated: `gate/car_owner_strike.py` on the mid-mission capture.
pub fn owner_crash_messages(link: &CarStruckLink) -> Vec<OwnerMessage> {
    [(PROPERTY_CRASH_ENERGY, link.has_2003), (PROPERTY_CRASH_MASS, link.has_2007)]
        .into_iter()
        .filter(|&(_, has)| has)
        .map(|(key, _)| OwnerMessage { kind: 0, guid: link.owner.guid, serial: link.serial, key })
        .collect()
}

/// `f32 [0xBEAF40]` = 1000000.0: the amount the owner's `+0xB4` puts in its damage message (`0x43384D`).
const CRUSH_DAMAGE: u32 = 0x4974_2400;
/// The shape cast record's `+0x24` (`0x414610`: the words 0xFFFF, 0xEEEE at `0x414634`–`0x41463B`), which the
/// forward cast passes the owner's calls (`0x44D1FA`) and `+0xB4` copies to its message's `+0x10`.
const CAST_RECORD_24: u32 = 0xEEEE_FFFF;
/// The message the owner's `+0xB4` builds and posts ([`crate::combat::damage::DamageMessage`]): [`CRUSH_DAMAGE`] on the
/// struck link, [`CAST_RECORD_24`] and 0 for the cast record's words, no instigator, class 0.
pub use crate::combat::damage::DamageMessage;

/// The vector `[0x11766F0]`..`[0x11766F8]` the owner's `+0xB4` hands `0x407B20` twice (0 in both captures).
pub const ZERO_VECTOR_11766F0: [f32; 3] = [0.0; 3];

/// The owner's vtable `+0xB4`, `0x433820(ecx = owner; the same words as +0xB0)` (`ret 0x1C`; all 15 owner vtables):
/// nothing when `0x5857E0(0x17BC098, owner + 0x10)` answers a `PhysicsPropertyUncrushable` row (`0x43383C`) or
/// owner `+0x15` is set (`0x433843`); else the [`DamageMessage`] for the struck link. An owner whose Uncrushable
/// answer the port does not hold (a human's phantom link) is an error. Gated: `gate/car_owner_strike.py`.
pub fn owner_damage_message(link: &CarStruckLink) -> Result<Option<DamageMessage>, String> {
    let uncrushable = link.owner.uncrushable.ok_or_else(|| format!("the owner's +0xB4 (0x433820) asks owner 0x{:08X}'s PhysicsPropertyUncrushable row, which the port does not hold for its class", link.owner.guid))?;
    if uncrushable || link.owner.flag_15 {
        return Ok(None);
    }
    Ok(Some(DamageMessage {
        guid: link.owner.guid,
        word_04: 0,
        amount: f32::from_bits(CRUSH_DAMAGE),
        link_index: link.index,
        record_24: CAST_RECORD_24,
        record_28: 0,
        words_18: [0; 3],
        vector_24: ZERO_VECTOR_11766F0,
        vector_30: ZERO_VECTOR_11766F0,
        bits: 1,
    }))
}

/// The kind-0 arm of the owner's vtable `+0xE4`, `0x433530(ecx = owner; message)` (`ret 4`; all 15 owner
/// vtables), on the body of the link the message's serial names (`0x43365C`–`0x43367F`): with an entry of the
/// message's key there (`0x407660`), removeProperty `0x8DC800` takes it out.
pub fn owner_message_take_property(message: &OwnerMessage, body: &mut mercs2_physics::hkp::RigidBody) {
    if body.has_property(message.key) {
        body.remove_property(message.key);
    }
}

/// A hit of the game shape cast as the forward cast reads its record (`0x414610`'s: `+0x18` the link,
/// `+0x20` the object, `+0x24` the dword `0xEEEEFFFF`, `+0x28` a word): the low dwords of the hit object's
/// properties `0x2003` and `0x2007` as `0x407BC0` answers them (the first entry of the key in the object's
/// array `+0x74` (count `+0x78`), else 0), as floats, and the link with its owner. The record's `+0x24` / `+0x28`
/// go only to the owner's calls, which take them as constants ([`DamageMessage::record_24`],
/// [`DamageMessage::record_28`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CarForwardHit {
    pub property_2003: f32,
    pub property_2007: f32,
    pub link: CarForwardHitLink,
}

/// Where the forward cast [`CarActor::forward_cast`] returned: below the speed (`0x44CF14`), a miss (`0x44D13A`),
/// the `0x2003` property not above 0 (`0x44D16D`), the energy below it (`0x44D1B1`), the mass not above the
/// `0x2007` property (`0x44D1DA`), no link (`0x44D1E9`), an ownerless link (`0x44D1F4`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CarForwardExit {
    Slow,
    Miss,
    Property2003,
    Energy,
    Mass,
    NoLink,
    NoOwner,
    /// The struck link, whose owner's `+0xB0` / `+0xB4` the cast calls (`0x44D201`–`0x44D279`).
    Struck(CarStruckLink),
}

/// The game shape cast `0x414CD0` as the forward cast calls it: `Ok(None)` for a miss (record `+0x20` 0),
/// `Ok(Some)` for a hit.
pub trait CarForwardCast {
    fn cast(&mut self, query: &CarForwardCastQuery) -> Result<Option<CarForwardHit>, String>;
}

/// The game's [`CarForwardCast`]: the world shape cast [`WorldShapeCasts`] (`0x414CD0` → `0x415390` → `0x4150E0` →
/// `hkpWorldLinearCaster::linearCast` `0x416810` → the agents' linearCast through `0x8BF1B0` → the collector
/// `0x412EC0` and the record `0x414610`) over `world` and the game's `links`, with the arguments `0x44CE10` passes
/// (`0x44D02C`–`0x44D133`): the sphere of the query's radius from its start, the quaternion (0, 0, 0, 1), to its end,
/// the query's filter info, no ignore keys and the any-hit byte 0 (the closest hit). A hit's record names the
/// struck rigid body (`ShapeCastHit::body`, the record's `+0x20`), whose properties `0x2003` / `0x2007` are read
/// as `0x407BC0` answers them (the first entry of the key, else 0; the low dword as an f32), and the owner of its
/// `0x2001` link (`+0x18`): owner guid 0 is [`CarForwardHitLink::Ownerless`]. A hit root without its link is
/// already the seam's error (`0x412F1C`, retail-defect catalog #80), so [`CarForwardHitLink::None`] never comes
/// from here. A struck phantom is an error: `0x407BC0` would read the phantom's properties, which the port's
/// phantoms do not hold.
pub struct WorldForwardCast<'a> {
    pub world: &'a HavokWorld,
    pub links: &'a Links,
}

impl CarForwardCast for WorldForwardCast<'_> {
    fn cast(&mut self, query: &CarForwardCastQuery) -> Result<Option<CarForwardHit>, String> {
        let cast = WorldShapeCast {
            shape: CastShape::Sphere { radius: query.radius },
            position: Vec3::from(query.start),
            rotation: [0.0, 0.0, 0.0, 1.0],
            end: Vec3::from(query.end),
            layer_mask: query.filter,
            ignore: &[],
            any_hit: false,
        };
        let Some(hit) = (WorldShapeCasts { world: self.world, links: self.links }).shape_cast(&cast)? else {
            return Ok(None);
        };
        let body = hit.body.ok_or_else(|| {
            format!("the car's forward cast 0x44CE10 hit a phantom of owner 0x{:08X}: 0x407BC0 reads its properties 0x2003 / 0x2007, which the port's phantoms do not hold", hit.owner_guid)
        })?;
        let b = &self.world.entities.bodies[body];
        let property = |key: u32| f32::from_bits(b.property(key) as u32);
        let link = if hit.owner_guid == 0 {
            CarForwardHitLink::Ownerless
        } else {
            let handle = BroadphaseHandle::Entity(body);
            let owner = self.links.get(body).ok_or_else(|| format!("the car's forward cast 0x44CE10 hit entity {body}, which has no game link"))?.owner;
            CarForwardHitLink::Owner(CarStruckLink {
                owner,
                index: self.links.link_index(handle)?,
                serial: self.links.serial(handle)?,
                has_2003: b.has_property(PROPERTY_CRASH_ENERGY),
                has_2007: b.has_property(PROPERTY_CRASH_MASS),
            })
        };
        Ok(Some(CarForwardHit { property_2003: property(PROPERTY_CRASH_ENERGY), property_2007: property(PROPERTY_CRASH_MASS), link }))
    }
}

/// One axle's sums of the suspension `0x449DC0` (0x34 bytes on its stack, `[esp+0x40]` and
/// `[esp+0x74]`; `0x44F4E0` adds each wheel): index 0 the steered wheels, 1 the others.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct CarAxle {
    /// `+0x00`: the wheels' sway points.
    point: [f32; 3],
    /// `+0x0C`: their forward axes.
    forward: [f32; 3],
    /// `+0x18`: their side axes.
    side: [f32; 3],
    /// `+0x24`, `+0x28`: the lengthwise and sideways coefficients of those in contact.
    coef: [f32; 2],
    /// `+0x2C`.
    count: i32,
}

/// The car's contact listener (0x20 bytes, vtables `0xBAA338` and `0xBAA34C`), which the actor ctor
/// builds and adds to its body as a contact listener (`0x8DD9E0`) and an entity listener (`0x8DDDD0`)
/// (`0x449B04`–`0x449B6F`): `+0x8` 0, `+0xC` and `+0x10` the body, `+0x18` [`CarContactListener::pit_attack`],
/// `+0x1C` 0. Its contact slots are added [`CarContactListener::point_added`] (`0x448FE0`) and removed
/// [`CarContactListener::point_removed`] (`0x449120`); confirmed and process are `0x848E30` (`ret 4`).
#[derive(Clone, Debug, PartialEq)]
pub struct CarContactListener {
    /// `+0x14`: the owner's `+0x40` (vtable `+0x30` = `0x42C090`) as applyAction stores it after the
    /// frame and its parts (`0x44DE03`, `0x44DE38`). The ctor does not write it, so a point added before
    /// the actor's first applyAction reads the allocator block's old byte (`0x84DCE0` pops a free-list
    /// block without clearing it): an undefined read (retail-defect catalog #48); the port starts it at 0.
    /// The owner's `+0x40` is set through vtable `+0x2C` (`0x42C0A0`) by its link event slot `0x433430`
    /// ([`car_link_event`]; stored here by [`CarActor::apply_action`]).
    pub owner_flag_40: bool,
    /// `+0x18`: the record's `PitAttack` (`+0x17C`).
    pub pit_attack: f32,
    /// `+0x1C`: added points less removed ones.
    pub points: i32,
}

/// The other body of a new contact point as the added slot `0x448FE0` reads it: each event body walked
/// to its root (`+0xC`), whose broadphase type byte (`+0x18`) 1 gives its entity (`+0x10`, signed); the
/// other is the event's A unless A is the listener's body (`0x44903D`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CarContactPartner {
    /// A root whose type byte is not 1: the slot then reads `+0xD8` of a null entity (`0x449044`).
    NotAnEntity,
    /// An entity, with its motion's type (`+0xD8`) and its `0x2001` link.
    Entity { motion_type: u8, link: CarPartnerLink },
}

/// The partner entity's `0x2001` link as the added slot reads it (`0x407BC0`, then the link's owner `+0x40` and
/// its class, vtable `+0xE0`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CarPartnerLink {
    /// No `0x2001` property (`0x449067`).
    None,
    /// A link whose owner is 0 (`0x44906F`).
    Ownerless,
    /// A car owner (class 2).
    Car(CarPartnerCar),
    /// An owner of any other class.
    Other,
}

/// What the pit test `0x4491F0` reads of a car partner: its owner's guid (`+0x10`) and `+0x40` (vtable `+0x30`
/// = `0x42C090`), its actor's `+0x214` (`PitDefence`, record `+0x180`, the ctor's `0x4497BE`; `None` without an
/// actor, which the test takes as `[0xDFDB5C]` −1), and its body's linear velocity (`+0x1A0`) and translation
/// (`+0x110`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CarPartnerCar {
    pub guid: u32,
    pub owner_flag_40: bool,
    pub pit_defence: Option<f32>,
    pub velocity: [f32; 4],
    pub translation: [f32; 4],
}

/// The message hash of the pit record (`0x44937E`), which the car owner's message slot `0x437710` answers.
pub const CAR_PIT_MESSAGE: u32 = 0x39D4_2118;
/// `f32 [0xBEAF38]` = 30.8642: the listener body's squared speed above which the pit test goes on (`0x44929C`).
const CAR_PIT_SPEED_SQUARED: u32 = 0x41F6_E9E2;

/// The 0x14-byte record the pit test hands the queue `0x450020` (`0x44937A`–`0x44938C`): the partner owner's
/// guid, [`CAR_PIT_MESSAGE`], and the contact point less the partner body's translation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CarPitRecord {
    pub guid: u32,
    pub hash: u32,
    pub offset: [f32; 3],
}

/// The car arm the added slot took with the owner's `+0x40` set.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CarContactArm {
    /// None: `+0x14` clear, a fixed or keyframed partner, or no link.
    None,
    /// `0x449130`: the caller adds the mass changer ([`CarContactListener::mass_changer`]) to the event's constraint.
    MassChanger,
    /// `0x4491F0`: the pit test, with the record it pushes (`0x450020`), if any.
    Pit(Option<CarPitRecord>),
}

impl CarContactListener {
    /// The added slot `0x448FE0` on a new point of the listener's body, whose linear velocity is
    /// `velocity` (`+0x1A0`), against `partner`, at the contact point `point` (the event's `+0x10`, its
    /// position), with the point's restitution byte (the event's properties `+0x18`, byte `+0xD`):
    ///
    /// 1. With [`CarContactListener::owner_flag_40`] set: a partner that is no entity is the null read at
    ///    `0x449044`, a retail crash: an error. A fixed or keyframed partner (motion type 7 or 6,
    ///    `0x44904A`/`0x44904E`) is let be, so is a partner without a `0x2001` link (`0x407BC0`). A link whose
    ///    owner is a car (vtable `+0xE0` = 2) goes to the pit test [`CarContactListener::pit_test`] (`0x4491F0`);
    ///    an ownerless link or any other owner to `0x449130` (the mass changer, which the caller adds:
    ///    [`CarContactArm::MassChanger`]).
    /// 2. The body's speed √((x² + y²) + z²) (SSE squares and sums, the root `0x401740` at 53 bits) above
    ///    5 m/s ([`CAR_CONTACT_SPEED`], `fcomip`/`jbe`) sets the restitution byte to `fistp(0.0)` = 0
    ///    (`0x4490EF`–`0x44910A`).
    /// 3. `+0x1C` += 1 (`0x44910D`).
    pub fn point_added(&mut self, velocity: [f32; 4], partner: CarContactPartner, point: [f32; 4], restitution: &mut u8) -> Result<CarContactArm, String> {
        use mercs2_physics::hkp::motion::{MOTION_FIXED, MOTION_KEYFRAMED};
        use mercs2_physics::hkp::sse;
        let mut arm = CarContactArm::None;
        if self.owner_flag_40 {
            match partner {
                CarContactPartner::NotAnEntity => {
                    return Err("the car's contact listener 0x448FE0 reads the motion type of a partner that is no entity (a null read at 0x449044, a retail crash)".into());
                }
                CarContactPartner::Entity { motion_type, .. } if motion_type == MOTION_FIXED || motion_type == MOTION_KEYFRAMED => {}
                CarContactPartner::Entity { link, .. } => {
                    arm = match link {
                        CarPartnerLink::None => CarContactArm::None,
                        CarPartnerLink::Ownerless | CarPartnerLink::Other => CarContactArm::MassChanger,
                        CarPartnerLink::Car(car) => CarContactArm::Pit(self.pit_test(velocity, &car, point)),
                    };
                }
            }
        }
        let [x, y, z, _] = velocity;
        let s = sse::add(sse::add(sse::mul(x, x), sse::mul(y, y)), sse::mul(z, z));
        if f64::from(s).sqrt() > f64::from(f32::from_bits(CAR_CONTACT_SPEED)) {
            *restitution = 0;
        }
        self.points = self.points.wrapping_add(1);
        Ok(arm)
    }

    /// The pit test `0x4491F0(eax = the partner's owner; listener, event)` on the listener's body velocity `v`, a
    /// car partner `partner` and the contact point `point`, SSE in the listing's operand order (the owner's class
    /// is asked again, `0x449212`, and is a car here):
    ///
    /// 1. Nothing with the partner owner's `+0x40` set (`0x449223`), [`CarContactListener::pit_attack`] a below 0 or
    ///    the partner's [`CarPartnerCar::pit_defence`] k (−1 without an actor) below 0 (`comiss`/`jb`, a NaN
    ///    included), or the squared speed (v.z² + v.y²) + v.x² not above [`CAR_PIT_SPEED_SQUARED`] (`jbe`).
    /// 2. r = v·a − p·k per lane with p the partner's velocity (y and z as v·a, x as a·v.x); nothing unless
    ///    (r.z·v.z + r.y·v.y) + r.x·v.x is above 1e-4 ([`CAR_SMALL`], `jbe`).
    /// 3. The record {the partner's guid, [`CAR_PIT_MESSAGE`], point − the partner's translation} to the queue.
    pub fn pit_test(&self, v: [f32; 4], partner: &CarPartnerCar, point: [f32; 4]) -> Option<CarPitRecord> {
        use mercs2_physics::hkp::sse::{add, mul, sub};
        if partner.owner_flag_40 {
            return None;
        }
        use std::cmp::Ordering::{Equal, Greater};
        let k = partner.pit_defence.unwrap_or(f32::from_bits(MINUS_ONE));
        let a = self.pit_attack;
        let not_below_zero = |x: f32| matches!(x.partial_cmp(&0.0), Some(Greater | Equal));
        if !not_below_zero(a) || !not_below_zero(k) {
            return None;
        }
        let [x, y, z, _] = v;
        if add(add(mul(z, z), mul(y, y)), mul(x, x)).partial_cmp(&f32::from_bits(CAR_PIT_SPEED_SQUARED)) != Some(Greater) {
            return None;
        }
        let p = partner.velocity;
        let (pz, px, py) = (mul(p[2], k), mul(p[0], k), mul(p[1], k));
        let r = [sub(mul(a, x), px), sub(mul(y, a), py), sub(mul(z, a), pz)];
        if add(add(mul(r[2], z), mul(r[1], y)), mul(r[0], x)).partial_cmp(&f32::from_bits(CAR_SMALL)) != Some(Greater) {
            return None;
        }
        let t = partner.translation;
        Some(CarPitRecord { guid: partner.guid, hash: CAR_PIT_MESSAGE, offset: [sub(point[0], t[0]), sub(point[1], t[1]), sub(point[2], t[2])] })
    }

    /// The removed slot `0x449120`: `+0x1C` −= 1.
    pub fn point_removed(&mut self) {
        self.points = self.points.wrapping_sub(1);
    }

    /// `0x449130(listener, event)`, the added slot's arm for a partner whose link owner is no car: the event's
    /// manager (`+0x24`, vtable `+0x40` → its instance) already holding a mass changer (`0x8E0EC0` with 0x18) is
    /// left as it is (its factors are never updated); otherwise a new one (type 0x18, size 0x30, from the thread
    /// memory, `0x449161`–`0x449193`) takes 1.0 (`[0xB9B664]`) for the instance's entity A and 2.0 (`[0xB92874]`)
    /// for B when A is the listener's body (its `+0x10`, `body` here, `0x4491A1`), else 2.0 for A and 1.0 for B
    /// (so the partner's inverse mass and inertia are doubled), and is added through `0x8E0F20` with the event's
    /// owner (`+0x2C` → `+4`). The allocation's null arm (`0x44919B`, a write through null when the thread memory
    /// is exhausted) has no counterpart.
    pub fn mass_changer(body: usize, constraint: &mut mercs2_physics::hkp::ConstraintAccess<'_>) {
        use mercs2_physics::hkp::ConstraintModifier;
        if constraint.find_modifier(ConstraintModifier::MASS_CHANGER).is_some() {
            return;
        }
        let (one, two) = (f32::from_bits(CAR_MASS_CHANGER_OWN), f32::from_bits(CAR_MASS_CHANGER_PARTNER));
        let (factor_a, factor_b) = if constraint.body_a == body { (one, two) } else { (two, one) };
        constraint.add_modifier(ConstraintModifier::MassChanger { factor_a, factor_b });
    }
}

/// `[0xB9B664]` = 1.0: the mass changer's factor on the car's own side (`0x4491A4`).
const CAR_MASS_CHANGER_OWN: u32 = 0x3F80_0000;
/// `[0xB92874]` = 2.0: the mass changer's factor on the partner's side (`0x4491B3`).
const CAR_MASS_CHANGER_PARTNER: u32 = 0x4000_0000;

impl CarActor {
    /// The actor's "may the body sleep" answer, vtable slot `+0x20` (`0xBAA380` = `0x449440`): no while
    /// `[0xB9B664]` 1.0 is above [`CarActor::age`] (`comiss`/`jbe`, so a NaN age answers yes). A command whose
    /// value counts resets the age (`0x437359`–`0x437368`), which keeps the body awake for a second.
    pub fn may_sleep(&self) -> bool {
        ONE.partial_cmp(&self.age) != Some(std::cmp::Ordering::Greater)
    }

    /// The pit message `0x44D3B0(ecx = the record's offset, edx = actor)`, which the car owner's message slot
    /// `0x437710` (vtable [`CAR_OWNER`] `+0xEC`) calls for a [`CAR_PIT_MESSAGE`] record when the owner has an
    /// actor: [`CarActor::moving_forward`] = whether (o.z·c.z + o.y·c.y) + o.x·c.x (SSE) is above 0 (`comiss`/`jbe`,
    /// a NaN gives 0) with o the record's offset and c the body's third rotation column (`+0x100`), and
    /// [`CarActor::timer`] = [`CarActor::pit_blend_span`].
    pub fn pit_message(&mut self, body: &mercs2_physics::hkp::RigidBody, offset: [f32; 3]) {
        use mercs2_physics::hkp::sse::{add, mul};
        let c = body.motion.rotation[2];
        let d = add(add(mul(offset[2], c[2]), mul(offset[1], c[1])), mul(offset[0], c[0]));
        self.moving_forward = u8::from(d > 0.0);
        self.timer = self.pit_blend_span;
    }

    /// The owner's reload `0x449C70(eax = actor, ecx = record)` (from [`CarBuild::owner_update`]), every copy an x87
    /// `fld`/`fstp`:
    /// - `+0x1B4` `HiSpeedGrip`, `+0x180` `MaxSpeed`, `+0x184` `ReverseMaxSpeed`, `+0x188` `SteerSpeed`, `+0x190`
    ///   `HighSpeedSteerLoss` (unclamped, unlike the ctor's), `+0x1A4` `SteerMaxAngle` (unconverted, unlike the
    ///   ctor's), `+0x18C` `SteeringInertia` (`0x449C70`–`0x449CB4`);
    /// - each wheel (`+0x208` of them, `0x449CBA`–`0x449CD3`) by `0x44EA40`: from its axle's block (the front one
    ///   with `+0x120` set) `Brake` → `+0x114`, `EmergencyBrake` → `+0x110`, `FrictionFwd` → `+0xFC`,
    ///   `FrictionSide` → `+0x100`, then the grip `0x44EAC0` with the record's `HiSpeedGrip` → `+0x104`; its shares,
    ///   coefficients, `+0x118` and `+0x11C` stay;
    /// - the gearbox `0x44FC10` (`0x449CDC`): what it writes ([`car_gearbox`]; the clutch 0, gear 1, rpm
    ///   `GearMinRPM`); `+0x08`, the torques and the shares past the wheel count stay.
    pub fn reload(&mut self, record: &mercs2_formats::car_physics::CarPhysics) {
        use mercs2_physics::hkp::x87::{ld, st};
        let c = |at: usize| st(ld(record.f32(at)));
        self.hi_speed_grip = c(CAR_HI_SPEED_GRIP);
        self.max_speed = c(CAR_MAX_SPEED);
        self.reverse_max_speed = c(CAR_REVERSE_MAX_SPEED);
        self.steer_speed = c(CAR_STEER_SPEED);
        self.high_speed_steer_loss[0] = c(CAR_HIGH_SPEED_STEER_LOSS);
        self.max_steer_angle = c(CAR_STEER_MAX_ANGLE);
        self.steering_inertia = c(CAR_STEERING_INERTIA);
        for w in &mut self.wheels {
            let b = CAR_WHEEL_BLOCKS[usize::from(!w.steers)];
            w.brake = c(b + WHEEL_BRAKE);
            w.emergency_brake = c(b + WHEEL_EMERGENCY_BRAKE);
            w.friction_fwd = c(b + WHEEL_FRICTION_FWD);
            w.friction_side = c(b + WHEEL_FRICTION_SIDE);
            w.grip = car_wheel_grip(w, c(CAR_HI_SPEED_GRIP));
        }
        let old = &self.gearbox;
        let mut g = car_gearbox(record, &self.wheels);
        g.drive = old.drive;
        g.torques = old.torques;
        let n = self.wheels.len();
        g.shares[n..].copy_from_slice(&old.shares[n..]);
        self.gearbox = g;
    }

    /// The actor's part of the car owner's command slot `0x437300` (owner vtable [`CAR_OWNER`] `+0x138`) for a
    /// command of hash `hash` and value `value` (command `+0x04`, `+0x08`), with the owner's byte `+0x40` (vtable
    /// `+0x30` = `0x42C090`) `owner_flag_40` and whether the actor's entity (`+0x18`, link 0's body) is in an
    /// island marked active (`0x8DD630`: the entity's island `+0xB8`, none → 0, else its `+0x26` bits 2–3)
    /// `body_marked`. All SSE unless said, in the listing's operand order; the value's copies by `fld`/`fstp`
    /// are x87 ([`ld`](mercs2_physics::hkp::x87::ld) / [`st`](mercs2_physics::hkp::x87::st)).
    ///
    /// The head, for every command: a value that does not compare equal to 0 (`ucomiss`, `test ah, 0x44`, `jnp`:
    /// a NaN wakes) wakes the body unless `body_marked` (`0x437327`–`0x437345`, the wake `0x8DDA50`:
    /// [`CarCommand::wake`]); a value whose square is above `[0xB977F8]` 1e-4 (`comiss`/`jbe`: a NaN does not)
    /// sets `+0x26C` to 0 (`0x437352`–`0x437368`). Then by the hash (`0x437370`–`0x4376D9`, `+0x98` the gear,
    /// 0 reverse):
    /// - `0x7D3B632C`: the value to `+0x2C` (throttle) in a forward gear, to `+0x30` (brake) in reverse;
    /// - `0x0490757F`: the other way round;
    /// - `0x460C5913`: below `[0xBEAF3C]` −0.01 (`comiss`, strict, a NaN is not), in a forward gear `+0x2C` = 0
    ///   and `+0x30` = 1, in reverse `+0x2C` = −0.0 − value and `+0x30` = 0; else in reverse `+0x2C` = 0 and
    ///   `+0x30` = 1, in a forward gear `+0x2C` = the value (`movss`) and `+0x30` = 0;
    /// - `0x3483DBF1`: `+0x28` = −0.0 − value, −1 when −1 is above it, else 1 when it is above 1 (a NaN kept);
    ///   then, with the owner's `+0x40` set, `+0x28` = [`car_steer_shaping`] of its x87 copy (`0x437529`–
    ///   `0x43754D`);
    /// - `0x37086E0A`: `+0x34` (handbrake) = the value; `0x55B8E0A1`: `+0x30` = the value;
    /// - `0x574220AC`: `+0x38` = the value clamped as the steering is (`movss`);
    /// - `0x6C5F1491`: `+0x2C`, `+0x34`, `+0x30`, `+0x28`, `+0x38` = 0;
    /// - `0x262E1E47`: when the owner has a link (`+0x50` > 0), link 0's body set upright about its heading and
    ///   lifted ([`CarCommand::upright`]; done by the caller);
    /// - any other: nothing more.
    ///
    /// The commands' senders (the player's and the AI's controls through `0x40F000`) are not read, but for
    /// `0x262E1E47`, which has none in the image ([`CarCommand::upright`]); none of the hashes is in the rainbow
    /// table.
    pub fn command(&mut self, hash: u32, value: f32, owner_flag_40: bool, body_marked: bool) -> CarCommand {
        use mercs2_physics::hkp::sse::{mul, sub};
        use mercs2_physics::hkp::x87::{ld, st};
        // `value != 0.0` holds for a NaN, as the `ucomiss` test's unordered arm.
        let wake = value != 0.0 && !body_marked;
        if mul(value, value) > f32::from_bits(CAR_SMALL) {
            self.age = 0.0;
        }
        let forward = self.gearbox.gear != 0;
        let clamp = |x: f32| {
            if f32::from_bits(MINUS_ONE) > x {
                f32::from_bits(MINUS_ONE)
            } else if x > ONE {
                ONE
            } else {
                x
            }
        };
        let mut upright = false;
        match hash {
            CAR_COMMAND_THROTTLE => *(if forward { &mut self.throttle } else { &mut self.brake }) = st(ld(value)),
            CAR_COMMAND_BRAKE => *(if forward { &mut self.brake } else { &mut self.throttle }) = st(ld(value)),
            CAR_COMMAND_PEDALS => {
                let (t, b) = match (f32::from_bits(CAR_PEDAL_DEAD) > value, forward) {
                    (true, true) => (0.0, ONE),
                    (true, false) => (sub(f32::from_bits(MINUS_ZERO), value), 0.0),
                    (false, false) => (0.0, ONE),
                    (false, true) => (value, 0.0),
                };
                self.throttle = t;
                self.brake = b;
            }
            CAR_COMMAND_STEER => {
                self.steer_input = clamp(sub(f32::from_bits(MINUS_ZERO), value));
                if owner_flag_40 {
                    self.steer_input = car_steer_shaping(st(ld(self.steer_input)));
                }
            }
            CAR_COMMAND_HANDBRAKE => self.handbrake = st(ld(value)),
            CAR_COMMAND_BRAKE_ONLY => self.brake = st(ld(value)),
            CAR_COMMAND_PITCH => self.pitch_input = clamp(value),
            CAR_COMMAND_RELEASE => {
                self.throttle = 0.0;
                self.handbrake = 0.0;
                self.brake = 0.0;
                self.steer_input = 0.0;
                self.pitch_input = 0.0;
            }
            CAR_COMMAND_UPRIGHT => upright = true,
            _ => {}
        }
        CarCommand { wake, upright }
    }

    /// applyAction `0x44DB60` with step dt `dt` on the actor's body `body`, whose owner's byte `+0x40`
    /// (vtable `+0x30` = `0x42C090`) is `owner_flag_40`, with the tyres' process static `latch` and the
    /// published clock `clock` (`[0xDFBD84]`, the session snapshot `0x6CECF0` writes each tick: in a
    /// single-player game the time at `[0x1175D34] + 0x18`), to its return: the frame, the suspension
    /// and the drive ([`CarActor::frame_suspension_drive`]); with the owner's `+0x40` set the player's
    /// attitude `0x44B4C0` ([`CarActor::attitude_player`]), else the AI's `0x44B430`
    /// ([`CarActor::attitude_ai`]); the bike attitude `0x44BF00` ([`CarActor::attitude_bike`]); and the
    /// listener's `+0x14` = the owner's `+0x40` (`0x44DE03` / `0x44DE38`).
    ///
    /// The owner's `+0x40` is written through its vtable `+0x2C` (`0x42C0A0`); the one caller read is the
    /// owner's link event slot `0x433430` (vtable `+0xE8`; events 3, 7, 0xB; [`car_link_event`]), which sets
    /// it to whether a rider of the event's driver seat is a player's character (`0x6CD880`): a car a player
    /// drives. The other 235 indirect `+0x2C` calls a pattern scan of `.text` found are not read.
    pub fn apply_action(&mut self, car: &mut dyn CarBody, owner_flag_40: bool, dt: f32, clock: f32, latch: &mut CarGripLatch) -> Result<(), String> {
        self.frame_suspension_drive(car, owner_flag_40, dt, clock, latch)?;
        if owner_flag_40 {
            self.attitude_player(car, dt);
        } else {
            self.attitude_ai(car, dt);
        }
        self.attitude_bike(car, dt);
        self.listener.owner_flag_40 = owner_flag_40;
        Ok(())
    }

    /// applyAction `0x44DB60` up to its call of the attitude: the frame and the suspension
    /// ([`CarActor::frame_suspension`]), then the player's drive `0x44A970` ([`CarActor::drive_player`])
    /// with the owner's `+0x40` set, else `0x44A6A0` ([`CarActor::drive_ai`]).
    fn frame_suspension_drive(&mut self, car: &mut dyn CarBody, owner_flag_40: bool, dt: f32, clock: f32, latch: &mut CarGripLatch) -> Result<(), String> {
        self.frame_suspension(car, dt, latch)?;
        if owner_flag_40 {
            self.drive_player(car, dt, clock)
        } else {
            self.drive_ai(car, dt)
        }
    }

    /// The extra gravity both attitudes end with (`0x44B45A`–`0x44B4B4`, `0x44BE96`–`0x44BEF0`): getMass ×
    /// (`GravityFactor` − 1) × −10 on the x87 stack (53 bits, one `fstp`) as the y of a force (x, z and w
    /// 0), wake, then the motion's applyForce(dt, force) (vtable `+0x58`, slot 22).
    fn attitude_gravity(&self, car: &mut dyn CarBody, dt: f32) {
        use mercs2_physics::hkp::x87::{fmul, fsub, ld, st};
        let mass = car.body().motion.mass();
        let y = st(fmul(fmul(ld(mass), fsub(ld(self.gravity_factor), 1.0)), ld(f32::from_bits(CAR_GRAVITY))));
        car.wake();
        car.body().motion.apply_force(dt, [0.0, y, 0.0, 0.0]);
    }

    /// The AI's attitude `0x44B430(eax = actor; dt)`: with more than half the wheels in contact (`0x44A550`,
    /// [`car_contacts`]; `shr`, `jbe` unsigned) the extra gravity ([`CarActor::attitude_gravity`]); else
    /// nothing.
    fn attitude_ai(&self, car: &mut dyn CarBody, dt: f32) {
        if car_contacts(&self.wheels) as u32 <= (self.wheels.len() as u32) >> 1 {
            return;
        }
        self.attitude_gravity(car, dt);
    }

    /// The player's attitude `0x44B4C0(eax = actor; dt)`, all SSE in the listing's operand order unless
    /// said:
    ///
    /// 1. The mean of the ground normals of the wheels whose `+0x00` is above 0 (summed in wheel order,
    ///    each times 1 / `cvtsi2ss`(count)); none gives (0, 1, 0). With that count below half the wheels
    ///    (`shr`, `jb`) nothing else (`0x44B57D`).
    /// 2. The body's transform as a 4×4 (`0x892FA0`); v the linear velocity; the direction of v, v /
    ///    f32(|v|) when |v| ((x² + z²) + y², the root `0x401740` at 53 bits) is above 1e-4, else 0.
    /// 3. Brake above 0.9: ω with, in a forward gear, ω.y − steering · min(km/h, 20) · dt · 0.025; wake,
    ///    setAngularVelocity (vtable `+0x44`, slot 17), in reverse with ω as it is.
    /// 4. Handbrake ramp `+0x50` above 0.1: `+0x48` += 2 · throttle² · dt; K = clamp(`+0x48`², 0, 1) ·
    ///    |direction · first column| · throttle · dt; an impulse of `HandBrakeExtraBoost` · K × getMass
    ///    along the third column at the origin − 2 · third column − 0.25 · second column (wake,
    ///    applyPointImpulse); v −= direction · K (the stack's copy only); ω re-read, ω.y −= (throttle + 1) ·
    ///    km/h · steering · `+0x50` · dt · 0.025; wake, setAngularVelocity.
    /// 5. `+0x48` ×= 1 − dt. The speed along the third column of that v; an impulse of −(`LinearDampening` ·
    ///    getMass · it) · dt along the third column (wake, applyLinearImpulse, slot 18).
    /// 6. r = min(km/h / `LowSpeedLimit`, 1) (0 for a limit of 0). ω re-read; the angular damping
    ///    ((first column · ω) · `AngDampeningX`) · first column + ((second column · ω) · (1 − `+0x50`) ·
    ///    `AngDampeningY`) · second column + ((third column · ω) · `AngDampeningZ`) · third column, times
    ///    −f32(getMass · r · dt) (x87: two `fmul`, `fchs`, one `fstp`); wake, applyAngularImpulse (slot 20).
    /// 7. Only with the slope factor `+0x178` exactly 1 (`ucomiss`, `jp`): the target −((1 − r²) · throttle ·
    ///    steering) in a forward gear with no handbrake, no brake and every wheel counted in step 1, else 0;
    ///    `+0x4C` eased toward it ([`car_lerp`]) at 0.975 when the target is bigger than `+0x4C`, else 0.9;
    ///    an angular impulse of the step 1 mean × `LowSpeedSteerBoost` · `+0x4C` · dt × getMass.
    /// 8. The extra gravity ([`CarActor::attitude_gravity`]).
    fn attitude_player(&mut self, car: &mut dyn CarBody, dt: f32) {
        use mercs2_physics::hkp::sse::{add, div, mul, sub};
        use mercs2_physics::hkp::x87::{fmul, fsqrt, ld, st};
        let nw = self.wheels.len() as u32;
        let (mut sum, mut count) = ([0.0f32; 3], 0u32);
        for w in &self.wheels {
            if w.state_00 > 0.0 {
                for (s, n) in sum.iter_mut().zip(w.normal) {
                    *s = add(n, *s);
                }
                count += 1;
            }
        }
        let mean = if count == 0 {
            [0.0, ONE, 0.0]
        } else {
            let inv = div(ONE, count as i32 as f32);
            [mul(inv, sum[0]), mul(sum[1], inv), mul(sum[2], inv)]
        };
        if count < nw >> 1 {
            return;
        }
        let (c0, c1, c2, t, v0) = {
            let m = &car.body().motion;
            (m.rotation[0], m.rotation[1], m.rotation[2], m.translation, m.linear_velocity)
        };
        let mut v = [v0[0], v0[1], v0[2]];
        let len = fsqrt(add(add(mul(v[0], v[0]), mul(v[2], v[2])), mul(v[1], v[1])));
        let dir = if len > ld(f32::from_bits(CAR_SMALL)) {
            let len = st(len);
            if len == 0.0 {
                [0.0; 3]
            } else {
                let inv = div(ONE, len);
                [mul(inv, v[0]), mul(v[1], inv), mul(v[2], inv)]
            }
        } else {
            [0.0; 3]
        };
        let scale = f32::from_bits(CAR_ATTITUDE_YAW_SCALE);
        if self.brake > f32::from_bits(CAR_PEDAL_FULL) {
            let mut w = car.body().motion.angular_velocity;
            if self.gearbox.gear != 0 {
                let cap = f32::from_bits(CAR_ATTITUDE_YAW_KMH);
                let kmh = if cap > self.speed_kmh { self.speed_kmh } else { cap };
                w[1] = sub(w[1], mul(mul(mul(self.steer_input, kmh), dt), scale));
            }
            car.wake();
            car.body().motion.set_angular_velocity(w);
        }
        if self.handbrake_ramp > f32::from_bits(TENTH) {
            let thr = self.throttle;
            let dot = add(add(mul(dir[0], c0[0]), mul(c0[1], dir[1])), mul(c0[2], dir[2]));
            self.handbrake_charge = add(mul(mul(mul(thr, thr), dt), f32::from_bits(TWO)), self.handbrake_charge);
            let charge = car_clamp01(mul(self.handbrake_charge, self.handbrake_charge));
            let k = mul(mul(mul(charge, f32::from_bits(dot.to_bits() & 0x7FFF_FFFF)), thr), dt);
            let (two, quarter) = (f32::from_bits(TWO), f32::from_bits(QUARTER));
            let point = [0, 1, 2].map(|i| sub(sub(t[i], mul(c2[i], two)), mul(c1[i], quarter)));
            let mass = car.body().motion.mass();
            let f = mul(self.handbrake_extra_boost, k);
            let impulse = [mul(mul(c2[0], f), mass), mul(mul(c2[1], f), mass), mul(mul(c2[2], f), mass), 0.0];
            for (x, d) in v.iter_mut().zip(dir) {
                *x = sub(*x, mul(d, k));
            }
            car.wake();
            car.body().motion.apply_point_impulse(impulse, [point[0], point[1], point[2], 0.0]);
            let mut w = car.body().motion.angular_velocity;
            let r = mul(mul(mul(mul(mul(add(thr, ONE), self.speed_kmh), self.steer_input), self.handbrake_ramp), dt), scale);
            w[1] = sub(w[1], r);
            car.wake();
            car.body().motion.set_angular_velocity(w);
        }
        self.handbrake_charge = mul(sub(ONE, dt), self.handbrake_charge);
        let fwd = add(add(mul(c2[0], v[0]), mul(c2[2], v[2])), mul(c2[1], v[1]));
        let mass = car.body().motion.mass();
        let k = mul(sub(f32::from_bits(MINUS_ZERO), mul(mul(self.linear_dampening, mass), fwd)), dt);
        car.wake();
        car.body().motion.apply_linear_impulse([mul(c2[0], k), mul(c2[1], k), mul(c2[2], k), 0.0]);
        let r = if self.low_speed_limit == 0.0 {
            0.0
        } else {
            let q = div(self.speed_kmh, self.low_speed_limit);
            if ONE > q {
                q
            } else {
                ONE
            }
        };
        let w = car.body().motion.angular_velocity;
        let roll = mul(add(add(mul(c2[2], w[2]), mul(c2[1], w[1])), mul(c2[0], w[0])), self.ang_dampening[2]);
        let yaw = add(add(mul(c1[2], w[2]), mul(c1[1], w[1])), mul(c1[0], w[0]));
        let yaw = mul(mul(yaw, sub(ONE, self.handbrake_ramp)), self.ang_dampening[1]);
        let pitch = mul(add(add(mul(w[0], c0[0]), mul(w[1], c0[1])), mul(w[2], c0[2])), self.ang_dampening[0]);
        let torque = [0, 1, 2].map(|i| add(add(mul(c0[i], pitch), mul(c1[i], yaw)), mul(c2[i], roll)));
        let mass = car.body().motion.mass();
        let s = st(-fmul(fmul(ld(mass), ld(r)), ld(dt)));
        car.wake();
        car.body().motion.apply_angular_impulse([mul(torque[0], s), mul(torque[1], s), mul(torque[2], s), 0.0]);
        if self.slope_factor == ONE {
            let target = if self.gearbox.gear != 0 && self.handbrake == 0.0 && self.brake == 0.0 && count == nw {
                sub(f32::from_bits(MINUS_ZERO), mul(mul(sub(ONE, mul(r, r)), self.throttle), self.steer_input))
            } else {
                0.0
            };
            let old = self.low_speed_steer;
            let bigger = f32::from_bits(target.to_bits() & 0x7FFF_FFFF) > f32::from_bits(old.to_bits() & 0x7FFF_FFFF);
            self.low_speed_steer = car_lerp(f32::from_bits(CAR_LOW_SPEED_STEER_RATES[usize::from(bigger)]), dt, old, target);
            let mass = car.body().motion.mass();
            let k = mul(self.low_speed_steer_boost, self.low_speed_steer);
            let impulse = [mul(mul(mul(k, mean[0]), dt), mass), mul(mul(mul(mean[1], k), dt), mass), mul(mul(mul(mean[2], k), dt), mass), 0.0];
            car.wake();
            car.body().motion.apply_angular_impulse(impulse);
        }
        self.attitude_gravity(car, dt);
    }

    /// The bike attitude `0x44BF00(esi = actor; dt)` (every car's; it returns at once unless one of
    /// [`CarBikeTuning::tested`] is not 0), all SSE in the listing's operand order unless said:
    ///
    /// 1. The wheels whose `+0x00` is above 0: counted, their normals' mean (none: (0, 1, 0)).
    /// 2. p² of the throttle when [`CarActor::pitch_input`] is above 0, else of the brake. The body's
    ///    three rotation columns, taken once.
    /// 3. n = −floor(f32(dt · −59.999996)) (`floor` in f64, `fchs`, `_ftol2`'s `cvttsd2si`: a NaN or an
    ///    int past the range gives `0x80000000`) clamped to [1, 6]; h = dt / n.
    /// 4. c = mean × −(first column) (each lane its own `mulss`/`subss`), f32(|c|) (`0x401740`).
    /// 5. n times, each with ω and v read again: u = c / |c| (0 for |c| = 0); the speed ratio `+0x16C`;
    ///    low = 1 − min(km/h / `LowSpeedLimit`, 1) (0 for a limit of 0); the rates of ω about the second,
    ///    third and first columns and v's speeds along the first and third. Airborne: no wheel counted and
    ///    the listener's `+0x1C` 0.
    ///    - On the ground: the roll angle asin(first column.y / f32(|first column|)) (MSVCR80's
    ///      `__libm_sse2_asin` on the double, [`mercs2_core::math::libm_sse2_asin`], `cvtsd2ss`); its target (every wheel counted, else 0) the
    ///      steering's lean (1 − low) · `+0x224` · steering plus the yaw rate's −clamp(rate / `+0x218`,
    ///      −1, 1) · ((1 − ratio) · `+0x220` + `+0x21C` · ratio), clamped to ± the larger size of the two;
    ///      torque (target − angle) · `+0x228` − `+0x244` · roll rate; when not 0 an angular impulse along
    ///      the third column without y of it · h · getMass.
    ///    - Moving forward: the wheelie w = sign(`+0x38`) · clamp(2 · (|`+0x38`| − 0.5), 0, 1) (x87,
    ///      compared at 53 bits); the pitch error asin(u.y / f32(|u|)) − asin(third column.y / f32(|third
    ///      column|)) against the target −(`+0x22C` · w · p²); torque, airborne −(`+0x38` · `+0x254`), else
    ///      (`+0x230` when the target is bigger than the error, else `+0x234`) · (target − error) ·
    ///      (`+0x238` · ratio + 1 − ratio); less `+0x248` · pitch rate; when not 0 an angular impulse
    ///      along the first column without y of it · h · getMass.
    ///    - The yaw: the target sign(steering) · clamp(4/3 · (|steering| − 0.25), 0, 1) (x87 as the
    ///      wheelie's); [`CarActor::bike_steer`] eased toward it (the inline lerp `0x44C9C0`–`0x44CA5B`,
    ///      [`car_lerp`]'s arithmetic) at 0.9 when the target's square is above its own, else 0; torque
    ///      −ω.y · `+0x24C`, airborne less `+0x250` · that, else on the x87 stack ∓ |`+0x38`| · `+0x23C` ·
    ///      that · p² (added in reverse, taken away forward), one `fstp`; when not 0 an angular impulse
    ///      (it · 0, it, it · 0) · h · getMass.
    ///    - On the ground with `+0x240` not 0: an impulse along the first column of −(|`+0x38`| · `+0x240` ·
    ///      the side speed) (x87, `fchs`, one `fstp`) · h · getMass (applyLinearImpulse).
    ///
    /// The listener (`+0x264`) is read without a null test after the ctor's; the port's actor always has
    /// one.
    fn attitude_bike(&mut self, car: &mut dyn CarBody, dt: f32) {
        use mercs2_physics::hkp::sse::{add, div, mul, sub};
        use mercs2_physics::hkp::x87::{fadd, fmul, fsqrt, fsub, ld, st};
        if self.bike.tested().iter().all(|&x| x == 0.0) {
            return;
        }
        let b = self.bike;
        let nw = self.wheels.len() as u32;
        let (mut sum, mut total) = ([0.0f32; 3], 0u32);
        for w in &self.wheels {
            if w.state_00 > 0.0 {
                total += 1;
                sum = [add(sum[0], w.normal[0]), add(w.normal[1], sum[1]), add(w.normal[2], sum[2])];
            }
        }
        let mean = if total == 0 {
            [0.0, ONE, 0.0]
        } else {
            let inv = div(ONE, total as i32 as f32);
            [mul(inv, sum[0]), mul(sum[1], inv), mul(sum[2], inv)]
        };
        let pedal = if self.pitch_input > 0.0 { self.throttle } else { self.brake };
        let p2 = mul(pedal, pedal);
        let [c0, c1, c2] = {
            let r = car.body().motion.rotation;
            [0, 1, 2].map(|k| [r[k][0], r[k][1], r[k][2]])
        };
        let steps = car_bike_steps(dt);
        let h = div(dt, steps as f32);
        let mz = f32::from_bits(MINUS_ZERO);
        let a = [sub(mz, c0[0]), sub(mz, c0[1]), sub(mz, c0[2])];
        let c = [
            sub(mul(a[2], mean[1]), mul(a[1], mean[2])),
            sub(mul(mean[2], a[0]), mul(a[2], mean[0])),
            sub(mul(a[1], mean[0]), mul(mean[1], a[0])),
        ];
        let clen = st(fsqrt(add(add(mul(c[2], c[2]), mul(c[1], c[1])), mul(c[0], c[0]))));
        let airborne = total == 0 && self.listener.points == 0;
        let (one, minus_one) = (ONE, f32::from_bits(MINUS_ONE));
        let abs = |x: f32| f32::from_bits(x.to_bits() & 0x7FFF_FFFF);
        // asin(y / f32(|x|)) of a column or u (`0x44C3F0`–`0x44C46D` and its two twins): the length's root
        // compared with 0 at 53 bits, MSVCR80's asin on the double, `cvtsd2ss`.
        let tilt = |x: [f32; 3]| -> f32 {
            let len = fsqrt(add(add(mul(x[2], x[2]), mul(x[1], x[1])), mul(x[0], x[0])));
            let q = if len == 0.0 { 0.0 } else { mul(x[1], div(ONE, st(len))) };
            mercs2_core::math::libm_sse2_asin(f64::from(q)) as f32
        };
        // The wheelie's and the yaw's input shaping (`0x44C63F`–`0x44C67E`, `0x44C91B`–`0x44C961`):
        // clamp(f32((|x| − dead) · scale), 0, 1), the lower bound compared at 53 bits.
        let shaped = |x: f32, dead: f32, scale: f64| -> f32 {
            let val = scale * fsub(ld(abs(x)), ld(dead));
            if 0.0 > val {
                0.0
            } else {
                let f = st(val);
                if f > one {
                    one
                } else {
                    f
                }
            }
        };
        for _ in 0..steps {
            let (w, v) = {
                let m = &car.body().motion;
                (m.angular_velocity, m.linear_velocity)
            };
            let u = if clen == 0.0 {
                [0.0; 3]
            } else {
                let inv = div(ONE, clen);
                [mul(inv, c[0]), mul(c[1], inv), mul(c[2], inv)]
            };
            let ratio = self.speed_ratio;
            let low = if self.low_speed_limit == 0.0 {
                0.0
            } else {
                let q = div(self.speed_kmh, self.low_speed_limit);
                sub(ONE, if ONE > q { q } else { ONE })
            };
            let yaw_rate = add(add(mul(w[2], c1[2]), mul(w[1], c1[1])), mul(w[0], c1[0]));
            let roll_rate = add(add(mul(w[2], c2[2]), mul(w[1], c2[1])), mul(w[0], c2[0]));
            let pitch_rate = add(add(mul(w[2], c0[2]), mul(w[1], c0[1])), mul(w[0], c0[0]));
            let side = add(add(mul(v[2], c0[2]), mul(v[1], c0[1])), mul(v[0], c0[0]));
            let forward = add(add(mul(v[2], c2[2]), mul(v[1], c2[1])), mul(v[0], c2[0]));
            if !airborne {
                let angle = tilt(c0);
                let lean = add(mul(sub(ONE, ratio), b.roll_angle_at_hi_speed), mul(b.roll_angle_at_lo_speed, ratio));
                let turn = if b.roll_ang_vel_for_max_roll == 0.0 {
                    0.0
                } else {
                    let q = div(yaw_rate, b.roll_ang_vel_for_max_roll);
                    let q = if minus_one > q {
                        minus_one
                    } else if q > ONE {
                        ONE
                    } else {
                        q
                    };
                    sub(mz, mul(q, lean))
                };
                let input = mul(mul(sub(ONE, low), b.roll_angle_from_input), self.steer_input);
                let bound = if abs(turn) > abs(input) { abs(turn) } else { abs(input) };
                let target = if total < nw {
                    0.0
                } else {
                    let s = add(input, turn);
                    let nb = sub(mz, bound);
                    if nb > s {
                        nb
                    } else if s > bound {
                        bound
                    } else {
                        s
                    }
                };
                let torque = sub(mul(sub(target, angle), b.roll_stability_strength), mul(b.extra_damp_roll, roll_rate));
                if torque != 0.0 {
                    let mass = car.body().motion.mass();
                    let impulse = [mul(mul(mul(c2[0], torque), h), mass), 0.0, mul(mul(mul(c2[2], torque), h), mass), 0.0];
                    car.wake();
                    car.body().motion.apply_angular_impulse(impulse);
                }
            }
            if forward > 0.0 {
                let input = self.pitch_input;
                let sign = if 0.0 > input { minus_one } else { ONE };
                let wheelie = mul(sign, shaped(input, f32::from_bits(HALF), 2.0));
                let hi = add(mul(b.wheelie_pitch_hi_speed_ratio, ratio), sub(ONE, ratio));
                let error = sub(tilt(u), tilt(c2));
                let target = sub(mz, mul(mul(b.wheelie_pitch, wheelie), p2));
                let strength = if abs(target) > abs(error) { b.wheelie_pitch_strength_up } else { b.wheelie_pitch_strength_down };
                let damp = mul(b.extra_damp_pitch, pitch_rate);
                let torque = if airborne { sub(mz, mul(input, b.air_control_pitch)) } else { mul(mul(strength, sub(target, error)), hi) };
                let torque = sub(torque, damp);
                if torque != 0.0 {
                    let mass = car.body().motion.mass();
                    let impulse = [mul(mul(mul(c0[0], torque), h), mass), 0.0, mul(mul(mul(c0[2], torque), h), mass), 0.0];
                    car.wake();
                    car.body().motion.apply_angular_impulse(impulse);
                }
            }
            let steer = self.steer_input;
            let sign = if 0.0 > steer { minus_one } else { ONE };
            let target = mul(sign, shaped(steer, f32::from_bits(QUARTER), ld(f32::from_bits(CAR_BIKE_STEER_SCALE))));
            let yaw_damp = sub(mz, mul(w[1], b.extra_damp_yaw));
            let rate = if mul(target, target) > mul(self.bike_steer, self.bike_steer) { f32::from_bits(CAR_BIKE_STEER_RATE) } else { 0.0 };
            let y = car_lerp(rate, h, self.bike_steer, target);
            self.bike_steer = y;
            let torque = if airborne {
                sub(yaw_damp, mul(b.air_control_yaw, y))
            } else {
                let x = fmul(fmul(fmul(ld(abs(self.pitch_input)), ld(b.wheelie_steer_ability)), ld(y)), ld(p2));
                st(if self.gearbox.gear == 0 { fadd(x, ld(yaw_damp)) } else { fsub(ld(yaw_damp), x) })
            };
            if torque != 0.0 {
                let mass = car.body().motion.mass();
                let z = mul(torque, 0.0);
                let impulse = [mul(mul(z, h), mass), mul(mul(torque, h), mass), mul(mul(z, h), mass), 0.0];
                car.wake();
                car.body().motion.apply_angular_impulse(impulse);
            }
            if !airborne && b.wheelie_side_damp != 0.0 {
                let s = st(-fmul(fmul(ld(abs(self.pitch_input)), ld(b.wheelie_side_damp)), ld(side)));
                let mass = car.body().motion.mass();
                let impulse = [mul(mul(mul(c0[0], s), h), mass), mul(mul(mul(c0[1], s), h), mass), mul(mul(mul(c0[2], s), h), mass), 0.0];
                car.wake();
                car.body().motion.apply_linear_impulse(impulse);
            }
        }
    }

    /// applyAction `0x44DB60`'s frame and its call of the suspension `0x449DC0`
    /// ([`CarActor::suspension`]), up to its call of the drive:
    ///
    /// 1. Friction (`0x44DC41`–`0x44DC7C`): 0 when the body's up axis has a y above 0 (rotation column 1,
    ///    `+0xF4`; `comiss`/`ja`), else [`CAR_OVERTURNED_FRICTION`]; setFriction `0x8D4C30` (a store to
    ///    `+0x84`) unless the body's friction compares equal (`ucomiss`, `test ah, 0x44`, `jnp`: a NaN
    ///    is set over).
    /// 2. `+0x26C` = dt + `+0x26C` (SSE).
    /// 3. `+0x178` = [`CarActor::ground_slope`] (`0x44CC90`).
    /// 4. The speed at the body's origin across the ground plane: r = origin (`+0x110`) − centre of mass
    ///    (`+0x130`), v + ω × r in x and z (SSE, `0x44DC9E`–`0x44DD21`), √(vz² + vx²) at 53 bits × 3.6
    ///    (`fmul` of the float), stored as a float to `+0x174`; `+0x16C` = 1 − (`MaxSpeed` − km/h) /
    ///    `MaxSpeed`, clamped to [0, 1] (`comiss`, a NaN kept).
    /// 5. `+0x27C` = `+0x27C` − dt when that is above 0, else 0.
    /// 6. Then `0x449DC0(actor, dt)`; with the owner's `+0x40` set the drive `0x44A970` and `0x44B4C0`,
    ///    else `0x44A6A0` and `0x44B430`; `0x44BF00`; and the listener's `+0x14` = the owner's `+0x40`.
    ///
    /// The frame's rigid inverse of the body's matrix (`0x4017A0` into `[esp+0x60]`) is read by nothing:
    /// it is not ported.
    fn frame_suspension(&mut self, car: &mut dyn CarBody, dt: f32, latch: &mut CarGripLatch) -> Result<(), String> {
        use mercs2_physics::hkp::sse;
        let body = car.body();
        let up_y = body.motion.rotation[1][1];
        let friction = if up_y > 0.0 { 0.0 } else { f32::from_bits(CAR_OVERTURNED_FRICTION) };
        if body.material.friction != friction {
            body.material.friction = friction;
        }
        self.age = sse::add(dt, self.age);
        self.slope_factor = self.ground_slope();
        let m = &body.motion;
        let r = [sse::sub(m.translation[0], m.com1[0]), sse::sub(m.translation[1], m.com1[1]), sse::sub(m.translation[2], m.com1[2])];
        let (v, w) = (m.linear_velocity, m.angular_velocity);
        let cx = sse::sub(sse::mul(w[1], r[2]), sse::mul(w[2], r[1]));
        let cz = sse::sub(sse::mul(w[0], r[1]), sse::mul(w[1], r[0]));
        let (vx, vz) = (sse::add(v[0], cx), sse::add(v[2], cz));
        let s = sse::add(sse::mul(vz, vz), sse::mul(vx, vx));
        let kmh = (f64::from(s).sqrt() * f64::from(f32::from_bits(CAR_KMH_PER_MS))) as f32;
        self.speed_kmh = kmh;
        // `comiss` 0 > r → 0, else r > 1 → 1, else r: `f32::clamp`'s order (a NaN and −0 kept).
        self.speed_ratio = sse::sub(ONE, sse::div(sse::sub(self.max_speed, kmh), self.max_speed)).clamp(0.0, ONE);
        let t = sse::sub(self.timer, dt);
        self.timer = if t > 0.0 { t } else { 0.0 };
        self.suspension(car, dt, latch);
        Ok(())
    }

    /// `0x44A620(eax = actor; dt, toward)` (`ret 8`): the reverse timer `+0x274` moved by dt, up toward
    /// [`TENTH`] with `toward` (below 0 it is 0), else down toward [`MINUS_TENTH`] (above 0 it is 0)
    /// (SSE, `comiss`). True once it is at 0.1 or above; else, above −0.1 (or a NaN), whether the gear
    /// is reverse; else false.
    fn reverse_latch(&mut self, dt: f32, toward: bool) -> bool {
        use mercs2_physics::hkp::sse::{add, sub};
        let (tenth, minus_tenth) = (f32::from_bits(TENTH), f32::from_bits(MINUS_TENTH));
        let x = if toward {
            let x = add(self.reverse_timer, dt);
            if 0.0 > x {
                0.0
            } else if x > tenth {
                tenth
            } else {
                x
            }
        } else {
            let x = sub(self.reverse_timer, dt);
            if minus_tenth > x {
                minus_tenth
            } else if x > 0.0 {
                0.0
            } else {
                x
            }
        };
        self.reverse_timer = x;
        if x >= tenth {
            true
        } else if minus_tenth >= x {
            false
        } else {
            self.gearbox.gear == 0
        }
    }

    /// `0x44D430(edi = actor)`: the wheels' rpm summed in wheel order (SSE), each wheel's point velocity
    /// at its bottom (`+0x54`: v + ω × (bottom − centre of mass)) along its forward axis (`+0x60`,
    /// (z·z′ + y·y′) + x·x′) over its `Radius`, times [`CAR_RPM_PER_RAD`] and its torque share
    /// ([`CarGearbox::shares`]). The listing unrolls the loop by four (`0x44D4E1`) with the same
    /// arithmetic per wheel as its remainder loop (`0x44D8DA`).
    fn wheel_rpm(&self, body: &mercs2_physics::hkp::RigidBody) -> f32 {
        use mercs2_physics::hkp::sse::{add, div, mul, sub};
        let m = &body.motion;
        let (v, w, c) = (m.linear_velocity, m.angular_velocity, m.com1);
        let mut acc = 0.0f32;
        for (wh, share) in self.wheels.iter().zip(self.gearbox.shares) {
            let r = [sub(wh.contact[0], c[0]), sub(wh.contact[1], c[1]), sub(wh.contact[2], c[2])];
            let p = [
                add(v[0], sub(mul(w[1], r[2]), mul(w[2], r[1]))),
                add(v[1], sub(mul(w[2], r[0]), mul(w[0], r[2]))),
                add(v[2], sub(mul(w[0], r[1]), mul(w[1], r[0]))),
            ];
            let f = wh.forward;
            let d = add(add(mul(f[2], p[2]), mul(f[1], p[1])), mul(f[0], p[0]));
            acc = add(mul(mul(div(d, wh.radius), f32::from_bits(CAR_RPM_PER_RAD)), share), acc);
        }
        acc
    }

    /// The AI's drive `0x44A6A0(eax = actor; dt)` (owner `+0x40` clear), in its order:
    ///
    /// 1. n = `0x44A550` ([`car_contacts`]). The reverse timer [`CarActor::reverse_latch`] moves toward
    ///    0.1 when the gear is reverse or the car stands (below 2 km/h with the brake above 0.9 and the
    ///    throttle below 0.1), not both (`0x44A6B4`–`0x44A72E`).
    /// 2. With n below half the wheels (`shr`, `jb`) nothing else.
    /// 3. The wheels' rpm [`CarActor::wheel_rpm`]; the clutch timer less dt, and below 0 (or a NaN) the
    ///    shift [`CarGearbox::shift`] with the latch; the torque [`CarGearbox::torque`] with the throttle
    ///    as it was at the start of step 3.
    /// 4. With the brake below 0.9: an impulse along the body's third column at the centre of mass plus
    ///    twice that column, of slope × getMass × the gearbox's [`CarGearbox::drive`] × fade × dt ×
    ///    0.025 (fade = (`MaxSpeed` − km/h) / (`MaxSpeed` · 0.1) clamped to [0, 1]), 0 while the pit
    ///    timer `+0x27C` is above 1e-4; wake + applyPointImpulse.
    fn drive_ai(&mut self, car: &mut dyn CarBody, dt: f32) -> Result<(), String> {
        use mercs2_physics::hkp::sse::{div, mul, sub};
        let n = car_contacts(&self.wheels);
        let (p1, p9) = (f32::from_bits(TENTH), f32::from_bits(CAR_PEDAL_FULL));
        let standing = f32::from_bits(TWO) > self.speed_kmh && self.brake > p9 && p1 > self.throttle;
        let back = self.reverse_latch(dt, (self.gearbox.gear == 0) != standing);
        if (n as u32) < (self.wheels.len() as u32) >> 1 {
            return Ok(());
        }
        let throttle = self.throttle;
        let rpm = self.wheel_rpm(car.body());
        self.gearbox.clutch = sub(self.gearbox.clutch, dt);
        if comiss_below(self.gearbox.clutch, 0.0) {
            self.gearbox.shift(back, rpm)?;
        }
        self.gearbox.torque(rpm, throttle)?;
        if comiss_not_above(p9, self.brake) {
            return Ok(());
        }
        let two = f32::from_bits(TWO);
        let m = &car.body().motion;
        let col = m.rotation[2];
        let point = [0, 1, 2].map(|k| mercs2_physics::hkp::sse::add(m.com1[k], mul(col[k], two)));
        let r = div(sub(self.max_speed, self.speed_kmh), mul(self.max_speed, p1));
        let fade = car_clamp01(r);
        let mass = m.mass();
        let f = mul(mul(mul(mul(mul(self.slope_factor, mass), self.gearbox.drive), fade), dt), f32::from_bits(CAR_DRIVE_AI_SCALE));
        let k = mul(if self.timer > f32::from_bits(CAR_SMALL) { 0.0 } else { ONE }, f);
        let impulse = [mul(k, col[0]), mul(col[1], k), mul(col[2], k), 0.0];
        car.wake();
        car.body().motion.apply_point_impulse(impulse, [point[0], point[1], point[2], 0.0]);
        Ok(())
    }

    /// The player's drive `0x44A970(eax = actor; dt)` (owner `+0x40` set) with the published clock
    /// `clock` (`[0xDFBD84]`), in its order:
    ///
    /// 1. n = `0x44A550` ([`car_contacts`]); the speed along the body's third column fs = (z·vz + y·vy) +
    ///    x·vx. Wrong way: in reverse fs above 5, forward fs below −10; then the clutch timer is −1
    ///    (`0x44AAD2`). The reverse timer [`CarActor::reverse_latch`] moves toward 0.1 unless the car
    ///    rolls forward with neither pedal at 0.1, when the gear is reverse and the car does not want
    ///    to stop, when it is forward and does, or when it rolls back with neither pedal (`0x44AAD8`–
    ///    `0x44AAF8`); "wants to stop": standing (below 2 km/h) or wrong way with the brake above 0.9
    ///    and the throttle below 0.1, or in reverse standing with both pedals above 0.9.
    /// 2. With n below half the wheels: the tail (step 6) only.
    /// 3. The rpm, clutch, shift and torque as the AI's drive does ([`CarActor::drive_ai`] step 3).
    /// 4. Per axle (index 1 the steered wheels, `setne`), in wheel order: the wheels' bottoms, forward
    ///    axes and count summed, and each wheel's torque × (`+0x04` when its contact time is 0.4, else 0)
    ///    × (1 below the handbrake ramp 0.99, else 0) / `Radius`; an axle with a count takes the means
    ///    and its forward axis over its length (`0x401740` at 53 bits; a zero length gives 0). Unless the
    ///    brake equals 1: per axle an impulse along the axis of slope × (1 + clamp(`+0x44`, 0, 4) ·
    ///    clamp(1 − 2 · `+0x16C`, 0, 1)) × fade × dt × the axle's torque (fade = (top − km/h) / (top ·
    ///    0.05) clamped to [0, 1], top `MaxSpeed` or in reverse `ReverseMaxSpeed`; the impulse's w the
    ///    factor × 0), wake + applyPointImpulse at the axle's mean bottom.
    /// 5. The donut: with `DonutSidePower` above 0, n at least 3 or every wheel, and a forward gear,
    ///    else `+0x3C` = 0 and the tail. With the brake and the throttle above 0.9, and below 30 km/h or
    ///    `+0x40` above 1e-4 (else the tail): `+0x3C` eased toward the steering ([`car_lerp`] at 0.975),
    ///    a side impulse along the body's first column (no y) of ((`+0x3C` + (1 − s²) · sine(i) · 0.2) ·
    ///    clamp(`+0x40` / 2, 0, 1) · `DonutSidePower`) × getMass × dt, i = cvttss2si(8192 / 2π · clock ·
    ///    0.25 + 0.5) & 0x1FFF in the image's sine table (`mercs2_core::sine`), and a boost along the
    ///    third column (no y) of `DonutBoost` · throttle · clamp((`+0x40` − 1) / 8, 0, 1) × getMass × dt;
    ///    their sum × slope, wake + applyPointImpulse at the body's origin less the third column; `+0x44`
    ///    += dt clamped to [0, 1]; the tail adds dt to `+0x40`.
    /// 6. The tail (`0x44B3EE`): `+0x40` += the donut's dt, else (−0.0 − `+0x40`) (back to 0); `+0x44` −=
    ///    dt / 2, and 0 when below 0 or in reverse.
    fn drive_player(&mut self, car: &mut dyn CarBody, dt: f32, clock: f32) -> Result<(), String> {
        use mercs2_physics::hkp::sse::{add, div, mul, sub};
        let n = car_contacts(&self.wheels);
        let reverse = self.gearbox.gear == 0;
        let back_out = sub(f32::from_bits(MINUS_ZERO), self.donut_time);
        let fs = {
            let m = &car.body().motion;
            let (c, v) = (m.rotation[2], m.linear_velocity);
            add(add(mul(c[2], v[2]), mul(c[1], v[1])), mul(c[0], v[0]))
        };
        let (p1, p9) = (f32::from_bits(TENTH), f32::from_bits(CAR_PEDAL_FULL));
        let slow = f32::from_bits(TWO) > self.speed_kmh;
        let wrong_way = if reverse { fs > f32::from_bits(CAR_WRONG_WAY_REVERSE) } else { f32::from_bits(CAR_WRONG_WAY_FORWARD) > fs };
        let rolling_back = 0.0 > fs && p1 > self.brake && p1 > self.throttle;
        let rolling_fwd = fs > 0.0 && p1 > self.brake && p1 > self.throttle;
        let stop = ((slow || wrong_way) && self.brake > p9 && p1 > self.throttle) || (self.brake > p9 && self.throttle > p9 && reverse && slow);
        if wrong_way {
            self.gearbox.clutch = f32::from_bits(MINUS_ONE);
        }
        let toward = !rolling_fwd && ((reverse && !stop) || (!reverse && stop) || rolling_back);
        let back = self.reverse_latch(dt, toward);
        let n = n as u32;
        if n < (self.wheels.len() as u32) >> 1 {
            self.donut_tail(dt, back_out);
            return Ok(());
        }
        let throttle = self.throttle;
        let rpm = self.wheel_rpm(car.body());
        self.gearbox.clutch = sub(self.gearbox.clutch, dt);
        if comiss_below(self.gearbox.clutch, 0.0) {
            self.gearbox.shift(back, rpm)?;
        }
        self.gearbox.torque(rpm, throttle)?;
        let (origin, col0, col2) = {
            let m = &car.body().motion;
            (m.translation, m.rotation[0], m.rotation[2])
        };
        let top = if self.gearbox.gear == 0 { self.reverse_max_speed } else { self.max_speed };
        let fade = car_clamp01(div(sub(top, self.speed_kmh), mul(top, f32::from_bits(CAR_DRIVE_FADE_PLAYER))));
        let cut = if f32::from_bits(CAR_HANDBRAKE_CUT) > self.handbrake_ramp { ONE } else { 0.0 };
        let (mut bottom, mut axis, mut torque, mut count) = ([[0.0f32; 3]; 2], [[0.0f32; 3]; 2], [0.0f32; 2], [0.0f32; 2]);
        for (w, wheel_torque) in self.wheels.iter().zip(self.gearbox.torques) {
            let k = usize::from(w.steers);
            let held = if w.state_00 == f32::from_bits(CAR_CONTACT_TIME) { w.ramp_04 } else { 0.0 };
            for j in 0..3 {
                bottom[k][j] = add(w.contact[j], bottom[k][j]);
                axis[k][j] = add(w.forward[j], axis[k][j]);
            }
            torque[k] = add(div(mul(mul(wheel_torque, held), cut), w.radius), torque[k]);
            count[k] = add(count[k], ONE);
        }
        for k in 0..2 {
            if comiss_not_above(count[k], 0.0) {
                continue;
            }
            let inv = div(ONE, count[k]);
            bottom[k] = bottom[k].map(|x| mul(inv, x));
            axis[k] = axis[k].map(|x| mul(x, inv));
            let a = axis[k];
            let len = f64::from(add(add(mul(a[0], a[0]), mul(a[2], a[2])), mul(a[1], a[1]))).sqrt();
            axis[k] = if len == 0.0 {
                [0.0; 3]
            } else {
                let inv = div(ONE, len as f32);
                a.map(|x| mul(x, inv))
            };
        }
        // `ucomiss`/`jnp` on equal: only a brake of exactly 1 skips the drive.
        if self.brake != ONE {
            let ramp = self.donut_ramp;
            let donut = if 0.0 > ramp {
                0.0
            } else if ramp > f32::from_bits(CAR_DONUT_RAMP_CAP) {
                f32::from_bits(CAR_DONUT_RAMP_CAP)
            } else {
                ramp
            };
            let g = car_clamp01(sub(ONE, mul(self.speed_ratio, f32::from_bits(TWO))));
            let mult = add(mul(donut, g), ONE);
            for k in 0..2 {
                let f = mul(mul(mul(mul(self.slope_factor, mult), fade), dt), torque[k]);
                let impulse = [mul(axis[k][0], f), mul(axis[k][1], f), mul(axis[k][2], f), mul(f, 0.0)];
                car.wake();
                car.body().motion.apply_point_impulse(impulse, [bottom[k][0], bottom[k][1], bottom[k][2], 0.0]);
            }
        }
        let enough = n >= 3 || self.wheels.len() as u32 == n;
        if comiss_not_above(self.donut_side_power, 0.0) || !enough || self.gearbox.gear == 0 {
            self.donut_steer = 0.0;
            self.donut_tail(dt, back_out);
            return Ok(());
        }
        if comiss_not_above(self.brake, p9)
            || comiss_not_above(self.throttle, p9)
            || (comiss_not_above(f32::from_bits(CAR_DONUT_KMH), self.speed_kmh) && comiss_not_above(self.donut_time, f32::from_bits(CAR_SMALL)))
        {
            self.donut_tail(dt, back_out);
            return Ok(());
        }
        let a = self.donut_time;
        let e1 = car_clamp01(mul(a, f32::from_bits(HALF)));
        let e2 = car_clamp01(mul(sub(a, ONE), f32::from_bits(CAR_DONUT_BOOST_RAMP)));
        let s = self.steer_input;
        let phase = add(mul(mul(div(f32::from_bits(CAR_DONUT_TABLE), f32::from_bits(CAR_TWO_PI)), clock), f32::from_bits(CAR_DONUT_CLOCK_SCALE)), f32::from_bits(HALF));
        let wobble = mul(mul(sub(ONE, mul(s, s)), mercs2_core::sine::sine(mercs2_core::x86::cvttss2si(phase) as u32 & 0x1FFF)), f32::from_bits(CAR_DONUT_WOBBLE));
        self.donut_steer = car_lerp(f32::from_bits(CAR_DONUT_STEER_RATE), dt, self.donut_steer, s);
        let mass = car.body().motion.mass();
        let q = mul(mul(add(self.donut_steer, wobble), e1), self.donut_side_power);
        let side = [mul(mul(mul(q, col0[0]), mass), dt), mul(mul(mul(q, 0.0), mass), dt), mul(mul(mul(col0[2], q), mass), dt)];
        let mass = car.body().motion.mass();
        let b = mul(mul(self.donut_boost, self.throttle), e2);
        let boost = [mul(mul(mul(col2[0], b), mass), dt), mul(mul(mul(b, 0.0), mass), dt), mul(mul(mul(col2[2], b), mass), dt)];
        let point = [sub(origin[0], col2[0]), sub(origin[1], col2[1]), sub(origin[2], col2[2]), 0.0];
        let slope = self.slope_factor;
        let impulse = [mul(add(boost[0], side[0]), slope), mul(add(boost[1], side[1]), slope), mul(add(boost[2], side[2]), slope), 0.0];
        car.wake();
        car.body().motion.apply_point_impulse(impulse, point);
        let r = add(self.donut_ramp, dt);
        self.donut_ramp = car_clamp01(r);
        self.donut_tail(dt, dt);
        Ok(())
    }

    /// `0x44A970`'s tail (`0x44B3EE`): `+0x40` = `add` + `+0x40` (SSE); `+0x44` −= dt · 0.5, then 0 when
    /// below 0 or the gear is reverse.
    fn donut_tail(&mut self, dt: f32, add: f32) {
        use mercs2_physics::hkp::sse::{mul, sub};
        let ramp = sub(self.donut_ramp, mul(dt, f32::from_bits(HALF)));
        self.donut_time = mercs2_physics::hkp::sse::add(add, self.donut_time);
        self.donut_ramp = if 0.0 > ramp || self.gearbox.gear == 0 { 0.0 } else { ramp };
    }

    /// The actor's slot 9, the wheel cast schedule `0x44D9B0(ecx = actor; dt, first)` (`ret 8`), on the
    /// actor's body `body`, whose owner's byte `+0x40` (vtable `+0x30` = `0x42C090`, asked at `0x44D9C7` and
    /// again at `0x44DB42`) is `owner_flag_40`, through `rays` (the owner, its phantom's cast and the hit
    /// roots' links). Its caller is the substep walker `0x416AD0` (`0x416B0C`, from `0x41405E` in the
    /// substep `0x413F90`), which runs slot 9 of each action on the list at `[0x117504C] + 0x24C` with the
    /// substep time and `first` = (the substep's index is 0), before the world's step.
    ///
    /// 1. With the owner's `+0x40` set or [`CarActor::cast_index`] −1 (`0x44D9CB`, `0x44D9DA`): every wheel
    ///    in order is cast ([`CarActor::wheel_cast`], `0x44DAF8`–`0x44DB29`).
    /// 2. Else a wheel is cast when `first` is set, or the body's squared speed ((x² + y²) + z², SSE) is
    ///    above [`CAR_CAST_SPEED_SQUARED`], or, with more than one wheel (`jbe`, unsigned), some wheel after
    ///    the first has a normal whose cosine with the first's ((z·z′ + y·y′) + x·x′, SSE) is below
    ///    [`CAR_CAST_NORMAL_COS`] (`0x44DA38`–`0x44DA89`); that wheel is the one [`CarActor::cast_index`]
    ///    names (`0x44DA93`–`0x44DAA4`). Without one nothing is cast and nothing changes.
    /// 3. After a cast (`0x44DAB1`): the index + 1, 0 once it equals the wheel count, and −1 when any
    ///    wheel's [`CarActorWheel::hit_guid`] is 0 (`0x44DAE2`, `0x44DB2D`).
    /// 4. With the owner's `+0x40` set, the forward cast `0x44CE10(actor, dt)` (`0x44DB50`): every return of
    ///    the schedule after a cast or without one reaches it, and it is the schedule's last call, so the caller
    ///    runs it after this answers `Ok` ([`CarActor::after_casts`]), once the phantom's world is free to read.
    ///
    /// An index the round robin reaches past the wheels (a car without wheels: step 1 leaves the index 0,
    /// and the next cast reads the actor's first wheel slot, which the ctor never filled) is a retail read
    /// of an unwritten pointer (`0x44DA9C`): an error (retail-defect catalog #57).
    pub fn wheel_casts<H: Copy + std::fmt::Debug>(&mut self, body: &mercs2_physics::hkp::RigidBody, owner_flag_40: bool, rays: &mut CarRays<H>, dt: f32, first: bool) -> Result<(), String> {
        use mercs2_physics::hkp::sse::{add, mul};
        let n = self.wheels.len();
        if owner_flag_40 || self.cast_index == -1 {
            for k in 0..n {
                self.wheel_cast(k, body, rays, dt)?;
            }
        } else {
            let v = body.motion.linear_velocity;
            let mut cast = first || add(add(mul(v[0], v[0]), mul(v[1], v[1])), mul(v[2], v[2])) > f32::from_bits(CAR_CAST_SPEED_SQUARED);
            if !cast && n > 1 {
                let w0 = self.wheels[0].normal;
                let cos = f32::from_bits(CAR_CAST_NORMAL_COS);
                cast = self.wheels[1..].iter().any(|w| cos > add(add(mul(w.normal[2], w0[2]), mul(w.normal[1], w0[1])), mul(w.normal[0], w0[0])));
            }
            if !cast {
                return Ok(());
            }
            let k = usize::try_from(self.cast_index).ok().filter(|&k| k < n).ok_or_else(|| {
                format!("the wheel cast schedule 0x44D9B0 casts wheel {} of {n}: the actor's wheel slot at 0x44DA9C was never written (retail-defect catalog #57)", self.cast_index)
            })?;
            self.wheel_cast(k, body, rays, dt)?;
        }
        self.cast_index = self.cast_index.wrapping_add(1);
        if self.cast_index as u32 == n as u32 {
            self.cast_index = 0;
        }
        if self.wheels.iter().any(|w| w.hit_guid == 0) {
            self.cast_index = -1;
        }
        Ok(())
    }

    /// `0x44D9B0`'s tail (`0x44DB37`–`0x44DB50`), after [`Self::wheel_casts`]: with the owner's `+0x40` set, the
    /// forward cast `0x44CE10(actor, dt)` ([`CarActor::forward_cast`]) on the body and the main link's shape (the
    /// actor's body `+0x260` is link 0's, the main link's: [`HavokGame::insert_car`]).
    /// The answer: the link the cast struck, whose owner's calls the caller makes ([`HavokGame::owner_strike`]).
    fn after_casts(body: &mercs2_physics::hkp::RigidBody, owner_flag_40: bool, main_link: Option<CarMainLink>, forward: &mut dyn CarForwardCast, dt: f32) -> Result<Option<CarStruckLink>, String> {
        if !owner_flag_40 {
            return Ok(None);
        }
        let link = main_link.ok_or("the forward cast 0x44CE10 reads the actor's body shape: the port's main link is missing")?;
        Ok(match Self::forward_cast(body, link.shape, dt, forward)? {
            CarForwardExit::Struck(l) => Some(l),
            _ => None,
        })
    }

    /// The forward cast `0x44CE10(actor, dt)` (`ret 8`) on the actor's body `body` (`+0x260`) and its shape
    /// `shape` (`+0x10`), every step SSE in the listing's operand order unless said:
    ///
    /// 1. d = (v.x·u.x + v.y·u.y) + u.z·v.z with v the linear velocity (`+0x1A0`) and u the rotation's second
    ///    column (`+0xF0`); v′ = v − u·d; the speed s = √((v′z² + v′y²) + v′x²) (the root `0x401740`, x87 at 53
    ///    bits). With [`CAR_FORWARD_CAST_SPEED`] above s (`fcomip`/`ja`, so a NaN goes on) it returns
    ///    (`0x44CF14`).
    /// 2. The direction n = v′ normalized by `0x401630` (its own sum (x² + y²) + z², the root at 53 bits, and
    ///    1.0 / f32(root) times x, y, z, the factor first for y and z; a root equal to 0 gives 0, which s ≥ 10
    ///    never reaches).
    /// 3. The shape's getAabb (vtable `+0x1C`) at the identity `[0xBF65A0]` with tolerance 0: the radius
    ///    r = (max.x − min.x)·0.5, the length L = ((f32(s)·dt)·2.0 + (max.z − min.z)·0.5) + 0.2, the height
    ///    c = (min.y + max.y)·0.5; start = c·u + p per lane with p the translation (`+0x110`), end = start + L·n
    ///    (x: start.x + L·n.x; y and z: start + n·L).
    /// 4. The game shape cast ([`CarForwardCast`], `0x414CD0`): a miss returns (`0x44D13A`).
    /// 5. A hit: unless its `0x2003` property is above 0 (`comiss`/`jbe`, a NaN returns) it returns; then with
    ///    getMass m, ((m·f32(s))·f32(s))·0.5 (x87) below the property (`jb`, a NaN returns) returns; then m at
    ///    or below the `0x2007` property (`jbe`, a NaN returns) returns; then no link or an ownerless link returns.
    /// 6. Else the link owner's vtable `+0xB0` and `+0xB4` (dt, the link, the record's `+0x24` and `+0x28`, 0,
    ///    {0xEEEEFFFF, 0}; `0x44D201`–`0x44D279`; all 15 owner vtables hold `0x433770` / `0x433820`): the answer
    ///    [`CarForwardExit::Struck`] with the link, whose calls the caller makes ([`HavokGame::owner_strike`]).
    ///
    /// The function writes nothing but its stack (gated): it changes no actor or body word. The answer names the
    /// return it took ([`CarForwardExit`]).
    pub fn forward_cast(body: &mercs2_physics::hkp::RigidBody, shape: &RootShape, dt: f32, forward: &mut dyn CarForwardCast) -> Result<CarForwardExit, String> {
        use mercs2_physics::hkp::body::IDENTITY_TRANSFORM;
        use mercs2_physics::hkp::sse::{add, div, mul, sub};
        use mercs2_physics::hkp::x87::{fmul, fsqrt, ld};
        let m = &body.motion;
        let u = m.rotation[1];
        let p = m.translation;
        let v = m.linear_velocity;
        let d = add(add(mul(v[0], u[0]), mul(v[1], u[1])), mul(u[2], v[2]));
        let vp = [sub(v[0], mul(u[0], d)), sub(v[1], mul(u[1], d)), sub(v[2], mul(u[2], d))];
        let s = fsqrt(add(add(mul(vp[2], vp[2]), mul(vp[1], vp[1])), mul(vp[0], vp[0])));
        if ld(f32::from_bits(CAR_FORWARD_CAST_SPEED)) > s {
            return Ok(CarForwardExit::Slow);
        }
        let speed = mercs2_physics::hkp::x87::st(s);
        let n = {
            let len = fsqrt(add(add(mul(vp[0], vp[0]), mul(vp[1], vp[1])), mul(vp[2], vp[2])));
            if len == 0.0 {
                [0.0; 3]
            } else {
                let inv = div(ONE, mercs2_physics::hkp::x87::st(len));
                [mul(vp[0], inv), mul(inv, vp[1]), mul(inv, vp[2])]
            }
        };
        let b = shape.get_aabb(&IDENTITY_TRANSFORM, 0.0);
        let half = f32::from_bits(HALF);
        let radius = mul(sub(b.max[0], b.min[0]), half);
        let length = add(add(mul(mul(speed, dt), f32::from_bits(TWO)), mul(sub(b.max[2], b.min[2]), half)), f32::from_bits(CAR_FORWARD_CAST_MARGIN));
        let c = mul(add(b.min[1], b.max[1]), half);
        let start = [add(mul(c, u[0]), p[0]), add(mul(c, u[1]), p[1]), add(mul(c, u[2]), p[2])];
        let end = [add(start[0], mul(length, n[0])), add(start[1], mul(n[1], length)), add(start[2], mul(n[2], length))];
        let query = CarForwardCastQuery { radius, start, end, filter: CAR_FORWARD_CAST_FILTER };
        let Some(hit) = forward.cast(&query)? else {
            return Ok(CarForwardExit::Miss);
        };
        use std::cmp::Ordering::{Equal, Greater};
        if hit.property_2003.partial_cmp(&0.0) != Some(Greater) {
            return Ok(CarForwardExit::Property2003);
        }
        let mass = ld(m.mass());
        let energy = fmul(fmul(fmul(mass, ld(speed)), ld(speed)), ld(half));
        if !matches!(energy.partial_cmp(&ld(hit.property_2003)), Some(Greater | Equal)) {
            return Ok(CarForwardExit::Energy);
        }
        if mass.partial_cmp(&ld(hit.property_2007)) != Some(Greater) {
            return Ok(CarForwardExit::Mass);
        }
        match hit.link {
            CarForwardHitLink::None => Ok(CarForwardExit::NoLink),
            CarForwardHitLink::Ownerless => Ok(CarForwardExit::NoOwner),
            CarForwardHitLink::Owner(link) => Ok(CarForwardExit::Struck(link)),
        }
    }

    /// The per-wheel cast `0x44E2C0(dt)` (esi = wheel `k`, edi = the actor; `ret 4`):
    ///
    /// 1. T = the body's transform times the wheel's [`CarActorWheel::transform`] (setMul `0x893550`); the
    ///    ray from T's translation down T's second column times −1 ([`MINUS_ONE`]) by `Radius` + the cast
    ///    length (SSE, `0x44E416`–`0x44E496`).
    /// 2. The owner raycast `0x432A30(owner; from, out, owner +0x10)` (EAX = &to): the phantom on
    ///    ([`CarRayOwner::phantom_on`], `0x4327D0`), then
    ///    [`mercs2_physics::hkp::raycast::phantom_game_ray`] on its AABB with the owner's guid as the ignore
    ///    key.
    /// 3. No link in the record (no hit, `0x44E4DA`): `+0x34` = 0 and nothing else (`0x44E5F2`).
    /// 4. Else the normal `+0x1C`, the point `+0x28`, the surface `+0x38` and its byte `+0x3C` (`0x44E50C`–
    ///    `0x44E542`); then, the link's owner being set (`0x44E546`; a hit root without one is refused by
    ///    the collector, so the port has none: an error), `+0x34` = its guid and `+0x40` = the link's
    ///    `+0x54` (`0x44E54C`–`0x44E555`). With [`CarActor::can_crush`] the crush `0x412710` / `0x4339D0`
    ///    follows (`0x44E565`–`0x44E5E3`), which is not ported: an error.
    ///
    /// `dt` is read only by the crush.
    fn wheel_cast<H: Copy + std::fmt::Debug>(&mut self, k: usize, body: &mercs2_physics::hkp::RigidBody, rays: &mut CarRays<H>, dt: f32) -> Result<(), String> {
        use mercs2_physics::hkp::sse::{add, mul};
        let w = &self.wheels[k];
        let t = mercs2_physics::hkp::shape::set_mul(&body_transform(body), &w.transform);
        let m1 = f32::from_bits(MINUS_ONE);
        let reach = add(w.radius, w.cast_length);
        let from = [t[12], t[13], t[14]];
        let to = [0, 1, 2].map(|i| add(t[12 + i], mul(mul(t[4 + i], m1), reach)));
        let p = {
            let (world, listener) = rays.world.havok();
            rays.owner.phantom_on(world, rays.main_link, listener)?
        };
        let aabb = {
            let b = &rays.world.havok().0.aabb_phantom(p).aabb;
            [b.min, b.max]
        };
        let links: &dyn CarRayWorld<H> = &*rays.world;
        let hit = phantom_game_ray(&mut CarPhantomCast { world: links, phantom: p }, &aabb, from, to, rays.owner.guid, &|r| links.owner_of(r), &mut |r| links.shape(r))?;
        let w = &mut self.wheels[k];
        let Some(h) = hit else {
            w.hit_guid = 0;
            return Ok(());
        };
        w.normal = h.normal;
        w.hit_point = h.point;
        w.surface = h.surface;
        w.surface_flag = h.surface_flag;
        let guid = links.owner_of(h.root).ok_or_else(|| format!("the wheel cast 0x44E2C0: the hit root {:?} has no link owner (0x44E546)", h.root))?;
        w.hit_guid = guid;
        w.link_index = links.link_index(h.root)?;
        if self.can_crush {
            return Err(format!("the wheel cast 0x44E2C0 of a car whose CanCrush is 1 hit owner 0x{guid:08X} (dt {dt}): the crush 0x412710 / 0x4339D0 (0x44E565) is not ported"));
        }
        Ok(())
    }

    /// The suspension and tyres `0x449DC0(actor, dt)` on the actor's body `car`, with the tyres' process
    /// static `latch`, in its order:
    ///
    /// 1. `0x44A550` ([`car_contacts`]): the wheels whose contact time is 0.4.
    /// 2. The handbrake ramp `+0x50` (`0x449EA5`–`0x449F62`): 1 when `+0x34` is not 0 (`ucomiss`, a NaN
    ///    not 0); else below [`CAR_RAMP_SLOW_KMH`] km/h eased toward 0 at rate 0.5 ([`car_lerp`]); else above
    ///    [`CAR_RAMP_HIGH`] less dt · 0.1; else eased toward 0 at 0.975 with the throttle or the steering
    ///    above 0.5, 0.95 without.
    /// 3. The steering `0x44F680` ([`CarActor::steer`]) on each wheel that does not steer and on the first
    ///    that does; each later steered wheel copies the last steered one's axes, angles and share
    ///    (x87 `fld`/`fstp`, `0x44A0C5`–`0x44A112`) and becomes the one the next copies.
    /// 4. On each wheel in order: the spring `0x44E600` ([`CarActor::spring`]) into its impulse record
    ///    (zeroed, `0x449F6D`), the tyre coefficients `0x44F050` ([`CarActor::tyre`]) with the count of
    ///    step 1, and its axle's sums `0x44F4E0` ([`CarActor::axle_sum`]).
    /// 5. Each axle with a wheel: its sums times 1/count (`cvtsi2ss`, `divss`) when there are more than
    ///    one, the axle friction `0x4571B0` ([`car_axle_friction`]) times dt and the pit blend
    ///    (`PitNear…` for the steered axle unless `+0x280` is set, `0x44A37E`–`0x44A3B4`), and wake +
    ///    applyPointImpulse at the axle's mean sway point.
    /// 6. Each wheel's record: its impulse's x and z times 1 − `+0x178`, wake + applyPointImpulse at the
    ///    wheel's hardpoint.
    ///
    /// The rigid inverse of the body's matrix at its start (`0x4017A0`) is read by nothing; each axle's
    /// byte `+0x30`, cleared by `0x44F4E0` for a wheel whose `+0x118` is not below 0, is read by nothing.
    fn suspension(&mut self, car: &mut dyn CarBody, dt: f32, latch: &mut CarGripLatch) {
        use mercs2_physics::hkp::sse::{add, div, mul, sub};
        let contacts = car_contacts(&self.wheels);
        // `ucomiss`/`jnp` on equal: a NaN is not 0, as with `!=`.
        if self.handbrake != 0.0 {
            self.handbrake_ramp = ONE;
        } else if f32::from_bits(CAR_RAMP_SLOW_KMH) > self.speed_kmh {
            self.handbrake_ramp = car_lerp(f32::from_bits(HALF), dt, self.handbrake_ramp, 0.0);
        } else if self.handbrake_ramp > f32::from_bits(CAR_RAMP_HIGH) {
            self.handbrake_ramp = sub(self.handbrake_ramp, mul(dt, f32::from_bits(CAR_RAMP_FALL)));
        } else {
            let half = f32::from_bits(HALF);
            let rate = f32::from_bits(CAR_RAMP_RATES[usize::from(self.throttle > half || self.steer_input > half)]);
            self.handbrake_ramp = car_lerp(rate, dt, self.handbrake_ramp, 0.0);
        }
        let mut wheels = std::mem::take(&mut self.wheels);
        let mut last: Option<usize> = None;
        for i in 0..wheels.len() {
            match (wheels[i].steers, last) {
                (true, Some(f)) => {
                    use mercs2_physics::hkp::x87::{ld, st};
                    let from = wheels[f].clone();
                    let w = &mut wheels[i];
                    w.side = from.side.map(|x| st(ld(x)));
                    w.forward = from.forward.map(|x| st(ld(x)));
                    w.steer_angle = st(ld(from.steer_angle));
                    w.shown_steer = st(ld(from.shown_steer));
                    w.steer_share = st(ld(from.steer_share));
                    last = Some(i);
                }
                (steers, _) => {
                    self.steer(&mut wheels[i], car.body(), dt);
                    if steers {
                        last = Some(i);
                    }
                }
            }
        }
        let mut records = vec![[0.0f32; 6]; wheels.len()];
        let mut axles = [CarAxle::default(); 2];
        let count = wheels.len() as u32;
        for (w, r) in wheels.iter_mut().zip(records.iter_mut()) {
            self.spring(w, car.body(), dt, r);
            self.tyre(w, dt, contacts, count, latch);
            self.axle_sum(w, car.body(), &mut axles);
        }
        let u = sub(ONE, div(self.timer, self.pit_blend_span));
        let blend = sub(ONE, mul(mul(u, u), u));
        for (j, ax) in axles.iter_mut().enumerate() {
            if ax.count == 0 {
                continue;
            }
            if ax.count > 1 {
                let inv = div(ONE, ax.count as f32);
                for k in 0..3 {
                    ax.point[k] = mul(ax.point[k], inv);
                    ax.forward[k] = mul(ax.forward[k], inv);
                }
                for k in 0..3 {
                    ax.side[k] = mul(inv, ax.side[k]);
                }
                ax.coef = ax.coef.map(|c| mul(inv, c));
                ax.count = 1;
            }
            let out = car_axle_friction(car.body(), ax);
            let near = (j == 0) == (self.moving_forward == 0);
            let f = add(mul(self.pit_wheel_friction[usize::from(!near)], blend), sub(ONE, blend));
            let impulse = [mul(mul(out[0], dt), f), mul(mul(out[1], dt), f), mul(mul(out[2], dt), f), 0.0];
            car.wake();
            car.body().motion.apply_point_impulse(impulse, [ax.point[0], ax.point[1], ax.point[2], 0.0]);
        }
        let k = sub(ONE, self.slope_factor);
        for r in &records {
            car.wake();
            car.body().motion.apply_point_impulse([mul(r[0], k), r[1], mul(r[2], k), 0.0], [r[3], r[4], r[5], 0.0]);
        }
        self.wheels = wheels;
    }

    /// The steering `0x44F680(dt, body, steering)` (edi = the actor, esi = the wheel; the steering is
    /// `+0x28`). A wheel that does not steer takes the body's first column as its side axis and its third
    /// as its forward axis, and nothing else. A steered wheel:
    ///
    /// 1. The side axis: (1, 0, 0) turned by the quaternion (s·q, s) with q = up · −(angle / 2) and
    ///    s = f32(1 / √(1 + |q|²)) (x87, 53 bits; 0 when that sum compares equal to 0), as Havok's rotate
    ///    gives it (each SSE operation in the listing's order, `0x44F7CC`–`0x44F8C6`), times 2, then
    ///    turned by the body's rotation (`0x88EB30`); the forward axis side × up.
    /// 2. The angle from the share: `+0x90` = `SteerMaxAngle` · `+0x0C`. The lock: `SteerMaxAngle` ·
    ///    (1 − loss · `+0x16C`), the loss `HighSpeedSteerLoss`, times its `NoThrottleMulti` (brake not above
    ///    1e-4) or `BrakeMulti` when the throttle is not above 1e-4.
    /// 3. With `SteeringInertia` below 0 (rate mode): back toward 0 ([`car_lerp`]) at
    ///    `SteerNoInputInertia` with no steering, at `SteerDiffSignInertia` against it; then toward
    ///    lock · steering by at most (`SteerSpeed` + (`LowSpeedSteerSpeed` − `SteerSpeed`) · (1 −
    ///    min(km/h / `LowSpeedLimit`, 1), or the limit itself when it compares equal to 0)) · (1 − loss) ·
    ///    dt. Else eased toward lock · steering at `SteeringInertia`, `SteerNoInputInertia` with no
    ///    steering, `SteerDiffSignInertia` against it.
    /// 4. `+0x84` eased by min(5·dt, 1) toward `SteerMaxAngle` · angle / lock (0 for a lock equal to 0);
    ///    `+0x0C` = angle / `SteerMaxAngle` (0 for one equal to 0).
    fn steer(&self, w: &mut CarActorWheel, body: &mercs2_physics::hkp::RigidBody, dt: f32) {
        use mercs2_physics::hkp::sse::{add, div, mul, sub};
        use mercs2_physics::hkp::x87::{fdiv, fsqrt, st};
        let r = &body.motion.rotation;
        if !w.steers {
            w.side = [r[0][0], r[0][1], r[0][2]];
            w.forward = [r[2][0], r[2][1], r[2][2]];
            return;
        }
        let zero = 0.0f32;
        let half = mul(w.steer_angle, f32::from_bits(HALF));
        let up = [r[1][0], r[1][1], r[1][2]];
        let nh = sub(f32::from_bits(MINUS_ZERO), half);
        let (qx, qy, qz) = (mul(nh, up[0]), mul(up[1], nh), mul(up[2], nh));
        let n = add(add(add(mul(qx, qx), mul(qz, qz)), mul(qy, qy)), ONE);
        let s = if n == 0.0 { zero } else { st(fdiv(1.0, fsqrt(n))) };
        let b = mul(qy, s);
        let a = mul(s, qx);
        let c = mul(qz, s);
        let wv = sub(mul(s, s), f32::from_bits(HALF));
        let w0 = mul(wv, zero);
        let c0 = mul(c, zero);
        let b0 = mul(b, zero);
        let dot = add(add(a, b0), c0);
        let x1 = add(mul(dot, a), wv);
        let y1 = add(mul(b, dot), w0);
        let a0 = mul(a, zero);
        let z1 = add(mul(c, dot), w0);
        let y2 = add(mul(sub(c, a0), s), y1);
        let x2 = add(mul(s, sub(b0, c0)), x1);
        let z2 = add(mul(sub(a0, b), s), z1);
        let two = f32::from_bits(TWO);
        let t = body_transform(body);
        let side = mercs2_physics::hkp::shape::rotate(&t, &[mul(x2, two), mul(y2, two), mul(z2, two)]);
        w.side = side;
        w.forward = [sub(mul(side[1], up[2]), mul(side[2], up[1])), sub(mul(side[2], up[0]), mul(side[0], up[2])), sub(mul(side[0], up[1]), mul(side[1], up[0]))];
        let max = w.steer_max_angle;
        let angle = mul(max, w.steer_share);
        w.steer_angle = angle;
        let small = f32::from_bits(CAR_SMALL);
        let [loss, brake_multi, no_throttle_multi] = self.high_speed_steer_loss;
        let loss = if small > self.throttle { mul(if small > self.brake { no_throttle_multi } else { brake_multi }, loss) } else { loss };
        let keep = sub(ONE, mul(loss, self.speed_ratio));
        let lock = mul(max, keep);
        let input = self.steer_input;
        if zero > self.steering_inertia {
            let back = if input == 0.0 {
                Some(self.steer_no_input_inertia)
            } else if zero > mul(angle, input) {
                Some(self.steer_diff_sign_inertia)
            } else {
                None
            };
            if let Some(rate) = back {
                w.steer_angle = car_lerp(rate, dt, angle, 0.0);
            }
            let lsl = self.low_speed_limit;
            let low = if lsl == 0.0 {
                lsl
            } else {
                let q = div(self.speed_kmh, lsl);
                sub(ONE, if ONE > q { q } else { ONE })
            };
            let now = w.steer_angle;
            let delta = sub(mul(lock, input), now);
            let speed = add(mul(sub(self.low_speed_steer_speed, self.steer_speed), low), self.steer_speed);
            let step = mul(mul(speed, keep), dt);
            let neg = sub(f32::from_bits(MINUS_ZERO), step);
            let d = if neg > delta {
                neg
            } else if delta > step {
                step
            } else {
                delta
            };
            w.steer_angle = add(now, d);
        } else {
            let rate = if input == 0.0 {
                self.steer_no_input_inertia
            } else if zero > mul(angle, input) {
                self.steer_diff_sign_inertia
            } else {
                self.steering_inertia
            };
            w.steer_angle = car_lerp(rate, dt, angle, mul(lock, input));
        }
        let ratio = if lock == 0.0 { zero } else { div(w.steer_angle, lock) };
        let k = mul(dt, f32::from_bits(FIVE));
        let k = if ONE > k { k } else { ONE };
        w.shown_steer = add(mul(sub(mul(max, ratio), w.shown_steer), k), w.shown_steer);
        w.steer_share = if max == 0.0 { zero } else { div(w.steer_angle, max) };
    }

    /// The spring `0x44E600(record, dt, actor)` (edi = the body, esi = the wheel), its impulse into
    /// `record` (x, y, z, then the point):
    ///
    /// 1. The body's transform times the wheel's (`0x893550`, setMul in place): its translation is the
    ///    hardpoint `+0x48`, its second column times −1 the down axis; `+0x54` = hardpoint + down ·
    ///    (cast length + radius).
    /// 2. `+0x00` −= dt, not below 0.
    /// 3. With no hit (`+0x34` not above 0 as an int): `+0x04` −= dt, not below 0; `+0x34` = 0.
    /// 4. With a hit: `+0x04` eased toward 1 at 0.9, `+0x00` = 0.4; the hit's fraction along the cast
    ///    (n·hit − n·top) / (n·cast) clamped to [0, 1] (1 when (n·cast)² is not above 1e-4); x = (cast
    ///    length + radius) · fraction − radius; `+0x54` = top + down · (radius + x); the force f =
    ///    (`SuspStrength` · (cast length − x) − (x − `+0x08` · cast length) / dt · `SuspDamp`) · getMass;
    ///    when f is above 0 or the actor's `+0x27C` above 1e-4 the record is (normal · f · dt, top).
    /// 5. `+0x08` = x / cast length (the cast length itself with no hit), 1 when the cast length is not
    ///    above 0.
    fn spring(&self, w: &mut CarActorWheel, body: &mercs2_physics::hkp::RigidBody, dt: f32, record: &mut [f32; 6]) {
        use mercs2_physics::hkp::sse::{add, div, mul, sub};
        use mercs2_physics::hkp::x87::{ld, st};
        let t = mercs2_physics::hkp::shape::set_mul(&body_transform(body), &w.transform);
        let m1 = f32::from_bits(MINUS_ONE);
        let down = [mul(t[4], m1), mul(t[5], m1), mul(t[6], m1)];
        w.hardpoint = [t[12], t[13], t[14]];
        let reach = add(w.cast_length, w.radius);
        let hp = w.hardpoint;
        w.contact = [add(hp[0], mul(down[0], reach)), add(hp[1], mul(down[1], reach)), add(hp[2], mul(down[2], reach))];
        let z = sub(w.state_00, dt);
        w.state_00 = if z > 0.0 { z } else { 0.0 };
        let len = w.cast_length;
        let x = if (w.hit_guid as i32) > 0 {
            w.ramp_04 = car_lerp(f32::from_bits(CAR_RAMP_04_RATE), dt, w.ramp_04, ONE);
            w.state_00 = f32::from_bits(CAR_CONTACT_TIME);
            let (n, c, h) = (w.normal, w.contact, w.hit_point);
            let dn = add(add(mul(sub(c[1], hp[1]), n[1]), mul(sub(c[2], hp[2]), n[2])), mul(sub(c[0], hp[0]), n[0]));
            let fraction = if mul(dn, dn) > f32::from_bits(CAR_SMALL) {
                let hn = add(add(mul(h[2], n[2]), mul(h[1], n[1])), mul(h[0], n[0]));
                // `comiss` 0 > t → 0, else t > 1 → 1, else t: `f32::clamp`'s order (a NaN and −0 kept).
                div(sub(sub(sub(hn, mul(n[0], hp[0])), mul(n[1], hp[1])), mul(n[2], hp[2])), dn).clamp(0.0, ONE)
            } else {
                ONE
            };
            let x = sub(mul(add(len, w.radius), fraction), w.radius);
            let prev = mul(w.extension, len);
            let rx = add(w.radius, x);
            w.contact = [add(hp[0], mul(rx, down[0])), add(hp[1], mul(down[1], rx)), add(hp[2], mul(down[2], rx))];
            let compression = sub(w.cast_length, x);
            let rate = mul(div(sub(x, prev), dt), w.damp);
            let f = mul(sub(mul(w.strength, compression), rate), body.motion.mass());
            if f > 0.0 || self.timer > f32::from_bits(CAR_SMALL) {
                let j = mul(f, dt);
                *record = [mul(n[0], j), mul(n[1], j), mul(n[2], j), st(ld(hp[0])), st(ld(hp[1])), st(ld(hp[2]))];
            }
            x
        } else {
            let r = sub(w.ramp_04, dt);
            w.ramp_04 = if r > 0.0 { r } else { 0.0 };
            w.hit_guid = 0;
            len
        };
        w.extension = if w.cast_length > 0.0 { div(x, w.cast_length) } else { ONE };
    }

    /// The tyre coefficients `0x44F050(dt, contacts)` (esi = the wheel, edi = the actor), `contacts` the
    /// count of `0x44A550` and `count` the actor's wheels (`+0x208`, `fild` taken unsigned):
    ///
    /// 1. f0 = grip · `+0x10`, s0 = grip · `+0x14`, stored as `+0x94`, `+0x98`.
    /// 2. With the contact time above 0: low = 1 − min(km/h / `LowSpeedLimit`, 1) (0 for a limit equal
    ///    to 0); fwd = (low · 3 + (1 − low)) · (1 − throttle) · `FrictionFwd`; side = `FrictionSide`.
    ///    - Braking (brake above 0), r = min(km/h / limit, 1) (0 for a limit equal to 0): with `+0x118`
    ///      below 0, fwd = (1 − brake) · fwd + `Brake` · brake, side = (1 − r) · fwd + r · `FrictionSide`,
    ///      for a wheel that does not steer times 1 − |steering| · `+0x16C` · 0.15; else fwd = `Brake`
    ///      under 25 (km/h)², else `+0x118`. In reverse (gear 0) the blend's target is
    ///      (1 − low) · |steering| (x87 `fabs`), times the brake when `+0x18` is not above 1e-4.
    ///    - Else with the handbrake ramp above 0.01: the side coefficient `EmergencyBrake` · `+0x34` when
    ///      `EmergencyBrake` is above 1, else (ramp · ((1 − |steering| · (0.75 or 0.55 steered)) ·
    ///      `EmergencyBrake` · 0.67 + 0.33) + (1 − ramp)) · `FrictionSide`; fwd = (1 − ramp) · fwd + ramp ·
    ///      side.
    /// 3. `+0x18` eased toward the target at 0.99, at 0 (a jump) when the target is above it; rev =
    ///    `Rev180FrictionMulti` · `+0x18` + (1 − `+0x18`); share = f32(contacts / count) (x87);
    ///    fwd' = rev · fwd · share · `+0x04`, side' = (`HiSpeedGrip` · ratio + (1 − ratio)) · rev · side ·
    ///    share · `+0x04`; with the static L ([`CarGripLatch`]) `+0x94` = (1 − L) · fwd' + f0 · L,
    ///    `+0x98` = (1 − L) · side' + s0 · L.
    /// 4. `+0x10` = `+0x94` / grip, `+0x14` = `+0x98` / grip; 0 when grip is not above 0.
    fn tyre(&self, w: &mut CarActorWheel, dt: f32, contacts: i32, count: u32, latch: &mut CarGripLatch) {
        use mercs2_physics::hkp::sse::{add, div, mul, sub};
        use mercs2_physics::hkp::x87::{fdiv, ld, st};
        let grip = w.grip;
        let f0 = mul(grip, w.fwd_share);
        w.fwd_coef = f0;
        let s0 = mul(grip, w.side_share);
        w.side_coef = s0;
        if w.state_00 > 0.0 {
            let lsl = self.low_speed_limit;
            let fs = w.friction_side;
            let q = mul(sub(ONE, self.throttle), w.friction_fwd);
            let low = if lsl == 0.0 {
                0.0
            } else {
                let r = div(self.speed_kmh, lsl);
                sub(ONE, if ONE > r { r } else { ONE })
            };
            let moving = sub(ONE, low);
            let mut fwd = mul(add(mul(low, f32::from_bits(CAR_TYRE_STANDSTILL)), moving), q);
            let mut side = fs;
            let mut target = 0.0f32;
            let brake = self.brake;
            if brake > 0.0 {
                let r = if lsl == 0.0 {
                    0.0
                } else {
                    let r = div(self.speed_kmh, lsl);
                    if ONE > r {
                        r
                    } else {
                        ONE
                    }
                };
                let ov = w.brake_override;
                if 0.0 > ov {
                    fwd = add(mul(sub(ONE, brake), fwd), mul(w.brake, brake));
                    side = add(mul(sub(ONE, r), fwd), mul(r, fs));
                    if !w.steers {
                        let k = mul(mul(self.steer_input.abs(), self.speed_ratio), f32::from_bits(CAR_TYRE_STEER_LOSS));
                        side = mul(sub(ONE, k), side);
                    }
                } else {
                    fwd = if f32::from_bits(CAR_TYRE_SLOW_KMH2) > mul(self.speed_kmh, self.speed_kmh) { w.brake } else { ov };
                }
                if self.gearbox.gear == 0 {
                    let steering = st(ld(self.steer_input).abs());
                    target = if w.rev_blend > f32::from_bits(CAR_SMALL) { mul(moving, steering) } else { mul(mul(brake, moving), steering) };
                }
            } else if self.handbrake_ramp > f32::from_bits(CAR_TYRE_RAMP_MIN) {
                let eb = w.emergency_brake;
                let ramp = self.handbrake_ramp;
                side = if eb > ONE {
                    mul(self.handbrake, eb)
                } else {
                    let k = mul(self.steer_input.abs(), f32::from_bits(CAR_TYRE_EBRAKE_STEER[usize::from(w.steers)]));
                    let t = add(mul(mul(sub(ONE, k), eb), f32::from_bits(CAR_TYRE_EBRAKE_SCALE)), f32::from_bits(CAR_TYRE_EBRAKE_FLOOR));
                    mul(add(mul(ramp, t), sub(ONE, ramp)), fs)
                };
                fwd = add(mul(sub(ONE, ramp), fwd), mul(ramp, side));
            }
            let rate = if target > w.rev_blend { 0.0 } else { f32::from_bits(CAR_TYRE_REV_RATE) };
            w.rev_blend = car_lerp(rate, dt, w.rev_blend, target);
            let rb = w.rev_blend;
            let rev = add(mul(w.rev180_friction, rb), sub(ONE, rb));
            let share = st(fdiv(f64::from(contacts), f64::from(count)));
            let ratio = self.speed_ratio;
            let hg = add(mul(self.hi_speed_grip, ratio), sub(ONE, ratio));
            let fw = mul(mul(mul(rev, fwd), share), w.ramp_04);
            let sd = mul(hg, mul(mul(mul(rev, side), share), w.ramp_04));
            let mut l = match latch.value {
                Some(v) => v,
                None => {
                    let v = f32::from_bits(if self.brake > 0.0 { HALF } else { CAR_RAMP_04_RATE });
                    latch.value = Some(v);
                    v
                }
            };
            if s0 > sd {
                l = 0.0;
                latch.value = Some(l);
            }
            let keep = sub(ONE, l);
            w.fwd_coef = add(mul(keep, fw), mul(f0, l));
            w.side_coef = add(mul(keep, sd), mul(s0, l));
        }
        w.fwd_share = if grip > 0.0 { div(w.fwd_coef, grip) } else { 0.0 };
        w.side_share = if grip > 0.0 { div(w.side_coef, grip) } else { 0.0 };
    }

    /// The axle sums `0x44F4E0(axles)` (eax = the actor, ecx = the wheel): the sway point top + (bottom −
    /// top) · k, k = ((1 − ratio) + 1) · 0.5 · `SuspSteerSwayAmp` · (1 − clamp(|first column y| · 5, 0,
    /// 1)), the forward and side axes, and with the contact time above 0 the coefficients `+0x94`, `+0x98`,
    /// added to axle 0 for a steered wheel and 1 for another; its count += 1.
    fn axle_sum(&self, w: &CarActorWheel, body: &mercs2_physics::hkp::RigidBody, axles: &mut [CarAxle; 2]) {
        use mercs2_physics::hkp::sse::{add, mul, sub};
        // `comiss` 0 > x → 0, else x > 1 → 1, else x: `f32::clamp`'s order.
        let roll = mul(body.motion.rotation[0][1].abs(), f32::from_bits(FIVE)).clamp(0.0, ONE);
        let k = mul(mul(mul(add(sub(ONE, self.speed_ratio), ONE), f32::from_bits(HALF)), self.susp_steer_sway_amp), sub(ONE, roll));
        let (hp, c) = (w.hardpoint, w.contact);
        let ax = &mut axles[usize::from(!w.steers)];
        ax.count += 1;
        for i in 0..3 {
            ax.point[i] = add(ax.point[i], add(hp[i], mul(sub(c[i], hp[i]), k)));
            ax.forward[i] = add(w.forward[i], ax.forward[i]);
            ax.side[i] = add(w.side[i], ax.side[i]);
        }
        if w.state_00 > 0.0 {
            ax.coef = [add(w.fwd_coef, ax.coef[0]), add(w.side_coef, ax.coef[1])];
        }
    }

    /// `0x44CC90` (edi = the actor): the ground slope's traction factor (`+0x178`).
    ///
    /// - The wheels whose `+0x00` ([`CarActorWheel::state_00`]) is above 0 (`comiss`/`jbe`): their normals summed in wheel
    ///   order (SSE), each lane times 1/n (`cvtsi2ss`, `divss`); none gives 0 (`0x44CDF5`).
    /// - Their mean's length √((y² + z²) + x²) (SSE, the root at 53 bits) and, when above 0
    ///   (`fcomip`/`jbe` on the 53-bit root), the angle from the vertical asin(√(z² + x²) / length),
    ///   the root at 53 bits over the length stored as a float, through MSVCR80's `_CIasin`
    ///   (`0x9EE902`; on the main thread its SSE2 path, the CRT flag `0x6CD95944` = 1, MXCSR 0x1F80,
    ///   FCW 0x027F; [`mercs2_core::math::ci_asin`]), the result stored as a float; else 0. A quotient
    ///   above 1 (all the wheels' normals horizontal, the length's float below the root) is asin's domain
    ///   error: the default NaN (and `errno` EDOM), which the clamp keeps, so `+0x178` is the NaN
    ///   `0xFFC00000` (executed: `handoff/parity/ws-vehicles14/slope_domain.txt`; retail-defect catalog).
    /// - t = (angle − (`+0x200` − `+0x204`)) / `+0x204` (SSE), clamped to [0, 1] (`comiss`), and
    ///   1 − t.
    fn ground_slope(&self) -> f32 {
        use mercs2_physics::hkp::sse;
        let mut s = [0.0f32; 3];
        let mut n = 0i32;
        for w in &self.wheels {
            if w.state_00 > 0.0 {
                for (k, sum) in s.iter_mut().enumerate() {
                    *sum = sse::add(w.normal[k], *sum);
                }
                n += 1;
            }
        }
        if n <= 0 {
            return 0.0;
        }
        let inv = sse::div(ONE, n as f32);
        let (ax, ay, az) = (sse::mul(inv, s[0]), sse::mul(inv, s[1]), sse::mul(inv, s[2]));
        let (z2, y2, x2) = (sse::mul(az, az), sse::mul(ay, ay), sse::mul(ax, ax));
        let len = f64::from(sse::add(sse::add(y2, z2), x2)).sqrt();
        let angle = if len > 0.0 {
            let q = f64::from(sse::add(z2, x2)).sqrt() / f64::from(len as f32);
            mercs2_core::math::ci_asin(q) as f32
        } else {
            0.0
        };
        // `comiss` 0 > t → 0, else t > 1 → 1, else t: `f32::clamp`'s order (a NaN and −0 kept).
        let t = sse::div(sse::sub(angle, sse::sub(self.slope_end, self.slope_range)), self.slope_range).clamp(0.0, ONE);
        sse::sub(ONE, t)
    }
}

/// `0x44A550(actor)`: the wheels whose contact time ([`CarActorWheel::state_00`]) compares equal to
/// [`CAR_CONTACT_TIME`] 0.4 (`ucomiss`, `test ah, 0x44`, `jp`: a NaN is not), in fours then the rest; a
/// null wheel pointer is skipped (the ctor fills every slot it counts, so the port holds none).
fn car_contacts(wheels: &[CarActorWheel]) -> i32 {
    let c = f32::from_bits(CAR_CONTACT_TIME);
    wheels.iter().filter(|w| w.state_00 == c).count() as i32
}

/// The drives' clamp to [0, 1] (`comiss`: 0 > x gives 0, else x > 1 gives 1; a NaN and −0 are kept:
/// `f32::clamp`'s order).
fn car_clamp01(x: f32) -> f32 {
    x.clamp(0.0, ONE)
}

/// `comiss a, b` then `jb`: taken when a is below b or either is a NaN.
fn comiss_below(a: f32, b: f32) -> bool {
    matches!(a.partial_cmp(&b), None | Some(std::cmp::Ordering::Less))
}

/// `comiss a, b` then `jbe`: taken when a is not above b or either is a NaN.
fn comiss_not_above(a: f32, b: f32) -> bool {
    matches!(a.partial_cmp(&b), None | Some(std::cmp::Ordering::Less | std::cmp::Ordering::Equal))
}

/// The gearbox block `0x44FC10(eax = block, esi = actor, ecx = record)` on the actor's `wheels`: the
/// wheel count; `EngineTorque` and the torque factors; the steered and the other wheels counted
/// (`+0x120`), each wheel's share; `GearRatioPrimary`, the reverse ratio −0.0 − `GearRatioReverse`
/// (SSE), `GearRatio1`..`5`, the rpm band, `GearSlipRPM`, `ClutchDelayTime`; the clutch 0, gear 1 and
/// the rpm `GearMinRPM` (`0x44FC10`–`0x44FD90`).
fn car_gearbox(record: &mercs2_formats::car_physics::CarPhysics, wheels: &[CarActorWheel]) -> CarGearbox {
    use mercs2_physics::hkp::sse::{div, mul, sub};
    use mercs2_physics::hkp::x87::{ld, st};
    let c = |at: usize| st(ld(record.f32(at)));
    let front = wheels.iter().filter(|w| w.steers).count() as i32;
    let rear = wheels.len() as i32 - front;
    let rtf = record.f32(CAR_REAR_TO_FRONT_TORQUE);
    let mut shares = [0.0f32; 16];
    for (s, w) in shares.iter_mut().zip(wheels) {
        let (part, n) = if w.steers { (sub(ONE, rtf), front) } else { (rtf, rear) };
        *s = div(mul(part, f32::from_bits(TWO)), n as f32);
    }
    let min_rpm = c(CAR_GEAR_MIN_RPM);
    CarGearbox {
        clutch: 0.0,
        gear: 1,
        drive: 0.0,
        rpm: st(ld(min_rpm)),
        torques: [0.0; 16],
        count: wheels.len() as u32,
        ratios: [
            sub(f32::from_bits(MINUS_ZERO), record.f32(CAR_GEAR_RATIO_REVERSE)),
            c(CAR_GEAR_RATIOS),
            c(CAR_GEAR_RATIOS + 4),
            c(CAR_GEAR_RATIOS + 8),
            c(CAR_GEAR_RATIOS + 12),
            c(CAR_GEAR_RATIOS + 16),
        ],
        upshift_rpm: c(CAR_GEAR_UPSHIFT_RPM),
        downshift_rpm: c(CAR_GEAR_DOWNSHIFT_RPM),
        min_rpm,
        opt_rpm: c(CAR_GEAR_OPT_RPM),
        max_rpm: c(CAR_GEAR_MAX_RPM),
        slip_rpm: c(CAR_GEAR_SLIP_RPM),
        clutch_delay: c(CAR_CLUTCH_DELAY_TIME),
        primary: c(CAR_GEAR_RATIO_PRIMARY),
        shares,
        engine_torque: c(CAR_ENGINE_TORQUE),
        torque_factors: [c(CAR_TORQUE_FACTORS), c(CAR_TORQUE_FACTORS + 4)],
    }
}

impl CarGearbox {
    /// The current gear's ratio, `[block + 0x54 + 4·gear]`. The gear's writers (`0x44FC10`, the shift)
    /// keep it in 0..=5; another gear would read the block's next words: an error.
    fn ratio(&self) -> Result<f32, String> {
        usize::try_from(self.gear)
            .ok()
            .and_then(|g| self.ratios.get(g).copied())
            .ok_or_else(|| format!("the car's gearbox reads the ratio of gear {} past its six ratios (0x44FDB7 / 0x44FE31)", self.gear))
    }

    /// The shift `0x44FDA0(eax = block, dl = back; rpm)` (`ret 4`): with `back` in first gear, reverse.
    /// r = ratio × primary × rpm (SSE). In reverse: first gear unless `back`. Else below
    /// `GearDownshiftRPM` (`comiss`) and above first (signed) one gear down, and above `GearUpshiftRPM`
    /// and below fifth one up, each with the clutch timer at `ClutchDelayTime` (`fld`/`fstp`); the up test
    /// takes the same r.
    fn shift(&mut self, back: bool, rpm: f32) -> Result<(), String> {
        use mercs2_physics::hkp::sse::mul;
        use mercs2_physics::hkp::x87::{ld, st};
        if back && self.gear == 1 {
            self.gear = 0;
        }
        let r = mul(mul(self.ratio()?, self.primary), rpm);
        if self.gear == 0 {
            if !back {
                self.gear = 1;
            }
            return Ok(());
        }
        if self.downshift_rpm > r && self.gear > 1 {
            self.clutch = st(ld(self.clutch_delay));
            self.gear -= 1;
        }
        if r > self.upshift_rpm && self.gear < 5 {
            self.clutch = st(ld(self.clutch_delay));
            self.gear += 1;
        }
        Ok(())
    }

    /// The torque `0x44FE20(eax = block; rpm, throttle)` (`ret 8`), SSE in the listing's order:
    ///
    /// 1. The engine's rpm e = primary × ratio × rpm; below `GearMinRPM` it is held up by the slip
    ///    (`GearSlipRPM` × throttle): to min + slip below min / 2, else (e − min/2) · slip / (min −
    ///    min/2) + min.
    /// 2. With x = rpm − `GearOptRPM`: below the optimum (0 > x) the torque E · ((TFmin − 1) · x² /
    ///    (min − opt)² + 1) and the friction E · (−0.05 · x / (min − opt) + 0.1), the friction times
    ///    e / min when e is below min; below `GearMaxRPM` likewise with TFmax, max and 0.2; else no torque,
    ///    the friction E · 0.3 and the rpm `GearMaxRPM`.
    /// 3. net = torque × throttle − friction; the output primary × ratio × net while the clutch timer is
    ///    below 0, else 0; each of the first [`CarGearbox::count`] wheels' torque its share × the output;
    ///    [`CarGearbox::drive`] = net, negated when ratio × primary is below 0.
    fn torque(&mut self, rpm: f32, throttle: f32) -> Result<(), String> {
        use mercs2_physics::hkp::sse::{add, div, mul, sub};
        let ratio = self.ratio()?;
        let e = mul(mul(self.primary, ratio), rpm);
        self.rpm = e;
        let min = self.min_rpm;
        if min > e {
            let slip = mul(self.slip_rpm, throttle);
            let half = mul(min, f32::from_bits(HALF));
            self.rpm = if half > e { add(min, slip) } else { add(div(mul(sub(e, half), slip), sub(min, half)), min) };
        }
        let x = sub(self.rpm, self.opt_rpm);
        let big = self.engine_torque;
        let (torque, friction) = if 0.0 > x {
            let k = div(ONE, sub(min, self.opt_rpm));
            let t = mul(add(mul(mul(mul(mul(sub(self.torque_factors[0], ONE), k), k), x), x), ONE), big);
            let fr = mul(add(mul(mul(k, f32::from_bits(CAR_FRICTION_LOW)), x), f32::from_bits(TENTH)), big);
            (t, if min > e { mul(div(fr, min), e) } else { fr })
        } else if self.max_rpm > self.rpm {
            let k = div(ONE, sub(self.max_rpm, self.opt_rpm));
            let t = mul(add(mul(mul(mul(mul(sub(self.torque_factors[1], ONE), k), k), x), x), ONE), big);
            (t, mul(add(mul(mul(k, f32::from_bits(CAR_FRICTION_HIGH)), x), f32::from_bits(TENTH)), big))
        } else {
            self.rpm = self.max_rpm;
            (0.0, mul(big, f32::from_bits(CAR_FRICTION_TOP)))
        };
        let net = sub(mul(torque, throttle), friction);
        let out = if 0.0 > self.clutch { mul(mul(self.primary, ratio), net) } else { 0.0 };
        let n = (self.count as usize).min(16);
        if self.count as usize > 16 {
            return Err(format!("the car's gearbox writes {} wheel torques past its 16 (0x44FFD9)", self.count));
        }
        for (t, s) in self.torques[..n].iter_mut().zip(self.shares) {
            *t = mul(s, out);
        }
        let sign = if 0.0 > mul(ratio, self.primary) { f32::from_bits(MINUS_ONE) } else { ONE };
        self.drive = mul(sign, net);
        Ok(())
    }
}

/// `0x714D90` (xmm0 = rate, xmm2 = dt; a and b on the stack, the result in xmm0): from `a` toward `b`
/// keeping `rate` of the gap per 1/60 s. A dt above [`LERP_LONG`] gives `a` for a rate above
/// [`LERP_HOLD`], else `b`. Else while dt is above 1/60: done (b) once the gap's square is below
/// (rate · 1e-5)², else x += (b − x) · (1 − rate) and dt −= 1/60; then the rest of a step, f = dt · 60:
/// ((b − x) · (1 − rate) + x) · f + (1 − f) · x. All SSE, in the listing's operand order.
fn car_lerp(rate: f32, dt: f32, a: f32, b: f32) -> f32 {
    use mercs2_physics::hkp::sse::{add, mul, sub};
    let eps = mul(rate, f32::from_bits(LERP_EPS));
    if dt > f32::from_bits(LERP_LONG) {
        return if rate > f32::from_bits(LERP_HOLD) { a } else { b };
    }
    let step = f32::from_bits(LERP_STEP);
    let keep = sub(ONE, rate);
    let (mut x, mut t) = (a, dt);
    // The square is taken once before the loop (`0x714DDD`); the loop tests dt first and after each step.
    let e2 = mul(eps, eps);
    while t > step {
        let d = sub(b, x);
        if e2 > mul(d, d) {
            return b;
        }
        x = add(mul(d, keep), x);
        t = sub(t, step);
    }
    let f = mul(t, f32::from_bits(LERP_RATE));
    let y = add(mul(sub(b, x), keep), x);
    add(mul(y, f), mul(sub(ONE, f), x))
}

/// The bike attitude `0x44BF00`'s step count (`0x44C0FF`–`0x44C137`): x = f32(dt · −59.999996) (`mulss`),
/// `0x407840` = MSVCR80's `floor` of its double ([`mercs2_core::math::floor`]), `fchs`, `_ftol2` `0x9EE780`
/// (`[0x19F9000]` = 1: `fstp qword`, `cvttsd2si`, so a NaN or a value past the int range gives `0x80000000`),
/// clamped to [1, 6] (`jge`, `jg`, signed).
fn car_bike_steps(dt: f32) -> i32 {
    let x = mercs2_physics::hkp::sse::mul(dt, f32::from_bits(CAR_BIKE_STEPS_PER_SECOND));
    mercs2_core::x86::cvttsd2si(-mercs2_core::math::floor(f64::from(x))).clamp(1, CAR_BIKE_STEPS_MAX)
}

/// The body's transform (`+0xE0`..`+0x11C`: the motion's rotation columns and translation) as the
/// suspension's callees read it.
fn body_transform(body: &mercs2_physics::hkp::RigidBody) -> Transform {
    let m = &body.motion;
    let mut t = [0.0f32; 16];
    for c in 0..3 {
        t[4 * c..4 * c + 4].copy_from_slice(&m.rotation[c]);
    }
    t[12..16].copy_from_slice(&m.translation);
    t
}

/// The axle friction `0x4571B0(point, forward, side, f, s)` (eax = the body, edi = out; cdecl) on an
/// axle's means: the point's velocity v + ω × r, r = point − centre of mass (SSE); lengthwise speed
/// (Z.z·v.z + Z.y·v.y) + v.x·Z.x clamped to [−1, 1] (`comiss`, a NaN kept); the sideways impulse
/// J = ((X.z·v.z + v.x·X.x) + v.y·0) · getMass · s on the x87 stack (53 bits), stored once, its y lane
/// that 53-bit value times −0.0; the lengthwise one f32(getMass · clamp · f). Out = −Z · that +
/// (−X.x·J, ±0, −X.z·J).
fn car_axle_friction(body: &mercs2_physics::hkp::RigidBody, ax: &CarAxle) -> [f32; 3] {
    use mercs2_physics::hkp::sse::{add, mul, sub};
    use mercs2_physics::hkp::x87::{fadd, fmul, ld, st};
    let m = &body.motion;
    let (p, z, x) = (ax.point, ax.forward, ax.side);
    let r = [sub(p[0], m.com1[0]), sub(p[1], m.com1[1]), sub(p[2], m.com1[2])];
    let (w, v) = (m.angular_velocity, m.linear_velocity);
    let cx = sub(mul(w[1], r[2]), mul(w[2], r[1]));
    let cy = sub(mul(w[2], r[0]), mul(w[0], r[2]));
    let cz = sub(mul(w[0], r[1]), mul(w[1], r[0]));
    let (vx, vy, vz) = (add(v[0], cx), add(v[1], cy), add(v[2], cz));
    let along = add(add(mul(z[2], vz), mul(z[1], vy)), mul(vx, z[0]));
    let mz = f32::from_bits(MINUS_ZERO);
    let (nxx, nxz) = (sub(mz, x[0]), sub(mz, x[2]));
    let mass = ld(m.mass());
    let j = fmul(fmul(mass, fadd(fadd(fmul(ld(x[2]), ld(vz)), fmul(ld(vx), ld(x[0]))), fmul(ld(vy), 0.0))), ld(ax.coef[1]));
    let js = st(j);
    let (ix, iy, iz) = (mul(nxx, js), st(fmul(j, ld(mz))), mul(nxz, js));
    let c = if f32::from_bits(MINUS_ONE) > along {
        f32::from_bits(MINUS_ONE)
    } else if along > ONE {
        ONE
    } else {
        along
    };
    let nz = [sub(mz, z[0]), sub(mz, z[1]), sub(mz, z[2])];
    let jf = st(fmul(fmul(mass, ld(c)), ld(ax.coef[0])));
    [add(mul(nz[0], jf), ix), add(mul(nz[1], jf), iy), add(mul(nz[2], jf), iz)]
}

/// What the car owner's build slot `0x436CC0` leaves on a car's links and owner, and its actor.
pub struct CarBuild {
    /// The links' bodies, in link order.
    pub bodies: Vec<BuiltBody>,
    /// The instance's system-group slots.
    pub groups: [u16; GROUP_SLOTS],
    /// Each body's buoyancy action (`0x431080`), in the bodies' order; empty when the class's slot
    /// `+0xA4` answers no.
    pub buoyancy: Vec<BuoyancyAction>,
    /// The owner the links point at.
    pub owner: LinkOwner,
    /// Each link's `+0x5A`: set on the main link (vtable `+0xF4` = `0x42C040`: the first link) at
    /// `0x43700C`.
    pub wake_on_add: Vec<bool>,
    /// Owner `+0x160`: vtable `+0x60` (`0x430C10`) stored at `0x43703D`, after the action create.
    pub mass: f32,
    /// Owner `+0x1C8`..`+0x1D4` ([`CAR_SUSPENSION_COPIES`]).
    pub suspension: [f32; 4],
    /// The actor the slot creates through vtable `+0x124` (`0x437080`); `None` when the owner's `+0x15`
    /// is set (`0x43709F`). Its node goes on the first link's action list after the buoyancy action
    /// (`0x437146`–`0x437165`: appended before the list head), so the link's actions are the buoyancy
    /// action, then the actor. The owner's `+0x1D8` words are its wheels' `SuspBone`s, in order
    /// (`0x449960`).
    pub actor: Option<CarActor>,
    /// Owner byte `+0x15C`: the actor holds the AI's record (set by [`CarBuild::owner_update`]'s AI arm, cleared by
    /// its player arm); 0 from the owner ctor (`0x436297`).
    pub ai_record: bool,
}

impl CarBuild {
    /// The car owner's update `0x437E90` (owner vtable `+0xD0`; `ecx` = the owner, a stack argument it does not
    /// read) on the owner `rays.owner` (its guid `+0x10`), its main link and the world of its phantom: the reload
    /// below, then on every path (`0x437EA3`, `0x437EEC`, `0x437F21`, `0x437F73`) the phantom box move `0x432940`
    /// ([`CarRayOwner::move_phantom`]).
    ///
    /// - `driver` is [`car_driver`]'s answer (`0x5362E0`) for the owner's guid (`+0x10`): the rider of the
    ///   vehicle's first occupied driver seat. 0 returns at once (`0x437EA3`). On the mid-mission capture it answers
    ///   the hero `0x40005398` for the player's car, its AI driver for 13 cars and 0 for 5.
    /// - `players`: the player table's entries' `+0x20` ([`CAR_PLAYER_SLOTS`]; `None` for a null entry). One equal
    ///   to `guid` makes the car a player's (`bl`).
    /// - With no actor (`+0x158`) nothing (`0x437EEC`).
    /// - A player's car with [`CarBuild::ai_record`] set: [`CarActor::reload`] with `template` (`0x5857E0` on
    ///   `0x17BC278`, `0x437F14`), then the byte cleared. Any other car with it clear: [`CarActor::reload`] with
    ///   [`car_ai_record`] (`0x437F50`, `0x437F59`, `0x437F66`), then the byte set. Else nothing.
    ///
    /// `template` is the record the car was built from: the build slot found it by the same lookup (`0x5857E0` on
    /// `0x17BC278`, `0x436CD9`), so its not-found arms here (the player arm reads through a null record; the AI
    /// arm skips the copy and `0x44FC10` reads the stack record's unwritten `+0xF8`) have no case in the port
    /// (INFERRED: nothing between the build and the update removes the record).
    pub fn owner_update<H>(&mut self, template: &mercs2_formats::car_physics::CarPhysics, driver: u32, players: &[Option<u32>; CAR_PLAYER_SLOTS], rays: &mut CarRays<H>) {
        car_owner_update(self.actor.as_mut(), &mut self.ai_record, template, driver, players, rays);
    }
}

/// [`CarBuild::owner_update`] on the owner's actor (`+0x158`) and byte `+0x15C`: [`car_owner_reload`], then
/// the box move `0x432940`.
fn car_owner_update<H>(actor: Option<&mut CarActor>, ai_record: &mut bool, template: &mercs2_formats::car_physics::CarPhysics, driver: u32, players: &[Option<u32>; CAR_PLAYER_SLOTS], rays: &mut CarRays<H>) {
    car_owner_reload(actor, ai_record, rays.owner.guid, template, driver, players);
    let (world, listener) = rays.world.havok();
    rays.owner.move_phantom(world, rays.main_link, listener);
}

/// [`CarBuild::owner_update`] before its box move: the driver and player tests and the reload.
fn car_owner_reload(actor: Option<&mut CarActor>, ai_record: &mut bool, guid: u32, template: &mercs2_formats::car_physics::CarPhysics, driver: u32, players: &[Option<u32>; CAR_PLAYER_SLOTS]) {
    if driver == 0 {
        return;
    }
    let player = players.contains(&Some(guid));
    let Some(actor) = actor else {
        return;
    };
    if player {
        if *ai_record {
            actor.reload(template);
            *ai_record = false;
        }
    } else if !*ai_record {
        actor.reload(&car_ai_record(template));
        *ai_record = true;
    }
}

/// What the driver lookup `0x5362E0` ([`car_driver`]) and the car owner's link event slot `0x433430`
/// ([`car_link_event`]) read, in the order they read it: three component relations of the game's database, and
/// the `Players` container's character link.
pub trait CarSeatLinks {
    /// The attached key of row `k` of the `SeatLink` relation (container `0xDF8188`) under `vehicle`, in the
    /// cursor's order (`0x6499F0(0xDF8188, 0, 1)`, then `0x649A80` once per row): the vehicle's seat objects.
    /// `None` past the last row.
    fn seat(&mut self, vehicle: u32, k: usize) -> Option<u32>;
    /// Word 0 of `seat`'s `SeatParameters` record (container `0x17BD808`): its own row, else, while the
    /// container's flag word `[0x17BD810]` has bit 3 clear, its template's (`0x6654B0`, then `0x64A090` on
    /// `0x17BD820`); `None` without one (`0x246682D`). Bit 0 is [`SEAT_IS_DRIVER`].
    fn seat_parameters(&mut self, seat: u32) -> Option<u32>;
    /// Word 0 of the record of the first `RiderLink` row (container `0xDF8408`, stride 12) under `seat` (index 1
    /// at `0xDF843C`, probed from the key's home bucket, `0x246684B`–`0x246688C`); `None` when the relation is
    /// empty (`[0xDF843C]` = 0) or has no such row.
    fn rider_state(&mut self, seat: u32) -> Option<u32>;
    /// The attached key (index 2, `[0xDF8468]`) of that same row (`0x648D80` from the home bucket finds it
    /// again, `0x24668C3`–`0x24668F9`): the seat's rider. Read only after [`Self::rider_state`] answered 0.
    fn rider(&mut self, seat: u32) -> u32;
    /// The attached key (index 2, `[[0xDF8408] + 0x60]`, `0x4334B0`–`0x4334C1`) of row `k` of the `RiderLink` rows
    /// under `seat`, in the cursor's order (`0x6499F0(0xDF8408, 0, 1)`: index 1, no template climb, then `0x649A80`
    /// once per row): the seat's riders, 0 for a row without one. `None` past the last row.
    fn seat_rider(&mut self, seat: u32, k: usize) -> Option<u32>;
    /// `0x6CD880(edi = object)`: whether `object` is a player's character. Its `Players` row by index 2
    /// (`0x648D80` on `0xDF9BE0` = `Players` + 0x50, the SecuROM slot `[0x245D5FC]` = `0xDF9BE0` in all five
    /// captures), then that row's key (`[0xDF9BF4]`, `[0xDF9BD4]`) looked up in `Players` `0xDF9B90` by `0x6CDBF0`
    /// (`[0x245A3E4]` = `0x248F240` in all five: `0x6496B0` on `0xDF9B90`, else the zero record `[0xDF9C0C]`, 0 in
    /// MM and NG), and that player record's `+0x20` (the character) equal to `object`. Executed on MM: true for the
    /// hero `0x40005398`, false for the player's car `0x40049FBC` and every AI rider; true for 0 too (a `Players`
    /// row keyed 0), which `0x433430` never asks (it tests for null first, `0x43345A`, `0x4334C4`).
    fn player_character(&mut self, object: u32) -> bool;
}

/// The event kinds the car owner's link event slot `0x433430` acts on (`+0x0C`, `0x433441`–`0x433451`), as the
/// event queue's posters write them (INFERRED roles, from the posters' surroundings, not executed): 3 at
/// `0x53A703` (a rider added to a seat), 7 at `0x53C5A3` (after the rider's exit, `ExitVehicleComplete`) and
/// `0x67520E`, 0xB at `0x5410C0` (a seat change).
pub const CAR_LINK_EVENT_KINDS: [u32; 3] = [3, 7, 0xB];

/// The car owner's link event slot `0x433430` (owner vtable [`CAR_OWNER`] `+0xE8`) on an event of kind `kind`
/// with object `object` (`+0x10`) and seat `seat` (`+0x18`): `None` where it returns without a write: a kind
/// not in [`CAR_LINK_EVENT_KINDS`], a null object, an object that is no player's character
/// ([`CarSeatLinks::player_character`], `0x433462`), a seat without a `SeatParameters` record or whose word 0 has
/// no [`SEAT_IS_DRIVER`] (`0x5857E0` on `0x17BD808`, `0x433477`–`0x433487`). Else `Some`(whether any rider of the
/// seat, in [`CarSeatLinks::seat_rider`]'s order, is non-null and a player's character; the walk stops at the
/// first), which the slot hands the owner's setter (vtable `+0x2C` = `0x42C0A0`, byte `+0x40`): the seat's
/// riders decide, so the slot also clears `+0x40` (a driver seat whose riders hold no player).
///
/// `0x5857E0`'s record is the one the driver lookup's `SeatParameters` read ([`CarSeatLinks::seat_parameters`])
/// takes: equal on all 19 MM driver seats (`car_link_event.py` exits 1 otherwise). The event pump `0x404930`
/// (`0x405515`) delivers the queue `0x11CA560`'s events (`0x406540`) to the owner it finds by the seat's
/// `SeatLink` vehicle (`0xDF8188`) and the physics owner container `0x17BF888`; that pump is not ported.
pub fn car_link_event(kind: u32, object: u32, seat: u32, links: &mut impl CarSeatLinks) -> Option<bool> {
    if !CAR_LINK_EVENT_KINDS.contains(&kind) || object == 0 || !links.player_character(object) {
        return None;
    }
    if !links.seat_parameters(seat).is_some_and(|w| w & SEAT_IS_DRIVER != 0) {
        return None;
    }
    let mut k = 0;
    while let Some(rider) = links.seat_rider(seat, k) {
        k += 1;
        if rider != 0 && links.player_character(rider) {
            return Some(true);
        }
    }
    Some(false)
}

/// `0x5362E0(eax = vehicle)` (SecuROM slot `[0x245F464]` → `0x2466660` in all five captures; the car owner
/// update's first test, `0x437E90`, and `Vehicle.GetDriver`'s lookup, `0x5E7030`): the vehicle's driver. For
/// each seat in [`CarSeatLinks::seat`]'s order: a seat whose `SeatParameters` word has [`SEAT_IS_DRIVER`] and
/// whose first `RiderLink` row has record word 0 equal to 0 answers that row's rider, unless the rider is 0, which
/// carries on to the next seat; every other seat carries on. 0 after the last seat (the answer word starts at 0,
/// `0x2466679`; a rider of 0 stores 0 over it, `0x24668FE`). Its only writes are the cursor's and the lookups'
/// bookkeeping (`0x6499xx`, `0x6654B0`'s cache, the cursor block's release `0x246694F`), which the port does not
/// hold.
///
/// What record word 0 of a `RiderLink` row is was not read (0 on every captured row, the new-game hero's
/// `{0, 0, 0x400052A4}` among them).
pub fn car_driver(vehicle: u32, links: &mut impl CarSeatLinks) -> u32 {
    let mut answer = 0;
    let mut k = 0;
    while let Some(seat) = links.seat(vehicle, k) {
        k += 1;
        if links.seat_parameters(seat).is_some_and(|w| w & SEAT_IS_DRIVER != 0) && links.rider_state(seat) == Some(0) {
            answer = links.rider(seat);
            if answer != 0 {
                break;
            }
        }
    }
    answer
}

/// The AI's record of the owner update `0x437E90`, a 0x18C-byte stack record: the template copied by `0x437F90`
/// (every word of `+0x000`..`+0x188` by an x87 `fld`/`fstp`, which quiets a signalling NaN, but
/// [`CAR_RECORD_INTEGER_WORDS`]), then [`CAR_AI_RECORD`] written over it by `0x4360C0`.
pub fn car_ai_record(template: &mercs2_formats::car_physics::CarPhysics) -> mercs2_formats::car_physics::CarPhysics {
    use mercs2_physics::hkp::x87::{ld, st};
    let mut words = template.words;
    for (k, w) in words.iter_mut().enumerate() {
        if !CAR_RECORD_INTEGER_WORDS.contains(&(4 * k)) {
            *w = st(ld(f32::from_bits(*w))).to_bits();
        }
    }
    for (off, bits) in CAR_AI_RECORD {
        words[off / 4] = bits;
    }
    mercs2_formats::car_physics::CarPhysics { words }
}

/// A car template's records: its `_CarPhysicsV2` record and its `_CarWheel` records in the order the
/// actor ctor's walk of the `_CarWheel` container gives them (`0x6499F0`, `0x649A80`).
#[derive(Clone, Copy, Debug)]
pub struct CarRecords<'a> {
    /// The `_CarPhysicsV2` record (`0x5857E0` on `0x17BC278` at `0x436CD9` and `0x4370DD`).
    pub physics: &'a mercs2_formats::car_physics::CarPhysics,
    /// The `_CarWheel` records, in the walk's order.
    pub wheels: &'a [CarWheel],
}

/// A `_CarPhysicsV2` template's records: what [`CarRecords`] borrows for a car of the template.
#[derive(Clone, Debug, PartialEq)]
pub struct CarTemplate {
    pub physics: mercs2_formats::car_physics::CarPhysics,
    /// The template's `_CarWheel` records in record order, which is the actor ctor's walk order for every
    /// `_CarPhysicsV2` key (gate G2, `the_mid_mission_car_actors_are_created_as_the_capture_holds_them`); empty
    /// for a template without one (three in retail: `0x80008F1F`, `0x800092CC`, `0x80009D61`).
    pub wheels: Vec<CarWheel>,
}

impl CarTemplate {
    /// The records as [`car`] takes them.
    pub fn records(&self) -> CarRecords<'_> {
        CarRecords { physics: &self.physics, wheels: &self.wheels }
    }
}

/// Every `_CarPhysicsV2` template of `we` with its `_CarWheel` records ([`CarTemplate`]), by template key.
/// `_CarWheel` rows of keys without a `_CarPhysicsV2` record (four in retail, none a car's) are not taken.
pub fn car_templates(we: &mercs2_formats::worldentity::WorldEntity) -> Result<std::collections::BTreeMap<u32, CarTemplate>, String> {
    let mut wheels = mercs2_formats::car_physics::template_car_wheels(we)?;
    Ok(mercs2_formats::car_physics::template_car_physics(we)?
        .into_iter()
        .map(|(k, physics)| (k, CarTemplate { physics, wheels: wheels.remove(&k).unwrap_or_default() }))
        .collect())
}

/// The car whose records are `records`, entity `guid` (whose physics rows are `physics`), on `model` at
/// `matrix`, with the node-enable bitset `enable` and the system groups `groups`: the car owner's build
/// slot `0x436CC0` from its record lookup to its end, on an owner without bodies or an actor.
///
/// - `UseIkarugaShape` (`+0x174`) = 1 with the owner's `+0x15` clear (`0x436E6A`–`0x436EA9`, every
///   owner the port builds) asks for the extra hull `0x4363A0` (`0x436EF8`), which CreatePhysics
///   appends to the first body's shape. Its points are ported ([`car_hull_points`]); with none (no wheel
///   bone) it returns 0 and the car is built without it; else the hull of the points
///   (createConvexGeometry `0x906AD0`, the ctor `0x8BBAF0`:
///   [`mercs2_physics::hkp::geometry::convex_vertices_shape`], convex radius [`CAR_HULL_X_PAD`]) goes to
///   CreatePhysics as its extra shape.
/// - CreatePhysics ([`create_physics`]) with [`CAR_LAYER_RECORD`], quality 3 and the record's `Mass`
///   as it is (`fld [eax]` at `0x436F5E`; the boat's slot clamps its mass, the car's does not).
/// - CreatePhysics builds no link: its return of 0 makes the slot return 0 (`0x436F86`), and what
///   the slot's caller does then is not read, an error.
/// - Every link after the first: setMass(f32(getMass(first link's body) · [`CAR_LINK_MASS_FACTOR`]))
///   (`0x436FAD`–`0x436FEF`, x87), with no inertia rescale. A fixed body there would run the fixed
///   motion's setMass, which is not ported: an error.
/// - The first link's `+0x5A` is set (`0x43700C`).
/// - `0x431080`: when the class's slot `+0xA4` answers yes, every link's body gets a buoyancy action
///   initialised with the guid, the body's mass and inertia as the steps above left them and the
///   entity's `Buoyancy` row ([`BuoyancyAction::init`]; a body without a shape gets n = −1).
/// - Physics on: vtable `+0x1C` only when the owner's `+0x130` is 1 (`0x437016`–`0x437026`), and the
///   car's `+0x1C` is `0x4301A0`, which returns at once when `+0x130` is set (`0x4301A4`–`0x4301AF`).
///   From the slot it queues nothing, so there is no step for it here; the owner's physics goes on
///   from the slot's caller (`+0x130` = 1 and every link's `+0x64` = 1 on the 19 cars of the
///   mid-mission capture).
/// - The action create `0x437080` ([`CarBuild::actor`]; `car_actor`).
/// - The owner's `+0x160` is `0x430C10`: the sum of the links' getMass in link order (x87, each sum
///   stored as an `f32`), 0 as soon as one is 0 (`0x430C5A`–`0x430C62`); `+0x1C8`..`+0x1D4` the
///   record copies.
///
/// The entity matrix is the caller's, as for [`boat`]. After the slot the common owner setup `0x431760` writes
/// the bodies' crash properties: the caller's [`built_crash_properties`] on [`CarBuild::bodies`].
pub fn car(records: CarRecords, model: &UnitModel, guid: u32, physics: &crate::worldutil::EntityPhysics, matrix: Matrix, enable: EnableBits, groups: SystemGroups) -> Result<CarBuild, String> {
    build_car(records, model, guid, physics, &build_args(class_record(CAR_OWNER)?, matrix, enable)?, groups)
}

/// [`car`] with CreatePhysics' arguments `args` (the car class's, or others for a negative control).
fn build_car(records: CarRecords, model: &UnitModel, guid: u32, physics: &crate::worldutil::EntityPhysics, args: &BuildArgs, groups: SystemGroups) -> Result<CarBuild, String> {
    let mut b = car_links(records, model, guid, physics, args, groups)?;
    if !b.owner.flag_15 {
        let first = b.bodies.first_mut().expect("car_links refuses an owner without links");
        b.actor = Some(car_actor(records, &model.hier, guid, first)?);
    }
    b.mass = owner_mass(&b.bodies);
    Ok(b)
}

/// The owner's vtable `+0x60`, `0x430C10`: the sum of the links' getMass in link order (x87, each sum
/// stored as an `f32`), 0 as soon as one is 0 (`0x430C5A`–`0x430C62`).
fn owner_mass(bodies: &[BuiltBody]) -> f32 {
    use mercs2_physics::hkp::x87::{ld, st};
    let mut mass = 0.0f32;
    for b in bodies {
        let m = b.body.motion.mass();
        if m == 0.0 {
            return 0.0;
        }
        mass = st(ld(m) + ld(mass));
    }
    mass
}

/// The action create `0x437080` on a car owner without an actor (`0x4332F0` with no actor returns 0 at
/// `0x4332FA`; `+0x158` empty at `0x4370A8`), whose first link's body is `body`: a 0x284-byte actor on
/// the body (`0x8E83A0`), and its ctor `0x449460` with the record and the owner, in its order:
///
/// 1. The wheels: the walk's records in order (`0x44985E`–`0x44997E`), each built by the wheel ctor
///    `0x44DF60`: its `SuspBone`'s node of the model's `HIER` ([`car_bone`]) and that node's model
///    matrix ([`car_bone_matrix`]), row 3 moved along row 1 by the axle's `SuspCmpLength`. More than
///    [`CAR_ACTOR_WHEELS`] wheels overrun the actor and the owner (no bound in the walk): a hard error
///    naming the stores.
/// 2. setMass(`Mass`) on the body (`0x4499BB`, `FUN_008D4BF0`).
/// 3. `0x449CF0`: setInertiaLocal (`0x8D4C50`) of the diagonal `InertiaTensor` × getMass, each an SSE
///    product (`mulss`), off the diagonal 0 (`0x41BDE0`).
/// 4. setCenterOfMassLocal (`0x8D5290`, [`BuiltBody::set_center_of_mass_local`], which also gives the
///    object radius) of c + `CenterOfMassOffset`, c the mean of the wheels' row-3 points: x, y, z summed
///    in wheel order from 0 (SSE, `0x4499E2`–`0x449A1C`), each times f32(1 / f32(n)) (`cvtsi2ss`,
///    `divss`), w 0 (`0x4499AC`–`0x449A84`), each operation an SSE one ([`mercs2_physics::hkp::sse`]).
///    With no wheel the loop is skipped (`0x4499DB`), 1/0 is +∞ (`0x449A30`) and each sum 0 · ∞ the
///    SSE default NaN `0xFFC00000`, which the offset's add keeps: retail carries on with that centre of
///    mass (catalog #39), and so does the port; the body's object radius then is a NaN too.
/// 5. The gearbox block `0x44FC10` ([`car_gearbox`], [`CarActor::gearbox`]).
/// 6. The contact listener (`0x449B04`–`0x449B6F`, [`CarContactListener`]: `PitAttack`, no points;
///    adding it to the body's listeners is the switch-on's); the body's processContactCallbackDelay
///    (`+0x96`) is set to 0 (`0x449B68`).
/// 7. Of the record copies before step 1, those applyAction's frame reads: `+0x180` `MaxSpeed`, `+0x200` π/180 × (45 or 60 by
///    `MaxSlope`), `+0x204` π/180 × 20 (SSE, `0x44957F`–`0x44964F`); `+0x16C`, `+0x174` 0; `+0x26C`
///    10000, `+0x27C` 0 (`0x449C1D`–`0x449C41`). The attitude's: `+0x38`, `+0x48`, `+0x4C` 0
///    (`0x4494B9`, `0x4494E7`, `0x4494D3`), `+0x1B8`..`+0x1C4`, `+0x1F4`..`+0x1FC`, `+0x218`..`+0x254`
///    (x87 `fld`/`fstp`), `+0x270` 0 (`0x449C31`).
/// 8. `+0x25C`: ((max.z − min.z)·(max.y − min.y))·(max.x − min.x) of the body shape's getAabb with
///    [`CAR_VOLUME_TRANSFORM`] and tolerance 0 (SSE); a body without a shape is a hard error (the
///    virtual call on its null shape).
///
/// The body is link 0's, the actor's only entity: the ctor touches no other link, so the slot's mass
/// rule for links 1.. (`0x436FAD`) holds after it. A fixed body is refused (its motion's setMass is
/// not ported).
fn car_actor(records: CarRecords, hier: &[HierNode], guid: u32, body: &mut BuiltBody) -> Result<CarActor, String> {
    use mercs2_physics::hkp::motion::MOTION_FIXED;
    use mercs2_physics::hkp::sse;
    let (record, wheels) = (records.physics, records.wheels);
    if wheels.len() > CAR_ACTOR_WHEELS {
        return Err(format!(
            "car 0x{guid:08X}: {} wheels: the actor ctor stores wheel {} past the actor's +0x54 array and the owner's +0x1D8 words (0x44993E, 0x449960), a retail overrun",
            wheels.len(),
            CAR_ACTOR_WHEELS
        ));
    }
    let mut built = Vec::with_capacity(wheels.len());
    for w in wheels {
        let node = car_bone(hier, w.susp_bone).map_err(|e| format!("car 0x{guid:08X}: {e}"))?;
        let mut matrix = car_bone_matrix(hier, node).map_err(|e| format!("car 0x{guid:08X}: {e}"))?;
        let l = record.f32(if w.axle == 0 { CAR_FRONT_SUSP_CMP_LENGTH } else { CAR_REAR_SUSP_CMP_LENGTH });
        for k in 0..3 {
            matrix[12 + k] += matrix[4 + k] * l;
        }
        built.push(car_wheel(record, w, matrix_to_transform(&matrix)));
    }
    if body.body.motion.motion_type == MOTION_FIXED {
        return Err(format!("car 0x{guid:08X}: node {}: the actor ctor sets the mass of a fixed body (0x4499BB), whose motion's setMass is not ported", body.node));
    }
    let motion = &mut body.body.motion;
    motion.set_mass(record.f32(CAR_MASS));
    let m = motion.mass();
    let i = record.vec3(CAR_INERTIA_TENSOR);
    motion.set_inertia_local([i[0] * m, i[1] * m, i[2] * m]);
    let mut sum = [0.0f32; 3];
    for w in &built {
        for (k, s) in sum.iter_mut().enumerate() {
            *s = sse::add(w.transform[12 + k], *s);
        }
    }
    let inv = sse::div(1.0, built.len() as f32);
    let off = record.vec3(CAR_CENTER_OF_MASS_OFFSET);
    let com = [sse::add(off[0], sse::mul(inv, sum[0])), sse::add(off[1], sse::mul(sum[1], inv)), sse::add(off[2], sse::mul(sum[2], inv)), 0.0];
    body.set_center_of_mass_local(com).map_err(|e| format!("car 0x{guid:08X}: {e}"))?;
    body.body.process_contact_callback_delay = 0;
    let shape = body.shape.as_ref().ok_or_else(|| format!("car 0x{guid:08X}: node {}: the actor ctor takes the box of the body's shape (0x449BE7), and the body has none", body.node))?;
    let b = shape.get_aabb(&CAR_VOLUME_TRANSFORM, 0.0).map_err(|e| format!("car 0x{guid:08X}: {e}"))?;
    let volume = ((b.max[2] - b.min[2]) * (b.max[1] - b.min[1])) * (b.max[0] - b.min[0]);
    let degree = f32::from_bits(CAR_DEGREE);
    let slope_end = sse::mul(degree, f32::from_bits(CAR_SLOPE_END_DEGREES[usize::from(record.i32(CAR_MAX_SLOPE) != 0)]));
    // 0x44952A–0x44957C: each of the three clamped to [0, 1] (`comiss`: 0 > x gives 0, x > 1 gives 1;
    // `f32::clamp`'s order, a NaN and −0 kept).
    let loss = [0, 4, 8].map(|k| record.f32(CAR_HIGH_SPEED_STEER_LOSS + k).clamp(0.0, ONE));
    let gearbox = car_gearbox(record, &built);
    let copy = |at: usize| mercs2_physics::hkp::x87::st(mercs2_physics::hkp::x87::ld(record.f32(at)));
    Ok(CarActor {
        wheels: built,
        steer_input: 0.0,
        throttle: 0.0,
        brake: 0.0,
        handbrake: 0.0,
        handbrake_ramp: 0.0,
        donut_steer: 0.0,
        donut_time: 0.0,
        donut_ramp: 0.0,
        gearbox,
        reverse_max_speed: copy(CAR_REVERSE_MAX_SPEED),
        donut_side_power: copy(CAR_DONUT_SIDE_POWER),
        donut_boost: copy(CAR_DONUT_BOOST),
        reverse_timer: 0.0,
        steer_speed: record.f32(CAR_STEER_SPEED),
        steering_inertia: record.f32(CAR_STEERING_INERTIA),
        steer_no_input_inertia: record.f32(CAR_STEER_NO_INPUT_INERTIA),
        steer_diff_sign_inertia: record.f32(CAR_STEER_DIFF_SIGN_INERTIA),
        max_steer_angle: {
            let s = record.f32(CAR_STEER_MAX_ANGLE);
            if s > f32::from_bits(CAR_STEER_DEGREES_ABOVE) {
                sse::mul(s, degree)
            } else {
                s
            }
        },
        high_speed_steer_loss: loss,
        susp_steer_sway_amp: record.f32(CAR_SUSP_STEER_SWAY_AMP),
        hi_speed_grip: record.f32(CAR_HI_SPEED_GRIP),
        low_speed_steer_speed: record.f32(CAR_LOW_SPEED_STEER_SPEED),
        low_speed_limit: record.f32(CAR_LOW_SPEED_LIMIT),
        pit_wheel_friction: [record.f32(CAR_PIT_WHEEL_FRICTION), record.f32(CAR_PIT_WHEEL_FRICTION + 4)],
        pit_defence: record.f32(CAR_PIT_DEFENCE),
        pit_blend_span: ONE,
        moving_forward: 0,
        volume,
        speed_ratio: 0.0,
        speed_kmh: 0.0,
        slope_factor: 0.0,
        max_speed: record.f32(CAR_MAX_SPEED),
        slope_end,
        slope_range: sse::mul(degree, f32::from_bits(CAR_SLOPE_RANGE_DEGREES)),
        age: f32::from_bits(CAR_AGE_START),
        timer: 0.0,
        listener: CarContactListener { owner_flag_40: false, pit_attack: record.f32(CAR_PIT_ATTACK), points: 0 },
        cast_index: -1,
        can_crush: record.i32(CAR_CAN_CRUSH) == 1,
        pitch_input: 0.0,
        handbrake_charge: 0.0,
        low_speed_steer: 0.0,
        linear_dampening: copy(CAR_LINEAR_DAMPENING),
        ang_dampening: [copy(CAR_LINEAR_DAMPENING + 4), copy(CAR_LINEAR_DAMPENING + 8), copy(CAR_LINEAR_DAMPENING + 12)],
        handbrake_extra_boost: copy(CAR_HANDBRAKE_EXTRA_BOOST),
        gravity_factor: copy(CAR_GRAVITY_FACTOR),
        low_speed_steer_boost: copy(CAR_LOW_SPEED_STEER_BOOST),
        bike: CarBikeTuning::from_record(record),
        bike_steer: 0.0,
    })
}

impl CarActor {
    /// `0x44DE50(dt)`, which the wheel pose controller's collect calls once a frame: each wheel shown on the
    /// body's `motion` ([`CarActorWheel::show`]). `player` is the owner's `+0x40`.
    pub fn show_wheels(&mut self, motion: &mercs2_physics::hkp::Motion, player: bool, dt: f32) {
        let drive = (self.throttle, self.brake, self.donut_time);
        for w in &mut self.wheels {
            w.show(motion, drive, player, dt);
        }
    }
}

/// The wheel ctor `0x44DF60` past its bone (the transform is the caller's): the axle's block of the
/// record ([`CAR_WHEEL_BLOCKS`], `Axle` 0 the front) copied to `+0xF4`..`+0x11C` (x87 `fld`/`fstp`),
/// `+0x118` = −1, the cast length (SSE), `SteerMaxAngle`; the grip `0x44EAC0` with `HiSpeedGrip`; the
/// state zeroed with `+0x04` 1 and the normal (0, 1, 0) (`0x44E16B`–`0x44E259`); the shares and the
/// extension (`0x44E25E`–`0x44E2A6`).
fn car_wheel(record: &mercs2_formats::car_physics::CarPhysics, w: &CarWheel, transform: Transform) -> CarActorWheel {
    use mercs2_physics::hkp::sse::{add, div};
    let b = CAR_WHEEL_BLOCKS[usize::from(w.axle != 0)];
    let f = |k: usize| record.f32(b + k);
    let cmp = f(WHEEL_SUSP_CMP_LENGTH);
    let cast_length = add(add(record.f32(CAR_EXTRA_INVISIBLE_SPRING_LENGTH), f(WHEEL_SUSP_EXP_LENGTH)), cmp);
    let mut wheel = CarActorWheel {
        record: *w,
        transform,
        state_00: 0.0,
        ramp_04: ONE,
        extension: 0.0,
        steer_share: 0.0,
        fwd_share: 0.0,
        side_share: 0.0,
        rev_blend: 0.0,
        normal: [0.0, ONE, 0.0],
        hit_point: [0.0; 3],
        hit_guid: 0,
        surface: [0xFFFF, 0xFFFF],
        surface_flag: 0,
        link_index: 0,
        hardpoint: [0.0; 3],
        contact: [0.0; 3],
        forward: [0.0; 3],
        side: [0.0; 3],
        shown_at: [0.0; 3],
        spin: 0.0,
        wheelspin: 0.0,
        shown_travel: cast_length - record.f32(CAR_EXTRA_INVISIBLE_SPRING_LENGTH),
        shown_steer: 0.0,
        steer_angle: 0.0,
        fwd_coef: f(WHEEL_FRICTION_FWD),
        side_coef: f(WHEEL_FRICTION_SIDE),
        cast_length,
        strength: f(WHEEL_SUSP_STRENGTH),
        damp: f(WHEEL_SUSP_DAMP),
        friction_fwd: f(WHEEL_FRICTION_FWD),
        friction_side: f(WHEEL_FRICTION_SIDE),
        grip: 0.0,
        radius: f(WHEEL_RADIUS),
        steer_max_angle: record.f32(CAR_STEER_MAX_ANGLE),
        emergency_brake: f(WHEEL_EMERGENCY_BRAKE),
        brake: f(WHEEL_BRAKE),
        brake_override: f32::from_bits(MINUS_ONE),
        rev180_friction: f(WHEEL_REV180_FRICTION),
        steers: w.axle == 0,
    };
    wheel.grip = car_wheel_grip(&wheel, record.f32(CAR_HI_SPEED_GRIP));
    let g = wheel.grip;
    wheel.fwd_share = if g > 0.0 { div(wheel.friction_fwd, g) } else { 0.0 };
    wheel.side_share = if g > 0.0 { div(wheel.friction_side, g) } else { 0.0 };
    wheel.extension = if cast_length > 0.0 { div(cmp, cast_length) } else { ONE };
    wheel
}

/// `0x44EAC0(hiSpeedGrip)` (eax = the wheel): the largest of `FrictionSide`, `Brake`, `FrictionFwd`,
/// `+0x118` and `EmergencyBrake` (each `comiss` in the listing's order), times max(hiSpeedGrip, 1) and
/// max(`Rev180FrictionMulti`, 1) (SSE).
fn car_wheel_grip(w: &CarActorWheel, hi_speed_grip: f32) -> f32 {
    use mercs2_physics::hkp::sse::mul;
    let mut x1 = w.friction_side;
    if w.brake > x1 {
        x1 = w.brake;
    }
    // `comiss`/`ja` keeps the register only when it is above (not for a NaN).
    let x0 = if w.brake > w.friction_fwd { w.brake } else { w.friction_fwd };
    let x0 = if x0 > w.brake_override { x0 } else { w.brake_override };
    let rev = if ONE > w.rev180_friction { ONE } else { w.rev180_friction };
    x1 = if x1 > x0 { x1 } else { x0 };
    if w.emergency_brake > x1 {
        x1 = w.emergency_brake;
    }
    let g = if hi_speed_grip > ONE { hi_speed_grip } else { ONE };
    mul(mul(g, x1), rev)
}

/// The wheel ctor's bone lookup `0x470B00(res + 0x64; hash, 0)` (`0x44E0D1`; SecuROM slot `[0x24593E0]` →
/// `0x247D1C0` in the captures, a search of the resource's (hash, node) pairs), and the pair's node
/// (`0x44E0DF`): the `HIER` node whose name hash is `hash`. A hash no node has takes the search's
/// not-found path, which calls into the SecuROM VM (`0x247D274` → `0x1A53D80`), and a hash two nodes
/// have leaves which pair the search stops at to the pairs' order; neither is ported: errors.
fn car_bone(hier: &[HierNode], hash: u32) -> Result<usize, String> {
    let mut found = hier.iter().filter(|h| h.hash == hash);
    match (found.next(), found.next()) {
        (Some(h), None) => Ok(h.index),
        (None, _) => Err(format!("SuspBone 0x{hash:08X} is no node of the model's HIER: the bone search's not-found path (0x247D274) calls the SecuROM VM (0x1A53D80), which is not ported")),
        (Some(_), Some(_)) => Err(format!("SuspBone 0x{hash:08X} names two nodes of the model's HIER: which the bone search 0x247D1C0 stops at is not ported")),
    }
}

/// `0x470620(res; node, out)` (SecuROM slot `[0x2455458]` → `0x4E5A61` → `0x47062F` in the captures):
/// the node's model matrix, D3DXMatrixMultiply(local, the parent's model matrix) (`0x4706D1`), the
/// parent's by the same function (`0x4706C1`), the identity for a node index below 0
/// (`0x470638`–`0x47069B`). Each node's local matrix is `HIER` `+0x10` and its parent `+8` (the
/// resource's runtime table holds the parent at `+4`, which `movsx` reads at `0x4706B6`); the copies
/// `0x835E80` are x87 `fld`/`fstp` of each float. A parent index outside the table, or a chain longer
/// than the table, is an error.
fn car_bone_matrix(hier: &[HierNode], node: usize) -> Result<Matrix, String> {
    let mut chain = vec![node];
    loop {
        let n = *chain.last().expect("the chain starts with the node");
        let Some(p) = hier.get(n).ok_or_else(|| format!("HIER node {n} is past the model's {} nodes", hier.len()))?.parent else { break };
        if chain.len() > hier.len() {
            return Err(format!("HIER node {node}'s parent chain is longer than the model's {} nodes", hier.len()));
        }
        chain.push(p);
    }
    let mut m = IDENTITY_MATRIX;
    for &n in chain.iter().rev() {
        m = d3dx_matrix_multiply(&hier[n].local, &m);
    }
    Ok(m)
}

/// What the P2b ("Ikaruga") hull `0x4363A0` builds its hull from, up to its call of createConvexGeometry
/// `0x906AD0` (`0x436B8D`). Boxes are (min x, y, z, max x, y, z).
#[derive(Clone, Debug, PartialEq)]
pub struct CarHullPoints {
    /// The box of the wheels' points (`[esp+0x24]`..`[esp+0x38]`).
    pub wheel_box: [f32; 6],
    /// The model's shape box, `FUN_0041B1E0` ([`ModelPhysics::shape_box`]).
    pub model_box: [f32; 6],
    /// The 16 points, w 0, in the order the function appends them (`0x4367C0`–`0x436B1F`).
    pub points: Vec<[f32; 4]>,
}

/// `0x4363A0(mesh, physics, record, instance)` with eax = the guid, up to the hull: `None` when it returns 0
/// without one, that is when no wheel's bone gave a point (`0x4366B7`; the slot then stores 0 at `+0x164`
/// and CreatePhysics gets no extra shape).
///
/// 1. The wheels: the `_CarWheel` walk (`0x6499F0(guid; 0xDF7488, 1, 1)`, the actor ctor's walk; the
///    caller's order). Each wheel's `SuspBone` node ([`car_bone`], the same search `0x470B00`, `0x436450`)
///    and its model matrix ([`car_bone_matrix`], `0x470620`, `0x436499`); the row-3 point p and the axle's
///    `Radius` r ([`CAR_FRONT_RADIUS`] or [`CAR_REAR_RADIUS`]) give four points in order, (p.x, p.y + r,
///    p.z), (p.x, p.y − r, p.z), (p.x + 0.1, p.y, p.z), (p.x − 0.1, p.y, p.z) (SSE), each growing the box
///    from (`FLT_MAX` ×3, −`FLT_MAX` ×3): a max lane takes the point's when it is above, a min lane when
///    the box's is above the point's (`comiss`/`jbe`, `0x4364BF`–`0x43666C`).
/// 2. The model box, `0x41B1E0` with a copy of the instance's bitset (`0x4366C1`–`0x436704`).
/// 3. Two levels, the upper y the wheels' max y unless the model box's max y · 0.5 is not below it
///    (`comiss`/`ja`, `0x436786`–`0x43679D`), the lower the model box's min y when the wheels' min y is
///    above it, else the wheels' (`0x4367A7`–`0x4367B0`); on each, eight points: the wheels' min and max
///    x at z = model max z · 0.95 and min z · 0.95, then the model's min and max x · 0.25 at its max z
///    and min z (`0x4367C0`–`0x436B1F`).
pub fn car_hull_points(records: CarRecords, model: &UnitModel, enable: &EnableBits, guid: u32) -> Result<Option<CarHullPoints>, String> {
    use mercs2_physics::hkp::sse;
    let (big, small) = (f32::MAX, -f32::MAX);
    let mut b = [big, big, big, small, small, small];
    let mut found = 0;
    for w in records.wheels {
        let node = car_bone(&model.hier, w.susp_bone).map_err(|e| format!("car 0x{guid:08X}: the hull's wheels: {e}"))?;
        let m = car_bone_matrix(&model.hier, node).map_err(|e| format!("car 0x{guid:08X}: the hull's wheels: {e}"))?;
        let (px, py, pz) = (m[12], m[13], m[14]);
        let r = records.physics.f32(if w.axle == 0 { CAR_FRONT_RADIUS } else { CAR_REAR_RADIUS });
        let pad = f32::from_bits(CAR_HULL_X_PAD);
        for p in [[px, sse::add(py, r), pz], [px, sse::sub(py, r), pz], [sse::add(px, pad), py, pz], [sse::sub(px, pad), py, pz]] {
            for k in 0..3 {
                if p[k] > b[3 + k] {
                    b[3 + k] = p[k];
                }
                if b[k] > p[k] {
                    b[k] = p[k];
                }
            }
        }
        found += 1;
    }
    if found == 0 {
        return Ok(None);
    }
    let mb = model.physics.shape_box(enable).map_err(|e| format!("car 0x{guid:08X}: the hull's model box (0x41B1E0): {e}"))?;
    let z_share = f32::from_bits(CAR_HULL_Z_SHARE);
    let x_share = f32::from_bits(CAR_HULL_X_SHARE);
    let (za, zb) = (sse::mul(mb[2], z_share), sse::mul(mb[5], z_share));
    let (xa, xb) = (sse::mul(mb[0], x_share), sse::mul(mb[3], x_share));
    let mut points = Vec::with_capacity(16);
    for level in 0..2 {
        let y = if level == 0 {
            let half = sse::mul(mb[4], f32::from_bits(CAR_HULL_Y_SHARE));
            if b[4] > half {
                b[4]
            } else {
                half
            }
        } else if b[1] > mb[1] {
            mb[1]
        } else {
            b[1]
        };
        for (x, z) in [(b[0], zb), (b[3], zb), (b[0], za), (b[3], za), (xa, mb[5]), (xb, mb[5]), (xa, mb[2]), (xb, mb[2])] {
            points.push([x, y, z, 0.0]);
        }
    }
    Ok(Some(CarHullPoints { wheel_box: b, model_box: mb, points }))
}

/// The slot's steps up to the buoyancy attach on a fresh owner: CreatePhysics, the links' masses, the
/// main link's `+0x5A`, the buoyancy actions, and the owner's `+0x160` and `+0x1C8`.. as they would be
/// without the actor ([`build_car`] adds the actor and takes `+0x160` again after it).
fn car_links(records: CarRecords, model: &UnitModel, guid: u32, physics: &crate::worldutil::EntityPhysics, args: &BuildArgs, groups: SystemGroups) -> Result<CarBuild, String> {
    use mercs2_physics::hkp::motion::MOTION_FIXED;
    use mercs2_physics::hkp::x87::{ld, st};
    let record = records.physics;
    let class = class_record(CAR_OWNER)?;
    let owner = link_owner(guid, CAR_OWNER, physics.uncrushable)?;
    let mut hull_args = None;
    if !owner.flag_15 && record.i32(CAR_USE_IKARUGA_SHAPE) == 1 {
        if let Some(h) = car_hull_points(records, model, &args.enable, guid)? {
            let hull = mercs2_physics::hkp::geometry::convex_vertices_shape(&h.points, f32::from_bits(CAR_HULL_X_PAD)).map_err(|e| {
                format!("car 0x{guid:08X}: UseIkarugaShape = 1 (record +0x174, read at 0x436EA2): FUN_004363A0 (0x436EF8, the P2b hull) gives {} points: {e}", h.points.len())
            })?;
            hull_args = Some(BuildArgs { extra_shape: Some(BodyShape::Convex(mercs2_physics::hkp::shape::Convex::Vertices(hull))), ..args.clone() });
        }
    }
    let args = hull_args.as_ref().unwrap_or(args);
    let (mut bodies, slots) = create_physics(&model.physics, args, groups, record.f32(CAR_MASS))?;
    let Some(first) = bodies.first() else {
        return Err(format!("car 0x{guid:08X}: CreatePhysics built no link, so the build slot returns 0 (0x436F86); what its caller does then is not read"));
    };
    let link_mass = st(ld(first.body.motion.mass()) * ld(f32::from_bits(CAR_LINK_MASS_FACTOR)));
    for b in &mut bodies[1..] {
        if b.body.motion.motion_type == MOTION_FIXED {
            return Err(format!("car 0x{guid:08X}: node {}: the build slot sets the mass of a fixed body (0x436FEF), whose motion's setMass is not ported", b.node));
        }
        b.body.motion.set_mass(link_mass);
    }
    let wake_on_add = (0..bodies.len()).map(|k| k == 0).collect();
    let mut buoyancy = Vec::new();
    if class.attaches_buoyancy {
        let component = physics.buoyancy.map(|b| b.floats());
        for b in &bodies {
            let aabb = b.shape.as_ref().map(|s| s.get_aabb(&IDENTITY_TRANSFORM, 0.0)).transpose().map_err(|e| format!("car 0x{guid:08X}: node {}: {e}", b.node))?;
            let mut a = BuoyancyAction::new();
            a.init(guid, aabb.as_ref(), &b.body.motion.get_inertia_local(), b.body.motion.mass(), component, Some(owner.type_id));
            buoyancy.push(a);
        }
    }
    let mass = owner_mass(&bodies);
    let suspension = CAR_SUSPENSION_COPIES.map(|at| record.f32(at));
    Ok(CarBuild { bodies, groups: slots, buoyancy, owner, wake_on_add, mass, suspension, actor: None, ai_record: false })
}

/// The 17 system-group slots of an instance: the ones it took before (the owner's copy, `owner+0x16`)
/// or new ones from the world's counter (`[[0x117504C]+0x39C]`).
pub fn groups<'a>(held: Option<[u16; GROUP_SLOTS]>, counter: &'a mut u16) -> SystemGroups<'a> {
    match held {
        Some(slots) => SystemGroups::Owner(slots),
        None => SystemGroups::Allocate { counter },
    }
}

// ───────────────────────────── the game's side of the world ─────────────────────────────

/// The add queue's capacity: the enqueue flushes a queue that holds this many (`0x291203E`).
pub const ADD_QUEUE_CAPACITY: usize = 0x40;
/// The flush adds this many queued bodies or fewer one at a time, and more in one batch.
pub const SINGLE_ADD_LIMIT: usize = 6;
/// `f32 [0xB92B58]`: the squared linear or angular speed above which the link's entity-added
/// callback wakes its body (`0x41C200`, `0x41C23A`).
const WAKE_ON_ADD_SPEED_SQUARED: f32 = 0.1;

/// `f32 [0xB97EEC]` = 0.01: the tolerance of the link's setTransform test (`0x41DE6E`).
const LINK_SET_TRANSFORM_EPSILON: u32 = 0x3C23_D70A;

/// A human actor's `+0xF0` matrix, D3D row-major: the identity's rotation with the translation
/// (−0, −0, −0) on all 46 humans of the mid-mission capture. The base constructor `0x42F030` writes
/// the identity with +0 (`0x42F18C`..`0x42F20C`); the later writer of the −0 is not read.
const HUMAN_ACTOR_OFFSET: [f32; 16] = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, -0.0, -0.0, -0.0, 1.0];

/// D3DXMatrixMultiply(a, b) (`d3dx9_36.dll`, thunk `0x96BC94`) for an `a` whose 3×3 is the identity
/// and whose translation is zero, as the rigid inverse of [`HUMAN_ACTOR_OFFSET`] is: each element of
/// the product is one exact product and products of zeros, so the order of the dll's sums cannot
/// change it (the sum of signed zeros is −0 only when every one is −0, in any order).
fn identity_offset_product(a: &[f32; 16], b: &[f32; 16]) -> [f32; 16] {
    let mut out = [0.0f32; 16];
    for r in 0..4 {
        for c in 0..4 {
            let mut s = a[4 * r] * b[c];
            for k in 1..4 {
                s += a[4 * r + k] * b[4 * k + c];
            }
            out[4 * r + c] = s;
        }
    }
    out
}

/// The game's link on one body or phantom (0x68 bytes, constructor `0x41C530`; the object's property
/// `0x2001`, `FUN_00407BC0`), as far as the world's listeners, the owner's physics on and off and the
/// link's readers read it. Its `+0x34` is the body or phantom it is on: the handle it is stored under.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    /// `+0x40`: the owner. Every link the game makes for a body or a phantom has one (the owner census
    /// of the five captures: each linked object's `+0x40` is an owner object).
    pub owner: LinkOwner,
    /// The list at `+0x08`: the actions on the body, which the entity-added callback adds to the
    /// world in the list's order.
    pub actions: Vec<usize>,
    /// `+0x5A`: the entity-added callback wakes the body whatever its velocity.
    pub wake_on_add: bool,
    /// `+0x64`: the owner's physics is on for the body, which waits in the add queue or is in the
    /// world.
    pub physics_on: bool,
}

/// Every link by its body's handle, and what its two callbacks need: the world's listener.
///
/// - **Entity added** (`0x41C190`, the link's `+4` vtable `0xBA8CC4` slot 1, called by
///   `FUN_008F4930` at the end of both adds with the world locked): `FUN_008DAE30` for each action of
///   the list (queued as operation 0x0A under the lock); then the wake `FUN_008DDA50` when `+0x5A` is
///   set, or (vx·vx + vy·vy) + vz·vz of the body's linear velocity is above 0.1, or the same of its
///   angular velocity is (SSE f32, `comiss`, ordered: a NaN does not wake). Its tail call of the
///   owner's slot `+0xF8` (`0x4324A0` in all seven owner classes) latches `owner + 0x14` once every
///   body of the owner is in the world and posts an event record (type `0xDF7688`, the owner's
///   `+0x10`) through `0x649A80`, whose subscribers are not read: nothing is posted here.
/// - **Entity removed** (`0x41C260`, slot 2): the owner's slot `+0xFC` (`0x6CF630`), which clears
///   that latch.
/// - **Deactivated** (`0x41C270`, the link's vtable `0xBA8CB4` slot 1, called by `FUN_008EAA90`
///   after the island's sleep zeroed the velocities): `link + 0x58` = 0 and the link off the list at
///   `[0x117504C] + 0x244`; then each action is asked its slot `+0x20` and a 0 wakes the body
///   (`0x41C2C0`–`0x41C2CD`); then, when no other body of the owner is in an island marked active
///   (`0x8DD630`), the owner leaves the list at `[0x117504C] + 0x38A8`. The answers are the ones
///   [`step`] takes from the actions before the world's step; an action with no answer is a hard
///   error.
/// - **Activated** (`0x41C3A0`, slot 2): `link + 0x58` = 1, the link and its owner onto those two
///   lists. No wake.
///
/// Their readers: the walker list `[0x117504C] + 0x24C` (list object `+0x244`) is the substep walker
/// `0x416AD0`'s (each listed link's actions' slot 9, the boats' and cars' pre-steps, [`step`]) and the
/// post-physics `0x4039A0`'s (`0x41EA20` per link, `0x403A78`, not ported); the owner list `+0x38AC` is
/// `0x403BF0`'s (owner vtable `+0xD0`, the car's owner update `0x437E90`, once per frame after the substeps).
/// The port keeps both ([`Links::walker`], [`Links::owners`]):
/// - Both lists append at their tail and hold an entry once: the activation tests the walker list from its head
///   (`0x41C3AE`–`0x41C3C1`) before `0x499790` (SecuROM slot `[0x245E220]` → `0x4E4470` in the mid-mission
///   capture: object `+0` count, `+4` tail, `+8` head; nodes `{+0 link, +4 next, +8 previous}`; a new node goes
///   after the tail, `0x4E4502`–`0x4E4536`), and the owner list (`0x41C3E7`–`0x41C3FA`) before `0x4077F0`
///   (`[0x24586DC]` → `0x567BF0`: `+0` count, `+4` head, `+8` tail; the node after the tail, `0x567C34`–`0x567C3E`).
/// - Removal keeps the others' order: the walker list's `0x416B80` (`[0x2459198]` → `0x656930`, a doubly linked
///   unlink) and the owner list's inline unlink (`0x41C362`–`0x41C392`).
/// - `link + 0x58` is set and cleared with the walker list's entry, so the port holds the entry alone.
/// - The link's teardown takes its link off the walker list after the physics off (`0x41E5B6` → `0x41E611` /
///   `0x41E61C`), and the owner's teardown `0x42F340` takes the owner off the owner list after its links
///   (`0x42F407`–`0x42F44B`): [`Links::remove_body`], which takes the owner off with its last link. The physics
///   off alone (`0x41D630` → `0x51DA80`) touches neither list, and the world's removal `0x8D75D0` calls no
///   deactivation, so a body taken out of the world while awake keeps its link on the walker list.
///
/// A phantom's link (the human's, made in the actor's virtual `FUN_00426590`) is the same class with
/// its `+0x34` the phantom; phantoms have no entity listener, so only its owner is read.
///
/// **The owner's list** (`owner + 0x4C` data, `+0x50` count, `+0x54` capacity; one link inline at
/// capacity 0): a new link goes in through the owner's slot `+0xA8` `0x430C90(link, front)` →
/// `0x41EF40`, at the end, or at the front for a body whose root carries one of body construction's
/// three front hashes (`0x41AAD8`), which [`build_bodies`] has already put in that order; `0x426590`
/// (the human's phantom) and `0x43D800` pass 0. A link leaves through the slot `+0xAC` `0x430CD0` →
/// `0x41EED0` (moved body `0x41A580`): the last link takes its place. After each, `0x430D00` numbers
/// the links (`link + 0x54`). Every link of the five captures has its index there, and every multi-link
/// owner's list is its bodies in root order.
#[derive(Default)]
pub struct Links {
    by_body: HashMap<usize, Link>,
    by_phantom: HashMap<usize, Link>,
    /// Each owner's list, by the owner's guid ([`LinkOwner::guid`]).
    by_owner: HashMap<u32, Vec<BroadphaseHandle>>,
    /// Each owner's byte `+0x40`, by the owner's guid, for as long as the owner has a link here: 0 from the
    /// base ctor (`0x42F063`), written by the link event slot `0x433430` ([`HavokGame::link_event`]) through
    /// `+0x2C` = `0x42C0A0`, read through `+0x30` = `0x42C090` ([`Self::owner_flag_40`]). Every owner class's
    /// vtable holds those three slots (all 15 vtables whose `+0x30` is `0x42C090`), so the byte is the base
    /// owner's, kept here for every class.
    flags_40: HashMap<u32, bool>,
    /// Each action's "may sleep" answer (vtable slot `+0x20`: the boat's `0x447300`, the car actor's
    /// `0x449440`).
    may_sleep: HashMap<usize, bool>,
    /// The walker list `[0x117504C] + 0x24C`: the links of the bodies the activation put on it, by body, in
    /// the list's order.
    walker: Vec<usize>,
    /// The owner list `[0x117504C] + 0x38AC`: the owners the activation put on it, by guid, in the list's
    /// order.
    owners: Vec<u32>,
    /// Each link's `+0x60`, its serial, by the handle it is on ([`Self::serial`]).
    serials: HashMap<BroadphaseHandle, u32>,
    /// The serial counter `[0x1179764]` the link ctor `0x41C530` draws from.
    serial_counter: u32,
}

impl Links {
    /// The link on `body`.
    pub fn get(&self, body: usize) -> Option<&Link> {
        self.by_body.get(&body)
    }

    /// The link on the object of broadphase handle `handle`: a body's through the bodies, a phantom's
    /// through the phantoms. `None` for an object without one (the exe's world holds phantoms without
    /// a `0x2001` property; the game's ray collector `0x412D70` rejects a hit on one).
    pub fn get_handle(&self, handle: BroadphaseHandle) -> Option<&Link> {
        match handle {
            BroadphaseHandle::Entity(e) => self.by_body.get(&e),
            BroadphaseHandle::Phantom(p) => self.by_phantom.get(&p),
        }
    }

    /// Put `link` on the phantom `phantom` (`FUN_00426590`: property `0x2001` of the phantom), at the
    /// end of its owner's list. A phantom that already has one is an error.
    pub fn insert_phantom(&mut self, phantom: usize, link: Link) -> Result<(), String> {
        if self.by_phantom.contains_key(&phantom) {
            return Err(format!("phantom {phantom} is given a second game link"));
        }
        self.join_owner(link.owner.guid, BroadphaseHandle::Phantom(phantom));
        self.by_phantom.insert(phantom, link);
        Ok(())
    }

    /// Take the link off the phantom `phantom` and out of its owner's list; a phantom without one is an
    /// error.
    pub fn remove_phantom(&mut self, phantom: usize) -> Result<Link, String> {
        let link = self.by_phantom.remove(&phantom).ok_or_else(|| format!("phantom {phantom} has no game link to take off"))?;
        self.leave_owner(link.owner.guid, BroadphaseHandle::Phantom(phantom));
        Ok(link)
    }

    /// The links of the owner whose guid is `guid`, in its list's order (`owner + 0x4C`), by the body
    /// or phantom each is on; empty for an owner without any.
    pub fn owner_links(&self, guid: u32) -> &[BroadphaseHandle] {
        self.by_owner.get(&guid).map_or(&[], Vec::as_slice)
    }

    /// Link `+0x54` of the link on `handle`: its index in its owner's list, as `0x430D00` numbers the
    /// list (`link + 0x54` = i for each i below the count `+0x50`). An object without a link, or a link
    /// its owner's list does not hold, is an error.
    pub fn link_index(&self, handle: BroadphaseHandle) -> Result<u32, String> {
        let link = self.get_handle(handle).ok_or_else(|| format!("{handle:?} has no game link to number"))?;
        let i = self.owner_links(link.owner.guid).iter().position(|&h| h == handle).ok_or_else(|| format!("owner 0x{:08X}'s link list does not hold {handle:?}", link.owner.guid))?;
        u32::try_from(i).map_err(|_| format!("owner 0x{:08X}'s link index {i} is past u32", link.owner.guid))
    }

    /// The walker list `[0x117504C] + 0x24C` by the bodies of its links, head first.
    pub fn walker(&self) -> &[usize] {
        &self.walker
    }

    /// The owner list `[0x117504C] + 0x38AC` by the owners' guids, head first.
    pub fn owners(&self) -> &[u32] {
        &self.owners
    }

    /// Byte `+0x40` of the owner whose guid is `guid` (vtable `+0x30` = `0x42C090`: `mov al, [ecx + 0x40]`);
    /// `None` for an owner that has no link here.
    pub fn owner_flag_40(&self, guid: u32) -> Option<bool> {
        self.flags_40.get(&guid).copied()
    }

    /// Byte `+0x40` of the owner whose guid is `guid` set to `flag` (vtable `+0x2C` = `0x42C0A0`: `mov al,
    /// [esp + 4]; mov [ecx + 0x40], al`). An owner that has no link here is an error.
    fn set_owner_flag_40(&mut self, guid: u32, flag: bool) -> Result<(), String> {
        let f = self.flags_40.get_mut(&guid).ok_or_else(|| format!("owner 0x{guid:08X}'s +0x40 is written (0x42C0A0), but the owner has no link in the port"))?;
        *f = flag;
        Ok(())
    }

    /// `handle` at the end of the list of owner `guid`; an owner's first link makes its record, whose
    /// `+0x40` the base ctor zeroed (`0x42F063`). The link takes its serial ([`Self::serial`]).
    fn join_owner(&mut self, guid: u32, handle: BroadphaseHandle) {
        self.by_owner.entry(guid).or_default().push(handle);
        self.flags_40.entry(guid).or_insert(false);
        self.serial_counter = match self.serial_counter.wrapping_add(1) {
            0 => 1,
            n => n,
        };
        self.serials.insert(handle, self.serial_counter);
    }

    /// Link `+0x60` of the link on `handle`, its serial: the link ctor `0x41C530` adds 1 to the counter
    /// `[0x1179764]` and stores the sum, or 1 when the sum is 0 (`0x41C56B`–`0x41C58C`). The counter is
    /// incremented by every link the game constructs, so the port's numbers (one per link it puts on a body or
    /// a phantom, from 1 at the start of the session) are not retail's (the new-game capture's counter is
    /// `0x68`, the mid-mission one's `0x14D55`): a serial is read only as the link's name within its owner's
    /// list (`0x56A350`, [`HavokGame::owner_message`]). An object without a link is an error.
    pub fn serial(&self, handle: BroadphaseHandle) -> Result<u32, String> {
        self.serials.get(&handle).copied().ok_or_else(|| format!("{handle:?} has no game link, so no serial (link +0x60)"))
    }

    /// Put `link` on `body`, at the end of its owner's list.
    fn insert_body(&mut self, body: usize, link: Link) {
        self.join_owner(link.owner.guid, BroadphaseHandle::Entity(body));
        if self.by_body.insert(body, link).is_some() {
            panic!("entity {body} is given a second game link");
        }
    }

    /// Take the link off `body` (its teardown: off the walker list, `0x41E611` / `0x41E61C`) and out of its
    /// owner's list.
    fn remove_body(&mut self, body: usize) -> Option<Link> {
        let link = self.by_body.remove(&body)?;
        self.walker.retain(|&b| b != body);
        self.leave_owner(link.owner.guid, BroadphaseHandle::Entity(body));
        Some(link)
    }

    /// `0x41EED0`: `handle`'s link out of the list of owner `guid`, the last link into its place. With the
    /// last link gone the owner is torn down, which takes it off the owner list (`0x42F407`).
    fn leave_owner(&mut self, guid: u32, handle: BroadphaseHandle) {
        let list = self.by_owner.get_mut(&guid).unwrap_or_else(|| panic!("owner 0x{guid:08X} has no link list to take {handle:?} out of"));
        let k = list.iter().position(|&h| h == handle).unwrap_or_else(|| panic!("owner 0x{guid:08X}'s link list does not hold {handle:?}"));
        list.swap_remove(k);
        self.serials.remove(&handle);
        if list.is_empty() {
            self.by_owner.remove(&guid);
            self.flags_40.remove(&guid);
            self.owners.retain(|&g| g != guid);
        }
    }

    /// The link on `body`, which every body the game adds carries.
    fn of(&self, body: usize, when: &str) -> &Link {
        self.by_body.get(&body).unwrap_or_else(|| panic!("entity {body} was {when} without a game link (0x41C530): every body of the game's adds carries one"))
    }
}

impl EntityListener for Links {
    fn entity_added(&mut self, world: &mut HavokWorld, entity: usize) {
        let link = self.of(entity, "added to the world");
        let (actions, wake_on_add) = (link.actions.clone(), link.wake_on_add);
        for action in actions {
            world.add_action(action, self);
        }
        let squared = |v: Vec3| (v.x * v.x + v.y * v.y) + v.z * v.z;
        let motion = world.motion(entity);
        if wake_on_add || squared(motion.linear_velocity()) > WAKE_ON_ADD_SPEED_SQUARED || squared(motion.angular_velocity()) > WAKE_ON_ADD_SPEED_SQUARED {
            world.activate(entity);
        }
    }

    fn entity_removed(&mut self, _world: &mut HavokWorld, _entity: usize) {}

    /// `0x41C3A0`: the link onto the walker list and its owner onto the owner list, each unless it is on it
    /// already.
    fn entity_activated(&mut self, _world: &mut HavokWorld, entity: usize) {
        let guid = self.of(entity, "activated").owner.guid;
        if !self.walker.contains(&entity) {
            self.walker.push(entity);
        }
        if !self.owners.contains(&guid) {
            self.owners.push(guid);
        }
    }

    /// `0x41C270`: the link off the walker list; each action's "may sleep" answer, a no waking the body
    /// (`0x41C2C0`–`0x41C2CD`); then the owner off the owner list unless another of its links has a body whose
    /// island is marked active (`0x41C2ED`–`0x41C328`: `0x8DD630` answers the island's `+0x26` bits 2–3, 0
    /// for a body in no island; a link without a body, `+0x38` 0, is passed over).
    fn entity_deactivated(&mut self, world: &mut HavokWorld, entity: usize) {
        self.walker.retain(|&b| b != entity);
        let link = self.of(entity, "put to sleep");
        let (actions, guid) = (link.actions.clone(), link.owner.guid);
        for action in actions {
            let may_sleep = *self.may_sleep.get(&action).unwrap_or_else(|| panic!("0x41C2C0: action {action} on entity {entity} has no answer to its slot +0x20 (may the body sleep)"));
            if !may_sleep {
                world.activate(entity);
            }
        }
        let awake = self.owner_links(guid).iter().any(|&h| match h {
            BroadphaseHandle::Entity(b) if b != entity => world.entities.bodies[b].island().is_some_and(|i| world.island(i).is_marked_active()),
            _ => false,
        });
        if !awake {
            self.owners.retain(|&g| g != guid);
        }
    }
}

/// The game's world ray over the runtime's Havok world and its game side ([`HavokGame::game_ray`]), as the
/// consumers ask it through [`WorldRayQuery`]. The AABB cache the camera passes (`0x413030`) is not on the
/// seam: a consumer with a cache calls [`HavokGame::game_ray`] itself.
pub struct WorldRays<'a> {
    pub world: &'a HavokWorld,
    pub game: &'a HavokGame,
}

impl WorldRayQuery for WorldRays<'_> {
    fn cast_ray(&self, ray: &WorldRay) -> Result<Option<WorldRayHit>, String> {
        let r = GameRay { from: ray.from.to_array(), to: ray.to.to_array(), layer_mask: ray.layer_mask, ignore: ray.ignore, any_hit: ray.any_hit, cache: None };
        let Some((h, owner)) = self.game.game_ray(self.world, &r)? else { return Ok(None) };
        Ok(Some(WorldRayHit {
            point: Vec3::from(h.point),
            normal: Vec3::from(h.normal),
            fraction: h.fraction,
            owner_guid: owner.guid,
            owner_kind: owner.type_id,
            owner_flag_15: owner.flag_15,
            link_index: self.game.links.link_index(h.root)?,
            surface: h.surface,
            surface_flag: h.surface_flag,
            shape_keys: h.shape_keys,
        }))
    }
}

/// The game's box query over the runtime's Havok world and its game side, as the consumers ask it through
/// [`WorldBoxQuery`] (`0x404630`; `mercs2_physics::hkp::penetrations::box_query` through
/// [`HavokWorld::box_query`]). Each struck object's owner is its `0x2001` link's (`+0x40`), which is the
/// object's userData the exe reads (`[collidable + (i8)[collidable + 0x10] + 0xC]`: the link's owner on every
/// linked handle of the mid-mission and new-game captures, 0 on every unlinked one); an object without a link
/// owns nothing and is skipped, as the exe skips userData 0.
pub struct WorldBoxes<'a> {
    pub world: &'a mut HavokWorld,
    pub game: &'a HavokGame,
}

impl WorldBoxQuery for WorldBoxes<'_> {
    fn box_penetrations(&mut self, q: &WorldBox) -> Result<BoxPenetrations, String> {
        let m = q.matrix;
        let query = BoxQuery { size: q.size.to_array(), matrix: std::array::from_fn(|i| m[i / 4][i % 4]), layer_mask: q.layer_mask };
        let owner_of = |h: BroadphaseHandle| self.game.links.get_handle(h).map(|l| BoxOwner { guid: l.owner.guid, kind: l.owner.type_id });
        let a = self.world.box_query(&query, &owner_of)?;
        let pairs = u32::try_from(a.pairs.len()).map_err(|_| format!("0x403EC0: {} pairs past the u32 it returns", a.pairs.len()))?;
        Ok(BoxPenetrations { owners: a.owners, pairs })
    }
}

/// The game's world shape cast over the runtime's Havok world and its game side, as the consumers ask it through
/// [`WorldShapeCastQuery`] (`0x414CD0` as `0x44CE10` calls it; `mercs2_physics::hkp::shape_cast` through
/// [`HavokWorld::shape_cast`], gated by its G10b): the sphere cast with the game cast collector `0x416E70`, each
/// struck object's `0x2001` link and owner from the game's links ([`HavokGame::links`]; a handle without a link is
/// the error `0x412F1C`; no port object holds property `0x2005`, which the captures' census shows on none), and the
/// captured agent config. The box (`0x414E80`) and capsule (`0x6373E0`) casts are not ported.
pub struct WorldShapeCasts<'a> {
    pub world: &'a HavokWorld,
    pub links: &'a Links,
}

impl WorldShapeCastQuery for WorldShapeCasts<'_> {
    fn shape_cast(&self, c: &WorldShapeCast) -> Result<Option<ShapeCastHit>, String> {
        let radius = match c.shape {
            CastShape::Sphere { radius } => radius,
            CastShape::Box { .. } => return Err("the box shape cast 0x414E80 is not ported (no gate holds its agents)".into()),
            CastShape::Capsule { .. } => return Err("the capsule shape cast of 0x6373E0 is not ported (no gate holds its agents)".into()),
        };
        let sphere = Convex::Sphere(SphereShape { radius });
        let cast = HkpShapeCast { shape: &sphere, position: c.position.to_array(), rotation: c.rotation, end: c.end.to_array(), layer_mask: c.layer_mask };
        let owner = |h: BroadphaseHandle| self.links.get_handle(h).map_or(CastOwner::NoLink, |l| CastOwner::Link(Some(l.owner.guid)));
        let mut collector = GameCastCollector::new(c.ignore, c.any_hit, &owner, false);
        let Some(hit) = self.world.shape_cast(&cast, &AgentConfig::opening_level(), &mut collector)? else { return Ok(None) };
        let link = self.links.get_handle(hit.root).ok_or_else(|| format!("0x414663: the hit's root {:?} has no game link", hit.root))?;
        Ok(Some(ShapeCastHit {
            normal: Vec3::from(hit.normal),
            point: Vec3::from(hit.point),
            fraction: hit.fraction,
            owner_guid: link.owner.guid,
            body: match hit.root {
                BroadphaseHandle::Entity(e) => Some(e),
                _ => None,
            },
        }))
    }
}

/// The car's contact listener on its body (the actor ctor adds it to the body's contact listeners,
/// `0x8DD9E0`, and its entity listeners, `0x8DDDD0`, at `0x449B32`–`0x449B3D`): its contact interface
/// (vtable `0xBAA338`) is added [`CarContactListener::point_added`] (`0x448FE0`), confirmed `0x848E30` (`ret 4`),
/// removed [`CarContactListener::point_removed`] (`0x449120`) and process `0x848E30`; its entity interface
/// (`0xBAA34C`) is the destructor thunk `0x440B40`, added and removed `0x848E30`, `0x4027B0` (which calls those
/// two) and the deleted slot `0x42EE50` (the listener off the body), so nothing there to port.
///
/// The listener is one object in the exe, which applyAction (its `+0x14`) and the contact slots (`+0x1C`) share:
/// the body holds this one, and the car's step copies it into [`CarActor::listener`] before applyAction and
/// back after (nothing else runs between). An error of the added slot (an arm that is not ported) waits here
/// until the step ends.
#[derive(Clone)]
struct CarContacts {
    state: std::sync::Arc<std::sync::Mutex<CarContactsState>>,
    shared: std::sync::Arc<std::sync::Mutex<CarContactShared>>,
}

struct CarContactsState {
    /// `+0x10`: the body the listener is on (its world handle, set once the body is an entity).
    body: Option<usize>,
    listener: CarContactListener,
    failed: Option<String>,
}

/// A linked entity as the added slot's car arms read it, apart from its body's velocity and translation (which
/// the event carries): its `0x2001` link's owner's class and, for a car, what the pit test reads of the owner.
#[derive(Clone, Copy, Debug, PartialEq)]
enum CarPartnerOwner {
    Car { guid: u32, owner_flag_40: bool, pit_defence: Option<f32> },
    Other,
}

/// What the cars' contact listeners share with the game: each linked entity's owner as the car arms read it
/// ([`CarPartnerOwner`]; taken from [`Links`] and the cars before each world step, as no link changes owner and no
/// owner's `+0x40` changes inside it; an entity not in it has no `0x2001` link), and the pit queue `0x12359B0` the
/// pit test pushes to ([`CarPitQueue`]).
#[derive(Default)]
struct CarContactShared {
    partners: HashMap<usize, CarPartnerOwner>,
    pits: CarPitQueue,
}

/// The queue `0x12359B0` the pit test's push `0x450020` writes: 32 records of 0x14 bytes (count `[0x1235988]`). A
/// push to a full queue is dropped (`0x45004E`, `jge`), as is one while `[0x1235C50]` is set (the head SecuROM moved
/// to the slot `[0x2455704]`, `cmp byte [0x1235C50], 0`, goes on at `0x450027`, `jne` to the return; the byte is 0 in
/// all five captures, and the only direct store to it in the image is the queue's init at `0x459E31`, which writes
/// the BL it also writes as the count at `0x459E2B`; the port never sets it). Each record takes the readers' mask
/// `[0x123598C]`, 1 in all five captures: one reader, the pump's (`0x406AA0` from `0x4048C0`), which drains the
/// records in order ([`HavokGame::pump_pits`]).
#[derive(Default)]
pub struct CarPitQueue {
    records: Vec<CarPitRecord>,
}

/// The queue's slots (`cmp eax, 0x20`, `0x45004E`).
const CAR_PIT_QUEUE_SLOTS: usize = 32;

impl CarPitQueue {
    /// `0x450020`: the record at the end, or dropped when the 32 slots are full.
    pub fn push(&mut self, record: CarPitRecord) {
        if self.records.len() < CAR_PIT_QUEUE_SLOTS {
            self.records.push(record);
        }
    }

    /// The records waiting, in push order.
    pub fn records(&self) -> &[CarPitRecord] {
        &self.records
    }
}

impl CarContacts {
    fn new(listener: CarContactListener, shared: std::sync::Arc<std::sync::Mutex<CarContactShared>>) -> CarContacts {
        CarContacts { state: std::sync::Arc::new(std::sync::Mutex::new(CarContactsState { body: None, listener, failed: None })), shared }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, CarContactsState> {
        self.state.lock().unwrap_or_else(|e| panic!("the car's contact listener's lock was poisoned: {e}"))
    }
}

impl CarContactShared {
    fn lock(shared: &std::sync::Mutex<CarContactShared>) -> std::sync::MutexGuard<'_, CarContactShared> {
        shared.lock().unwrap_or_else(|e| panic!("the cars' shared contact state's lock was poisoned: {e}"))
    }
}

impl mercs2_physics::hkp::entity::ContactListener for CarContacts {
    fn contact_point_added(&mut self, event: &mut mercs2_physics::hkp::contact::ContactPointAddedEvent<'_>) {
        let mut s = self.lock();
        let body = s.body.unwrap_or_else(|| panic!("the car's contact listener runs on a body that is no entity"));
        // `0x44903D`: the other body is the event's A unless A is the listener's.
        let (own, other) = if event.body_a == body { (0, 1) } else { (1, 0) };
        let other_body = if other == 0 { event.body_a } else { event.body_b };
        let mut shared = CarContactShared::lock(&self.shared);
        let link = match shared.partners.get(&other_body) {
            None => CarPartnerLink::None,
            Some(CarPartnerOwner::Other) => CarPartnerLink::Other,
            Some(&CarPartnerOwner::Car { guid, owner_flag_40, pit_defence }) => {
                CarPartnerLink::Car(CarPartnerCar { guid, owner_flag_40, pit_defence, velocity: event.linear_velocities[other], translation: event.translations[other] })
            }
        };
        let partner = CarContactPartner::Entity { motion_type: event.motion_types[other], link };
        match s.listener.point_added(event.linear_velocities[own], partner, event.point.position, &mut event.properties.restitution) {
            Ok(CarContactArm::None) | Ok(CarContactArm::Pit(None)) => {}
            Ok(CarContactArm::Pit(Some(record))) => shared.pits.push(record),
            Ok(CarContactArm::MassChanger) => CarContactListener::mass_changer(body, &mut event.constraint),
            Err(e) => {
                s.failed.get_or_insert(format!("entity {body}: {e}"));
            }
        }
    }

    fn contact_point_confirmed(&mut self, _event: &mut mercs2_physics::hkp::contact::ContactPointConfirmedEvent<'_>) {}

    fn contact_point_removed(&mut self, _event: &mercs2_physics::hkp::contact::ContactPointRemovedEvent<'_>) {
        self.lock().listener.point_removed();
    }

    fn contact_process(&mut self, _event: &mercs2_physics::hkp::contact::ContactProcessEvent<'_>) {}
}

/// A car in the Havok world ([`HavokGame::insert_car`]): what the car owner (vtable [`CAR_OWNER`]) holds once
/// its build slot `0x436CC0` has run, with its links' bodies as entities of the world.
pub struct CarHavok {
    /// The `_CarPhysicsV2` record the car was built from: the owner update's template record (`0x5857E0`).
    pub template: mercs2_formats::car_physics::CarPhysics,
    /// The links' bodies, in link order.
    pub bodies: Vec<usize>,
    /// The actor (`+0x158`), an action on link 0's body; `None` without one.
    pub actor: Option<CarActor>,
    /// The owner as the wheel casts and the box move read it.
    pub owner: CarRayOwner,
    /// Owner byte `+0x15C` ([`CarBuild::ai_record`]).
    pub ai_record: bool,
    contacts: CarContacts,
}

impl CarHavok {
    /// The actor's applyAction `0x44DB60` in the world's step: the body's listener into the actor's, the
    /// actor on link 0's body ([`WorldCarBody`]) with the owner's `+0x40` ([`Links::owner_flag_40`]), the
    /// step's `delta_time` (stepInfo `+8`, `0x44DC84`), the clock and the game's grip latch, then the actor's
    /// listener back on the body.
    fn apply_action(&mut self, world: &mut HavokWorld, owner_flag_40: bool, dt: f32, clock: Option<f32>, latch: &mut CarGripLatch) -> Result<(), String> {
        let guid = self.owner.guid;
        let clock = clock.ok_or_else(|| format!("car 0x{guid:08X}: applyAction 0x44DB60 needs the clock [0xDFBD84], which the frame has not supplied (HavokGame::car_inputs)"))?;
        let actor = self.actor.as_mut().unwrap_or_else(|| panic!("car 0x{guid:08X}: an actor action without an actor"));
        actor.listener = self.contacts.lock().listener.clone();
        let r = actor.apply_action(&mut WorldCarBody { world, body: self.bodies[0] }, owner_flag_40, dt, clock, latch);
        self.contacts.lock().listener = actor.listener.clone();
        r.map_err(|e| format!("car 0x{guid:08X}: {e}"))
    }
}

/// A car entity's build, waiting for [`HavokGame::sync_cars`] to put it in the world: what the car owner's build
/// slot `0x436CC0` made ([`car`], with the bodies' crash properties written, [`built_crash_properties`]) and the
/// `_CarPhysicsV2` record it was built from.
pub struct CarBuilt {
    pub build: CarBuild,
    pub template: mercs2_formats::car_physics::CarPhysics,
}

/// What a built boat's entity carries for its owner record ([`HavokGame::sync_boats`], which makes the owner from
/// the entity): the entity's `PhysicsPropertyUncrushable` answer ([`crate::worldutil::EntityPhysics::uncrushable`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BoatUncrushable(pub bool);

/// A placed car entity whose car could not be built (`game_world.rs`'s car arm: one of the templates with no model
/// or no model ASET, or any other build error), with the reason: boarding it is refused (`wake_vehicle`), and a
/// command to it is an error naming the reason ([`HavokGame::car_command`], from what [`HavokGame::sync_cars`]
/// records). A runtime spawn that cannot be built is an error at the spawn instead.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CarUnbuilt {
    pub guid: u32,
    pub why: String,
}

/// A car entity in the world ([`HavokGame::sync_cars`]): its owner's guid, and link 0's body's place in the
/// entity's frame when it went in (translation, rotation), by which the entity follows the body.
#[derive(Clone, Copy, Debug)]
struct CarEntity {
    guid: u32,
    offset: Vec3,
    turn: Quat,
}

/// What the cars' step reads from outside the physics, which the frame supplies (`GameRuntime::car_frame`
/// and `GameRuntime::tick`). A car's step that needs one the frame has not given is an error naming it.
#[derive(Default)]
pub struct CarFrameInputs {
    /// `[0xDFBD84]`: the clock the player's drive reads (`0x44A970`'s sine-table term), which the session snapshot
    /// `0x6CECF0` publishes each tick. A single-player game's session is mode 2 (`[session + 0xC]`, all five
    /// captures), so the clock is `[session + 0x20] / [0x1751874]` (60.0; `0x6CEE42`–`0x6CEE47`), published before
    /// the session's `+0x20` advances by `f32(dt · 60)` (PROVEN bit for bit on all five captures,
    /// `handoff/parity/ws-vehicles27/clock3.txt`).
    pub clock: Option<f32>,
    /// The player table `[0x11761B0] + 0x200`: each entry's `+0x20`, `None` for a null entry (the owner
    /// update's player test, [`CarBuild::owner_update`]).
    pub players: Option<[Option<u32>; CAR_PLAYER_SLOTS]>,
    /// The seats the driver lookup `0x5362E0` ([`car_driver`]) and the link event slot `0x433430`
    /// ([`car_link_event`]) walk.
    pub seats: Option<ScriptSeats>,
}

/// The `SeatLink` / `SeatParameters` / `RiderLink` relations the driver lookup `0x5362E0`, the link event slot
/// `0x433430` ([`CarSeatLinks`]) and the pump's link-event arm walk, as one frame's view of the streaming world's
/// relations ([`crate::game_world::StreamingWorld::seat_links`], [`crate::game_world::StreamingWorld::rider_links`]):
/// taken whole when the frame begins ([`ScriptSeats::of_stream`], from `GameRuntime::car_frame`'s caller) and never
/// written, so the relations stay the one store. Every key's own SeatLink rows (a template's rows, negative owners, are
/// left out: no car is a template) in the cursor's order, each seat's `SeatParameters` word, its RiderLink rows in
/// theirs; and the players' characters ([`CarSeatLinks::player_character`], `0x6CD880` over the `Players` container).
#[derive(Clone, Debug, Default)]
pub struct ScriptSeats {
    /// Each vehicle's seats, in the SeatLink cursor's order (`0x6499F0(&0xDF8188, vehicle, 0, 1)`).
    seats: HashMap<u32, Vec<u32>>,
    /// Each seat's vehicle (its SeatLink row by index 2, `0xDF81D8`).
    vehicle_of: HashMap<u32, u32>,
    /// Each seat's `SeatParameters` word 0 (`0x5857E0` on `0x17BD808`), none for a seat without the record.
    parameters: HashMap<u32, u32>,
    /// Each seat's RiderLink rows (rider, record word 0), in the cursor's order (`0x6499F0(&0xDF8408, seat, 0, 1)`).
    riders: HashMap<u32, Vec<(u32, u32)>>,
    /// The players' characters (each `Players` record's `+0x20`).
    characters: Vec<u32>,
}

impl ScriptSeats {
    /// The view of `stream`'s seats.
    pub fn of_stream(stream: &crate::game_world::StreamingWorld) -> ScriptSeats {
        let mut view = ScriptSeats::default();
        let vehicles: std::collections::BTreeSet<u32> = stream.seat_links().rows().map(|(o, _, _)| o).filter(|&o| (o as i32) > 0).collect();
        for vehicle in vehicles {
            let seats = stream.seat_links().attached_under(vehicle);
            for &seat in &seats {
                view.vehicle_of.entry(seat).or_insert(vehicle);
                if let Some(f) = stream.seat_flags(seat) {
                    view.parameters.insert(seat, f.word);
                }
                let rows = stream.rider_links().attached_under(seat).into_iter().zip(stream.rider_links().records_under(seat)).map(|(r, rec)| (r, rec.words[0])).collect();
                view.riders.insert(seat, rows);
            }
            view.seats.insert(vehicle, seats);
        }
        view
    }

    /// This view with the players' characters `characters`; a character past 32 bits is an error.
    pub fn with_characters(mut self, characters: &[u64]) -> Result<ScriptSeats, String> {
        self.characters = characters
            .iter()
            .map(|&c| u32::try_from(c).map_err(|_| format!("the player character 0x{c:X} is no 32-bit guid")))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(self)
    }

    /// The vehicle of `seat` (its SeatLink row by index 2), 0 without one.
    pub fn vehicle_of(&self, seat: u32) -> u32 {
        self.vehicle_of.get(&seat).copied().unwrap_or(0)
    }

    /// A view of hand-made rows, for tests: each (vehicle, seat, `SeatParameters` word, riders as (rider, record word
    /// 0)) in order.
    pub fn of_rows(rows: &[SeatViewRow], characters: &[u32]) -> ScriptSeats {
        let mut view = ScriptSeats { characters: characters.to_vec(), ..ScriptSeats::default() };
        for (vehicle, seat, word, riders) in rows {
            view.seats.entry(*vehicle).or_default().push(*seat);
            view.vehicle_of.insert(*seat, *vehicle);
            if let Some(w) = word {
                view.parameters.insert(*seat, *w);
            }
            view.riders.insert(*seat, riders.clone());
        }
        view
    }
}

/// One hand-made seat row of [`ScriptSeats::of_rows`]: (vehicle, seat, `SeatParameters` word, riders as (rider, record
/// word 0)).
pub type SeatViewRow = (u32, u32, Option<u32>, Vec<(u32, u32)>);

impl CarSeatLinks for ScriptSeats {
    fn seat(&mut self, vehicle: u32, k: usize) -> Option<u32> {
        self.seats.get(&vehicle)?.get(k).copied()
    }
    fn seat_parameters(&mut self, seat: u32) -> Option<u32> {
        self.parameters.get(&seat).copied()
    }
    fn rider_state(&mut self, seat: u32) -> Option<u32> {
        self.riders.get(&seat)?.first().map(|r| r.1)
    }
    fn rider(&mut self, seat: u32) -> u32 {
        self.riders.get(&seat).and_then(|r| r.first()).map_or(0, |r| r.0)
    }
    fn seat_rider(&mut self, seat: u32, k: usize) -> Option<u32> {
        self.riders.get(&seat)?.get(k).map(|r| r.0)
    }
    fn player_character(&mut self, object: u32) -> bool {
        self.characters.contains(&object)
    }
}

/// `f32 [0xB977F8]` = 1e-4: a frame shorter than this stores 0 as `[mgr + 0x23A8]` (`0x403630`, `comiss`/`jbe`
/// at `0x40363F`), and `0x4039A0` runs the owner updates only when that word is above 0.0 (`0x4039AE`).
const OWNER_UPDATE_MIN_FRAME: u32 = 0x38D1_B717;

/// One streamed unit's bodies in the world.
struct Unit {
    /// The bodies in the order body construction built them, which is their owner's list's order
    /// ([`build_bodies`], [`Links::owner_links`]).
    bodies: Vec<usize>,
    /// The first link's body when it is not fixed, and that body's place in the unit's entity's frame
    /// when it was built (translation, rotation): the entity follows the body rigidly
    /// ([`HavokGame::insert_unit`]).
    follows: Option<(usize, Vec3, Quat)>,
    /// A terrain owner's unit: its bodies are cells of [`HavokGame::cells`].
    terrain: bool,
}

/// One buoyancy action of the world: the action, its body, and what the action writes through its
/// body's link (it reads the link's owner, [`Link::owner`]).
pub struct LinkedBuoyancy {
    pub action: BuoyancyAction,
    pub body: usize,
    /// `f32 [link + 0x50]`: the body's submerged fraction, which the action writes every step.
    pub submerged: f32,
}

/// What the buoyancy actions sent the game since the world began: the records of their two event
/// queues, whose consumers are not read, so nothing follows from them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BuoyancyEvents {
    /// The splash records handed to `FUN_004598F0`, counted, and the last of them.
    pub splashes: u64,
    pub last_splash: Option<SplashRecord>,
    /// The sunk records handed to `FUN_00410DB0`, in order.
    pub sunk: Vec<SunkRecord>,
}

/// The game's side of the Havok world: the add queue, the links, the streamed units' bodies and the
/// boats' (see the module).
#[derive(Default)]
pub struct HavokGame {
    /// `queue + 0x0C`: the bodies waiting for the flush, `queue + 4` of them.
    queue: Vec<usize>,
    pub links: Links,
    /// What the port could not answer as retail would, each said once ([`Self::note_unported`]).
    unported_notes: BTreeSet<String>,
    units: HashMap<u64, Unit>,
    /// Each boat entity's body and action in the world.
    boats: HashMap<Entity, (usize, usize)>,
    /// The buoyancy actions by their handles in the world.
    buoyancy: HashMap<usize, LinkedBuoyancy>,
    /// The gravity scalers by their handles in the world, each with its body.
    gravity: HashMap<usize, (GravityScalerAction, usize)>,
    pub buoyancy_events: BuoyancyEvents,
    /// The terrain cell table `0xE793A0` (`mercs2_physics::hkp::ground`), of the terrain owners' bodies.
    pub cells: CellTable<usize>,
    /// The system-group counter `[[0x117504C]+0x39C]`, on the Havok manager as in the exe: body
    /// construction (the streamer's builds hold this same counter, [`Self::system_groups`]) and every
    /// human's activation draw from it.
    system_groups: Rc<RefCell<u16>>,
    /// The cars in the world, by their owners' guids ([`Self::insert_car`]).
    cars: std::collections::BTreeMap<u32, CarHavok>,
    /// Each car actor's action, with its car's guid.
    car_actions: HashMap<usize, u32>,
    /// The tyres' process static `0x44F050` ([`CarGripLatch`]): one for the game.
    pub car_grip: CarGripLatch,
    /// What the cars' step reads from outside the physics.
    pub car_inputs: CarFrameInputs,
    /// What the cars' contact listeners share: the partners' owners and the pit queue `0x12359B0`.
    car_contacts: std::sync::Arc<std::sync::Mutex<CarContactShared>>,
    /// The car entities [`Self::sync_cars`] put in the world.
    car_entities: HashMap<Entity, CarEntity>,
    /// The placed cars that could not be built ([`CarUnbuilt`]), by guid, as [`Self::sync_cars`] last found them.
    unbuilt_cars: std::collections::BTreeMap<u32, String>,
    /// The link-event queue `0x11CA560` with the subscribers the port registers ([`crate::subscriber_queue::LinkQueueGame`]):
    /// the seat path posts into it ([`crate::riding::drain_seat_changes`]); the pump's link-event arm ([`Self::pump_link_events`])
    /// and the seat pump ([`crate::riding::seat_pump`]) pop their own events; [`step`] drains the logging ones.
    pub link_queue: crate::subscriber_queue::LinkQueueGame,
    /// The kind-0 link events the seat pump took for the entrance enter `0x538FE0`, as (rider, entrance), in pop order:
    /// the streaming world runs them ([`crate::game_world::StreamingWorld::entrance_enter`]) after the step, as the
    /// seat pump holds no streaming world.
    pub entrance_enters: Vec<(u32, u32)>,
    /// The owner message queue `0x1235E80` ([`OwnerMessage`]), in post order, waiting for the pump's arm
    /// `0x405538` ([`Self::pump_owner_messages`]).
    owner_messages: Vec<OwnerMessage>,
    /// The damage queue `0x1194470` with retail's five subscribers ([`crate::subscriber_queue`]): the owners' `+0xB4`
    /// post their [`DamageMessage`]s into it, and [`step`] drains it where the master tick reaches its readers
    /// ([`crate::subscriber_queue::FRAME_READERS`]).
    pub damage_queue: crate::subscriber_queue::DamageQueueGame,
    /// The transition queue `0x122ECE8` with retail's eight subscribers ([`crate::subscriber_queue::TransitionQueueGame`]):
    /// the HumanStateMachine setter `0x68CC00` posts into it ([`crate::spawn::hsm_set_state`]), and the controller pass
    /// drains it ([`crate::spawn::drain_transitions`]).
    pub transition_queue: crate::subscriber_queue::TransitionQueueGame,
    /// The AI message ring `0x12476F0` with retail's six subscribers ([`crate::subscriber_queue::AiRingGame`]): the
    /// instant seat posts into it ([`crate::riding::drain_seat_changes`]), and the HumanStateMachine's event reader
    /// takes its messages after the seat pump ([`crate::spawn::hsm_ring_reader`]).
    pub ai_ring: crate::subscriber_queue::AiRingGame,
}

pub use crate::subscriber_queue::LinkEvent;

impl HavokGame {
    /// The system-group counter, shared with whoever builds bodies for this world.
    pub fn system_groups(&self) -> Rc<RefCell<u16>> {
        self.system_groups.clone()
    }

    /// A human's link and its physics (`FUN_00426590`, then `FUN_00431760`'s choice at `0x431EBE`):
    /// the game link on the phantom (`0x41C530`; property `0x2001`) with the actor as its owner,
    /// `guid` its key and kind [`HUMAN_TYPE`], and its reference on the phantom; then the owner's
    /// physics on ([`Self::phantom_physics_on`], slot `+0x1C`) when `physics` is set, else its physics
    /// off (slot `+0x20`), which for a link never on does nothing (`0x430280` returns at once when the
    /// actor's `+0x130` is 0). The link's reference is INFERRED from the captures: `0x426590` sets the
    /// link's object through SecuROM thunks (`0x24E9E60` → `0x41CF90`, `0x24E60E0` → `0x41C5E0`), and
    /// every captured human phantom in the world has four references (the maker's, the proxy's, the
    /// world's and the link's). A phantom that has a link already is an error.
    pub fn insert_human(&mut self, world: &mut HavokWorld, guid: u32, actor: &mercs2_physics::hkp::character::HumanPhysicsActor, physics: bool) -> Result<(), String> {
        let p = actor.phantom();
        self.links.insert_phantom(p, Link { owner: LinkOwner { guid, type_id: HUMAN_TYPE, flag_15: false, uncrushable: None }, actions: Vec::new(), wake_on_add: false, physics_on: false })?;
        world.reference_phantom(p);
        if physics {
            self.phantom_physics_on(world, p)?;
        }
        Ok(())
    }

    /// The owner's physics on (slot `+0x1C`, `0x4301A0`) for the link on phantom `p`: a link whose
    /// `+0x64` is 0 hands its object to `0x41D5D0` (moved code `0x28BC000`), which for a phantom (the
    /// collidable's type byte 2) calls addPhantom `0x8D7760` at once (`0x28BC07C`..`0x28BC086`) and
    /// sets `+0x64` (`0x28BC090`); a link whose `+0x64` is set is left (`0x28BC026`..`0x28BC036`). A
    /// phantom without a link is an error.
    pub fn phantom_physics_on(&mut self, world: &mut HavokWorld, p: usize) -> Result<(), String> {
        let link = self.links.by_phantom.get(&p).ok_or_else(|| format!("0x4301A0: phantom {p} has no game link"))?;
        if link.physics_on {
            return Ok(());
        }
        world.add_phantom(p, &mut self.links);
        self.links.by_phantom.get_mut(&p).expect("the link was read above").physics_on = true;
        Ok(())
    }

    /// The owner's physics off (slot `+0x20`, `0x430280`) for the link on phantom `p`: `0x41D630`
    /// (body `0x51DA80`) leaves a link whose `+0x64` is 0 (`0x51DAA3`..`0x51DAB3`), else removes the
    /// phantom from the world with removePhantom `0x8D66D0` (`0x51DAF2`..`0x51DAFC`) and clears
    /// `+0x64` (`0x51DB0A`). A phantom without a link is an error.
    pub fn phantom_physics_off(&mut self, world: &mut HavokWorld, p: usize) -> Result<(), String> {
        let link = self.links.by_phantom.get(&p).ok_or_else(|| format!("0x430280: phantom {p} has no game link"))?;
        if !link.physics_on {
            return Ok(());
        }
        world.remove_phantom(p, &mut self.links);
        self.links.by_phantom.get_mut(&p).expect("the link was read above").physics_on = false;
        Ok(())
    }

    /// The human actor's destruction (`0x4263A0`, the actor's slot 0 `0x426380`): its physics off
    /// first (`0x426B30` → [`Self::phantom_physics_off`]), the actor's references released
    /// ([`HumanPhysicsActor::release`](mercs2_physics::hkp::character::HumanPhysicsActor::release)),
    /// then the base destructor `0x42F340` deletes the links, the last holder of the phantom. A
    /// phantom without a link is an error.
    pub fn remove_human(&mut self, world: &mut HavokWorld, actor: mercs2_physics::hkp::character::HumanPhysicsActor) -> Result<(), String> {
        let p = actor.phantom();
        self.phantom_physics_off(world, p)?;
        actor.release(world);
        self.links.remove_phantom(p)?;
        world.release_phantom(p);
        Ok(())
    }

    /// The human's proxy moved to `position` (its feet) through the proxy's setPosition `0x94DB90`:
    /// in the world the phantom's new box and its pair changes.
    pub fn move_human(&mut self, world: &mut HavokWorld, actor: &mercs2_physics::hkp::character::HumanPhysicsActor, position: Vec3) {
        actor.set_position(world, position, &mut self.links);
    }

    /// setLayerAndGroup `FUN_0041ECC0(key, layer, group)` on a human's one link (slot `+0xF4`
    /// `0x42C040`) at key (0, 0, 0). `None` keeps the old value, where the exe passes −1. Every human of
    /// the mid-mission capture has one link, whose `+0x34` is its phantom and whose `+0x3C` is 0.
    ///
    /// - **The shape path.** The link's collidable shape is the phantom's capsule (type 6). The table
    ///   `[[[0x117504C] + 0x23C] + 0x74] + 0x110 + 4·type`, bit 10, marks a shape collection, and it is
    ///   set for type 10 alone in the mid-mission capture. So the capsule takes the single-shape path:
    ///   the new filter info is stored into collidable `+0x1C`, which is phantom `+0x2C`.
    /// - **The arithmetic.** The PC computes it through `thunk_FUN_024EDE30` (VM). This is the x360
    ///   twin `FUN_82170AD0`'s: `(group << 16) | (old & 0x7FE0) | layer`, with a kept layer
    ///   `old & 0x1F` and a kept group `old >> 16`. Bit 15 of the old word is dropped.
    /// - **The re-filter.** When the phantom is in a world (`+8`), updateCollisionFilterOnPhantom
    ///   `0x8D9DA0(phantom, 1)` (`0x41EE2B`, [`HavokWorld::update_collision_filter_on_phantom`]).
    ///
    /// A phantom without a link is an error.
    pub fn set_human_layer_and_group(&mut self, world: &mut HavokWorld, actor: &mercs2_physics::hkp::character::HumanPhysicsActor, layer: Option<u32>, group: Option<u16>) -> Result<(), String> {
        let p = actor.phantom();
        if !self.links.by_phantom.contains_key(&p) {
            return Err(format!("0x41ECC0: phantom {p} has no game link"));
        }
        let old = world.phantom(p).collision_filter_info;
        let layer = layer.unwrap_or(old & 0x1F);
        let group = group.map(u32::from).unwrap_or(old >> 16);
        world.set_phantom_filter_info(p, (group << 16) | (old & 0x7FE0) | layer);
        if world.phantom(p).in_world() {
            world.update_collision_filter_on_phantom(p, true, &mut self.links);
        }
        Ok(())
    }

    /// Whether the owner's physics is on for the link on phantom `p` ([`Self::phantom_physics_on`]):
    /// for a human, its actor's `+0x130`, which `0x4301A0` sets (`0x4301B8`) and `0x430280` clears
    /// (`0x430295`), with its one link's `+0x64`. A phantom without a link is an error.
    pub fn phantom_physics_is_on(&self, p: usize) -> Result<bool, String> {
        self.links.by_phantom.get(&p).map(|l| l.physics_on).ok_or_else(|| format!("phantom {p} has no game link"))
    }

    /// A human actor's SetTransform, its slot `+0x84` `0x430540(transform, −1)`, of the transform
    /// with position `pos` and quaternion `quat` (the transform record's `+0x10`).
    ///
    /// - `0x430540`, bone −1: the actor's root link (slot `+0xF4` `0x42C040`: `+0x4C` itself while
    ///   `+0x54` is 0); the matrix M of D3DXQuaternionNormalize (`0x43059E`) and
    ///   D3DXMatrixRotationQuaternion (`0x4305A9`) with the position as its row 3 and 1.0 at `[15]`;
    ///   D3DXMatrixMultiply(rigid inverse (`0x4017A0`) of the actor's `+0xF0`, M) (`0x4305FC`), for the
    ///   root link (`0x43060B`). The other links get their own matrices (`0x430643`..`0x4306A3`); a
    ///   human has one (`+0x50` = 1 on the 46 humans of the mid-mission capture). The actor's `+0xE4`
    ///   byte (0 on the captured heroes) calls `0x42FBD0` first, not read.
    /// - The link's setTransform `0x41DE30`: nothing while the link's `+0x5C` is above 0 (0 on the
    ///   captured hero's link `0x1ECCC520`; the port's link has no such count and its writer is not
    ///   read); the matrix as an hkTransform (`0x893010`: the words copied, the w lanes of the columns
    ///   0, the translation's 1.0); when the phantom's motion state is within 0.01 of it
    ///   ([`transform_approximately_equal`](mercs2_physics::hkp::motion::transform_approximately_equal),
    ///   `0x41DE82`) the link's body is left (a human's link
    ///   `+0x38` has none), else the phantom's setTransform `0x8E7800`
    ///   ([`HavokWorld::set_phantom_transform`]), whose pair changes reach the links.
    ///
    /// The link solve (`0x4FC470`, body `0x4FC47C`..`0x4FCC8F`) calls it for each link child whose
    /// actor's physics is on ([`crate::locomotion::seated_humans_follow_rows`]); the physics listener
    /// `0x434EA0` for each SetTransform of the actor's key ([`crate::locomotion::humans_take_row_writes`]).
    pub fn transform_human(&mut self, world: &mut HavokWorld, actor: &mercs2_physics::hkp::character::HumanPhysicsActor, pos: [f32; 3], quat: [f32; 4]) {
        use mercs2_core::d3dx;
        let r = d3dx::matrix_rotation_quaternion(d3dx::quaternion_normalize(quat));
        let mut m = [0.0f32; 16];
        for (i, row) in r.iter().enumerate() {
            m[4 * i..4 * i + 3].copy_from_slice(row);
        }
        m[12..15].copy_from_slice(&pos);
        m[15] = 1.0;
        let mut t = identity_offset_product(&mercs2_physics::hkp::raycast::matrix_rigid_inverse(&HUMAN_ACTOR_OFFSET), &m);
        t[3] = 0.0;
        t[7] = 0.0;
        t[11] = 0.0;
        t[15] = 1.0;
        let p = actor.phantom();
        if mercs2_physics::hkp::motion::transform_approximately_equal(&world.phantom(p).motion.transform(), &t, f32::from_bits(LINK_SET_TRANSFORM_EPSILON)) {
            return;
        }
        world.set_phantom_transform(p, &t, &mut self.links);
    }

    /// The bodies waiting in the add queue, in its order.
    pub fn queued(&self) -> &[usize] {
        &self.queue
    }

    /// The bodies of unit `unit`, in the order body construction built them.
    pub fn unit_bodies(&self, unit: u64) -> Option<&[usize]> {
        self.units.get(&unit).map(|u| u.bodies.as_slice())
    }

    /// The body and the action of the boat entity `e`.
    pub fn boat(&self, e: Entity) -> Option<(usize, usize)> {
        self.boats.get(&e).copied()
    }

    /// A woken unit's bodies become entities of `world`, each with its link to `owner`, and the
    /// owner's physics goes on ([`Self::physics_on`] in the bodies' order). `at` is the unit's
    /// entity's translation and rotation, which the bodies were built at. A unit's link carries no
    /// action and `+0x5A` = 0 (0 on every prop body of the two captures; its writer `0x4318AF` sets it
    /// on a component test that is not read). A unit that is in the world already is an error.
    ///
    /// The first link's body places the unit's entity: the owners' entity sync `FUN_0042FE80` (vtable
    /// `+0x114` of the static, dynamic prop and boat owners alike) takes `links[0]` (`+0xF4`,
    /// `FUN_0042C040`), skips it when its `+0x59` is 1 (0 from the link ctor `0x41C5AC`), and writes the
    /// entity transform through `+0x110` (`0x432CD0`) only when it differs from the entity's
    /// (`FUN_00435240`); a fixed first body never changes it. `bodies` are in link order, `bodies[0]`
    /// the first link's. Which code runs the sync each frame is not found (the one `+0x114` dispatch
    /// read is the tail jump of `0x42F8C0`, vtable `+0xC8`): that the entity follows every step is
    /// INFERRED.
    pub fn insert_unit(&mut self, world: &mut HavokWorld, unit: u64, owner: LinkOwner, bodies: Vec<WorldBody>, at: (Vec3, Quat)) -> Result<(), String> {
        for e in self.create_unit(world, unit, owner, bodies, at)? {
            self.physics_on(world, e);
        }
        Ok(())
    }

    /// [`Self::insert_unit`] before the owner's physics goes on: the unit's bodies as entities of
    /// `world`, each with its link to `owner`; their handles.
    fn create_unit(&mut self, world: &mut HavokWorld, unit: u64, owner: LinkOwner, bodies: Vec<WorldBody>, at: (Vec3, Quat)) -> Result<Vec<usize>, String> {
        if self.units.contains_key(&unit) {
            return Err(format!("unit 0x{unit:X} is put in the Havok world twice"));
        }
        let mut handles = Vec::with_capacity(bodies.len());
        let mut follows = None;
        for (k, b) in bodies.into_iter().enumerate() {
            let moves = k == 0 && !b.body.is_fixed();
            let e = world.create_entity(b.body, b.shape, b.collision_filter_info, b.quality_type);
            if moves {
                let (p, q) = world.motion(e).transform();
                let inverse = at.1.inverse();
                follows = Some((e, inverse * (p - at.0), inverse * q));
            }
            self.links.insert_body(e, Link { owner, actions: Vec::new(), wake_on_add: false, physics_on: false });
            handles.push(e);
        }
        self.units.insert(unit, Unit { bodies: handles.clone(), follows, terrain: false });
        Ok(handles)
    }

    /// A woken terrain owner's unit (vtable `0xBAA0A0`): its slot 72 `FUN_00441EB0` builds the bodies
    /// (`FUN_0041B0D0`), turns the owner's physics on ([`Self::insert_unit`]'s course) and then stores
    /// each link's body in the cell table by its root shape's box (`0x441FEE`..`0x44201F` →
    /// `FUN_00442030`, [`CellTable::store`]), in the bodies' order. A body that moves is refused (the
    /// port's check, not the exe's: `0x441EB0` places each cell once, by its box at that time, and every
    /// captured cell is a fixed body). An owner of another kind than the terrain's is an error.
    pub fn insert_terrain_unit(&mut self, world: &mut HavokWorld, unit: u64, owner: LinkOwner, bodies: Vec<WorldBody>, at: (Vec3, Quat)) -> Result<(), String> {
        if owner.type_id != TERRAIN_TYPE {
            return Err(format!("terrain unit 0x{unit:X}: its owner 0x{:08X} is of kind {}, not the terrain owner's {TERRAIN_TYPE}", owner.guid, owner.type_id));
        }
        if let Some(b) = bodies.iter().position(|b| !b.body.is_fixed()) {
            return Err(format!("terrain unit 0x{unit:X}: body {b} is not fixed; a terrain owner's cells are fixed bodies"));
        }
        self.insert_unit(world, unit, owner, bodies, at)?;
        let u = self.units.get_mut(&unit).expect("insert_unit put the unit in");
        u.terrain = true;
        for &e in &u.bodies {
            self.cells.store(&cell_box(world, e), Some(e));
        }
        Ok(())
    }

    /// The game's world ray `0x4157C0` over `world` (`mercs2_physics::hkp::raycast::game_ray`), each
    /// collidable's `0x2001` link and its owner from [`Self::links`]: the record, and the owner of the
    /// struck body's link (`[record + 0x18] + 0x40`).
    pub fn game_ray(&self, world: &HavokWorld, ray: &GameRay) -> Result<Option<(GameRayHit<BroadphaseHandle>, LinkOwner)>, String> {
        let owner_of = |h: BroadphaseHandle| self.links.get_handle(h).map(|l| l.owner.guid);
        let Some(hit) = world.game_ray(ray, &owner_of)? else { return Ok(None) };
        let link = self.links.get_handle(hit.root).ok_or_else(|| format!("0x414558: the hit's root {:?} has no game link", hit.root))?;
        Ok(Some((hit, link.owner)))
    }

    /// `FUN_004423A0(x, z, &h, &n)` on the cell table and the cells' bodies in `world`
    /// (`mercs2_physics::hkp::ground::ground_query`). A table entry that is not a terrain body of this
    /// game is an error.
    pub fn ground(&self, world: &HavokWorld, x: f32, z: f32) -> Result<GroundAnswer, String> {
        self.ground_traced(world, x, z, None)
    }

    /// [`Self::ground`] with the query's trace.
    pub fn ground_traced(&self, world: &HavokWorld, x: f32, z: f32, trace: Option<&mut GroundTrace<usize>>) -> Result<GroundAnswer, String> {
        let cell = |e: usize| -> Result<(&RootShape, [f32; 3]), String> {
            if !self.units.values().any(|u| u.terrain && u.bodies.contains(&e)) {
                return Err(format!("FUN_004423A0: the cell table holds entity {e}, which is no terrain owner's body"));
            }
            let t = world.motion(e).translation;
            Ok((&world.narrowphase.body(e).shape, [t[0], t[1], t[2]]))
        };
        ground_query(&self.cells, &cell, x, z, trace)
    }

    /// The surface material under `feet`: a game ray (mask [`GROUND_SURFACE_MASK`]) from half a metre above to a metre and a
    /// half below, and the material list of the terrain cell it strikes, indexed by the hit's surface keys
    /// ([`mercs2_physics::hkp::shape::ListShape::material`], the lookup `0x4383F0` makes for a car's wheel). Only a terrain
    /// cell has materials (`0x41D420`), so a ray that meets any other owner, or nothing, or a cell without one, answers
    /// `None`. STAND-IN for the human actor's slot `+0x70`, whose body is not read (INFERRED: that slot answers what the
    /// character stands on).
    pub fn surface_under(&self, world: &HavokWorld, feet: Vec3) -> Result<Option<u32>, String> {
        let ray = GameRay { from: [feet.x, feet.y + 0.5, feet.z], to: [feet.x, feet.y - 1.5, feet.z], layer_mask: GROUND_SURFACE_MASK, ignore: &[], any_hit: false, cache: None };
        let Some((hit, owner)) = self.game_ray(world, &ray)? else { return Ok(None) };
        if owner.type_id != TERRAIN_TYPE {
            return Ok(None);
        }
        let BroadphaseHandle::Entity(body) = hit.root else { return Ok(None) };
        Ok(match &world.narrowphase.body(body).shape {
            mercs2_physics::hkp::shape::RootShape::List(list) => Some(list.material(hit.surface)).filter(|&m| m != 0),
            mercs2_physics::hkp::shape::RootShape::Convex(_) => None,
        })
    }

    /// A woken dynamic prop's bodies become entities of `world` ([`Self::insert_unit`]'s course, with
    /// the build's owner), each with its buoyancy action on its link (`0x431080`: the action's node
    /// goes on the link's list `+0x08`; the link's entity-added callback adds the action when the body
    /// enters the world) and the build's `+0x5A`.
    pub fn insert_owner(&mut self, world: &mut HavokWorld, unit: u64, build: UnitBuild, at: (Vec3, Quat)) -> Result<(), String> {
        let UnitBuild { bodies, buoyancy, gravity, owner, wake_on_add, groups: _ } = build;
        if bodies.len() != buoyancy.len() || bodies.len() != gravity.len() {
            return Err(format!("unit 0x{unit:X} has {} bodies, {} buoyancy actions and {} gravity scaler slots", bodies.len(), buoyancy.len(), gravity.len()));
        }
        let handles = self.create_unit(world, unit, owner, bodies, at)?;
        for ((&body, action), scaler) in handles.iter().zip(buoyancy).zip(gravity) {
            let handle = world.create_action(vec![body]);
            self.buoyancy.insert(handle, LinkedBuoyancy { action, body, submerged: 0.0 });
            let link = self.links.by_body.get_mut(&body).expect("create_unit gave the body its link");
            link.actions.push(handle);
            link.wake_on_add = wake_on_add;
            if let Some(scaler) = scaler {
                let handle = world.create_action(vec![body]);
                self.gravity.insert(handle, (scaler, body));
                link.actions.push(handle);
            }
        }
        for e in handles {
            self.physics_on(world, e);
        }
        Ok(())
    }

    /// The buoyancy action on `body`, when it has one.
    pub fn buoyancy_of(&self, body: usize) -> Option<&LinkedBuoyancy> {
        self.links.get(body)?.actions.iter().find_map(|a| self.buoyancy.get(a))
    }

    /// How many buoyancy actions the game holds.
    pub fn buoyancy_actions(&self) -> usize {
        self.buoyancy.len()
    }

    /// A unit that hibernates or unloads: the owner's physics goes off ([`Self::physics_off`] in the
    /// bodies' order) and the bodies are released with their links and the links' actions. A unit
    /// that is not in the world is an error.
    pub fn remove_unit(&mut self, world: &mut HavokWorld, unit: u64) -> Result<(), String> {
        let u = self.units.remove(&unit).ok_or_else(|| format!("unit 0x{unit:X} is taken out of the Havok world without being in it"))?;
        // A terrain owner's destructor (`0x602E00`): 0 stored in each link's slot by its box
        // (`push 0; ...; push 0x442030; ret` at `0x602E48`), before the owner's teardown `0x42F340`.
        if u.terrain {
            for &e in &u.bodies {
                self.cells.store(&cell_box(world, e), None);
            }
        }
        for e in u.bodies {
            self.physics_off(world, e);
            if let Some(link) = self.links.remove_body(e) {
                for action in link.actions {
                    self.buoyancy.remove(&action);
                    self.gravity.remove(&action);
                    world.release_action(action);
                }
            }
            world.release_entity(e);
        }
        Ok(())
    }

    /// The owner's "physics on" (slot 7, `0x4301A0`) for one link's body: a body whose `+0x64` is 0 is
    /// queued for the next flush (`0x413260`) and its `+0x64` set.
    pub fn physics_on(&mut self, world: &mut HavokWorld, body: usize) {
        if self.links.of(body, "given physics").physics_on {
            return;
        }
        self.enqueue(world, body);
        self.links.by_body.get_mut(&body).expect("the link was read above").physics_on = true;
    }

    /// The owner's "physics off" (slot 8, `0x430280`) for one link (`0x41D630`, body `0x51DA80`):
    /// a pending add of the body is cancelled (`0x41D580`, moved code `0x247EC40`: `0x413190`, which
    /// also drops the queue's reference) and `+0x64` cleared; else a body whose `+0x64` is set is
    /// removed from the world at once (`FUN_008D75D0`) and `+0x64` cleared.
    pub fn physics_off(&mut self, world: &mut HavokWorld, body: usize) {
        if self.cancel_add(world, body) {
            self.links.by_body.get_mut(&body).unwrap_or_else(|| panic!("0x247EC40: the queued entity {body} has no game link")).physics_on = false;
        }
        if !self.links.of(body, "taken out").physics_on {
            return;
        }
        world.remove_entity(body, &mut self.links);
        self.links.by_body.get_mut(&body).expect("the link was read above").physics_on = false;
    }

    /// `0x413190(queue, entity)`: a pending add of `body` is taken off the queue by swap-with-last
    /// and its reference dropped (`0x8DC750`); whether there was one.
    fn cancel_add(&mut self, world: &mut HavokWorld, body: usize) -> bool {
        let Some(k) = self.queue.iter().position(|&q| q == body) else { return false };
        self.queue.swap_remove(k);
        world.release_entity(body);
        true
    }

    /// The enqueue `0x413260(queue, entity)` (body `0x2912000`): a pending add of the same entity is
    /// cancelled; a queue that holds [`ADD_QUEUE_CAPACITY`] is flushed (`0x291203E`); the entity is
    /// stored at the queue's end and referenced (`FUN_008DC740`).
    fn enqueue(&mut self, world: &mut HavokWorld, body: usize) {
        self.cancel_add(world, body);
        if self.queue.len() >= ADD_QUEUE_CAPACITY {
            self.flush(world);
        }
        self.queue.push(body);
        world.add_reference(body);
    }

    /// The flush `0x413E90(queue)` (body `0x247EDB0`): the queue is emptied and its bodies added
    /// with activation 0, one at a time in the queue's order when there are [`SINGLE_ADD_LIMIT`] or
    /// fewer (`0x247EF19`) and else in one batch (`0x247EEEA`); then the queue's reference on each is
    /// dropped (`0x247EF35`).
    pub fn flush(&mut self, world: &mut HavokWorld) {
        let queued = std::mem::take(&mut self.queue);
        if queued.len() > SINGLE_ADD_LIMIT {
            world.add_entities(&queued, DO_NOT_ACTIVATE, &mut self.links);
        } else {
            for &e in &queued {
                world.add_entity(e, DO_NOT_ACTIVATE, &mut self.links);
            }
        }
        for e in queued {
            world.release_entity(e);
        }
    }

    /// The boats of `ecs` against the world: a boat built since the last call (its entity carries
    /// its [`Boat`] and the [`WorldBody`] CreatePhysics built) becomes an entity of `world` with its
    /// action ([`BoatHavok::new`], which the entity then carries) and its link, whose `+0x5A` is the
    /// boats' ([`LINK_WAKES_ON_ADD`]) and whose owner is the boat owner (vtable [`BOAT_OWNER`]) of the
    /// entity's guid, its [`Vehicle`](mercs2_vehicle::components::Vehicle) handle (a built boat without
    /// one is an error naming the entity); a boat that is not
    /// [`Dormant`](mercs2_vehicle::components::Dormant) has its physics on, a dormant one off; a
    /// boat whose entity is gone, or no longer carries its [`BoatHavok`], has its physics off and its
    /// body, action and link released. In the order of the bodies' handles.
    pub fn sync_boats(&mut self, ecs: &mut World, world: &mut HavokWorld) -> Result<(), String> {
        let built: Vec<(Entity, Option<u32>, Option<bool>)> =
            ecs.query::<(Entity, &Boat, &WorldBody, Option<&mercs2_vehicle::components::Vehicle>, Option<&BoatUncrushable>)>().iter().map(|(e, _, _, v, u)| (e, v.map(|v| v.handle), u.map(|u| u.0))).collect();
        for (e, guid, uncrushable) in built {
            let guid = guid.ok_or_else(|| format!("boat entity {e:?} carries no Vehicle: its owner's guid (owner + 0x10) is not known"))?;
            let uncrushable = uncrushable.ok_or_else(|| format!("boat entity {e:?} (0x{guid:08X}) carries no BoatUncrushable: its owner's PhysicsPropertyUncrushable answer is not known"))?;
            let owner = link_owner(guid, BOAT_OWNER, uncrushable)?;
            let body = ecs.remove_one::<WorldBody>(e).expect("the query found the entity's body");
            let havok = BoatHavok::new(world, body);
            self.links.insert_body(havok.body, Link { owner, actions: vec![havok.action], wake_on_add: LINK_WAKES_ON_ADD, physics_on: false });
            self.boats.insert(e, (havok.body, havok.action));
            ecs.insert_one(e, havok).expect("the query found the entity");
        }
        let present: HashMap<Entity, bool> = ecs.query::<(Entity, &BoatHavok, Option<&mercs2_vehicle::components::Dormant>)>().iter().map(|(e, _, dormant)| (e, dormant.is_none())).collect();
        let mut known: Vec<(Entity, usize, usize)> = self.boats.iter().map(|(&e, &(body, action))| (e, body, action)).collect();
        known.sort_by_key(|k| k.1);
        for (e, body, action) in known {
            match present.get(&e) {
                Some(true) => self.physics_on(world, body),
                Some(false) => self.physics_off(world, body),
                None => {
                    self.physics_off(world, body);
                    self.links.remove_body(body);
                    self.boats.remove(&e);
                    world.release_action(action);
                    world.release_entity(body);
                }
            }
        }
        Ok(())
    }

    /// The car `build` (built by [`car`] from `template`) becomes the car owner's links in `world`, as the
    /// build slot `0x436CC0` leaves them, and the owner's physics goes on as the slot's caller turns it on:
    ///
    /// 1. Each link's body an entity of `world` with its link to the build's owner (vtable [`CAR_OWNER`]) and
    ///    its `+0x5A` ([`CarBuild::wake_on_add`]: the main link's, `0x43700C`); its actions the body's buoyancy
    ///    action (`0x431080`) and, on link 0, then the actor (`0x437146`–`0x437165`). Link 0's body carries the
    ///    actor's contact listener ([`CarContacts`]), as the actor ctor added it.
    /// 2. The owner's physics on (`0x4301A0`) for each link in link order ([`Self::physics_on`]): the bodies
    ///    wait in the add queue for the next flush.
    ///
    /// A guid already in the world, a body without a shape (no collidable), or a buoyancy list that is not one
    /// action per body is an error.
    pub fn insert_car(&mut self, world: &mut HavokWorld, build: CarBuild, template: mercs2_formats::car_physics::CarPhysics) -> Result<(), String> {
        let guid = build.owner.guid;
        self.put_car(world, build, template)?;
        for e in self.cars[&guid].bodies.clone() {
            self.physics_on(world, e);
        }
        Ok(())
    }

    /// Step 1 of [`Self::insert_car`]: the links, the actions and the car, with the owner's physics off.
    fn put_car(&mut self, world: &mut HavokWorld, build: CarBuild, template: mercs2_formats::car_physics::CarPhysics) -> Result<(), String> {
        let CarBuild { bodies, groups, buoyancy, owner, wake_on_add, actor, ai_record, .. } = build;
        let guid = owner.guid;
        if self.cars.contains_key(&guid) {
            return Err(format!("car 0x{guid:08X} is put in the Havok world twice"));
        }
        if wake_on_add.len() != bodies.len() || (!buoyancy.is_empty() && buoyancy.len() != bodies.len()) {
            return Err(format!("car 0x{guid:08X}: {} bodies, {} link +0x5A bytes and {} buoyancy actions", bodies.len(), wake_on_add.len(), buoyancy.len()));
        }
        let contacts = actor.as_ref().map(|a| CarContacts::new(a.listener.clone(), self.car_contacts.clone()));
        let mut buoyancy = buoyancy.into_iter();
        let mut handles = Vec::with_capacity(bodies.len());
        for (k, b) in bodies.into_iter().enumerate() {
            let WorldBody { mut body, shape, collision_filter_info, quality_type } = b.into_world_body().map_err(|e| format!("car 0x{guid:08X} link {k}: {e}"))?.ok_or_else(|| format!("car 0x{guid:08X} link {k}: its body has no shape, so no collidable to put in the world"))?;
            if let (0, Some(c)) = (k, &contacts) {
                body.contact_listeners.push(Box::new(c.clone()));
            }
            let e = world.create_entity(body, shape, collision_filter_info, quality_type);
            let mut actions = Vec::new();
            if let Some(action) = buoyancy.next() {
                let h = world.create_action(vec![e]);
                self.buoyancy.insert(h, LinkedBuoyancy { action, body: e, submerged: 0.0 });
                actions.push(h);
            }
            if let (0, Some(c)) = (k, &contacts) {
                c.lock().body = Some(e);
                let h = world.create_action(vec![e]);
                self.car_actions.insert(h, guid);
                actions.push(h);
            }
            self.links.insert_body(e, Link { owner, actions, wake_on_add: wake_on_add[k], physics_on: false });
            handles.push(e);
        }
        let contacts = contacts.unwrap_or_else(|| CarContacts::new(CarContactListener { owner_flag_40: false, pit_attack: 0.0, points: 0 }, self.car_contacts.clone()));
        let car = CarHavok { template, bodies: handles, actor, owner: CarRayOwner::new(guid, groups[0]), ai_record, contacts };
        self.cars.insert(guid, car);
        Ok(())
    }

    /// The cars of `ecs` against the world, as [`Self::sync_boats`] does the boats:
    ///
    /// 1. A car entity built since the last call (it carries its [`CarBuilt`]) becomes the car owner's links in the
    ///    world ([`Self::insert_car`]'s first step, physics off), and the entity follows link 0's body from then on
    ///    ([`Self::car_transforms`]); an entity without a `Transform` is an error naming it.
    /// 2. In the order of the owners' guids: a car whose entity is not
    ///    [`Dormant`](mercs2_vehicle::components::Dormant) has its owner's physics on for each link, a dormant one
    ///    off (a placed vehicle stands dormant until a rider is seated: `game_world.rs` `wake_vehicle`); a car whose
    ///    entity is gone, or no longer carries its [`Vehicle`](mercs2_vehicle::components::Vehicle), is torn down
    ///    ([`Self::remove_car`], `0x42F340`).
    ///
    /// The teardowns come first: a car entity respawned with the same guid before the step (a hibernate and a wake
    /// between two steps) finds its owner's old car gone. The entities carrying a [`CarUnbuilt`] are recorded, each
    /// with its reason, for [`Self::car_command`]; two of one guid are an error.
    pub fn sync_cars(&mut self, ecs: &mut World, world: &mut HavokWorld) -> Result<(), String> {
        self.unbuilt_cars.clear();
        for u in ecs.query::<&CarUnbuilt>().iter() {
            if self.unbuilt_cars.insert(u.guid, u.why.clone()).is_some() {
                return Err(format!("two car entities of guid 0x{:08X} could not be built", u.guid));
            }
        }
        let mut gone: Vec<CarEntity> = self.car_entities.iter().filter(|(&e, _)| !ecs.contains(e) || ecs.get::<&mercs2_vehicle::components::Vehicle>(e).is_err()).map(|(_, &c)| c).collect();
        gone.sort_by_key(|c| c.guid);
        for c in gone {
            self.remove_car(world, c.guid)?;
        }
        let built: Vec<Entity> = ecs.query::<(Entity, &CarBuilt)>().iter().map(|(e, _)| e).collect();
        for e in built {
            let at = ecs.get::<&mercs2_core::Transform>(e).map(|t| (t.translation, t.rotation)).map_err(|_| format!("car entity {e:?} carries no Transform: where its body stands in its frame is not known"))?;
            let CarBuilt { build, template } = ecs.remove_one::<CarBuilt>(e).expect("the query found the entity's build");
            let guid = build.owner.guid;
            self.put_car(world, build, template)?;
            let (p, q) = world.motion(self.cars[&guid].bodies[0]).transform();
            let inverse = at.1.inverse();
            self.car_entities.insert(e, CarEntity { guid, offset: inverse * (p - at.0), turn: inverse * q });
        }
        let present: HashMap<Entity, bool> =
            ecs.query::<(Entity, &mercs2_vehicle::components::Vehicle, Option<&mercs2_vehicle::components::Dormant>)>().iter().map(|(e, _, dormant)| (e, dormant.is_none())).collect();
        let mut known: Vec<(Entity, CarEntity)> = self.car_entities.iter().map(|(&e, &c)| (e, c)).collect();
        known.sort_by_key(|k| k.1.guid);
        for (e, c) in known {
            let on = *present.get(&e).expect("the teardowns above took every car whose entity has no Vehicle");
            for b in self.cars[&c.guid].bodies.clone() {
                if on {
                    self.physics_on(world, b);
                } else {
                    self.physics_off(world, b);
                }
            }
        }
        Ok(())
    }

    /// Each car entity that is not [`Dormant`](mercs2_vehicle::components::Dormant) and whose link 0's body is in
    /// the world placed where that body puts it (the body's place in the entity's frame is the one it went in with,
    /// [`Self::sync_cars`]).
    pub fn car_transforms(&self, ecs: &mut World, world: &HavokWorld) {
        for (&e, c) in &self.car_entities {
            let body = self.cars[&c.guid].bodies[0];
            if !world.entities.bodies[body].in_world() || ecs.get::<&mercs2_vehicle::components::Dormant>(e).is_ok() {
                continue;
            }
            let Ok(mut t) = ecs.get::<&mut mercs2_core::Transform>(e) else { continue };
            let (p, q) = world.motion(body).transform();
            let rotation = q * c.turn.inverse();
            t.translation = p - rotation * c.offset;
            t.rotation = rotation;
        }
    }

    /// The wheel pose controller's collect `0x6813D0(dt)` for every car [`Self::car_transforms`] places, once a
    /// frame and after it: the actor's wheels shown ([`CarActor::show_wheels`]) and their records put on the
    /// entity ([`ShownWheels`]) for the pose ([`crate::pose::pose_wheels`]). The controller is the one `0x683D70`
    /// makes for a `_CarPhysicsV2` entity; no boat or helicopter has it.
    pub fn car_wheels(&mut self, ecs: &mut World, world: &HavokWorld, dt: f32) {
        for (&e, c) in &self.car_entities {
            let car = self.cars.get_mut(&c.guid).expect("a car entity's car");
            let body = car.bodies[0];
            let Some(actor) = car.actor.as_mut() else { continue };
            if !world.entities.bodies[body].in_world() || ecs.get::<&mercs2_vehicle::components::Dormant>(e).is_ok() {
                continue;
            }
            let Ok(t) = ecs.get::<&mercs2_core::Transform>(e).map(|t| *t) else { continue };
            actor.show_wheels(world.motion(body), self.links.owner_flag_40(c.guid) == Some(true), dt);
            let shown: Vec<_> = actor.wheels.iter().map(|w| w.shown(&t)).collect();
            if let Ok(mut held) = ecs.get::<&mut ShownWheels>(e) {
                held.0 = shown;
                continue;
            }
            // The entity was just read, so it takes the component.
            let _ = ecs.insert_one(e, ShownWheels(shown));
        }
    }

    /// The car owner `guid`'s teardown `0x42F340`: each link's teardown in link order (the owner's physics
    /// off, `0x41D630`; the link off the walker list; the link, its actions and its body released), then the
    /// phantom off (`0x4327D0(0)` at `0x42F3FC`, [`CarRayOwner::phantom_off`]) and the owner off the owner list
    /// (`0x42F407`, with its last link). A car that is not in the world is an error.
    pub fn remove_car(&mut self, world: &mut HavokWorld, guid: u32) -> Result<(), String> {
        let mut car = self.cars.remove(&guid).ok_or_else(|| format!("car 0x{guid:08X} is taken out of the Havok world without being in it"))?;
        self.car_entities.retain(|_, c| c.guid != guid);
        for e in car.bodies {
            self.physics_off(world, e);
            if let Some(link) = self.links.remove_body(e) {
                for action in link.actions {
                    self.buoyancy.remove(&action);
                    self.car_actions.remove(&action);
                    world.release_action(action);
                }
            }
            world.release_entity(e);
        }
        car.owner.phantom_off(world, &mut self.links);
        Ok(())
    }

    /// The car of owner `guid` in the world.
    pub fn car(&self, guid: u32) -> Option<&CarHavok> {
        self.cars.get(&guid)
    }

    /// The car owner's slot `+0x70`, `FUN_004383F0`: the material under the wheel that counts most, 0 for none. A wheel in
    /// contact counts 10, twice that when it does not steer; the first of the most wins, and wheel 0 without any. Only a
    /// terrain cell has materials (`0x41D420`: owner slot `+0xB8` answers 1 on vtable `0xBAA0A0` and 0 on the car's, the
    /// boat's and the static owner's).
    pub fn car_surface(&self, world: &HavokWorld, guid: u32) -> u32 {
        let Some(actor) = self.cars.get(&guid).and_then(|c| c.actor.as_ref()) else { return 0 };
        let (mut most, mut of) = (0, 0);
        for (i, w) in actor.wheels.iter().enumerate() {
            let counts = if w.state_00 > 0.0 { 10 } else { 0 } * if w.steers { 1 } else { 2 };
            if counts > most {
                (most, of) = (counts, i);
            }
        }
        let Some(wheel) = actor.wheels.get(of) else { return 0 };
        self.terrain_surface(world, wheel.hit_guid, wheel.link_index, wheel.surface)
    }

    /// The material of a hit on a terrain cell: the hit's owner `guid`, the struck link's place `link_index` in its list
    /// (`WorldRayHit::link_index`) and the ray record's `surface` (`WorldRayHit::surface`: the list child, then the collider
    /// subpart) give the matrix row key the cell's `PHY2` shape record holds for that subpart (`FUN_0041D410`, the reader
    /// of [`Self::car_surface`]). 0 for a hit on anything but a terrain cell.
    pub fn terrain_surface(&self, world: &HavokWorld, guid: u32, link_index: u32, surface: [u16; 2]) -> u32 {
        let Some(&BroadphaseHandle::Entity(body)) = self.links.owner_links(guid).get(link_index as usize) else { return 0 };
        if self.links.get(body).is_none_or(|l| l.owner.type_id != TERRAIN_TYPE) {
            return 0;
        }
        match &world.narrowphase.body(body).shape {
            mercs2_physics::hkp::shape::RootShape::List(list) => list.material(surface),
            mercs2_physics::hkp::shape::RootShape::Convex(_) => 0,
        }
    }

    /// The car of owner `guid` in the world, to write (its actor's inputs `+0x28`..`+0x34`, its owner's
    /// `+0x40`).
    pub fn car_mut(&mut self, guid: u32) -> Option<&mut CarHavok> {
        self.cars.get_mut(&guid)
    }

    /// The pit records waiting in the queue `0x12359B0` ([`CarPitQueue`]).
    pub fn pit_records(&self) -> Vec<CarPitRecord> {
        CarContactShared::lock(&self.car_contacts).pits.records().to_vec()
    }

    /// The pump `0x404930`'s arm for the pit queue (`0x404E42`–`0x40503C`). The master tick `0x4C9740` runs the
    /// pump twice a frame: in `0x403630` (`0x403675`, called at `0x4C987B`) before the substeps `0x4036F0`
    /// (`0x4C988F`), and at `0x4C9C5B` after them and the owner updates (`0x4039A0` at `0x4C98AA`), with no jump
    /// around either; [`step`] calls it at both places, so a record the substeps push is taken in their frame. Each
    /// record in order (`0x406970` hands over one a call) to its owner, found by guid in the owners' map
    /// `0x17BF888`, whose message slot vtable `+0xEC` takes it. The car owner's is `0x437710`: a
    /// [`CAR_PIT_MESSAGE`] record to an owner with an actor goes to [`CarActor::pit_message`] on link 0's body
    /// (`0x43772A`). Only the pit test pushes to the port's queue, so its owners are cars (the class-1 arm,
    /// `0x404FE9`, is not theirs). A guid that is no car in the world (the map's miss goes to `0x6654B0`, which is
    /// not read) is an error.
    pub fn pump_pits(&mut self, world: &HavokWorld) -> Result<(), String> {
        let records = std::mem::take(&mut CarContactShared::lock(&self.car_contacts).pits.records);
        for r in records {
            let car = self.cars.get_mut(&r.guid).ok_or_else(|| format!("the pump 0x404930 hands a pit record to owner 0x{:08X}, which is no car in the world: the owner map's miss (0x6654B0) is not ported", r.guid))?;
            if r.hash != CAR_PIT_MESSAGE {
                continue;
            }
            if let Some(actor) = car.actor.as_mut() {
                actor.pit_message(&world.entities.bodies[car.bodies[0]], r.offset);
            }
        }
        Ok(())
    }

    /// The poster `0x4239F0`: `event` into the link-event queue `0x11CA560` for every subscriber registered. The seat
    /// path's posts ([`crate::game_world::StreamingWorld::immediate_seat`] / `immediate_exit`, posted by the seat drain
    /// [`crate::riding::drain_seat_changes`]): kind 2 (`0x53A2C0`), kind 3 from the seat complete (`0x53A703`: `+0x18`
    /// `[esp+0x10]`, the rider's RiderLink owner, the seat, stored `0x53A565` / `0x53A580`; the slots do not drift:
    /// `0x648D80` is `ret 4`, `0x649180` `ret 0x14`; its guard `0x53A2E0` (SecuROM slot `[0x245E484]` = `0x32E0000` in all
    /// five captures, `slot53a2e0.txt`, `d32e0000_parts.txt`) reads the RiderLink record's `+8` in EntranceParameters and
    /// answers 0 for the `+8` of 0 the seat link writes) and kind 7 from the leave (`0x53C5A3`). This kind 3 is what
    /// sets a player-driven vehicle owner's `+0x40` in retail (PROVEN on both captures,
    /// `handoff/parity/ws-vehicles29/kind3_post.py` → `kind3_post_{NG,MM}.txt`, the exe's own code): the guard answers 0
    /// for the new-game hero `0x40004E98` and the mid-mission hero `0x40005398`; their seats `0x400052AB` / `0x40049FC6`
    /// give the boat `0x000B378F` / the car `0x40049FBC` through the pump's SeatLink probe and then the owner;
    /// `0x433430` on that event writes `+0x40` = 1 from either start, the captures' value. Not posted by the seat path:
    /// kind 0xB at `0x5410C0` (the seat-to-seat move `0x540B28`, which the immediate seat does not take: it exits
    /// first).
    ///
    /// The poster
    /// ([`crate::subscriber_queue::LinkQueueGame::post`]); dropped when the queue holds
    /// [`crate::subscriber_queue::LINK_CAPACITY`] (`0x423A1F`) or its gate byte is set. Answers whether it went in.
    pub fn post_link_event(&mut self, event: &LinkEvent) -> bool {
        self.link_queue.post(event)
    }

    /// The events in the link-event queue `0x11CA560`, in order (each until every subscriber has taken it).
    pub fn link_events(&self) -> &[LinkEvent] {
        self.link_queue.events()
    }

    /// The pump `0x404930`'s link-event arm (`0x4052BA`–`0x405532`, after the pit arm; [`step`] runs the pump at
    /// both of the frame's places, [`Self::pump_pits`]): its events one pop at a time (`0x406540(ecx = 1)` with its
    /// handle `[mgr + 0x23F0]`, until a pop answers 0, `0x4052D5` / `0x405532`), each by its seat's vehicle, that
    /// vehicle's owner in the owner map `0x17BF888`, then the owner's slot `+0xE8` (`0x405515`), which every owner
    /// class holds as `0x433430` ([`Self::link_event`]).
    ///
    /// The seat's vehicle: `+0x18`'s `SeatLink` row (index 2, `0xDF81D8`; `0x4052E0`–`0x40534E`), else 0, read in the
    /// frame's view of the seat relations ([`ScriptSeats::vehicle_of`]). A vehicle of 0 (an event with `+0x18` 0, the
    /// player's use, kind 0, `0x69D24D`, or a seat no SeatLink row names) is dropped as retail drops it (PROVEN on all
    /// five captures for seat 0, `handoff/parity/ws-vehicles33/seat0_probe.txt`): the owner map's flag word
    /// `[0x17BF890]` is 8 (bit 3, its hashed arm `0x405369`), whose probe of key 0 ends on an empty slot, so the owner
    /// is 0 (`0x4053E0`) and the arm takes the next event (`0x4054C3` → `0x405517`, no `0x6654B0`).
    ///
    /// An error: a non-zero `+0x18` and no seats in the frame's inputs. Logged once and passed over, as the hashed arm
    /// goes to the next event on a miss:
    /// - a vehicle without an owner record in the port, which keeps owners only for what it builds (no tank, no
    ///   motorcycle), so its miss is not known to be retail's;
    /// - an owner of class 1 (the human, `+0xE0` = `0x63EF20`): the arm swaps it for its PhysicsActorRagdoll
    ///   record (`0x5857E0(0x17BF928, vehicle)`, byte `+0x130`), which the port does not hold.
    pub fn pump_link_events(&mut self) -> Result<(), String> {
        use crate::subscriber_queue::LINK_PHYSICS_PUMP;
        while let Some(e) = self.link_queue.pop(LINK_PHYSICS_PUMP, 1)?.pop() {
            if e.seat == 0 {
                continue;
            }
            let vehicle = self
                .car_inputs
                .seats
                .as_ref()
                .ok_or_else(|| format!("the pump 0x404930: a kind-{} event's seat 0x{:08X} needs the frame's seats (HavokGame::car_inputs), which the frame has not supplied", e.kind, e.seat))?
                .vehicle_of(e.seat);
            if vehicle == 0 {
                continue;
            }
            let Some(&first) = self.links.owner_links(vehicle).first() else {
                self.note_unported(format!(
                    "the pump 0x404930: a kind-{} event's seat 0x{:08X} is in vehicle 0x{vehicle:08X}, which has no owner record in the port (the owner map 0x17BF888 misses; the port does not build every owner retail's map holds)",
                    e.kind, e.seat
                ));
                continue;
            };
            let owner = self.links.get_handle(first).expect("an owner's list holds only linked objects").owner;
            if owner.type_id == HUMAN_TYPE {
                self.note_unported(format!("the pump 0x404930: vehicle 0x{vehicle:08X}'s owner is a human (class 1): its PhysicsActorRagdoll swap 0x5857E0(0x17BF928) is not held by the port"));
                continue;
            }
            let seat = e.seat;
            self.link_event(vehicle, e.kind, e.object, seat)?;
        }
        Ok(())
    }

    /// The struck link's owner's calls the car's forward cast `0x44CE10` makes (`0x44D201`–`0x44D279`): its vtable
    /// `+0xB0` ([`owner_crash_messages`]), each message through the post `0x42BEF0`
    /// ([`Self::post_owner_message`]), then its `+0xB4` ([`owner_damage_message`]) through the post `0x406170`
    /// ([`Self::post_damage_message`]).
    pub fn owner_strike(&mut self, link: &CarStruckLink) -> Result<(), String> {
        for m in owner_crash_messages(link) {
            self.post_owner_message(m);
        }
        match owner_damage_message(link)? {
            Some(d) => self.post_damage_message(d),
            None => Ok(()),
        }
    }

    /// The post `0x42BEF0` (esi = the message, under the lock `0x1236708`): nothing while the byte `[0x1236700]` is
    /// set (0 in both captures; its one writer, `0x459E6F`, is not read, and the port posts as with 0); a message
    /// that finds the queue full ([`OWNER_MESSAGE_CAPACITY`]) is dropped (`0x42BF23`); else it goes at the end. The
    /// queue holds only the port's posts: the post's other callers (`0x4253B0`, `0x42C50A`, `0x59A566`,
    /// `0x59ADD5`) are not ported, so the capacity counts these alone.
    fn post_owner_message(&mut self, m: OwnerMessage) {
        if self.owner_messages.len() < OWNER_MESSAGE_CAPACITY {
            self.owner_messages.push(m);
        }
    }

    /// The post `0x406170` ([`crate::subscriber_queue::DamageQueue::post`]): nothing while the gate byte `[0x11A4870]`
    /// is set, the message dropped with the queue full (`0x40619F`), else copied in for the subscribers of the mask
    /// `[0x119444C]`.
    fn post_damage_message(&mut self, d: DamageMessage) -> Result<(), String> {
        self.damage_queue.queue.post(&d.to_slot());
        Ok(())
    }

    /// Say once what the port could not answer as retail would, and go on (an unported part never stops the game).
    pub fn note_unported(&mut self, what: String) {
        if !self.unported_notes.contains(&what) {
            println!("[havok] not ported, passed over: {what}");
            self.unported_notes.insert(what);
        }
    }

    /// The owner messages waiting for the pump's arm, in post order.
    pub fn owner_messages(&self) -> &[OwnerMessage] {
        &self.owner_messages
    }

    /// The pump `0x404930`'s owner-message arm (`0x405538`–`0x405732`, after the link-event arm; [`step`] runs it
    /// at both pump points): each message of the queue in post order (`0x406AD0` copies out one a call, and the
    /// arm calls it until it answers 0), to the owner the owner map `0x17BF888` gives the message's guid, through
    /// its vtable `+0xE4` ([`Self::owner_message`]).
    ///
    /// Logged once and passed over, where the port cannot answer as retail would (as [`Self::pump_link_events`]):
    /// - a guid the port holds no owner of: retail's map miss goes to `0x6654B0` and the map again, then the next
    ///   message (`0x405678`–`0x4056CF`);
    /// - an owner of class 1 (the human): the arm swaps it for its PhysicsActorRagdoll record
    ///   (`0x5857E0(0x17BF928, guid)`, byte `+0x130`, `0x4056E5`–`0x405709`), which the port does not hold.
    pub fn pump_owner_messages(&mut self, world: &mut HavokWorld) -> Result<(), String> {
        for m in std::mem::take(&mut self.owner_messages) {
            let Some(&first) = self.links.owner_links(m.guid).first() else {
                self.note_unported(format!(
                    "the pump 0x404930: an owner message (kind {}, key 0x{:04X}) for owner 0x{:08X}, which has no owner record in the port (the owner map 0x17BF888 misses; its fallback 0x6654B0 is not answered for an owner the port does not build)",
                    m.kind, m.key, m.guid
                ));
                continue;
            };
            let owner = self.links.get_handle(first).expect("an owner's list holds only linked objects").owner;
            if owner.type_id == HUMAN_TYPE {
                self.note_unported(format!("the pump 0x404930: owner message for 0x{:08X}, a human (class 1): its PhysicsActorRagdoll swap 0x5857E0(0x17BF928) is not held by the port", m.guid));
                continue;
            }
            if let Err(e) = self.owner_message(world, &m) {
                self.note_unported(e);
            }
        }
        Ok(())
    }

    /// The owner's vtable `+0xE4`, `0x433530(ecx = owner; message)` (`ret 4`; all 15 owner vtables): the owner's
    /// link whose serial is the message's (`0x433690` → SecuROM slot `[0x24597E0]` → `0x56A350` in the mid-mission
    /// capture: the owner's list from its head, the first link whose `+0x60` is the serial; its prologue's countdown
    /// `[0x24F3AC3]` is SecuROM's), and none → nothing (`0x433550`); then by the message's kind:
    /// - 0: [`owner_message_take_property`] on the link's body (`0x43365C`);
    /// - 1 (`0x4335A7`: an action of vtable `0xBAA400` on the link's body) and 2 (`0x41EE70`): not ported, an error
    ///   (only the port's own posts reach the queue, and they are all kind 0);
    /// - any other: nothing (`0x433568`).
    ///
    /// A phantom's link is an error: its `+0x38` is not its phantom, and the port does not hold it.
    fn owner_message(&mut self, world: &mut HavokWorld, m: &OwnerMessage) -> Result<(), String> {
        let Some(handle) = self.links.owner_links(m.guid).iter().copied().find(|h| self.links.serials.get(h) == Some(&m.serial)) else {
            return Ok(());
        };
        match (m.kind, handle) {
            (0, BroadphaseHandle::Entity(body)) => {
                owner_message_take_property(m, &mut world.entities.bodies[body]);
                Ok(())
            }
            (0, BroadphaseHandle::Phantom(p)) => Err(format!("the owner's +0xE4 (0x433530): owner 0x{:08X}'s message names the link on phantom {p}, whose +0x38 the port does not hold", m.guid)),
            (1 | 2, _) => Err(format!("the owner's +0xE4 (0x433530): a kind-{} message for owner 0x{:08X} (its arm 0x4335A7 / 0x41EE70 is not ported)", m.kind, m.guid)),
            _ => Ok(()),
        }
    }

    /// The partners' owners the cars' contact listeners read in the coming world step ([`CarContactShared`]): every
    /// body's link owner, a car's with its `+0x40` and its actor's `+0x214`. Only a listener whose `+0x14` is set
    /// reads them, so the table is made only when one is or may be after the step's applyAction (which stores the
    /// owner's `+0x40` there).
    fn car_partners(&self) -> Result<(), String> {
        let flag_40 = |guid: u32| self.links.owner_flag_40(guid).ok_or_else(|| format!("car 0x{guid:08X} has no owner record in the links"));
        let mut read = false;
        for c in self.cars.values() {
            read |= flag_40(c.owner.guid)? || c.contacts.lock().listener.owner_flag_40;
        }
        let mut shared = CarContactShared::lock(&self.car_contacts);
        shared.partners.clear();
        if !read {
            return Ok(());
        }
        for (&body, link) in &self.links.by_body {
            let owner = if link.owner.type_id == CAR_KIND {
                let car = self.cars.get(&link.owner.guid).ok_or_else(|| format!("entity {body}'s link names car owner 0x{:08X}, which is not in the world's cars", link.owner.guid))?;
                CarPartnerOwner::Car { guid: link.owner.guid, owner_flag_40: flag_40(link.owner.guid)?, pit_defence: car.actor.as_ref().map(|a| a.pit_defence) }
            } else {
                CarPartnerOwner::Other
            };
            shared.partners.insert(body, owner);
        }
        Ok(())
    }

    /// The car owner's command slot `0x437300` (vtable [`CAR_OWNER`] `+0x138`) on car `guid` with a command of
    /// hash `hash` and value `value`: nothing when the owner has no actor (`+0x158` null, `0x437316`); else the
    /// actor's words by [`CarActor::command`], with whether link 0's body is in an island marked active
    /// (`0x8DD630`), and the wake it asks for by [`HavokWorld::activate`] (`0x8DDA50`). Errors: a placed car that
    /// could not be built ([`CarUnbuilt`], naming its reason); a guid that is no car in the world; command
    /// `0x262E1E47` ([`CarCommand::upright`]), whose body moves are not ported (the actor's words and the wake are
    /// done first, as the exe's head runs before it).
    pub fn car_command(&mut self, world: &mut HavokWorld, guid: u32, hash: u32, value: f32) -> Result<(), String> {
        if let Some(why) = self.unbuilt_cars.get(&guid) {
            return Err(format!("the command slot 0x437300 on car 0x{guid:08X}, whose car could not be built: {why}"));
        }
        let car = self.cars.get_mut(&guid).ok_or_else(|| format!("the command slot 0x437300 on car 0x{guid:08X}, which is not in the world"))?;
        let Some(actor) = car.actor.as_mut() else {
            return Ok(());
        };
        let body = car.bodies[0];
        let marked = world.entities.bodies[body].island().is_some_and(|i| world.island(i).is_marked_active());
        let flag_40 = self.links.owner_flag_40(guid).ok_or_else(|| format!("car 0x{guid:08X} has no owner record in the links"))?;
        let c = actor.command(hash, value, flag_40, marked);
        if c.wake {
            world.activate(body);
        }
        if c.upright {
            return Err(format!(
                "car 0x{guid:08X}: command 0x{hash:08X} (0x4373A0): setting link 0's body upright (0x823BC0 with MSVCR80's atan2 0xA74B6C, 0x823980, setRotation 0x8D5BA0, setPosition 0x8D5B70) is not ported"
            ));
        }
        Ok(())
    }

    /// What `FUN_00514250` reads of the car owner `guid` (kind 2): `vf+0x13C` (`0x437230`: the actor present and
    /// `vf+0x34() < 0`), `vf+0x140` (`0x4371C0`: the actor's `+0x30`) and `[+0x158]+0x34` (the actor's handbrake);
    /// `vf+0x34` (`0x430950`) is link 0's body's linear velocity (`+0x1A0`) dotted with its rotation's local +Z axis
    /// (`0x4309D0`). `None` when `guid` is no car in the world; a car without an actor reads 0 and no handbrake.
    pub fn car_lamp_inputs(&self, world: &HavokWorld, guid: u32) -> Option<mercs2_vehicle::lamps::WheeledInputs> {
        let car = self.cars.get(&guid)?;
        let Some(actor) = car.actor.as_ref() else {
            return Some(mercs2_vehicle::lamps::WheeledInputs { moving_backward: false, brake_input: 0.0, handbrake: None });
        };
        let m = world.motion(car.bodies[0]);
        let (_, rot) = m.transform();
        let forward_speed = m.linear_velocity().dot(rot * mercs2_core::glam::Vec3::Z);
        Some(mercs2_vehicle::lamps::WheeledInputs { moving_backward: forward_speed < 0.0, brake_input: actor.brake, handbrake: Some(actor.handbrake) })
    }

    /// The owner's link event slot `0x433430` (vtable `+0xE8` of every owner class: all 15 owner vtables hold
    /// it) on owner `guid` for an event of kind `kind`, object `object` and seat `seat` ([`car_link_event`] over
    /// the frame's seats, [`CarFrameInputs::seats`]): the owner's `+0x40` ([`Links::owner_flag_40`]) set to its
    /// answer, unchanged on `None`. Errors: a guid with no owner record in the links (no owner of any class the
    /// port builds); no seats in the frame's inputs.
    ///
    /// Who reads `+0x40` (vtable `+0x30` = `0x42C090`) per class, by the calls reachable from each class's
    /// vtable (direct calls only; the exe's 3713 `+0x30` slot loads and calls elsewhere are not searched):
    /// the car's actor, command slot and contact listener (ported); the human owner's slot 1 `0x426800`
    /// (`0x42683C`, then `0x426610`) and `0x428100` (`0x428169`, `0x4282DF`; called at `0x428D01`), not ported;
    /// none in the boat's, static's, dynamic prop's or terrain's own code, so for them the byte is held with no
    /// reader.
    pub fn link_event(&mut self, guid: u32, kind: u32, object: u32, seat: u32) -> Result<(), String> {
        if self.links.owner_flag_40(guid).is_none() {
            return Err(format!("the link event slot 0x433430 on owner 0x{guid:08X}, which has no owner record in the port (no link)"));
        }
        let seats = self
            .car_inputs
            .seats
            .as_mut()
            .ok_or_else(|| format!("owner 0x{guid:08X}: the link event slot 0x433430 walks the seats, which the frame has not supplied (HavokGame::car_inputs)"))?;
        if let Some(flag) = car_link_event(kind, object, seat, seats) {
            self.links.set_owner_flag_40(guid, flag)?;
        }
        Ok(())
    }

    /// The car actor's slot 9, the wheel casts `0x44D9B0` ([`CarActor::wheel_casts`]), of car `guid` as the
    /// substep walker calls it: on link 0's body as the world holds it, its owner's `+0x40`, the game's world
    /// and links ([`CarRayHavok`]) with the main link (`0x42C040`: link 0's body's shape and transform); then its
    /// tail, the forward cast through the game's world shape cast ([`WorldForwardCast`]), and the calls of a struck
    /// link's owner ([`Self::owner_strike`]).
    fn car_wheel_casts(&mut self, world: &mut HavokWorld, guid: u32, dt: f32, first: bool) -> Result<(), String> {
        let HavokGame { cars, links, .. } = self;
        let car = cars.get_mut(&guid).unwrap_or_else(|| panic!("the walker reaches car 0x{guid:08X}'s actor, which is not in the world"));
        let actor = car.actor.as_mut().unwrap_or_else(|| panic!("car 0x{guid:08X}: an actor action without an actor"));
        let b0 = car.bodies[0];
        let body = {
            let b = &world.entities.bodies[b0];
            mercs2_physics::hkp::RigidBody::new(b.motion.clone(), b.material, b.uid, b.process_contact_callback_delay)
        };
        let shape = world.narrowphase.body(b0).shape.clone();
        let main_link = Some(CarMainLink { shape: &shape, transform: body_transform(&body) });
        let flag_40 = links.owner_flag_40(guid).ok_or_else(|| format!("car 0x{guid:08X} has no owner record in the links"))?;
        actor.wheel_casts(&body, flag_40, &mut CarRays { owner: &mut car.owner, main_link, world: &mut CarRayHavok { world: &mut *world, links: &mut *links } }, dt, first).map_err(|e| format!("car 0x{guid:08X}: {e}"))?;
        let struck = CarActor::after_casts(&body, flag_40, main_link, &mut WorldForwardCast { world, links }, dt).map_err(|e| format!("car 0x{guid:08X}: {e}"))?;
        match struck {
            Some(link) => self.owner_strike(&link).map_err(|e| format!("car 0x{guid:08X}: {e}")),
            None => Ok(()),
        }
    }

    /// The substep walker `0x416AD0(dt, first)` (from the substep `0x413F90` at `0x41405E`, before the world's
    /// step): for each link on the walker list from its head, each of its actions' slot 9 in the action list's
    /// order (`0x416AF3`–`0x416B1C`) with the substep time and (substep index == 0):
    /// - a buoyancy action or gravity scaler: `0x9AB820`, `ret 8` (slot 9 of `0xBAA4EC` and `0xBA91C4`);
    /// - a boat's action: the boat's pre-step `0x446BD0` (`mercs2_vehicle::boat_pre_step_system`) on `around`'s
    ///   water and the ground query through the terrain cells ([`HavokGame::ground`]);
    /// - a car's actor: its wheel casts ([`Self::car_wheel_casts`]);
    /// - any other: an error naming it.
    fn walk<W: BuoyancyWater>(&mut self, world: &mut HavokWorld, ecs: &mut World, around: &W, dt: f32, first: bool) -> Result<(), String> {
        let boat_actions: HashMap<usize, usize> = self.boats.values().map(|&(body, action)| (action, body)).collect();
        for body in self.links.walker.clone() {
            for action in self.links.of(body, "walked").actions.clone() {
                if self.buoyancy.contains_key(&action) || self.gravity.contains_key(&action) {
                    continue;
                }
                if let Some(&b) = boat_actions.get(&action) {
                    mercs2_vehicle::boat_pre_step_system(ecs, &crate::riding::BoatAround { water: around, terrain: &*self, world }, world, b, dt, first)?;
                    continue;
                }
                if let Some(&guid) = self.car_actions.get(&action) {
                    self.car_wheel_casts(world, guid, dt, first)?;
                    continue;
                }
                return Err(format!("the substep walker 0x416AD0 reaches action {action} on entity {body}, which is no boat's, car's, buoyancy action or gravity scaler: its slot 9 is not ported"));
            }
        }
        Ok(())
    }

    /// The owner updates of a frame of `t` seconds, after its physics substeps: `0x403630` stores `t` as
    /// `[mgr + 0x23A8]`, 0 when below [`OWNER_UPDATE_MIN_FRAME`]; with that above 0.0 `0x4039A0` calls
    /// `0x403BF0`, which calls each owner's vtable `+0xD0` on the owner list from its head (`0x403C02`–`0x403C27`):
    /// - a car's `0x437E90` ([`CarBuild::owner_update`]) with its driver ([`car_driver`] over the frame's seats),
    ///   the frame's player table, its template record and its phantom's world ([`CarRayHavok`]);
    /// - every other owner class on the list (boat, prop, static and terrain owners: `+0xD0` = `0x42F910`) the
    ///   box move `0x432940` alone, which returns at once without a phantom (`+0x68`): only the car owner's
    ///   raycast makes one.
    ///
    /// Not ported: `0x403BF0`'s count `[mgr + 0x23FC]` += 1 and its second list `0x198D768` (no car owner was
    /// read on it), and `0x4039A0`'s other calls.
    fn owner_updates(&mut self, world: &mut HavokWorld, t: f32) -> Result<(), String> {
        let stored = if f32::from_bits(OWNER_UPDATE_MIN_FRAME) > t { 0.0 } else { t };
        if stored.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
            return Ok(());
        }
        for guid in self.links.owners.clone() {
            let HavokGame { cars, links, car_inputs, .. } = self;
            let Some(car) = cars.get_mut(&guid) else { continue };
            let seats = car_inputs.seats.as_mut().ok_or_else(|| format!("car 0x{guid:08X}: the owner update 0x437E90 walks the seats (0x5362E0), which the frame has not supplied (HavokGame::car_inputs)"))?;
            let driver = car_driver(guid, seats);
            let players = car_inputs.players.as_ref().ok_or_else(|| format!("car 0x{guid:08X}: the owner update 0x437E90 reads the player table [0x11761B0] + 0x200, which the frame has not supplied (HavokGame::car_inputs)"))?;
            let b0 = car.bodies[0];
            let shape = world.narrowphase.body(b0).shape.clone();
            let transform = body_transform(&world.entities.bodies[b0]);
            let main_link = Some(CarMainLink { shape: &shape, transform });
            car_owner_update(car.actor.as_mut(), &mut car.ai_record, &car.template, driver, players, &mut CarRays { owner: &mut car.owner, main_link, world: &mut CarRayHavok { world, links } });
        }
        Ok(())
    }

    /// Where each unit whose first link's body is not fixed and is in the world stands: the unit, and the
    /// translation and rotation of its entity that put the body where the world has it (the body's
    /// place in the entity's frame is the one it was built with). In the units' order.
    pub fn unit_transforms(&self, world: &HavokWorld) -> Vec<(u64, Vec3, Quat)> {
        let mut out: Vec<(u64, Vec3, Quat)> = self
            .units
            .iter()
            .filter_map(|(&unit, u)| {
                let (body, offset, turn) = u.follows?;
                if !world.entities.bodies[body].in_world() {
                    return None;
                }
                let (p, q) = world.motion(body).transform();
                let rotation = q * turn.inverse();
                Some((unit, p - rotation * offset, rotation))
            })
            .collect();
        out.sort_by_key(|t| t.0);
        out
    }
}

/// `FUN_0041E6A0(cell, key 0xEEEEFFFF, 1)`: the box of entity `e`'s root shape, its getAabb under the
/// body's transform (`FUN_0041DC50` reads the motion state `+0xE0`..`+0x11C`, `0x893010` copies it with w
/// lanes 0) with tolerance 0 (`fldz` at `0x41E7D0`).
fn cell_box(world: &HavokWorld, e: usize) -> Aabb {
    world.narrowphase.body(e).shape.get_aabb(&motion_transform(world.motion(e)), 0.0)
}

/// `f32 [0xB929D8]`: a frame shorter than this takes no physics substep (`comiss` at `0x403701`).
const SUBSTEP_MIN_FRAME: f32 = f32::from_bits(0x3A83_126F);
/// `f32 [0xBEAA70]`: 59.99999, the substeps a second (`mulss` at `0x403766`).
const SUBSTEPS_PER_SECOND: f32 = f32::from_bits(0x426F_FFFF);
/// `f32 [0xD2D838]`: 0.99, added before the floor (`addss` at `0x40376E`). A `.data` word: 0.99 in the
/// image and in all five captures.
const SUBSTEP_ROUND: f32 = f32::from_bits(0x3F7D_70A4);
/// `u8 [0xD02172]`: when 0 a frame is one substep (`0x403759`, `0x403885`). 1 in the image and in all
/// five captures; its writer is not read.
const SUBSTEP_COUNT_ENABLED: bool = true;
/// The most substeps a frame takes (`0x403872`).
const MAX_SUBSTEPS: i32 = 3;

/// The physics substeps of a frame of `t` seconds (`FUN_004036F0`, `0x4036F0`–`0x4037B6`): none when
/// `t` is under 0.001; else `floor(f32(f32(t · 59.99999) + 0.99))` (`FUN_00407840` → MSVCR80 `floor`
/// `0xA73A62` on the `double`, [`mercs2_core::math::floor`], then `0x9EE780` to an int), raised to 1
/// (`0x40378B`) and lowered to 3.
/// So 60 fps is one substep, 30 fps two, 20 fps and slower three. Engine-wide: every Havok body,
/// action and pre-step of the frame runs once per substep.
pub fn substeps(t: f32) -> u32 {
    // `jbe` takes the counting path for t ≥ 0.001 and for a NaN.
    if t < SUBSTEP_MIN_FRAME {
        return 0;
    }
    if !SUBSTEP_COUNT_ENABLED {
        return 1;
    }
    let floored = mercs2_core::math::floor(f64::from(t * SUBSTEPS_PER_SECOND + SUBSTEP_ROUND));
    // The x86 float-to-int conversion: NaN and values outside i32 give 0x80000000.
    let n = if floored.is_nan() || floored >= 2_147_483_648.0 || floored < -2_147_483_648.0 { i32::MIN } else { floored as i32 };
    n.clamp(1, MAX_SUBSTEPS) as u32
}

/// The frame's physics, of the game's frame time `dt`, on the water of `around`:
///
/// 0. the player tick's reader of the link-event queue (bit 9, the player's current state,
///    [`crate::subscriber_queue::LinkQueueGame::drain_reader`], **LOG**): the master tick runs the player tick
///    (`0x4C9861` → `0x62E810` → `0x6A0770`) before the physics (`0x4C987B` / `0x4C988F`);
/// 1. the boats against the world ([`HavokGame::sync_boats`]), then the cars ([`HavokGame::sync_cars`]): the
///    port's owners come into being here, where retail's exist from their build, so this goes before the pump
///    `0x404930` (`0x403675`, before the flush `0x403694`): its pit arm ([`HavokGame::pump_pits`]), then its
///    link-event arm ([`HavokGame::pump_link_events`]), then its owner-message arm
///    ([`HavokGame::pump_owner_messages`]);
/// 2. the wake the boat's command handler asks for (`mercs2_vehicle::boat_wake_system`: the handler
///    runs in the game layer's pump, before this step);
/// 3. each boat's body placed where its entity is (`mercs2_vehicle::boat_place_system`);
/// 4. the add queue's flush (`0x403694`: the frame function flushes before its job loop);
/// 5. [`substeps`]`(dt)` substeps of `dt / n` (`divss` at `0x4037B2`), each (`0x4037F1`–`0x40398F`):
///    the walker `FUN_00416AD0` (from `FUN_00413F90`, [`HavokGame::walk`]) over the links on the walker
///    list, which runs each action's slot 9 with the substep time and (substep index == 0): the boats'
///    pre-steps and the cars' wheel casts; each action's "may sleep" answer taken for the links
///    ([`Links`]); then the world's step by the substep time with the links as its listeners; each
///    action the world applies is a buoyancy action (`mercs2_physics::hkp::buoyancy`, on `around`'s
///    two waterline queries; what it sends the game goes to its link's fraction and to
///    [`HavokGame::buoyancy_events`]), a gravity scaler, a car actor (applyAction `0x44DB60`,
///    [`CarActor::apply_action`]) or a boat's, and any other is an error;
/// 6. the owner updates after the substeps (`0x4C98AA`: `0x4039A0` → `0x403BF0`, [`HavokGame::owner_updates`]);
/// 7. `seat_pump`: what the master tick runs next that the port's caller holds, the seat pump `0x532F80`
///    (`0x4C990C`; the runtime's: [`crate::riding::seat_pump`] and the rings' records to the cars' slot
///    `0x437300`, the pump's later loops); a test with no seat path passes one that does nothing;
/// 8. the logging readers of the damage queue and the link-event queue the master tick reaches before the
///    physics pump's second call, in its order ([`crate::subscriber_queue::drain_frame_readers`],
///    [`crate::subscriber_queue::FRAME_READERS`]: `0x4C9939` to `0x4C9C18`);
/// 9. the pump's arms again (`0x4C9C5B`);
/// 10. each boat entity's transform from its body (`mercs2_vehicle::boat_transform_system`), and each car entity's
///     ([`HavokGame::car_transforms`]).
///
/// A unit's entity is placed by its owner from [`HavokGame::unit_transforms`].
pub fn step<W: BuoyancyWater>(
    world: &mut HavokWorld,
    game: &mut HavokGame,
    ecs: &mut World,
    around: &W,
    dt: f32,
    seat_pump: &mut dyn FnMut(&mut HavokWorld, &mut HavokGame, &World) -> Result<(), String>,
) -> Result<(), String> {
    game.link_queue.drain_reader(crate::subscriber_queue::LINK_PLAYER_STATE)?;
    // DEPARTURE (step 28): the syncs run before the pump, where retail's owners exist from their build and its pump
    // comes first. Only the substeps' contact listeners push pit records, and the step's second pump drains them, so
    // none waits here; one that did would reach the pump after `sync_cars`' teardowns, so it is an error.
    let waiting = game.pit_records();
    if let Some(r) = waiting.first() {
        return Err(format!(
            "havok::step: {} pit record(s) of queue 0x12359B0 wait at the step's start (the first for owner 0x{:08X}): the syncs run before the pump 0x404930 only because none can",
            waiting.len(),
            r.guid
        ));
    }
    // The same for the owner messages the substeps' forward casts post (their owner might be torn down by the syncs).
    if let Some(m) = game.owner_messages.first() {
        return Err(format!(
            "havok::step: {} owner message(s) of queue 0x1235E80 wait at the step's start (the first for owner 0x{:08X}): the syncs run before the pump 0x404930 only because none can",
            game.owner_messages.len(),
            m.guid
        ));
    }
    game.sync_boats(ecs, world)?;
    game.sync_cars(ecs, world)?;
    game.pump_pits(world)?;
    game.pump_link_events()?;
    game.pump_owner_messages(world)?;
    mercs2_vehicle::boat_wake_system(ecs, world);
    mercs2_vehicle::boat_place_system(ecs, world);
    game.flush(world);
    let n = substeps(dt);
    let sub = dt / n as f32;
    for index in 0..n {
        substep(world, game, ecs, around, sub, index == 0)?;
    }
    game.owner_updates(world, dt)?;
    seat_pump(world, game, ecs)?;
    crate::subscriber_queue::drain_frame_readers(&mut game.damage_queue, &mut game.link_queue)?;
    game.pump_pits(world)?;
    game.pump_link_events()?;
    game.pump_owner_messages(world)?;
    mercs2_vehicle::boat_transform_system(ecs, world);
    game.car_transforms(ecs, world);
    game.car_wheels(ecs, world, dt);
    Ok(())
}

/// One substep of [`step`]: the walker's pre-steps, then the world's step by `dt`.
fn substep<W: BuoyancyWater>(world: &mut HavokWorld, game: &mut HavokGame, ecs: &mut World, around: &W, dt: f32, first: bool) -> Result<(), String> {
    game.walk(world, ecs, around, dt, first)?;
    game.car_partners()?;
    let HavokGame { links, buoyancy, gravity, buoyancy_events, cars, car_actions, car_grip, car_inputs, .. } = game;
    links.may_sleep.clear();
    for (boat, havok) in ecs.query::<(&Boat, &BoatHavok)>().iter() {
        links.may_sleep.insert(havok.action, boat.may_sleep());
    }
    // The buoyancy action's and the gravity scaler's slot `+0x20` is `0x772570` (`mov al, 1; ret`):
    // the body may sleep.
    links.may_sleep.extend(buoyancy.keys().chain(gravity.keys()).map(|&a| (a, true)));
    for (&action, guid) in car_actions.iter() {
        links.may_sleep.insert(action, cars[guid].actor.as_ref().expect("a car action's actor").may_sleep());
    }
    let clock = car_inputs.clock;
    // The owner each buoyancy action reads through its body's link (the step's listener holds the
    // links; no link changes owner inside the step).
    let owners: HashMap<usize, LinkOwner> = buoyancy.values().map(|b| (b.body, links.of(b.body, "stepped with a buoyancy action").owner)).collect();
    // Each car owner's `+0x40` as its actor reads it (the link event slot, its one writer, runs in the pump,
    // outside the world's step).
    let flags_40: HashMap<u32, bool> = cars.keys().map(|&g| (g, links.owner_flag_40(g).unwrap_or_else(|| panic!("car 0x{g:08X} has no owner record in the links")))).collect();
    let mut failed: Option<String> = None;
    world.step(dt, links, &mut |w, action, step| {
        if let Some((scaler, body)) = gravity.get(&action) {
            scaler.apply(&mut WorldTarget { world: w, body: *body }, &step.info);
            return;
        }
        if let Some(b) = buoyancy.get_mut(&action) {
            let link = BuoyancyLink { owner: Some(owners[&b.body]) };
            match b.action.apply(&mut WorldTarget { world: w, body: b.body }, Some(&link), around, &step.info) {
                Ok(effects) => {
                    if let Some(f) = effects.fraction {
                        b.submerged = f;
                    }
                    if let Some(s) = effects.splash {
                        buoyancy_events.splashes += 1;
                        buoyancy_events.last_splash = Some(s);
                    }
                    if let Some(s) = effects.sunk {
                        eprintln!("[havok] buoyancy: sunk record for owner 0x{:08X} (FUN_004591B0 to the queue of FUN_00410DB0, whose consumer is not read)", s.owner);
                        buoyancy_events.sunk.push(s);
                    }
                }
                Err(e) => {
                    failed.get_or_insert(format!("the buoyancy action {action} on entity {}: {e}", b.body));
                }
            }
            return;
        }
        if let Some(guid) = car_actions.get(&action) {
            let car = cars.get_mut(guid).expect("a car action's car");
            if let Err(e) = car.apply_action(w, flags_40[guid], step.info.delta_time, clock, car_grip) {
                failed.get_or_insert(e);
            }
            return;
        }
        match mercs2_vehicle::boat_action_system(ecs, w, action, &step.info) {
            Ok(true) => {}
            Ok(false) => {
                failed.get_or_insert(format!("the Havok world applies action {action}, which is no boat's, car's, buoyancy action or gravity scaler: no other action is ported"));
            }
            Err(e) => {
                failed.get_or_insert(e);
            }
        }
    });
    // The car contact listeners' unported arms, met in the step's collide.
    for car in cars.values() {
        if let Some(e) = car.contacts.lock().failed.take() {
            failed.get_or_insert(format!("car 0x{:08X}: {e}", car.owner.guid));
        }
    }
    match failed {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// One frame's water clock and physics step in the game's order. The master tick `FUN_004C9740(T)`
/// starts the frame graph at `0x4C974D`; the graph's job `0xE4FBF71F` (`0x46A2F0` → `0x46A8B0` →
/// `FUN_00466B80`) adds the frame's `T` to the water clock `[0x11759FC]` and latches it into the water
/// object's `+0xCA0` (`0x466BBA`–`0x466BD1`, `0x48620C`); the tick waits for that job (`0x4C9847`) and
/// then calls the physics stepper `FUN_004036F0(world, T)` (`0x4C988F`). So the clock has the frame's
/// time before the boats' pre-step and the Havok step read it, once per frame.
///
/// `around` makes the step's water ([`step`]) from the water once its clock is advanced; `seat_pump` is the step's.
pub fn frame<'a, W: BuoyancyWater + 'a>(
    world: &mut HavokWorld,
    game: &mut HavokGame,
    ecs: &mut World,
    water: &'a mut crate::water_sim::WaterWorld,
    around: impl FnOnce(&'a crate::water_sim::WaterWorld) -> W,
    dt: f32,
    seat_pump: &mut dyn FnMut(&mut HavokWorld, &mut HavokGame, &World) -> Result<(), String>,
) -> Result<(), String> {
    water.advance_waterline_clock(dt);
    let water: &'a crate::water_sim::WaterWorld = water;
    step(world, game, ecs, &around(water), dt, seat_pump)
}

/// A Havok world with its game side and an ECS world, stepped as the runtime steps them.
#[cfg(test)]
mod rig {
    use super::*;
    use mercs2_physics::hkp::entity::RESPONSE_SIMPLE_CONTACT;
    use mercs2_physics::hkp::shape::{Convex, ConvexVerticesShape};
    use mercs2_physics::hkp::{Deactivator, Material, Motion, RigidBody};

    pub const STEP: f32 = 1.0 / 60.0;

    /// A convex vertices shape of the box `lo`..`hi` shrunk by its convex radius 0.05, so that its
    /// getAabb is the box: eight vertices in two blocks of four.
    fn hull(lo: Vec3, hi: Vec3) -> RootShape {
        const RADIUS: f32 = 0.05;
        let (a, b) = (lo + Vec3::splat(RADIUS), hi - Vec3::splat(RADIUS));
        let v: Vec<Vec3> = (0..8).map(|i| Vec3::new(if i & 1 == 0 { a.x } else { b.x }, if i & 2 == 0 { a.y } else { b.y }, if i & 4 == 0 { a.z } else { b.z })).collect();
        let block = |k: usize| [0, 1, 2].map(|c| [0, 1, 2, 3].map(|l| v[4 * k + l][c]));
        let (he, c) = ((b - a) * 0.5, (a + b) * 0.5);
        RootShape::Convex(Convex::Vertices(ConvexVerticesShape { radius: RADIUS, aabb_half_extents: [he.x, he.y, he.z, 0.0], aabb_center: [c.x, c.y, c.z, 0.0], rotated_vertices: vec![block(0), block(1)], num_vertices: 8, plane_equations: Vec::new() }))
    }

    const MATERIAL: Material = Material { response_type: RESPONSE_SIMPLE_CONTACT, friction: 0.5, restitution: 0.0 };

    /// A hull box of half extents `half` and mass `mass` at `at`, turned by `turn`, with the linear
    /// velocity `velocity` and the angular velocity `spin`, sampling for deactivation as a built body
    /// does; on layer 0, which the filter admits against every layer.
    pub fn block(at: Vec3, turn: Quat, half: Vec3, mass: f32, velocity: Vec3, spin: Vec3) -> WorldBody {
        let mut m = Motion::new([at.x, at.y, at.z, 0.0], turn.to_array(), 0x79, 0x51, 2);
        m.set_mass(mass);
        let i = |a: f32, b: f32| mass / 3.0 * (a * a + b * b);
        m.set_inertia_local([i(half.y, half.z), i(half.x, half.z), i(half.x, half.y)]);
        m.set_linear_velocity([velocity.x, velocity.y, velocity.z, 0.0]);
        m.set_angular_velocity([spin.x, spin.y, spin.z, 0.0]);
        let mut body = RigidBody::new(m, MATERIAL, 0xFFFF_FFFF, 0xFFFF);
        body.set_deactivator(Deactivator::Spatial, None);
        WorldBody { body, shape: hull(-half, half), collision_filter_info: 0, quality_type: 3 }
    }

    /// A fixed hull box `lo`..`hi`, on layer 0.
    pub fn fixed_block(lo: Vec3, hi: Vec3) -> WorldBody {
        let body = RigidBody::new(Motion::new_fixed([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1), MATERIAL, 0xFFFF_FFFF, 0xFFFF);
        WorldBody { body, shape: hull(lo, hi), collision_filter_info: 0, quality_type: 1 }
    }

    #[derive(Default)]
    pub struct Rig {
        pub world: HavokWorld,
        pub game: HavokGame,
        pub ecs: World,
    }

    /// The owner record the rig gives unit `unit`: the owner class `owner_vtable`'s, with the unit as
    /// its entity's guid and no `PhysicsPropertyUncrushable` row.
    pub fn rig_owner(unit: u64, owner_vtable: u32) -> LinkOwner {
        let guid = u32::try_from(unit).unwrap_or_else(|_| panic!("rig unit 0x{unit:X} is no 32-bit entity guid"));
        link_owner(guid, owner_vtable, false).unwrap_or_else(|e| panic!("{e}"))
    }

    /// The guid of the opening boat's entity (`[owner + 0x10]` of its boat owner in
    /// `20261103_new-game-first-mission-start`), which the rig's boats carry.
    #[cfg(feature = "retail")]
    pub const OPENING_BOAT_GUID: u32 = 0x000B_378F;

    impl Rig {
        /// Unit `unit` of `bodies`, its entity at `at`, woken as the streamer wakes it under a static
        /// owner ([`rig_owner`]); its bodies' handles.
        pub fn unit(&mut self, unit: u64, bodies: Vec<WorldBody>, at: (Vec3, Quat)) -> Vec<usize> {
            self.game.insert_unit(&mut self.world, unit, rig_owner(unit, STATIC_OWNER), bodies, at).unwrap_or_else(|e| panic!("{e}"));
            self.game.unit_bodies(unit).expect("the unit was inserted").to_vec()
        }

        /// [`Self::unit`] for a terrain owner's unit ([`HavokGame::insert_terrain_unit`]): its bodies
        /// enter the cell table.
        #[cfg(feature = "retail")]
        pub fn terrain(&mut self, unit: u64, bodies: Vec<WorldBody>, at: (Vec3, Quat)) -> Vec<usize> {
            self.game.insert_terrain_unit(&mut self.world, unit, rig_owner(unit, TERRAIN_OWNER), bodies, at).unwrap_or_else(|e| panic!("{e}"));
            self.game.unit_bodies(unit).expect("the unit was inserted").to_vec()
        }

        /// One physics step ([`step`]) on a world that has no water clock to advance and no seat path.
        pub fn step<W: BuoyancyWater>(&mut self, around: &W) {
            step(&mut self.world, &mut self.game, &mut self.ecs, around, STEP, &mut |_, _, _| Ok(())).unwrap_or_else(|e| panic!("{e}"));
        }

        /// The island `body` is in.
        pub fn island_of(&self, body: usize) -> usize {
            self.world.entities.bodies[body].island().unwrap_or_else(|| panic!("entity {body} is in no island"))
        }
    }

    /// The boats', whose bodies the retail models build, and the level's water.
    #[cfg(feature = "retail")]
    impl Rig {
        /// One frame in the runtime's order ([`frame`]): `water`'s clock, then the physics step on the
        /// water `around` makes of it.
        pub fn frame_on<'a, W: BuoyancyWater + 'a>(&mut self, water: &'a mut crate::water_sim::WaterWorld, around: impl FnOnce(&'a crate::water_sim::WaterWorld) -> W) {
            frame(&mut self.world, &mut self.game, &mut self.ecs, water, around, STEP, &mut |_, _, _| Ok(())).unwrap_or_else(|e| panic!("{e}"));
        }

        /// [`Self::frame_on`] with the water's two queries.
        pub fn frame(&mut self, water: &mut crate::water_sim::WaterWorld) {
            self.frame_on(water, |water| crate::riding::Waters { water });
        }

        /// A boat entity at `at` with idle controls and the opening boat's guid
        /// ([`OPENING_BOAT_GUID`]), as the streamer spawns it, and its body and action in the world. Its owner
        /// answers no `PhysicsPropertyUncrushable` row (the rig's boats are struck by no car).
        pub fn boat(&mut self, boat: (Boat, WorldBody), at: (Vec3, Quat)) -> (Entity, usize, usize) {
            let mut t = mercs2_core::Transform::from_translation(at.0);
            t.rotation = at.1;
            let vehicle = mercs2_vehicle::components::Vehicle::new(mercs2_vehicle::components::VehicleClass::Boat, OPENING_BOAT_GUID);
            let e = self.ecs.spawn((t, vehicle, mercs2_vehicle::components::VehicleControls::default(), boat.0, boat.1, BoatUncrushable(false)));
            self.game.sync_boats(&mut self.ecs, &mut self.world).unwrap_or_else(|e| panic!("{e}"));
            let (body, action) = self.game.boat(e).expect("the boat was registered");
            (e, body, action)
        }

        /// The bodies of each agent entry on the track of `body`'s island.
        pub fn entries(&self, body: usize) -> Vec<(usize, usize)> {
            self.world.island(self.island_of(body)).track.iter().map(|e| e.bodies()).collect()
        }

        /// The translation and rotation of the entity `e`.
        pub fn at(&self, e: Entity) -> (Vec3, Quat) {
            let t = self.ecs.get::<&mercs2_core::Transform>(e).expect("the entity has a Transform");
            (t.translation, t.rotation)
        }

        /// The boat entity `e`'s controls set to `input`.
        pub fn drive(&mut self, e: Entity, input: mercs2_vehicle::boat::BoatInput) {
            let mut c = self.ecs.get::<&mut mercs2_vehicle::components::VehicleControls>(e).expect("the boat has controls");
            (c.boat_throttle, c.boat_brake, c.boat_turn, c.boat_handbrake) = (input.throttle, input.brake, input.turn, input.handbrake);
        }

        /// The boat entity `e`'s actor.
        pub fn actor(&self, e: Entity) -> Boat {
            Boat::clone(&self.ecs.get::<&Boat>(e).expect("the entity is a boat"))
        }

        /// The contact points the boat entity `e`'s listener counts.
        pub fn contact_points(&self, e: Entity) -> i32 {
            self.ecs.get::<&BoatHavok>(e).expect("the entity is a boat in the world").contact_points()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::rig::{block, fixed_block, rig_owner, Rig};
    use super::*;
    use mercs2_physics::hkp::body::matrix_to_quaternion;

    /// No water: nothing here floats.
    struct Dry;

    impl BuoyancyWater for Dry {
        fn full(&self, _: [f32; 3]) -> Option<f32> {
            None
        }
        fn first(&self, _: [f32; 3]) -> Option<f32> {
            None
        }
    }

    fn cube_turned(at: Vec3, turn: Quat, velocity: Vec3, spin: Vec3) -> WorldBody {
        block(at, turn, Vec3::splat(0.5), 100.0, velocity, spin)
    }

    /// A hull cube of side 1 and mass 100 at `at` with the linear velocity `velocity`.
    fn cube(at: Vec3, velocity: Vec3) -> WorldBody {
        cube_turned(at, Quat::IDENTITY, velocity, Vec3::ZERO)
    }

    /// A fixed slab 100 m wide whose top is the plane y = 0.
    fn slab() -> WorldBody {
        fixed_block(Vec3::new(-50.0, -1.0, -50.0), Vec3::new(50.0, 0.0, 50.0))
    }

    const ORIGIN: (Vec3, Quat) = (Vec3::ZERO, Quat::IDENTITY);

    /// The substep counts `FUN_004036F0` gives a frame (`0x4036F0`–`0x4037B6`, the f32 arithmetic of its
    /// `mulss` / `addss` with the image's 59.99999 and 0.99): none under 0.001 s, one at 60 fps, two at
    /// 30, three at 20 and for any longer frame; 0.0168 s is past the second substep's threshold
    /// (1.01 / 59.99999).
    #[test]
    fn a_frame_takes_the_exes_substep_count() {
        for (t, n) in [(0.0, 0), (0.0009, 0), (0.001, 1), (1.0 / 60.0, 1), (0.0168, 1), (0.0169, 2), (1.0 / 30.0, 2), (0.05, 3), (0.1, 3), (2.0, 3)] {
            assert_eq!(substeps(t), n, "T = {t}");
        }
        assert_eq!(substeps(f32::NAN), 1, "a NaN frame takes the counting path and is raised to 1");
    }

    /// A 30 fps frame is two substeps of 1/60: a falling cube ends exactly where two 60 fps frames put
    /// it.
    #[test]
    fn a_30_fps_frame_is_two_60_fps_substeps() {
        let falling = |frames: &[f32]| {
            let mut r = Rig::default();
            let e = r.unit(1, vec![cube(Vec3::new(0.0, 10.0, 0.0), Vec3::new(0.0, -1.0, 0.0))], ORIGIN)[0];
            for &t in frames {
                step(&mut r.world, &mut r.game, &mut r.ecs, &Dry, t, &mut |_, _, _| Ok(())).unwrap_or_else(|e| panic!("{e}"));
            }
            let (at, turn) = r.world.motion(e).transform();
            (at.to_array().map(f32::to_bits), turn.to_array().map(f32::to_bits), r.world.world.current_psi_time.to_bits())
        };
        let one = falling(&[1.0 / 30.0]);
        assert_eq!(one, falling(&[1.0 / 60.0, 1.0 / 60.0]));
        assert_ne!(one.0, falling(&[1.0 / 60.0]).0, "the cube moves");
    }

    /// The flush (`0x413E90`): six queued bodies are added one at a time, each asleep in an island of
    /// its own and with the next uid, in the queue's order; seven are added as one batch, asleep in
    /// one island flagged for a split check; and the queue's reference on each is dropped, so that a
    /// unit taken out afterwards deletes its body. No retail gate for the course: the winch capture's
    /// never-woken batch islands and single islands show the two results
    /// (`mercs2_physics`' `n9_islands_gate`).
    #[test]
    fn the_flush_adds_six_queued_bodies_one_at_a_time_and_seven_as_a_batch() {
        let mut r = Rig::default();
        let six: Vec<usize> = (0..6).map(|k| r.unit(k, vec![cube(Vec3::new(5.0 * k as f32, 0.0, 0.0), Vec3::ZERO)], ORIGIN)[0]).collect();
        assert_eq!(r.game.queued(), six);
        assert!(six.iter().all(|&e| !r.world.entities.bodies[e].in_world()));
        r.game.flush(&mut r.world);
        assert!(r.game.queued().is_empty());
        assert_eq!(six.iter().map(|&e| r.world.entities.bodies[e].uid).collect::<Vec<_>>(), [0, 1, 2, 3, 4, 5]);
        assert_eq!(r.world.inactive_islands(), six.iter().map(|&e| r.island_of(e)).collect::<Vec<_>>());
        assert!(six.iter().all(|&e| r.world.island(r.island_of(e)).entities == [e] && !r.world.island(r.island_of(e)).split_requested()));

        let seven: Vec<usize> = (6..13).map(|k| r.unit(k, vec![cube(Vec3::new(5.0 * k as f32, 0.0, 0.0), Vec3::ZERO)], ORIGIN)[0]).collect();
        r.game.flush(&mut r.world);
        assert_eq!(seven.iter().map(|&e| r.world.entities.bodies[e].uid).collect::<Vec<_>>(), [6, 7, 8, 9, 10, 11, 12]);
        let batch = r.island_of(seven[0]);
        assert_eq!(r.world.island(batch).entities, seven);
        assert!(r.world.island(batch).split_requested() && !r.world.island(batch).is_active() && !r.world.island(batch).is_marked_active());
        assert_eq!(r.world.inactive_islands().len(), 7);
        assert!(r.world.active_islands().is_empty());

        r.game.remove_unit(&mut r.world, 0).unwrap();
        assert!(r.world.entities.bodies.get(six[0]).is_none(), "the queue kept a reference on a flushed body");
        assert_eq!(r.world.inactive_islands().len(), 6);
    }

    /// The enqueue (`0x413260`) flushes a queue that holds 64 before it stores the 65th body
    /// (`0x291203E`): the 64 enter the world as one batch island, the 65th waits. No retail gate: no
    /// capture holds a full queue.
    #[test]
    fn a_full_queue_is_flushed_by_the_enqueue() {
        let mut r = Rig::default();
        let bodies: Vec<usize> = (0..ADD_QUEUE_CAPACITY as u64).map(|k| r.unit(k, vec![cube(Vec3::new(3.0 * k as f32, 0.0, 0.0), Vec3::ZERO)], ORIGIN)[0]).collect();
        assert_eq!(r.game.queued().len(), ADD_QUEUE_CAPACITY);
        assert!(bodies.iter().all(|&e| !r.world.entities.bodies[e].in_world()));
        let last = r.unit(ADD_QUEUE_CAPACITY as u64, vec![cube(Vec3::new(0.0, 0.0, 9.0), Vec3::ZERO)], ORIGIN)[0];
        assert_eq!(r.game.queued(), [last]);
        assert!(!r.world.entities.bodies[last].in_world());
        assert_eq!(r.world.inactive_islands(), [r.island_of(bodies[0])]);
        assert_eq!(r.world.island(r.island_of(bodies[0])).entities, bodies);
    }

    /// The owner's "physics off" (`0x41D630`): a body that waits in the queue has its add cancelled,
    /// the queue's last entry taking its place (`0x413190`), and never enters the world; a body in
    /// the world is removed at once (`FUN_008D75D0`), its island with it. A unit put in twice or
    /// taken out twice is an error. No retail gate: no capture holds a removal.
    #[test]
    fn physics_off_cancels_a_pending_add_and_takes_a_body_out_of_the_world() {
        let mut r = Rig::default();
        let [a, b, c] = [1, 2, 3].map(|k| r.unit(k, vec![cube(Vec3::new(5.0 * k as f32, 0.0, 0.0), Vec3::ZERO)], ORIGIN)[0]);
        assert_eq!(r.game.queued(), [a, b, c]);
        r.game.remove_unit(&mut r.world, 1).unwrap();
        assert_eq!(r.game.queued(), [c, b]);
        assert!(r.world.entities.bodies.get(a).is_none() && r.game.links.get(a).is_none());
        r.game.flush(&mut r.world);
        assert_eq!((r.world.entities.bodies[c].uid, r.world.entities.bodies[b].uid), (0, 1));
        let bh = mercs2_physics::hkp::broadphase::BroadphaseHandle::Entity(b);
        assert!(r.world.broadphase().contains(bh) && r.game.links.get(b).is_some_and(|l| l.physics_on));
        r.game.remove_unit(&mut r.world, 2).unwrap();
        assert!(!r.world.broadphase().contains(bh) && r.world.entities.bodies.get(b).is_none());
        assert_eq!(r.world.inactive_islands(), [r.island_of(c)]);
        assert!(r.game.remove_unit(&mut r.world, 2).unwrap_err().contains("0x2"));
        assert!(r.game.insert_unit(&mut r.world, 3, rig_owner(3, STATIC_OWNER), vec![cube(Vec3::ZERO, Vec3::ZERO)], ORIGIN).unwrap_err().contains("twice"));
    }

    /// Every link carries its owner record: the guid it was made for and its class's kind (static 6,
    /// terrain 0xD, the owner census of the five captures); `get_handle` reads a body's link through
    /// its entity handle and a phantom's through its phantom handle, and an object without one has
    /// none. A terrain unit under an owner of another kind is refused.
    #[test]
    fn every_link_carries_its_owner_and_both_handle_types_resolve() {
        let mut r = Rig::default();
        let s = r.unit(0x0012_FBCF, vec![cube(Vec3::ZERO, Vec3::ZERO)], ORIGIN)[0];
        r.game.insert_terrain_unit(&mut r.world, 0x0007_46D6, rig_owner(0x0007_46D6, TERRAIN_OWNER), vec![fixed_block(Vec3::new(10.0, -1.0, 10.0), Vec3::new(20.0, 0.0, 20.0))], ORIGIN).unwrap_or_else(|e| panic!("{e}"));
        let t = r.game.unit_bodies(0x0007_46D6).expect("the unit was inserted")[0];
        let owner = |h| r.game.links.get_handle(h).map(|l| l.owner);
        assert_eq!(owner(BroadphaseHandle::Entity(s)), Some(LinkOwner { guid: 0x0012_FBCF, type_id: 6, flag_15: false, uncrushable: Some(false) }));
        assert_eq!(owner(BroadphaseHandle::Entity(t)), Some(LinkOwner { guid: 0x0007_46D6, type_id: TERRAIN_TYPE, flag_15: false, uncrushable: Some(false) }));
        assert_eq!(owner(BroadphaseHandle::Entity(t + 1)), None);
        assert_eq!(owner(BroadphaseHandle::Phantom(s)), None, "a phantom handle never reads a body's link");
        // The clean-load hero's phantom link: its owner is the human actor (vtable 0xBA8D90, kind 1),
        // key the character GUID.
        let hero = Link { owner: LinkOwner { guid: 0x4000_5398, type_id: 1, flag_15: false, uncrushable: None }, actions: Vec::new(), wake_on_add: false, physics_on: false };
        r.game.links.insert_phantom(0, hero.clone()).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(r.game.links.get_handle(BroadphaseHandle::Phantom(0)), Some(&hero));
        assert!(r.game.links.insert_phantom(0, hero.clone()).unwrap_err().contains("second game link"));
        assert_eq!(r.game.links.remove_phantom(0), Ok(hero));
        assert!(r.game.links.remove_phantom(0).is_err() && r.game.links.get_handle(BroadphaseHandle::Phantom(0)).is_none());
        let refused = r.game.insert_terrain_unit(&mut r.world, 9, rig_owner(9, STATIC_OWNER), vec![fixed_block(Vec3::ZERO, Vec3::ONE)], ORIGIN).unwrap_err();
        assert!(refused.contains("kind 6"), "{refused}");
    }

    /// The game's world ray through [`WorldRays`]: a ray down onto a terrain owner's fixed box (layer 1)
    /// hits its top, names the owner through the box's link and answers the fraction on the caller's
    /// segment; ignoring that owner, or a mask without layer 1, misses.
    #[test]
    fn the_world_ray_names_the_struck_bodys_owner() {
        use mercs2_physics::hkp::shape::{BoxShape, Convex};
        let mut r = Rig::default();
        let material = mercs2_physics::hkp::Material { response_type: mercs2_physics::hkp::entity::RESPONSE_SIMPLE_CONTACT, friction: 0.5, restitution: 0.0 };
        let body = mercs2_physics::hkp::RigidBody::new(mercs2_physics::hkp::Motion::new_fixed([0.0, -0.5, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1), material, 0xFFFF_FFFF, 0xFFFF);
        let slab = WorldBody { body, shape: RootShape::Convex(Convex::Box(BoxShape { radius: 0.0, half_extents: [5.0, 0.5, 5.0, 0.5] })), collision_filter_info: 1, quality_type: 1 };
        r.game.insert_terrain_unit(&mut r.world, 0x0007_46D6, rig_owner(0x0007_46D6, TERRAIN_OWNER), vec![slab], ORIGIN).unwrap_or_else(|e| panic!("{e}"));
        r.game.flush(&mut r.world);
        let rays = WorldRays { world: &r.world, game: &r.game };
        let down = WorldRay { from: Vec3::new(0.5, 10.0, 0.5), to: Vec3::new(0.5, -10.0, 0.5), layer_mask: 0x2230_051A, ignore: &[], any_hit: false };
        let hit = rays.cast_ray(&down).unwrap_or_else(|e| panic!("{e}")).expect("the ray hits the slab");
        assert_eq!((hit.owner_guid, hit.owner_kind), (0x0007_46D6, TERRAIN_TYPE));
        assert_eq!((hit.point, hit.normal, hit.fraction), (Vec3::new(0.5, 0.0, 0.5), Vec3::Y, 0.5));
        assert_eq!(hit.surface, [0xFFFF, 0xFFFF], "a convex root's hit holds no key");
        assert_eq!(rays.cast_ray(&WorldRay { ignore: &[0x0007_46D6], ..down }), Ok(None));
        assert_eq!(rays.cast_ray(&WorldRay { layer_mask: 0x2230_0518, ..down }), Ok(None));
    }

    /// The game's box query through [`WorldBoxes`]: a box across the top of a terrain owner's slab (a
    /// translated box, layer 1) names the owner once, with the raw pair count; a box above the slab, or a
    /// mask without layer 1, names none; the mask's rewrite of the world's filter stays (word 23 = (old & 1)
    /// | mask); a slab that is a bare box reaches box vs box `0x8B1BA0`, which is an error, not a miss.
    #[test]
    fn the_box_query_names_the_struck_bodys_owner() {
        use mercs2_physics::hkp::shape::{BoxShape, Convex, ConvexTranslateShape};
        let material = mercs2_physics::hkp::Material { response_type: mercs2_physics::hkp::entity::RESPONSE_SIMPLE_CONTACT, friction: 0.5, restitution: 0.0 };
        let fixed = || mercs2_physics::hkp::RigidBody::new(mercs2_physics::hkp::Motion::new_fixed([0.0, -0.5, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1), material, 0xFFFF_FFFF, 0xFFFF);
        let slab_box = Convex::Box(BoxShape::new([5.0, 0.5, 5.0, 0.0], 0.0));
        let at = |y: f32| [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.5, y, 0.5, 1.0]];
        let query = WorldBox { size: Vec3::new(1.0, 1.0, 1.0), matrix: at(0.0), layer_mask: 0x6228_651E };

        let mut r = Rig::default();
        let translated = Convex::Translate(Box::new(ConvexTranslateShape::new(slab_box.clone(), [0.0, 0.0, 0.0, 0.0])));
        let slab = WorldBody { body: fixed(), shape: RootShape::Convex(translated), collision_filter_info: 1, quality_type: 1 };
        r.game.insert_terrain_unit(&mut r.world, 0x0007_46D6, rig_owner(0x0007_46D6, TERRAIN_OWNER), vec![slab], ORIGIN).unwrap_or_else(|e| panic!("{e}"));
        r.game.flush(&mut r.world);
        let old23 = r.world.narrowphase.filter.layer_table[23];
        let mut boxes = WorldBoxes { world: &mut r.world, game: &r.game };
        let hit = boxes.box_penetrations(&query).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(hit, BoxPenetrations { owners: vec![BoxOwner { guid: 0x0007_46D6, kind: TERRAIN_TYPE }], pairs: 1 });
        assert_eq!(boxes.box_penetrations(&WorldBox { matrix: at(3.0), ..query }), Ok(BoxPenetrations { owners: Vec::new(), pairs: 0 }));
        assert_eq!(boxes.box_penetrations(&WorldBox { layer_mask: 0x6228_651C, ..query }), Ok(BoxPenetrations { owners: Vec::new(), pairs: 0 }));
        assert_eq!(r.world.narrowphase.filter.layer_table[23], (old23 & 1) | 0x6228_651C, "the last query's rewrite stays in the world's filter");

        let mut r = Rig::default();
        let slab = WorldBody { body: fixed(), shape: RootShape::Convex(slab_box), collision_filter_info: 1, quality_type: 1 };
        r.game.insert_terrain_unit(&mut r.world, 0x0007_46D6, rig_owner(0x0007_46D6, TERRAIN_OWNER), vec![slab], ORIGIN).unwrap_or_else(|e| panic!("{e}"));
        r.game.flush(&mut r.world);
        let refused = WorldBoxes { world: &mut r.world, game: &r.game }.box_penetrations(&query).unwrap_err();
        assert!(refused.contains("0x8B1BA0"), "{refused}");
    }

    /// The owner's link list (`owner + 0x4C`): a unit's bodies in their order, then the links put on
    /// later at the end (`0x430C90` with front 0); a link taken off leaves the last link in its place
    /// (`0x41EED0`); an owner whose links are all gone has none.
    #[test]
    fn an_owners_links_keep_the_exes_list_order() {
        let mut r = Rig::default();
        let owner = rig_owner(0x55, STATIC_OWNER);
        let bodies = r.unit(0x55, (0..3).map(|k| fixed_block(Vec3::new(3.0 * k as f32, 0.0, 0.0), Vec3::new(3.0 * k as f32 + 1.0, 1.0, 1.0))).collect(), ORIGIN);
        let link = Link { owner, actions: Vec::new(), wake_on_add: false, physics_on: false };
        for p in 0..3 {
            r.game.links.insert_phantom(p, link.clone()).unwrap_or_else(|e| panic!("{e}"));
        }
        let e = |i: usize| BroadphaseHandle::Entity(bodies[i]);
        let ph = BroadphaseHandle::Phantom;
        assert_eq!(r.game.links.owner_links(0x55), [e(0), e(1), e(2), ph(0), ph(1), ph(2)]);
        r.game.links.remove_phantom(0).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(r.game.links.owner_links(0x55), [e(0), e(1), e(2), ph(2), ph(1)]);
        let index = |h: BroadphaseHandle| r.game.links.link_index(h).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!([e(0), e(1), e(2), ph(2), ph(1)].map(index), [0, 1, 2, 3, 4], "0x430D00 numbers the list after the removal");
        assert!(r.game.links.link_index(ph(0)).unwrap_err().contains("no game link"));
        r.game.remove_unit(&mut r.world, 0x55).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(r.game.links.owner_links(0x55), [ph(1), ph(2)]);
        assert_eq!(r.game.links.link_index(ph(2)), Ok(1));
        r.game.links.remove_phantom(1).unwrap_or_else(|e| panic!("{e}"));
        r.game.links.remove_phantom(2).unwrap_or_else(|e| panic!("{e}"));
        assert!(r.game.links.owner_links(0x55).is_empty());
    }

    /// The `_HumanPhysics` record of template 0x80000003 "mattias".
    pub(super) fn mattias() -> mercs2_formats::human_physics::HumanPhysics {
        mercs2_formats::human_physics::HumanPhysics {
            mass: 100.0,
            proxy_capsule_radius: 0.4,
            proxy_capsule_height: 1.8,
            proxy_capsule_crouch_height: 1.1,
            static_friction: 0.0,
            dynamic_friction: 1.0,
            character_strength: 500.0,
            jump_height: 1.0,
            upright_walk_speed: 1.5,
            upright_jog_speed: 4.5,
            upright_run_speed: 5.5,
            upright_sprint_speed: 10.0,
            swim_walk_speed: 1.0,
            swim_jog_speed: 2.0,
            swim_run_speed: 3.0,
            swim_sprint_speed: 5.0,
            carry_walk_speed: 1.5,
            carry_jog_speed: 2.9,
            crouch_walk_speed: 1.5,
            max_air_speed: 10.0,
            max_fall_speed: 3.0,
            max_rotation_speed: 700.0,
            gravity: 16.5,
            impassable_slope_angle: 45.0,
            fall_distance_light: 5.0,
            fall_distance_heavy: 15.0,
            fall_distance_death: 30.0,
            fall_damage_light: 10.0,
            fall_damage_heavy: 50.0,
            stagger_cooldown: 0.0,
            stagger_reset_seconds: 1.0,
            jump_grace_seconds: 0.3,
            toss_getup_seconds: 3.0,
        }
    }

    /// A human's activation (`crate::locomotion::activate_human`): standing on a fixed block, its
    /// phantom is in the world with the block among its cached agents, its link carries the GUID and
    /// kind 1 with `+0x64` set (the captured hero's link), and it has the four references every captured
    /// human phantom has; its two groups follow the ones body construction drew from the same counter.
    /// A second activation of the entity, and an entity not in the ECS world, are errors.
    #[test]
    fn a_human_activates_into_the_world_with_its_link() {
        use mercs2_physics::hkp::character::HumanPhysicsActor;
        let mut r = Rig::default();
        let floor = r.unit(5, vec![fixed_block(Vec3::new(-5.0, -1.0, -5.0), Vec3::new(5.0, 0.2, 5.0))], ORIGIN)[0];
        r.game.flush(&mut r.world);
        *r.game.system_groups().borrow_mut() = 0x62;
        let e = r.ecs.spawn(());
        crate::locomotion::activate_human(&mut r.ecs, &mut r.game, &mut r.world, e, 0x4000_5398, &mattias(), Vec3::ZERO, crate::locomotion::Riding::OnFoot).unwrap_or_else(|e| panic!("{e}"));
        let actor: HumanPhysicsActor = (*r.ecs.get::<&HumanPhysicsActor>(e).expect("the actor is the entity's")).clone();
        let p = actor.phantom();
        assert_eq!((actor.groups, *r.game.system_groups().borrow()), ([0x63, 0x64], 0x64));
        assert_eq!(r.world.world_phantoms(), [p]);
        let ph = r.world.phantom(p);
        assert!(ph.in_world());
        assert_eq!((ph.collision_filter_info, ph.references()), (0x0063_0015, 4));
        assert_eq!(ph.collision_details().iter().map(|d| d.collidable).collect::<Vec<_>>(), [BroadphaseHandle::Entity(floor)]);
        let link = r.game.links.get_handle(BroadphaseHandle::Phantom(p)).expect("the phantom's link");
        assert_eq!((link.owner, link.physics_on), (LinkOwner { guid: 0x4000_5398, type_id: HUMAN_TYPE, flag_15: false, uncrushable: None }, true));
        let twice = crate::locomotion::activate_human(&mut r.ecs, &mut r.game, &mut r.world, e, 0x4000_5398, &mattias(), Vec3::ZERO, crate::locomotion::Riding::OnFoot).unwrap_err();
        assert!(twice.contains("twice"), "{twice}");
        let gone = r.ecs.spawn(());
        r.ecs.despawn(gone).expect("spawned");
        let missing = crate::locomotion::activate_human(&mut r.ecs, &mut r.game, &mut r.world, gone, 7, &mattias(), Vec3::ZERO, crate::locomotion::Riding::OnFoot).unwrap_err();
        assert!(missing.contains("not in the world"), "{missing}");
        assert_eq!(r.world.world_phantoms(), [p], "a refused activation makes no phantom");
    }

    /// The Ai listener's complete `0x66B710`. An entity with no Ai record, a word 0 ≤ 0, or a dead
    /// latch is left alone; past the gates the human gets its state record (`0x58F090`), the
    /// CheatInfiniteAmmo marker (`0x66B771`) and its physics step. That step gives the human's phantom the AI manager's group, layer kept
    /// (the 45 NPCs of the mid-mission capture: 0x00000015 for group 0), and re-filters it:
    ///
    /// - two NPCs standing together keep each other and the floor under group 0;
    /// - they drop each other under one shared nonzero group, which `FUN_006AF040` rejects;
    /// - they keep the floor (group 0) throughout.
    #[test]
    fn the_ai_listener_gives_a_human_the_ai_managers_group() {
        use crate::locomotion::{activate_human, ai_listener_complete, ai_listener_physics_groups, Riding};
        use mercs2_physics::hkp::character::HumanPhysicsActor;
        let mut r = Rig::default();
        let floor = r.unit(5, vec![fixed_block(Vec3::new(-5.0, -1.0, -5.0), Vec3::new(5.0, 0.2, 5.0))], ORIGIN)[0];
        r.game.flush(&mut r.world);
        *r.game.system_groups().borrow_mut() = 0x62;
        let (a, b) = (r.ecs.spawn(()), r.ecs.spawn(()));
        activate_human(&mut r.ecs, &mut r.game, &mut r.world, a, 0x4004_B451, &mattias(), Vec3::ZERO, Riding::OnFoot).unwrap_or_else(|e| panic!("{e}"));
        activate_human(&mut r.ecs, &mut r.game, &mut r.world, b, 0x4004_B452, &mattias(), Vec3::new(0.3, 0.0, 0.0), Riding::OnFoot).unwrap_or_else(|e| panic!("{e}"));
        let phantom = |r: &Rig, e| r.ecs.get::<&HumanPhysicsActor>(e).expect("an actor").phantom();
        let (pa, pb) = (phantom(&r, a), phantom(&r, b));
        let state = |r: &Rig, p: usize| {
            let ph = r.world.phantom(p);
            (ph.collision_filter_info, ph.collision_details().iter().map(|d| d.collidable).collect::<Vec<_>>())
        };
        let (fl, ha, hb) = (BroadphaseHandle::Entity(floor), BroadphaseHandle::Phantom(pa), BroadphaseHandle::Phantom(pb));
        assert_eq!((state(&r, pa), state(&r, pb)), ((0x0063_0015, vec![fl, hb]), (0x0065_0015, vec![fl, ha])));

        let mut ai = crate::ai::AiWorld::new();
        let mut rng = mercs2_core::random::Lcg::game();
        let no_world = |_: &mercs2_core::World, _: u32| Ok(crate::ai::AgentInputs { transform: None, anchor: None, seat: None });
        let mut aw = crate::locomotion::AgentWorld { rng: &mut rng, inputs_of: &no_world, soldier: None, hsm_of: None, equipment: None };
        for (record, dead) in [(None, false), (Some(0), false), (Some(-3), false), (Some(1), true)] {
            ai_listener_complete(&mut r.ecs, &mut r.game, &mut r.world, &mut ai, a, 0x4004_B451, record, dead, None, &mut aw).unwrap_or_else(|e| panic!("{e}"));
        }
        assert!(ai.records.is_empty() && r.ecs.get::<&crate::combat::CheatInfiniteAmmo>(a).is_err(), "the gates leave the entity alone");
        assert_eq!(state(&r, pa), (0x0063_0015, vec![fl, hb]));

        // Past the gates: the state record (state 1, phase 1, the capture's 0x101), the marker, and the group.
        ai_listener_complete(&mut r.ecs, &mut r.game, &mut r.world, &mut ai, a, 0x4004_B451, Some(1), false, None, &mut aw).unwrap_or_else(|e| panic!("{e}"));
        let rec = ai.state_record(0x4004_B451).expect("a state record");
        assert_eq!((rec.flags & 0xFFF, rec.agent), (0x101, Some(crate::ai::AgentHandle(0))));
        assert_eq!(ai.agents[0].guid, 0x4004_B451);
        assert!(r.ecs.get::<&crate::combat::CheatInfiniteAmmo>(a).is_ok());
        assert!(r.ecs.get::<&crate::combat::CheatInfiniteAmmo>(b).is_err());
        assert_eq!(state(&r, pa), (0x0000_0015, vec![fl, hb]));
        // An entity with no actor defers (state 0, pending 1, phase 3).
        let bare = r.ecs.spawn(());
        ai_listener_complete(&mut r.ecs, &mut r.game, &mut r.world, &mut ai, bare, 0x4004_B460, Some(1), false, None, &mut aw).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(ai.state_record(0x4004_B460).unwrap().flags & 0xFFF, 0x310);
        assert!(ai.state_record(0x4004_B452).is_none());
        // FUN_822FACE8's B for a rider: with the Vehicle label, its vehicle's actor needs links (the
        // floor unit 5 has its one; 0x8000_1234 has none); without the label, B holds.
        let readiness = |r: &Rig, vehicle, vehicle_label| {
            crate::locomotion::ai_agent_readiness(&r.ecs, &r.game, Some(b), 0x4004_B452, Some(crate::locomotion::SeatedIn { vehicle, vehicle_label }))
        };
        assert_eq!(readiness(&r, 0x8000_1234, true), crate::ai::AgentReadiness::NotReady);
        assert_eq!(readiness(&r, 0x8000_1234, false), crate::ai::AgentReadiness::Ready);
        assert_eq!(readiness(&r, 5, true), crate::ai::AgentReadiness::Ready);
        assert_eq!(crate::locomotion::ai_agent_readiness(&r.ecs, &r.game, Some(bare), 0x4004_B460, None), crate::ai::AgentReadiness::NotReady);

        for e in [a, b] {
            ai_listener_physics_groups(&mut r.ecs, &mut r.game, &mut r.world, &ai, e).unwrap_or_else(|e| panic!("{e}"));
        }
        assert_eq!((state(&r, pa), state(&r, pb)), ((0x0000_0015, vec![fl, hb]), (0x0000_0015, vec![fl, ha])));
        ai.physics_group = 0x70;
        for e in [a, b] {
            ai_listener_physics_groups(&mut r.ecs, &mut r.game, &mut r.world, &ai, e).unwrap_or_else(|e| panic!("{e}"));
        }
        assert_eq!((state(&r, pa), state(&r, pb)), ((0x0070_0015, vec![fl]), (0x0070_0015, vec![fl])));
        assert_eq!(r.world.phantom(pa).references(), 4);
    }

    /// The activation window's drain (`crate::locomotion::apply_human_ops`): an activation makes the
    /// actor and runs the Ai complete; a labelled rider whose vehicle has no links stays pending until
    /// the sweep (`crate::locomotion::retry_pending_agents`) finds the vehicle with its links; a removal
    /// takes the phantom out and despawns the entity; a body op is refused, and so is a human whose complete queued its
    /// HumanAnimationSystem listener without the controller that listener builds (idx42).
    #[test]
    fn the_human_drain_activates_defers_and_removes() {
        use crate::locomotion::{apply_human_ops, retry_pending_agents, Riding, SeatedIn};
        let mut r = Rig::default();
        let mut ai = crate::ai::AiWorld::new();
        let human = |ecs: &mut mercs2_core::World, _guid: u32| ecs.spawn((mercs2_core::Transform::IDENTITY,));
        let (a, b) = (human(&mut r.ecs, 0x4004_B451), human(&mut r.ecs, 0x4004_B452));
        // a soldier's listeners from _HumanPhysics' on: _HumanPhysics, Ai, HumanAnimationSystem
        let op = |entity, guid| crate::game_world::HavokOp::ActivateHuman {
            entity,
            guid,
            template: 0,
            physics: mattias(),
            position: Vec3::ZERO,
            rotation: mercs2_core::glam::Quat::IDENTITY,
            ai_record: Some(1),
            listeners: vec![16, 21, 42],
            controller: Some(Box::new(crate::spawn::HumanAnimationControllerNEW::spawned(guid, false, None))),
            state_table: None,
        };
        let seat = |guid: u32| Ok(if guid == 0x4004_B452 { Some(SeatedIn { vehicle: 5, vehicle_label: true }) } else { None });
        let mut rng = mercs2_core::random::Lcg::game();
        let no_world = |_: &mercs2_core::World, _: u32| Ok(crate::ai::AgentInputs { transform: None, anchor: None, seat: None });
        // every rider here has a RiderLink row of zeros (the SeatLink Rider arm's): idx42 creates it InVehicle
        let rider_row = |_: u32| Ok(crate::spawn::hsm_creation(Some([0; 3]), &|_| false, crate::spawn::CARRIED, false));
        let mut aw = crate::locomotion::AgentWorld { rng: &mut rng, inputs_of: &no_world, soldier: None, hsm_of: Some(&rider_row), equipment: None };
        let n = apply_human_ops(&mut r.ecs, &mut r.game, &mut r.world, &mut ai, vec![op(a, 0x4004_B451), op(b, 0x4004_B452)], &mut |_| Ok(Riding::Seated(None)), &seat, &mut aw)
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((n.activated, n.seated_with_ai, n.pending, n.removed), (2, 2, 1, 0));
        assert_eq!(ai.state_record(0x4004_B451).unwrap().flags & 0xFFF, 0x101);
        assert_eq!(ai.state_record(0x4004_B452).unwrap().flags & 0xFFF, 0x310);
        assert!(r.ecs.get::<&crate::combat::CheatInfiniteAmmo>(b).is_ok());
        // A rider of a seat without bIsRiderVulnerable has its phantom out of the world and its link
        // all the same (the new-game hero: one link, phantom out): A holds.
        let c = human(&mut r.ecs, 0x4004_B453);
        let shut =mercs2_formats::seat_link::SeatFlags { driver: true, gunner: false, cargo: false, player_usable: true, rider_vulnerable: false, word: 0x1001 };
        let n = apply_human_ops(&mut r.ecs, &mut r.game, &mut r.world, &mut ai, vec![op(c, 0x4004_B453)], &mut |_| Ok(Riding::Seated(Some(shut))), &seat, &mut aw)
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((n.activated, n.pending), (1, 0));
        let pc = r.ecs.get::<&mercs2_physics::hkp::character::HumanPhysicsActor>(c).unwrap().phantom();
        assert!(!r.world.phantom(pc).in_world());
        assert_eq!(r.game.links.owner_links(0x4004_B453).len(), 1);
        assert_eq!(ai.state_record(0x4004_B453).unwrap().flags & 0xFFF, 0x101);

        let entity_of = |guid| match guid {
            0x4004_B451 => Some(a),
            0x4004_B452 => Some(b),
            _ => None,
        };
        retry_pending_agents(&r.ecs, &r.game, &mut ai, &entity_of, &seat, &mut aw).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(ai.state_record(0x4004_B452).unwrap().flags & 0xFFF, 0x310, "vehicle 5 has no links yet");
        assert_eq!(ai.agent_list.len(), 2, "the sweep lists the two built agents");
        r.unit(5, vec![fixed_block(Vec3::new(-5.0, -1.0, -5.0), Vec3::new(5.0, 0.2, 5.0))], ORIGIN);
        retry_pending_agents(&r.ecs, &r.game, &mut ai, &entity_of, &seat, &mut aw).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(ai.state_record(0x4004_B452).unwrap().flags & 0xFFF, 0x101, "the sweep runs the deferred request");
        assert_eq!(ai.agent_list.len(), 3);

        let n = apply_human_ops(&mut r.ecs, &mut r.game, &mut r.world, &mut ai, vec![crate::game_world::HavokOp::RemoveHuman { entity: a }], &mut |_| Ok(Riding::OnFoot), &seat, &mut aw)
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(n.removed, 1);
        assert!(!r.ecs.contains(a));
        assert!(r.game.links.owner_links(0x4004_B451).is_empty());
        let refused = apply_human_ops(&mut r.ecs, &mut r.game, &mut r.world, &mut ai, vec![crate::game_world::HavokOp::Remove(9)], &mut |_| Ok(Riding::OnFoot), &seat, &mut aw);
        assert!(refused.unwrap_err().contains("body op reached the human drain"));
        let bare = r.ecs.spawn(());
        let mut no_controller = op(bare, 0x4004_B454);
        if let crate::game_world::HavokOp::ActivateHuman { controller, .. } = &mut no_controller {
            *controller = None;
        }
        let e = apply_human_ops(&mut r.ecs, &mut r.game, &mut r.world, &mut ai, vec![no_controller], &mut |_| Ok(Riding::OnFoot), &seat, &mut aw)
            .unwrap_err();
        assert!(e.starts_with("idx42 (0x667CB0):"), "{e}");
    }

    /// A human's `RuntimeInventory` survives a hibernate → wake: the EquipmentLink listener's deactivate is
    /// `ret 4` (`0x848E30`, vtable `0xBCC4D4` `+0x1C`) and `_HumanPhysics`' (`0x66A3C0`) destroys only the actor,
    /// so the hibernate ([`crate::game_world::release_human`]) leaves the record entity bound with the actor
    /// alone beside the record, the drain takes the actor out and keeps the entity, and the next wake's visual
    /// and activation land on the same handle. A wake before the drain joins the new visual beside the old
    /// actor, which the drain removes before the new activation. A human without records is unbound at the
    /// hibernate and despawned by the drain.
    #[test]
    fn a_human_keeps_its_inventory_through_a_hibernate_and_wake() {
        use crate::combat::components::{InventoryFlags, RuntimeInventory};
        use crate::game_world::{join_bound, release_human, HavokOp};
        use crate::locomotion::{apply_human_ops, Riding};
        use mercs2_physics::hkp::character::HumanPhysicsActor;
        const KEY: u32 = 0x4004_B470;
        let mut r = Rig::default();
        let mut ai = crate::ai::AiWorld::new();
        let mut guids = mercs2_core::GuidMap::new();
        let mut rng = mercs2_core::random::Lcg::game();
        let no_world = |_: &mercs2_core::World, _: u32| Ok(crate::ai::AgentInputs { transform: None, anchor: None, seat: None });
        // the on-foot hero's idx42 builds a soldier node: one from a pool of its own, no Init (gate A9 and the retail
        // tests hold Init; here the actor and the record are the check)
        let mut pool = mercs2_anim::soldier::SoldierPool::new().unwrap_or_else(|e| panic!("{e}"));
        let mut soldier = |_: &mercs2_core::World, _: crate::spawn::SoldierAt, _: &mut mercs2_core::random::Lcg, _: &mut u16| pool.fetch();
        let no_row = |_: u32| Ok(crate::spawn::hsm_creation(None, &|_| false, crate::spawn::CARRIED, false));
        let mut aw = crate::locomotion::AgentWorld { rng: &mut rng, inputs_of: &no_world, soldier: Some(&mut soldier), hsm_of: Some(&no_row), equipment: None };
        let no_seat = |_: u32| Ok(None);
        let visual = |ecs: &mut mercs2_core::World, _guid: u32| ecs.spawn((mercs2_core::Transform::IDENTITY,));
        // the hero's listeners from _HumanPhysics' on, but EquipmentLink's (the record is made by hand below)
        let activate = |entity, guid| HavokOp::ActivateHuman {
            entity,
            guid,
            template: 0,
            physics: mattias(),
            position: Vec3::ZERO,
            rotation: mercs2_core::glam::Quat::IDENTITY,
            ai_record: None,
            listeners: vec![16, 42],
            controller: Some(Box::new(crate::spawn::HumanAnimationControllerNEW::spawned(guid, false, None))),
            state_table: None,
        };
        let locked = RuntimeInventory { flags: InventoryFlags(InventoryFlags::LOCKED), ..RuntimeInventory::default() };

        // The EquipmentLink complete made the record entity before any visual; the visual joins it.
        let e = r.ecs.spawn(());
        guids.bind(KEY, e);
        crate::combat::inventory::equipment_link_complete(&mut r.ecs, e).unwrap_or_else(|err| panic!("{err}"));
        *r.ecs.get::<&mut RuntimeInventory>(e).unwrap() = locked.clone();
        let built = visual(&mut r.ecs, KEY);
        assert_eq!(join_bound(&guids, &mut r.ecs, KEY, built), Ok(e));
        apply_human_ops(&mut r.ecs, &mut r.game, &mut r.world, &mut ai, vec![activate(e, KEY)], &mut |_| Ok(Riding::OnFoot), &no_seat, &mut aw)
            .unwrap_or_else(|err| panic!("{err}"));
        let first = r.ecs.get::<&HumanPhysicsActor>(e).expect("activated").phantom();
        assert!(r.world.phantom(first).in_world());
        let links = r.game.links.owner_links(KEY).len();
        assert!(links > 0);

        // Hibernated: the visual goes, the actor waits for the drain beside the record, the key stays bound.
        let mut ops = Vec::new();
        let actor = r.ecs.remove_one::<HumanPhysicsActor>(e).expect("activated");
        release_human(&mut ops, &mut guids, &mut r.ecs, KEY, e, actor);
        assert_eq!(guids.entity_of(KEY), Some(e), "the record entity stays bound");
        assert!(r.ecs.get::<&mercs2_core::Transform>(e).is_err() && r.ecs.get::<&crate::spawn::HumanAnimationControllerNEW>(e).is_err(), "the visual's components went");
        assert!(r.ecs.get::<&HumanPhysicsActor>(e).is_ok(), "the actor waits for the drain");
        let n = apply_human_ops(&mut r.ecs, &mut r.game, &mut r.world, &mut ai, std::mem::take(&mut ops), &mut |_| Ok(Riding::OnFoot), &no_seat, &mut aw)
            .unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(n.removed, 1);
        assert!(r.ecs.contains(e) && r.ecs.get::<&HumanPhysicsActor>(e).is_err(), "the drain took the actor and kept the entity");
        assert!(r.world.world_phantoms().is_empty() && r.game.links.owner_links(KEY).is_empty(), "the phantom {first} went");
        assert_eq!(*r.ecs.get::<&RuntimeInventory>(e).unwrap(), locked);

        // Awake again: the visual and the activation land on the same handle, the record unchanged.
        let built = visual(&mut r.ecs, KEY);
        assert_eq!(join_bound(&guids, &mut r.ecs, KEY, built), Ok(e));
        apply_human_ops(&mut r.ecs, &mut r.game, &mut r.world, &mut ai, vec![activate(e, KEY)], &mut |_| Ok(Riding::OnFoot), &no_seat, &mut aw)
            .unwrap_or_else(|err| panic!("{err}"));
        assert!(r.ecs.get::<&HumanPhysicsActor>(e).is_ok() && r.ecs.get::<&mercs2_core::Transform>(e).is_ok());
        assert_eq!(r.game.links.owner_links(KEY).len(), links);
        assert_eq!(*r.ecs.get::<&RuntimeInventory>(e).unwrap(), locked);

        // A wake before the drain: the old actor goes first, the new activation follows on the same handle.
        let actor = r.ecs.remove_one::<HumanPhysicsActor>(e).expect("activated");
        release_human(&mut ops, &mut guids, &mut r.ecs, KEY, e, actor);
        let built = visual(&mut r.ecs, KEY);
        assert_eq!(join_bound(&guids, &mut r.ecs, KEY, built), Ok(e));
        ops.push(activate(e, KEY));
        let n = apply_human_ops(&mut r.ecs, &mut r.game, &mut r.world, &mut ai, std::mem::take(&mut ops), &mut |_| Ok(Riding::OnFoot), &no_seat, &mut aw)
            .unwrap_or_else(|err| panic!("{err}"));
        assert_eq!((n.removed, n.activated), (1, 1));
        let new = r.ecs.get::<&HumanPhysicsActor>(e).expect("the new activation").phantom();
        assert_eq!(r.world.world_phantoms(), [new], "only the new actor's phantom is in the world");
        assert!(r.ecs.get::<&mercs2_core::Transform>(e).is_ok());
        assert_eq!(r.game.links.owner_links(KEY).len(), links);
        assert_eq!(*r.ecs.get::<&RuntimeInventory>(e).unwrap(), locked);

        // Hibernated, woken and hibernated again before the drain: the second wake's activation is dropped, the
        // one removal stays queued, and the drain leaves the record entity bound without an actor.
        let actor = r.ecs.remove_one::<HumanPhysicsActor>(e).expect("activated");
        release_human(&mut ops, &mut guids, &mut r.ecs, KEY, e, actor);
        let built = visual(&mut r.ecs, KEY);
        assert_eq!(join_bound(&guids, &mut r.ecs, KEY, built), Ok(e));
        ops.push(activate(e, KEY));
        let actor = r.ecs.remove_one::<HumanPhysicsActor>(e).expect("the old actor still waits");
        release_human(&mut ops, &mut guids, &mut r.ecs, KEY, e, actor);
        assert_eq!(ops.len(), 1, "one removal, no activation");
        let n = apply_human_ops(&mut r.ecs, &mut r.game, &mut r.world, &mut ai, std::mem::take(&mut ops), &mut |_| Ok(Riding::OnFoot), &no_seat, &mut aw)
            .unwrap_or_else(|err| panic!("{err}"));
        assert_eq!((n.removed, n.activated), (1, 0));
        assert!(r.ecs.contains(e) && r.ecs.get::<&HumanPhysicsActor>(e).is_err() && guids.entity_of(KEY) == Some(e));
        assert!(r.world.world_phantoms().is_empty() && r.game.links.owner_links(KEY).is_empty());
        assert_eq!(*r.ecs.get::<&RuntimeInventory>(e).unwrap(), locked);

        // Destroyed between the hibernate and the drain (`StreamingWorld::destroy`, its key unbound): the
        // records go at once, and the drain still removes the actor and despawns the entity.
        let built = visual(&mut r.ecs, KEY);
        assert_eq!(join_bound(&guids, &mut r.ecs, KEY, built), Ok(e));
        apply_human_ops(&mut r.ecs, &mut r.game, &mut r.world, &mut ai, vec![activate(e, KEY)], &mut |_| Ok(Riding::OnFoot), &no_seat, &mut aw)
            .unwrap_or_else(|err| panic!("{err}"));
        let actor = r.ecs.remove_one::<HumanPhysicsActor>(e).expect("activated");
        release_human(&mut ops, &mut guids, &mut r.ecs, KEY, e, actor);
        guids.remove(KEY);
        crate::game_world::release_destroyed(&mut r.ecs, e);
        assert!(r.ecs.get::<&RuntimeInventory>(e).is_err() && r.ecs.get::<&HumanPhysicsActor>(e).is_ok(), "the records went, the actor waits");
        apply_human_ops(&mut r.ecs, &mut r.game, &mut r.world, &mut ai, std::mem::take(&mut ops), &mut |_| Ok(Riding::OnFoot), &no_seat, &mut aw)
            .unwrap_or_else(|err| panic!("{err}"));
        assert!(!r.ecs.contains(e));
        assert!(r.world.world_phantoms().is_empty() && r.game.links.owner_links(KEY).is_empty(), "the actor left the Havok world");

        // A human without records: unbound at the hibernate, despawned by the drain.
        const BARE: u32 = 0x4004_B471;
        let bare = visual(&mut r.ecs, BARE);
        guids.bind(BARE, bare);
        apply_human_ops(&mut r.ecs, &mut r.game, &mut r.world, &mut ai, vec![activate(bare, BARE)], &mut |_| Ok(Riding::OnFoot), &no_seat, &mut aw)
            .unwrap_or_else(|err| panic!("{err}"));
        let actor = r.ecs.remove_one::<HumanPhysicsActor>(bare).expect("activated");
        release_human(&mut ops, &mut guids, &mut r.ecs, BARE, bare, actor);
        assert_eq!(guids.entity_of(BARE), None);
        apply_human_ops(&mut r.ecs, &mut r.game, &mut r.world, &mut ai, std::mem::take(&mut ops), &mut |_| Ok(Riding::OnFoot), &no_seat, &mut aw)
            .unwrap_or_else(|err| panic!("{err}"));
        assert!(!r.ecs.contains(bare));
    }

    /// The seat rule (`bIsRiderVulnerable`, bit 8 of SeatParameters): a human made in a seat without
    /// it (the opening boat's driver seat `0x8000A01D`, word 0x1021) has its phantom out of the world
    /// with three references (the new-game capture: phantom `+0x08` = 0, no cached agents) and is
    /// seated; a seat template without the record leaves the physics on (`0x66A381`). Exit turns it
    /// on, entry into a seat without the bit turns it off, a move between seats (`Vehicle.Enter` from a
    /// seat: the exit, then the entry, `0x539FF0`) follows the new seat (into the 4-seat car's driver seat
    /// `0x800063DC`, word 0x1521, the mid-mission capture's seated hero, whose phantom is in the world),
    /// and between two seats without the bit the phantom goes in and out again; a seat change without
    /// SeatParameters is an error. On foot, the proxy follows the entity; the destruction takes the
    /// phantom out and deletes it.
    #[test]
    fn a_seat_without_rider_vulnerable_keeps_the_phantom_out() {
        use crate::locomotion::{activate_human, change_seat, follow_humans, remove_human, Riding};
        use mercs2_formats::seat_link::SeatFlags;
        use mercs2_physics::hkp::character::HumanPhysicsActor;
        let driver = SeatFlags { driver: true, gunner: false, cargo: false, player_usable: true, rider_vulnerable: false, word: 0x1001 };
        let car = SeatFlags { rider_vulnerable: true, word: 0x1101, ..driver };
        let mut r = Rig::default();
        let floor = r.unit(5, vec![fixed_block(Vec3::new(-5.0, -1.0, -5.0), Vec3::new(5.0, 0.2, 5.0))], ORIGIN)[0];
        r.game.flush(&mut r.world);
        let e = r.ecs.spawn((mercs2_core::Transform::from_translation(Vec3::ZERO),));
        activate_human(&mut r.ecs, &mut r.game, &mut r.world, e, 0x4000_4E98, &mattias(), Vec3::ZERO, Riding::Seated(Some(driver))).unwrap_or_else(|e| panic!("{e}"));
        let p = r.ecs.get::<&HumanPhysicsActor>(e).expect("activated").phantom();
        let state = |r: &Rig| {
            let actor = r.ecs.get::<&HumanPhysicsActor>(e).expect("activated");
            let ph = r.world.phantom(p);
            let on = r.game.links.get_handle(BroadphaseHandle::Phantom(p)).expect("the phantom's link").physics_on;
            (actor.seated, ph.in_world(), on, ph.references(), ph.collision_details().len())
        };
        assert_eq!(state(&r), (true, false, false, 3, 0));
        assert!(r.world.world_phantoms().is_empty());
        change_seat(&mut r.ecs, &mut r.game, &mut r.world, e, Riding::Seated(Some(driver)), Riding::OnFoot).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(state(&r), (false, true, true, 4, 1));
        change_seat(&mut r.ecs, &mut r.game, &mut r.world, e, Riding::OnFoot, Riding::Seated(Some(car))).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(state(&r), (true, true, true, 4, 1), "a vulnerable seat keeps the physics");
        change_seat(&mut r.ecs, &mut r.game, &mut r.world, e, Riding::Seated(Some(car)), Riding::Seated(Some(driver))).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(state(&r), (true, false, false, 3, 0));
        change_seat(&mut r.ecs, &mut r.game, &mut r.world, e, Riding::Seated(Some(driver)), Riding::Seated(Some(driver))).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(state(&r), (true, false, false, 3, 0), "out of one shut seat into another: the exit's add, the entry's remove");
        change_seat(&mut r.ecs, &mut r.game, &mut r.world, e, Riding::OnFoot, Riding::Seated(Some(driver))).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(state(&r), (true, false, false, 3, 0), "seated again in the seat it holds: no exit");
        change_seat(&mut r.ecs, &mut r.game, &mut r.world, e, Riding::Seated(Some(driver)), Riding::Seated(Some(car))).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(state(&r), (true, true, true, 4, 1));
        let refused = change_seat(&mut r.ecs, &mut r.game, &mut r.world, e, Riding::Seated(Some(car)), Riding::Seated(None)).unwrap_err();
        assert!(refused.contains("no SeatParameters"), "{refused}");
        change_seat(&mut r.ecs, &mut r.game, &mut r.world, e, Riding::Seated(Some(car)), Riding::OnFoot).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(state(&r), (false, true, true, 4, 1));
        // On foot, the proxy is where the entity is, keepDistance above its feet; off the floor the
        // phantom's cached agent goes with the pair.
        r.ecs.get::<&mut mercs2_core::Transform>(e).expect("spawned with one").translation = Vec3::new(1.0, 0.0, 2.0);
        follow_humans(&r.ecs, &mut r.game, &mut r.world);
        assert_eq!(r.world.phantom(p).motion.translation, [1.0, f32::from_bits(0x3D4C_CCCD), 2.0, 0.0]);
        assert_eq!(r.world.phantom(p).collision_details().iter().map(|d| d.collidable).collect::<Vec<_>>(), [BroadphaseHandle::Entity(floor)]);
        r.ecs.get::<&mut mercs2_core::Transform>(e).expect("spawned with one").translation = Vec3::new(1.0, 100.0, 2.0);
        follow_humans(&r.ecs, &mut r.game, &mut r.world);
        assert_eq!(state(&r), (false, true, true, 4, 0));
        remove_human(&mut r.ecs, &mut r.game, &mut r.world, e).unwrap_or_else(|e| panic!("{e}"));
        assert!(r.world.world_phantoms().is_empty() && r.game.links.get_handle(BroadphaseHandle::Phantom(p)).is_none());
        assert!(r.ecs.get::<&HumanPhysicsActor>(e).is_err());
        assert!(remove_human(&mut r.ecs, &mut r.game, &mut r.world, e).unwrap_err().contains("no physics actor"));
        // Without a SeatParameters record the physics goes on.
        let other = r.ecs.spawn(());
        activate_human(&mut r.ecs, &mut r.game, &mut r.world, other, 7, &mattias(), Vec3::ZERO, Riding::Seated(None)).unwrap_or_else(|e| panic!("{e}"));
        let q = r.ecs.get::<&HumanPhysicsActor>(other).expect("activated").phantom();
        assert!(r.world.phantom(q).in_world() && r.ecs.get::<&HumanPhysicsActor>(other).expect("activated").seated);
    }

    /// The link solve's push (`0x4FCBBA` → `0x430540` → `0x41DE30` → `0x8E7800`) on the mid-mission
    /// capture's seated hero (the 4-seat car's driver seat, rider vulnerable, so its physics is on:
    /// actor `0x1F2B0800` `+0x130` = 1): its RuntimeSceneObject record `0x21176788` (position words
    /// `0x4512D6A7`, `0xC207B3F6`, `0x44BA9E42`; quaternion words `0xBC6A802B`, `0xBECE25EB`,
    /// `0x3D27F079`, `0x3F6A1194`) gives the motion state of its phantom `0x1EB5A400`
    /// (`+0xA0`..`+0xDC`) bit for bit. Its SceneObject row `0x20D8BB54` holds the i16s of that
    /// quaternion, read back 2 ulps off in x, from which word 9 comes out `0xBBE03DFC`: the phantom
    /// takes the solve's float transform, not the row. Through the rows of a GuidMap: a row 0.005 m on
    /// (within 0.01) moves nothing, one 0.02 m on moves it; a human on foot, or seated with its
    /// physics off (a boat driver, rider not vulnerable), is not pushed.
    #[test]
    fn a_seated_heros_phantom_takes_the_link_solves_transform() {
        use crate::locomotion::{activate_human, seated_humans_follow_rows, Riding};
        use mercs2_formats::seat_link::SeatFlags;
        use mercs2_physics::hkp::character::HumanPhysicsActor;
        let car = SeatFlags { driver: true, gunner: false, cargo: false, player_usable: true, rider_vulnerable: true, word: 0x1101 };
        let mut r = Rig::default();
        let e = r.ecs.spawn((mercs2_core::Transform::from_translation(Vec3::ZERO),));
        activate_human(&mut r.ecs, &mut r.game, &mut r.world, e, 0x4000_5398, &mattias(), Vec3::ZERO, Riding::Seated(Some(car))).unwrap_or_else(|e| panic!("{e}"));
        let p = r.ecs.get::<&HumanPhysicsActor>(e).expect("activated").phantom();
        assert!(r.world.phantom(p).in_world() && r.game.phantom_physics_is_on(p).unwrap_or_else(|e| panic!("{e}")));
        let pos = [0x4512_D6A7u32, 0xC207_B3F6, 0x44BA_9E42].map(f32::from_bits);
        let quat = [0xBC6A_802Bu32, 0xBECE_25EB, 0x3D27_F079, 0x3F6A_1194].map(f32::from_bits);
        let want: [u32; 16] = [
            0x3F2C_2323, 0x3DB1_2813, 0x3F3C_2FE6, 0, 0xBD81_F29B, 0x3F7F_08CF, 0xBD72_7102, 0, 0xBF3C_C9BC, 0xBBE0_3E04, 0x3F2C_E4A0, 0, 0x4512_D6A7, 0xC207_B3F6,
            0x44BA_9E42, 0x3F80_0000,
        ];
        let mut guids = mercs2_core::GuidMap::new();
        guids.bind(0x4000_5398, e);
        let row = |pos: [f32; 3]| mercs2_core::SceneRow { pos, quat, template: 0, state: 2 };
        guids.set_scene(0x4000_5398, row(pos));
        seated_humans_follow_rows(&r.ecs, &guids, &mut r.game, &mut r.world).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(r.world.phantom(p).motion.transform().map(f32::to_bits), want);
        // The row's i16s read back (0x434F80) are 2 ulps off in x: word 9 would differ.
        assert_eq!(mercs2_core::hibernation::scene_object_quat(quat), [-458, -12884, 1312, 29258]);
        guids.set_scene(0x4000_5398, row([pos[0] + 0.005, pos[1], pos[2]]));
        seated_humans_follow_rows(&r.ecs, &guids, &mut r.game, &mut r.world).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(r.world.phantom(p).motion.transform().map(f32::to_bits), want, "within 0.01 the phantom stays");
        guids.set_scene(0x4000_5398, row([pos[0] + 0.02, pos[1], pos[2]]));
        seated_humans_follow_rows(&r.ecs, &guids, &mut r.game, &mut r.world).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(r.world.phantom(p).motion.translation, [pos[0] + 0.02, pos[1], pos[2], 1.0]);
        // On foot the row is not pushed; a seated human without a row is an error.
        r.ecs.get::<&mut HumanPhysicsActor>(e).expect("activated").seated = false;
        guids.set_scene(0x4000_5398, row([0.0; 3]));
        seated_humans_follow_rows(&r.ecs, &guids, &mut r.game, &mut r.world).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(r.world.phantom(p).motion.translation, [pos[0] + 0.02, pos[1], pos[2], 1.0]);
        r.ecs.get::<&mut HumanPhysicsActor>(e).expect("activated").seated = true;
        let err = seated_humans_follow_rows(&r.ecs, &mercs2_core::GuidMap::new(), &mut r.game, &mut r.world).unwrap_err();
        assert!(err.contains("no entity key"), "{err}");
        // A seated human whose physics is off keeps its phantom where it was.
        let boat = SeatFlags { rider_vulnerable: false, word: 0x1001, ..car };
        let b = r.ecs.spawn((mercs2_core::Transform::from_translation(Vec3::ZERO),));
        activate_human(&mut r.ecs, &mut r.game, &mut r.world, b, 0x4000_4E98, &mattias(), Vec3::ZERO, Riding::Seated(Some(boat))).unwrap_or_else(|e| panic!("{e}"));
        let q = r.ecs.get::<&HumanPhysicsActor>(b).expect("activated").phantom();
        assert!(!r.game.phantom_physics_is_on(q).unwrap_or_else(|e| panic!("{e}")));
        let before = r.world.phantom(q).motion.transform().map(f32::to_bits);
        guids.bind(0x4000_4E98, b);
        guids.set_scene(0x4000_4E98, row(pos));
        guids.set_scene(0x4000_5398, row(pos));
        seated_humans_follow_rows(&r.ecs, &guids, &mut r.game, &mut r.world).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(r.world.phantom(q).motion.transform().map(f32::to_bits), before);
        assert_eq!(r.world.phantom(p).motion.transform().map(f32::to_bits), want);
    }

    /// The physics listener (`0x434EA0` → `0x434F80` → `0x430540` → `0x41DE30` → `0x8E7800`) on a
    /// human on foot: a SetTransform of its key with the mid-mission seated hero's row (position words
    /// `0x4512D6A7`, `0xC207B3F6`, `0x44BA9E42`, i16 quaternion (−458, −12884, 1312, 29258)) gives its
    /// phantom that record's motion state but word 9, which the i16s read back give as `0xBBE03DFC`;
    /// the writes are taken in order (the second, 0.005 m on, is within 0.01 of the first and moves
    /// nothing; the third, 0.02 m on, moves it); the actor's own commit, a key without an entity and
    /// an entity without an actor are not pushed; the drain empties the queue.
    #[test]
    fn a_humans_phantom_takes_every_set_transform_of_its_key() {
        use crate::locomotion::{activate_human, humans_take_row_writes, Riding};
        use mercs2_physics::hkp::character::HumanPhysicsActor;
        let mut r = Rig::default();
        let e = r.ecs.spawn((mercs2_core::Transform::from_translation(Vec3::ZERO),));
        activate_human(&mut r.ecs, &mut r.game, &mut r.world, e, 0x4000_5398, &mattias(), Vec3::ZERO, Riding::OnFoot).unwrap_or_else(|e| panic!("{e}"));
        let p = r.ecs.get::<&HumanPhysicsActor>(e).expect("activated").phantom();
        let pos = [0x4512_D6A7u32, 0xC207_B3F6, 0x44BA_9E42].map(f32::from_bits);
        let i16s: [i16; 4] = [-458, -12884, 1312, 29258];
        // A float quaternion each of whose components truncates to its i16.
        let quat = i16s.map(|v| (f32::from(v) + 0.5 * f32::from(v.signum())) / 32000.0);
        assert_eq!(mercs2_core::hibernation::scene_object_quat(quat), i16s);
        let mut want: [u32; 16] = [
            0x3F2C_2323, 0x3DB1_2813, 0x3F3C_2FE6, 0, 0xBD81_F29B, 0x3F7F_08CF, 0xBD72_7102, 0, 0xBF3C_C9BC, 0xBBE0_3E04, 0x3F2C_E4A0, 0, 0x4512_D6A7, 0xC207_B3F6,
            0x44BA_9E42, 0x3F80_0000,
        ];
        want[9] = 0xBBE0_3DFC;
        let mut guids = mercs2_core::GuidMap::new();
        guids.bind(0x4000_5398, e);
        guids.set_scene(0x4000_5398, mercs2_core::SceneRow { pos: [0.0; 3], quat: [0.0, 0.0, 0.0, 1.0], template: 0, state: 2 });
        assert!(guids.set_transform(0x4000_5398, pos, quat));
        assert!(guids.set_transform(0x4000_5398, [pos[0] + 0.005, pos[1], pos[2]], quat));
        humans_take_row_writes(&r.ecs, &mut guids, &mut r.game, &mut r.world);
        assert_eq!(r.world.phantom(p).motion.transform().map(f32::to_bits), want);
        assert!(guids.take_transform_writes().is_empty(), "the drain takes every write");
        assert!(guids.set_transform(0x4000_5398, [pos[0] + 0.02, pos[1], pos[2]], quat));
        humans_take_row_writes(&r.ecs, &mut guids, &mut r.game, &mut r.world);
        assert_eq!(r.world.phantom(p).motion.translation, [pos[0] + 0.02, pos[1], pos[2], 1.0]);
        // The actor's own commit is not heard.
        assert!(guids.set_transform_skipping_physics(0x4000_5398, [0.0; 3], quat));
        humans_take_row_writes(&r.ecs, &mut guids, &mut r.game, &mut r.world);
        assert_eq!(r.world.phantom(p).motion.translation, [pos[0] + 0.02, pos[1], pos[2], 1.0]);
        // A key without an entity, and an entity without an actor, take nothing.
        let other = r.ecs.spawn((mercs2_core::Transform::from_translation(Vec3::ZERO),));
        guids.bind(0x0000_0007, other);
        for key in [0x0000_0007, 0x0000_0008] {
            guids.set_scene(key, mercs2_core::SceneRow { pos: [0.0; 3], quat: [0.0, 0.0, 0.0, 1.0], template: 0, state: 2 });
            assert!(guids.set_transform(key, pos, quat));
        }
        let before = r.world.phantom(p).motion.transform().map(f32::to_bits);
        humans_take_row_writes(&r.ecs, &mut guids, &mut r.game, &mut r.world);
        assert_eq!(r.world.phantom(p).motion.transform().map(f32::to_bits), before);
        assert!(guids.take_transform_writes().is_empty());
    }

    /// The on-foot actor's write-back (`0x432CD0`, [`crate::locomotion::humans_commit_rows`]) in the
    /// frame's order: the move (the entity's `Transform`), the proxy's follow, the write-back, the
    /// physics listener's drain before the step, then Lua and the drain after it. After each frame an
    /// on-foot human's SceneObject row is its `Transform` bit for bit, and the commit is not heard.
    /// Lua `Object.SetYaw` (`0x5CD6A0`) and `Object.SetPosition` (`0x5CCE00`) build their SetTransform
    /// on that row, so by the frame's end, before the next move, the phantom has the moved position
    /// and the turned rotation, as a lone SetTransform of that transform gives it. Without the
    /// write-back the row is the spawn's, and the same SetYaw puts the phantom back there.
    #[test]
    fn an_on_foot_humans_row_is_its_transform_after_each_frame() {
        use crate::locomotion::{activate_human, follow_humans, humans_commit_rows, humans_take_row_writes, Riding};
        use mercs2_physics::hkp::character::HumanPhysicsActor;
        use std::{cell::RefCell, rc::Rc};
        const KEY: u32 = 0x4000_5398;
        let host = Rc::new(RefCell::new(crate::script_host::GameScriptHost::new("vz")));
        let ecs = Rc::new(RefCell::new(World::new()));
        host.borrow_mut().attach_world(ecs.clone());
        let sh = crate::script::ScriptHost::bare().unwrap_or_else(|e| panic!("{e}"));
        sh.register_engine(host.clone()).unwrap_or_else(|e| panic!("{e}"));
        sh.lua().globals().set("__hero", mercs2_script::Guid(u64::from(KEY))).unwrap_or_else(|e| panic!("{e}"));
        let guids = host.borrow().guids();
        let (mut world, mut game) = (HavokWorld::default(), HavokGame::default());
        let spawn = Vec3::new(10.0, 2.0, -4.0);
        let e = ecs.borrow_mut().spawn((mercs2_core::Transform::from_translation(spawn),));
        guids.borrow_mut().set_scene(KEY, mercs2_core::SceneRow { pos: spawn.to_array(), quat: [0.0, 0.0, 0.0, 1.0], template: 0, state: 2 });
        guids.borrow_mut().bind(KEY, e);
        activate_human(&mut ecs.borrow_mut(), &mut game, &mut world, e, KEY, &mattias(), spawn, Riding::OnFoot).unwrap_or_else(|e| panic!("{e}"));
        let p = ecs.borrow().get::<&HumanPhysicsActor>(e).expect("activated").phantom();
        // One frame: the controller's result `to`, the follow, the write-back when `commit`, the drain
        // before the step, `lua`, the drain after the scripts.
        let mut frame = |to: (Vec3, Quat), commit: bool, lua: &str| {
            {
                let w = ecs.borrow();
                let mut t = w.get::<&mut mercs2_core::Transform>(e).expect("spawned with one");
                (t.translation, t.rotation) = to;
            }
            follow_humans(&ecs.borrow(), &mut game, &mut world);
            if commit {
                humans_commit_rows(&ecs.borrow(), &mut guids.borrow_mut()).unwrap_or_else(|e| panic!("{e}"));
                assert!(guids.borrow_mut().take_transform_writes().is_empty(), "the actor's commit is not heard");
            }
            humans_take_row_writes(&ecs.borrow(), &mut guids.borrow_mut(), &mut game, &mut world);
            if !lua.is_empty() {
                sh.exec(lua, "@frame").unwrap_or_else(|e| panic!("{e}"));
            }
            humans_take_row_writes(&ecs.borrow(), &mut guids.borrow_mut(), &mut game, &mut world);
            assert!(guids.borrow_mut().take_transform_writes().is_empty(), "the frame ends with the queue drained");
            let t = *ecs.borrow().get::<&mercs2_core::Transform>(e).expect("spawned with one");
            let row = *guids.borrow().scene(KEY).expect("the hero's row");
            let same = row.pos.map(f32::to_bits) == t.translation.to_array().map(f32::to_bits) && row.quat.map(f32::to_bits) == t.rotation.to_array().map(f32::to_bits);
            (same, row, world.phantom(p).motion.transform().map(f32::to_bits))
        };
        // The phantom motion a lone SetTransform of (pos, quat) gives a fresh human's phantom: the
        // listener's push of the row as stored, its quaternion's i16s read back (`0x434F80`).
        let lone = |pos: Vec3, quat: Quat| {
            let mut r = Rig::default();
            let h = r.ecs.spawn((mercs2_core::Transform::from_translation(Vec3::ZERO),));
            activate_human(&mut r.ecs, &mut r.game, &mut r.world, h, 7, &mattias(), Vec3::ZERO, Riding::OnFoot).unwrap_or_else(|e| panic!("{e}"));
            let a = r.ecs.get::<&HumanPhysicsActor>(h).expect("activated");
            let read_back = mercs2_core::hibernation::scene_object_rotation(mercs2_core::hibernation::scene_object_quat(quat.to_array()));
            r.game.transform_human(&mut r.world, &a, pos.to_array(), read_back);
            r.world.phantom(a.phantom()).motion.transform().map(f32::to_bits)
        };
        let yaw90 = Quat::from_rotation_y(90.0f32.to_radians());
        // Without the write-back: SetYaw builds on the spawn row, and the phantom goes back there.
        let (same, row, motion) = frame((Vec3::new(13.0, 2.0, -1.0), Quat::IDENTITY), false, "Object.SetYaw(__hero, 90)");
        assert!(!same && row.pos == spawn.to_array(), "{row:?}");
        assert_eq!(motion, lone(spawn, yaw90), "the stale row's SetYaw snaps the phantom to the spawn");
        // With it, after each frame the row is the Transform.
        let turned = Quat::from_rotation_y(0.7);
        assert!(frame((Vec3::new(16.0, 2.5, 1.0), turned), true, "").0);
        let (same, row, motion) = frame((Vec3::new(19.0, 3.0, 4.0), turned), true, "Object.SetYaw(__hero, 90)");
        assert!(same && row.quat == yaw90.to_array(), "{row:?}");
        assert_eq!(motion, lone(Vec3::new(19.0, 3.0, 4.0), yaw90), "SetYaw turns the phantom where the hero is");
        let other = Quat::from_rotation_y(-1.1);
        let (same, row, motion) = frame((Vec3::new(22.0, 3.0, 6.0), other), true, "Object.SetPosition(__hero, 30, 4, 9)");
        assert!(same && row.quat == other.to_array(), "{row:?}");
        assert_eq!(motion, lone(Vec3::new(30.0, 4.0, 9.0), other), "SetPosition keeps the hero's rotation");
        // A key without a row gets one from SetTransform's default record (`0x6658C0`): template 0,
        // activation state 0.
        let (k2, at) = (0x4000_5399, Vec3::new(1.0, 2.0, 3.0));
        let b = ecs.borrow_mut().spawn((mercs2_core::Transform::from_translation(at),));
        guids.borrow_mut().bind(k2, b);
        activate_human(&mut ecs.borrow_mut(), &mut game, &mut world, b, k2, &mattias(), at, Riding::OnFoot).unwrap_or_else(|e| panic!("{e}"));
        humans_commit_rows(&ecs.borrow(), &mut guids.borrow_mut()).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(guids.borrow().scene(k2).copied(), Some(mercs2_core::SceneRow { pos: at.to_array(), quat: [0.0, 0.0, 0.0, 1.0], template: 0, state: 0 }));
        assert!(guids.borrow_mut().take_transform_writes().is_empty(), "the insert is not heard either");
        // An on-foot human whose entity has no key is an error.
        let c = ecs.borrow_mut().spawn((mercs2_core::Transform::from_translation(at),));
        activate_human(&mut ecs.borrow_mut(), &mut game, &mut world, c, 0x4000_539A, &mattias(), at, Riding::OnFoot).unwrap_or_else(|e| panic!("{e}"));
        let err = humans_commit_rows(&ecs.borrow(), &mut guids.borrow_mut()).unwrap_err();
        assert!(err.contains("no entity key"), "{err}");
    }

    /// The link's entity-added callback (`0x41C190`): a body added asleep is woken when the square
    /// of its linear or of its angular velocity is above 0.1, and not at 0.0961, at rest or by a NaN;
    /// the woken body's island is marked and on the dirty list, and the next stepBegin moves it to the
    /// active array. No retail gate for the callback's course; the captures' never-woken bodies all
    /// have zero velocities (`n9/game/gate_activation.py` G2).
    #[test]
    fn the_link_wakes_an_added_body_that_moves() {
        let mut r = Rig::default();
        let at = |k: usize| Vec3::new(5.0 * k as f32, 0.0, 0.0);
        let still = r.unit(0, vec![cube(at(0), Vec3::ZERO)], ORIGIN)[0];
        let slow = r.unit(1, vec![cube(at(1), Vec3::new(0.31, 0.0, 0.0))], ORIGIN)[0];
        let fast = r.unit(2, vec![cube(at(2), Vec3::new(0.32, 0.0, 0.0))], ORIGIN)[0];
        let spinning = r.unit(3, vec![cube_turned(at(3), Quat::IDENTITY, Vec3::ZERO, Vec3::new(0.0, 0.32, 0.0))], ORIGIN)[0];
        let nan = r.unit(4, vec![cube(at(4), Vec3::new(f32::NAN, 0.0, 0.0))], ORIGIN)[0];
        r.game.flush(&mut r.world);
        let marked = |r: &Rig, e: usize| r.world.island(r.island_of(e)).is_marked_active();
        assert_eq!([still, slow, fast, spinning, nan].map(|e| marked(&r, e)), [false, false, true, true, false]);
        assert!(r.world.active_islands().is_empty(), "a woken island moves at the next stepBegin");
        assert_eq!(r.world.dirty_islands(), [Some(r.island_of(fast)), Some(r.island_of(spinning))]);
        r.game.remove_unit(&mut r.world, 4).unwrap();
        r.step(&Dry);
        assert_eq!([still, slow, fast, spinning].map(|e| r.world.island(r.island_of(e)).is_active()), [false, false, true, true]);
        assert_eq!(r.world.motion(still).translation[1], 0.0, "a sleeping body is not stepped");
        assert!(r.world.motion(fast).translation[1] < 0.0, "a woken body falls");
    }

    /// One flush of more than six bodies puts them in one island, so one moving body among them
    /// wakes them all (`islands_followup.md` §5.3): seven cubes resting apart on a slab, one of them
    /// sliding, are one active island after the first step; the split check gives each its own island
    /// within eight steps; and each then goes to sleep by its own counters. No retail gate: no
    /// capture holds a batch island awake.
    #[test]
    fn a_moving_body_in_a_batch_wakes_the_batch_island_which_then_splits() {
        let mut r = Rig::default();
        r.unit(100, vec![slab()], ORIGIN);
        let cubes: Vec<usize> = (0..7).map(|k| r.unit(k, vec![cube(Vec3::new(5.0 * k as f32 - 15.0, 0.52, 0.0), if k == 3 { Vec3::new(0.0, 0.0, 0.5) } else { Vec3::ZERO })], ORIGIN)[0]).collect();
        r.step(&Dry);
        let batch = r.island_of(cubes[0]);
        assert_eq!(r.world.active_islands(), [batch]);
        assert_eq!(r.world.island(batch).entities, cubes);
        let mut split_at = None;
        let mut asleep_at = None;
        for n in 1..1200 {
            r.step(&Dry);
            let islands: std::collections::BTreeSet<usize> = cubes.iter().map(|&e| r.island_of(e)).collect();
            if split_at.is_none() && islands.len() == 7 {
                split_at = Some(n);
            }
            if r.world.active_islands().is_empty() {
                asleep_at = Some(n);
                break;
            }
        }
        assert!(split_at.is_some_and(|n| n <= 8), "the batch island split at step {split_at:?}");
        assert!(asleep_at.is_some(), "the cubes never slept");
        assert_eq!(r.world.inactive_islands().len(), 7);
        for &e in &cubes {
            let m = r.world.motion(e);
            assert_eq!((m.linear_velocity, m.angular_velocity), ([0.0; 4], [0.0; 4]));
            assert!((m.translation[1] - 0.5).abs() < 0.05, "entity {e} rests on the slab at {}", m.translation[1]);
        }
        assert!(r.world.motion(cubes[3]).translation[2] > 0.0, "the sliding cube moved");
    }

    /// The walker list and the owner list ([`Links::walker`], [`Links::owners`]) as the link's activation
    /// listener keeps them (`0x41C3A0` / `0x41C270`): on a slab, owner 1 holds a still cube and two sliding
    /// ones far apart (three islands), owner 2 one sliding cube. After the first step the woken bodies'
    /// links are on the walker list once each, the still cube's is not, and both owners are listed. While
    /// one of owner 1's sliding cubes sleeps and the other is still awake, owner 1 stays listed; once every
    /// body sleeps both lists are empty. A woken body taken out of the world by the physics off keeps its
    /// link on the walker list (`0x51DA80` touches neither list), its return does not list it twice, and its
    /// unit's removal takes the link and the owner off. No retail gate: the lists' order is the port's
    /// activation order (the cleanup's), which no capture's list was compared with here.
    #[test]
    fn the_activation_keeps_the_walker_and_owner_lists() {
        let mut r = Rig::default();
        r.unit(100, vec![slab()], ORIGIN);
        let at = |x: f32| Vec3::new(x, 0.52, 0.0);
        let one = r.unit(1, vec![cube(at(-20.0), Vec3::ZERO), cube(at(-10.0), Vec3::new(0.0, 0.0, 0.4)), cube(at(10.0), Vec3::new(0.0, 0.0, 3.0))], ORIGIN);
        let two = r.unit(2, vec![cube(at(20.0), Vec3::new(0.0, 0.0, 1.0))], ORIGIN)[0];
        r.step(&Dry);
        let mut walker = r.game.links.walker().to_vec();
        walker.sort_unstable();
        let mut want = vec![one[1], one[2], two];
        want.sort_unstable();
        assert_eq!(walker, want, "the woken bodies' links, once each");
        let mut owners = r.game.links.owners().to_vec();
        owners.sort_unstable();
        assert_eq!(owners, [1, 2]);
        // A body's link is listed exactly while its island is in the active array (the activation and
        // deactivation listeners run as the island moves between the arrays); its mark can already be off
        // with the deactivation pending for the next stepBegin.
        let placed = |r: &Rig, e: usize| r.world.island(r.island_of(e)).is_active();
        let mut one_awake_seen = false;
        for _ in 0..1200 {
            r.step(&Dry);
            for &e in one.iter().chain([&two]) {
                assert_eq!(r.game.links.walker().contains(&e), placed(&r, e), "entity {e}: listed exactly while its island is active");
            }
            let listed: Vec<usize> = one[1..].iter().copied().filter(|e| r.game.links.walker().contains(e)).collect();
            if listed.len() == 1 {
                one_awake_seen = true;
                assert!(r.game.links.owners().contains(&1), "owner 1 stays listed while one of its bodies is awake");
            }
            if r.world.active_islands().is_empty() {
                break;
            }
        }
        assert!(one_awake_seen, "owner 1's sliding cubes slept on different steps");
        assert!(r.world.active_islands().is_empty(), "every body slept");
        assert_eq!((r.game.links.walker(), r.game.links.owners()), (&[][..], &[][..]), "both lists empty once every body sleeps");

        // The physics off of a woken body, its return, and its unit's removal.
        r.world.motion_mut(two).set_linear_velocity([0.0, 0.0, 1.0, 0.0]);
        r.world.activate(two);
        r.step(&Dry);
        assert_eq!((r.game.links.walker(), r.game.links.owners()), (&[two][..], &[2][..]));
        r.game.physics_off(&mut r.world, two);
        assert_eq!((r.game.links.walker(), r.game.links.owners()), (&[two][..], &[2][..]), "the physics off touches neither list");
        r.game.physics_on(&mut r.world, two);
        r.step(&Dry);
        assert!(placed(&r, two), "the moving body woke on its return");
        assert_eq!((r.game.links.walker(), r.game.links.owners()), (&[two][..], &[2][..]), "listed once");
        r.game.remove_unit(&mut r.world, 2).unwrap();
        assert_eq!((r.game.links.walker(), r.game.links.owners()), (&[][..], &[][..]), "the unit's teardown takes its link and owner off");
    }

    /// An owner's bodies with their actions ([`HavokGame::insert_owner`]): the link's list holds the
    /// buoyancy action and then the gravity scaler, the link's entity-added callback adds both to the
    /// world, and the scaler makes its body fall by its scale: over ten steps in the air, a cube under
    /// a scaler of 1.5 gains 1.5 times the downward speed of a cube without one (the buoyancy action
    /// over no water applies nothing). Taken out, the unit leaves no action behind. No retail gate: the
    /// two actions have theirs in `mercs2_physics` (`buoyancy_gate_n10`).
    #[test]
    fn an_owners_actions_enter_the_world_with_its_body_and_the_scaler_scales_its_fall() {
        let mut r = Rig::default();
        let falling = Vec3::new(0.0, -1.0, 0.0);
        let plain = r.unit(1, vec![cube(Vec3::new(0.0, 50.0, 0.0), falling)], ORIGIN)[0];
        let body = cube(Vec3::new(5.0, 50.0, 0.0), falling);
        let mut action = BuoyancyAction::new();
        action.init(7, Some(&body.shape.get_aabb(&IDENTITY_TRANSFORM, 0.0)), &body.body.motion.get_inertia_local(), body.body.motion.mass(), None, Some(DYNAMIC_PROP_TYPE));
        let owner = LinkOwner { guid: 7, type_id: DYNAMIC_PROP_TYPE, flag_15: false, uncrushable: Some(false) };
        let build = UnitBuild { bodies: vec![body], groups: [0; GROUP_SLOTS], buoyancy: vec![action], gravity: vec![Some(GravityScalerAction::new(1.5))], owner, wake_on_add: false };
        r.game.insert_owner(&mut r.world, 2, build, ORIGIN).unwrap_or_else(|e| panic!("{e}"));
        let scaled = r.game.unit_bodies(2).expect("the unit is in")[0];
        let actions = r.game.links.get(scaled).expect("its link").actions.clone();
        assert_eq!(actions.len(), 2);
        assert!(actions.iter().all(|&a| !r.world.action(a).in_world()), "the actions wait for their body");
        for _ in 0..10 {
            r.step(&Dry);
        }
        assert!(actions.iter().all(|&a| r.world.action(a).in_world()));
        let gained = |e: usize| r.world.motion(e).linear_velocity().y - falling.y;
        assert!(gained(plain) < -1.0, "the plain cube fell: {}", gained(plain));
        assert!((gained(scaled) / gained(plain) - 1.5).abs() < 1e-4, "{} against {}", gained(scaled), gained(plain));
        let linked = r.game.buoyancy_of(scaled).expect("its buoyancy action");
        assert_eq!((linked.action.counter, linked.submerged), (7 + 10, 0.0));
        r.game.remove_unit(&mut r.world, 2).unwrap();
        assert_eq!(r.game.buoyancy_actions(), 0);
        assert!(r.world.entities.bodies.get(scaled).is_none());
    }

    /// A unit's entity follows its first link's body rigidly when that body moves
    /// ([`HavokGame::unit_transforms`], the entity sync `0x42FE80`): the body's place in the entity's
    /// frame is the one it was built with. A unit of fixed bodies and a unit that waits in the queue
    /// place nothing; of two moving bodies the first places the entity; a fixed first body places
    /// nothing whatever the second does.
    #[test]
    fn a_units_entity_follows_its_first_links_body() {
        let mut r = Rig::default();
        let entity = (Vec3::new(10.0, 20.0, -5.0), Quat::from_axis_angle(Vec3::new(0.2, 1.0, 0.1).normalize(), 0.9));
        let (offset, turn) = (Vec3::new(0.0, 1.5, 0.25), Quat::from_rotation_x(0.3));
        let body = cube_turned(entity.0 + entity.1 * offset, entity.1 * turn, Vec3::new(1.0, 0.0, 0.0), Vec3::ZERO);
        let e = r.unit(7, vec![body], entity)[0];
        r.unit(8, vec![slab()], ORIGIN);
        assert!(r.game.unit_transforms(&r.world).is_empty());
        r.game.flush(&mut r.world);
        let close = |a: (Vec3, Quat), b: (Vec3, Quat)| (a.0 - b.0).length() < 1e-4 && a.1.dot(b.1).abs() > 1.0 - 1e-6;
        let [(unit, p, q)] = r.game.unit_transforms(&r.world)[..] else { panic!("one unit has a moving body") };
        assert!(unit == 7 && close((p, q), entity), "{p:?} {q:?} against {entity:?}");
        for _ in 0..30 {
            r.step(&Dry);
        }
        let [(_, p, q)] = r.game.unit_transforms(&r.world)[..] else { panic!("one unit has a moving body") };
        let (bp, bq) = r.world.motion(e).transform();
        assert!(close((p + q * offset, q * turn), (bp, bq)), "the body {bp:?} {bq:?} against the entity {p:?} {q:?}");
        assert!(p.y < entity.0.y - 1.0 && p.x > entity.0.x + 0.3, "the entity fell and drifted with its body: {p:?}");
        let two = vec![cube(Vec3::new(40.0, 0.0, 0.0), Vec3::ZERO), cube(Vec3::new(43.0, 0.0, 0.0), Vec3::ZERO)];
        let first = r.unit(9, two, ORIGIN)[0];
        let behind = vec![fixed_block(Vec3::new(75.0, -1.0, -5.0), Vec3::new(85.0, 0.0, 5.0)), cube(Vec3::new(80.0, 3.0, 0.0), Vec3::ZERO)];
        r.unit(10, behind, ORIGIN);
        r.game.flush(&mut r.world);
        r.step(&Dry);
        let placed = r.game.unit_transforms(&r.world);
        assert_eq!(placed.iter().map(|t| t.0).collect::<Vec<_>>(), [7, 9], "units 7 and 9 have a moving first body; unit 10's first body is fixed");
        let (_, p, q) = placed[1];
        let (bp, bq) = r.world.motion(first).transform();
        assert!(close((p + q * Vec3::new(40.0, 0.0, 0.0), q), (bp, bq)), "unit 9's entity {p:?} {q:?} follows its first body {bp:?} {bq:?}");
    }

    /// An entity matrix turns a body the way the entity's quaternion turns its model: the cinfo's
    /// rotation (`FUN_008231D0` of the matrix) is the quaternion back, up to its sign.
    #[test]
    fn the_entity_matrix_carries_the_entitys_turn() {
        let q = Quat::from_axis_angle(Vec3::new(0.3, 1.0, -0.2).normalize(), 0.7);
        let m = entity_matrix([5.0, -2.0, 9.0], q.to_array());
        let back = Quat::from_array(matrix_to_quaternion(&m));
        assert!(back.dot(q).abs() > 1.0 - 1e-6, "{back:?} against {q:?}");
        assert_eq!(&m[12..15], &[5.0, -2.0, 9.0]);
    }

    /// A slot the class record leaves unset and a class the table does not cover are errors naming
    /// them.
    #[test]
    fn unset_classes_and_qualities_are_errors() {
        assert!(class_record(0x00BA_0000).unwrap_err().contains("0x00BA0000"));
        let rope = class_record(0x00BA_A1D8).unwrap();
        assert!(quality(rope).unwrap_err().contains("rope/hook"));
    }

    /// G-M1, the modifier installs: `gate_data/car_modifier/install_WI.tsv`, made by the notes repo's
    /// [`vehicle_bodies/gate/car_modifier.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/vehicle_bodies/gate/car_modifier.py)
    /// `install`, which runs the car's `0x449130` and the soft-contact install `0x8E1630` (with `0x8E0EC0`,
    /// `0x8E0F20`, `0x8FB190`, `0x6AF380` and the contact data's `+0x2C`) from their entries in the emulator on two
    /// contact managers of `20261021_chris-jacobs-flying-winch` (one with A dynamic and B fixed, one the other way
    /// round), in their island and out of it (the narrowphase job's counting owner), under five pre-existing chains
    /// and eight installer sequences, each row run with two stack and memory fills that agree. Every row's chain
    /// (types and factors, head first), the record's `+0x12` in an island and `0x8FB1D0` on the chain (the flags a
    /// re-add takes) are the port's ([`CarContactListener::mass_changer`],
    /// [`mercs2_physics::hkp::ConstraintAccess::soft_contact`], `add_modifier`, `chain_callback_flags`). The 24
    /// rows whose installs cut atoms off the chain (`lost`) are all out of an island (catalog #69).
    /// Controls (pinned): an out-of-island add that keeps the chain, and the car's factors the other way round.
    #[test]
    fn the_modifier_installs_are_the_exes() {
        use mercs2_physics::hkp::contact::chain_callback_flags;
        use mercs2_physics::hkp::{ConstraintAccess, ConstraintModifier};
        const PLANT: (u32, u32) = (0x3B44_9BA6, 0x4120_0000);
        let (body_a, body_b, other) = (10usize, 11usize, 12usize);
        let u = |s: &str| u32::from_str_radix(s, 16).unwrap_or_else(|e| panic!("{s:?}: {e}"));
        let parse = |s: &str| -> Vec<ConstraintModifier> {
            if s == "-" {
                return Vec::new();
            }
            s.split(',')
                .map(|a| {
                    let p: Vec<&str> = a.split(':').collect();
                    let (factor_a, factor_b) = (f32::from_bits(u(p[1])), f32::from_bits(u(p[2])));
                    match u(p[0]) {
                        0x17 => ConstraintModifier::SoftContact { factor_a, factor_b },
                        0x18 => ConstraintModifier::MassChanger { factor_a, factor_b },
                        t => panic!("atom type {t:#X}"),
                    }
                })
                .collect()
        };
        let text = |ch: &[ConstraintModifier]| -> String {
            if ch.is_empty() {
                return "-".into();
            }
            ch.iter().map(|m| format!("{:X}:{:08X}:{:08X}", m.atom_type(), m.factors().0.to_bits(), m.factors().1.to_bits())).collect::<Vec<_>>().join(",")
        };
        // (keep the chain out of an island, swap the car's sides) for the controls.
        let run = |pre: &str, island: bool, flags0: u8, seq: &str, keep: bool, swap: bool| -> (String, u8, u8) {
            let mut modifiers = parse(pre);
            let mut flags = flags0;
            for step in seq.split(',') {
                let mut c = ConstraintAccess { modifiers: &mut modifiers, callback_request_flags: &mut flags, in_island: island || keep, body_a, body_b };
                let side = |b: usize| if swap && b == body_a { body_b } else if swap && b == body_b { body_a } else { b };
                match step {
                    "car:A" => CarContactListener::mass_changer(side(body_a), &mut c),
                    "car:B" => CarContactListener::mass_changer(side(body_b), &mut c),
                    "car:X" => CarContactListener::mass_changer(other, &mut c),
                    "plant" => c.soft_contact(f32::from_bits(PLANT.0), f32::from_bits(PLANT.1)),
                    s => panic!("installer {s:?}"),
                }
            }
            let readd = chain_callback_flags(&modifiers);
            (text(&modifiers), flags, readd)
        };
        let rows: Vec<Vec<&str>> = include_str!("../gate_data/car_modifier/install_WI.tsv").lines().filter(|l| !l.starts_with('#')).skip(1).map(|l| l.split('\t').collect()).collect();
        assert_eq!(rows.len(), 160);
        let (mut keep_fail, mut swap_fail, mut lost) = (0, 0, 0);
        for r in &rows {
            let (pre, island, seq) = (r[2], r[1] == "1", r[4]);
            let flags0 = if island { u(r[3]) as u8 } else { 0 };
            let (chain, flags, readd) = run(pre, island, flags0, seq, false, false);
            assert_eq!(chain, r[5], "{r:?}: the chain");
            if island {
                assert_eq!(flags, u(r[6]) as u8, "{r:?}: the record's +0x12");
            }
            assert_eq!(readd, u(r[7]) as u8, "{r:?}: 0x8FB1D0");
            if r[8] != "0" {
                lost += 1;
                assert!(!island, "{r:?}: atoms cut off in an island");
            }
            keep_fail += usize::from(run(pre, island, flags0, seq, true, false).0 != r[5]);
            swap_fail += usize::from(run(pre, island, flags0, seq, false, true).0 != r[5]);
        }
        println!("[car-modifier] install rows {}, cut-off rows {lost}; controls: chain kept out of an island {keep_fail}, car sides swapped {swap_fail}", rows.len());
        assert_eq!((lost, keep_fail, swap_fail), (24, 24, 38), "the pinned counts");
    }

    /// One row's reads as the exe made them (`car_driver.py`'s `s`, `p`, `r` items), answered to [`car_driver`] in
    /// order: a request out of that order, or a rider the exe did not read, is a mismatch. `control` alters what
    /// the relations answer (a negative control).
    struct DriverReplay<'a> {
        reads: Vec<&'a str>,
        at: usize,
        rider: Option<&'a str>,
        control: DriverControl,
        bad: Option<String>,
    }

    #[derive(Clone, Copy, PartialEq)]
    enum DriverControl {
        None,
        /// `SeatParameters` bit 1 (`bIsGunnerSeat`) tested in place of bit 0.
        GunnerBit,
        /// The `RiderLink` record's word 0 not tested.
        StateIgnored,
        /// No `RiderLink` rows.
        NoRiderLinks,
    }

    impl<'a> DriverReplay<'a> {
        fn new(reads: &'a str, control: DriverControl) -> DriverReplay<'a> {
            DriverReplay { reads: reads.split(' ').filter(|r| !r.is_empty()).collect(), at: 0, rider: None, control, bad: None }
        }

        fn take(&mut self, kind: char) -> Option<&'a str> {
            match self.reads.get(self.at) {
                Some(r) if r.starts_with(kind) && self.bad.is_none() => {
                    self.at += 1;
                    Some(&r[1..])
                }
                other => {
                    self.bad.get_or_insert(format!("read {} asked for {kind}, the exe's was {other:?}", self.at));
                    None
                }
            }
        }
    }

    impl CarSeatLinks for DriverReplay<'_> {
        fn seat(&mut self, _vehicle: u32, _k: usize) -> Option<u32> {
            if self.at == self.reads.len() {
                return None;
            }
            self.take('s').map(|s| u32::from_str_radix(s, 16).unwrap())
        }

        fn seat_parameters(&mut self, _seat: u32) -> Option<u32> {
            let w = self.take('p').filter(|&p| p != "-").map(|p| u32::from_str_radix(p, 16).unwrap())?;
            Some(if self.control == DriverControl::GunnerBit { w >> 1 } else { w })
        }

        fn rider_state(&mut self, _seat: u32) -> Option<u32> {
            let r = self.take('r').filter(|&r| r != "-")?;
            let (state, rider) = r.split_once(',').unwrap();
            self.rider = Some(rider);
            match self.control {
                DriverControl::NoRiderLinks => None,
                DriverControl::StateIgnored => Some(0),
                _ => Some(u32::from_str_radix(state, 16).unwrap()),
            }
        }

        fn rider(&mut self, _seat: u32) -> u32 {
            match self.rider.take() {
                Some(r) if r != "-" => u32::from_str_radix(r, 16).unwrap(),
                other => {
                    self.bad.get_or_insert(format!("a rider the exe did not read ({other:?})"));
                    0
                }
            }
        }

        fn seat_rider(&mut self, _seat: u32, k: usize) -> Option<u32> {
            self.bad.get_or_insert(format!("0x5362E0 walks no RiderLink rows (row {k} asked for)"));
            None
        }

        fn player_character(&mut self, object: u32) -> bool {
            self.bad.get_or_insert(format!("0x5362E0 makes no player test (0x{object:08X} asked for)"));
            false
        }
    }

    /// One row's reads as the exe's `0x433430` made them (`car_link_event.py`'s `c`, `p`, `r` items; its `s` item is
    /// the answer), answered to [`car_link_event`] in order: a request out of that order is a mismatch. `control`
    /// alters the answers or the port's rule (a negative control).
    struct LinkReplay<'a> {
        reads: Vec<&'a str>,
        at: usize,
        control: LinkControl,
        bad: Option<String>,
    }

    #[derive(Clone, Copy, PartialEq)]
    enum LinkControl {
        None,
        /// `SeatParameters` bit 1 (`bIsGunnerSeat`) answered as bit 0.
        GunnerBit,
        /// The event's object taken as a player's character without the test.
        ObjectUntested,
    }

    impl<'a> LinkReplay<'a> {
        fn take(&mut self, kind: char) -> Option<&'a str> {
            match self.reads.get(self.at) {
                Some(r) if r.starts_with(kind) && self.bad.is_none() => {
                    self.at += 1;
                    Some(&r[1..])
                }
                other => {
                    self.bad.get_or_insert(format!("read {} asked for {kind}, the exe's was {other:?}", self.at));
                    None
                }
            }
        }
    }

    impl CarSeatLinks for LinkReplay<'_> {
        fn seat(&mut self, _vehicle: u32, _k: usize) -> Option<u32> {
            self.bad.get_or_insert("0x433430 walks no SeatLink rows".to_string());
            None
        }

        fn seat_parameters(&mut self, _seat: u32) -> Option<u32> {
            let w = self.take('p').filter(|&p| p != "-").map(|p| u32::from_str_radix(p, 16).unwrap())?;
            Some(if self.control == LinkControl::GunnerBit { w >> 1 } else { w })
        }

        fn rider_state(&mut self, _seat: u32) -> Option<u32> {
            self.bad.get_or_insert("0x433430 reads no RiderLink record".to_string());
            None
        }

        fn rider(&mut self, _seat: u32) -> u32 {
            self.bad.get_or_insert("0x433430 reads no first rider".to_string());
            0
        }

        fn seat_rider(&mut self, _seat: u32, _k: usize) -> Option<u32> {
            self.take('r').filter(|&r| r != "-").map(|r| u32::from_str_radix(r, 16).unwrap())
        }

        fn player_character(&mut self, object: u32) -> bool {
            let first = self.at == 0;
            let Some(c) = self.take('c') else { return false };
            let (o, yes) = c.split_once('=').unwrap();
            if u32::from_str_radix(o, 16).unwrap() != object {
                self.bad.get_or_insert(format!("player test of 0x{object:08X}, the exe's was of {o}"));
            }
            yes == "1" || (first && self.control == LinkControl::ObjectUntested)
        }
    }

    /// `0x433430` on the car owners of `20261021_chris-jacobs-mid-mission`: the table
    /// `gate_data/car_link_event/rows_MM.tsv`, made by the notes repo's
    /// [`vehicle_bodies/gate/car_link_event.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/vehicle_bodies/gate/car_link_event.py),
    /// which runs the exe's slot from its bytes in the emulator (with `0x6CD880`, `0x5857E0`, the `RiderLink`
    /// cursor and the owner's setter) and records every read its outcome depends on and the owner's `+0x40` after,
    /// on 16 variants per car (event kinds 3, 7, 0xB, 0, 2, 4, 0xC with the hero at the car's driver seat; the
    /// driver seat's AI rider as the object; a null object; a passenger seat; a key with no `SeatParameters`; the
    /// driver bit cleared; own rows only; the first `RiderLink` row's rider the hero or 0; no `RiderLink` rows), 307
    /// rows. [`car_link_event`], answered those reads, asks for exactly them, in order, and leaves the exe's
    /// `+0x40` on every row (unchanged on `None`, else its answer, which the setter's argument `s` also gives).
    ///
    /// Negative controls (pinned counts): `SeatParameters` bit 1 for bit 0; the event's object not tested;
    /// `+0x40` written only when the answer is true. Not discriminated: the walk past its first row (no MM seat
    /// has a second `RiderLink` row; the loop-back `0x4334E1` is the one jump of the slot no row takes).
    #[test]
    fn the_car_link_event_slot_is_the_exes() {
        let rows: Vec<Vec<&str>> = include_str!("../gate_data/car_link_event/rows_MM.tsv").lines().filter(|l| !l.starts_with('#')).skip(1).map(|l| l.split('\t').collect()).collect();
        assert_eq!(rows.len(), 307);
        let hex = |s: &str| u32::from_str_radix(s, 16).unwrap();
        // The owner's `+0x40` after the event, or why the port's reads were not the exe's.
        let run = |r: &[&str], control: LinkControl, set_only_true: bool| -> Result<u8, String> {
            // `-`: no read (the kind or a null object returned first).
            let all: Vec<&str> = r[7].split(' ').filter(|&t| t != "-").collect();
            let set = all.iter().find(|t| t.starts_with('s')).map(|t| t == &"s1");
            let reads = all.into_iter().filter(|t| !t.starts_with('s')).collect();
            let mut replay = LinkReplay { reads, at: 0, control, bad: None };
            let answer = car_link_event(hex(r[2]), hex(r[3]), hex(r[4]), &mut replay);
            if let Some(why) = replay.bad {
                return Err(why);
            }
            if replay.at != replay.reads.len() {
                return Err(format!("{} of the exe's {} reads asked for", replay.at, replay.reads.len()));
            }
            if control == LinkControl::None && answer != set {
                return Err(format!("answer {answer:?}, the exe's setter {set:?}"));
            }
            let before = r[5] == "1";
            Ok(u8::from(match answer {
                Some(f) if f || !set_only_true => f,
                _ => before,
            }))
        };
        let (mut sets, mut ones) = (0, 0);
        for r in &rows {
            assert_eq!(run(r, LinkControl::None, false), Ok(r[6].parse().unwrap()), "{r:?}");
            sets += usize::from(r[7].contains(" s"));
            ones += usize::from(r[7].ends_with("s1"));
        }
        let differ = |control, set_only_true| rows.iter().filter(|r| run(r, control, set_only_true) != Ok(r[6].parse().unwrap())).count();
        let (gunner, untested, only_true) = (differ(LinkControl::GunnerBit, false), differ(LinkControl::ObjectUntested, false), differ(LinkControl::None, true));
        println!("[car-link-event] rows {}, setter calls {sets} (with 1: {ones}); controls: gunner bit {gunner}, object untested {untested}, +0x40 only set {only_true}", rows.len());
        assert_eq!((sets, ones), (123, 18), "the exe's setter calls");
        assert_eq!((gunner, untested, only_true), (123, 13, 51), "the pinned counts");
    }

    /// `0x5362E0` on the car owners of `20261021_chris-jacobs-mid-mission`: the table
    /// `gate_data/car_driver/rows_MM.tsv`, made by the notes repo's
    /// [`vehicle_bodies/gate/car_driver.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/vehicle_bodies/gate/car_driver.py),
    /// which runs the exe's `0x5362E0` (`0x2466660`) from its bytes in the emulator with hooks that record every read
    /// its answer depends on, on the capture (19 cars: the hero for the player's car, 13 AI drivers, 0 for 5) and on
    /// six changes of the capture's memory per car (the driver seat's bit cleared, the `RiderLink` record's word 0
    /// set, its rider 0, no `RiderLink` rows, own `SeatParameters` rows only, a key with no seats). [`car_driver`],
    /// answered those reads, asks for exactly them, in order, and gives the exe's answer on all 123 rows.
    ///
    /// Negative controls (pinned counts): bit 1 tested for bit 0, the record's word 0 not tested, no `RiderLink`
    /// rows.
    #[test]
    fn the_car_driver_lookup_is_the_exes() {
        let rows: Vec<Vec<&str>> = include_str!("../gate_data/car_driver/rows_MM.tsv").lines().filter(|l| !l.starts_with('#')).skip(1).map(|l| l.split('\t').collect()).collect();
        assert_eq!(rows.len(), 123);
        let run = |r: &[&str], control: DriverControl| -> Result<u32, String> {
            let guid = u32::from_str_radix(r[0], 16).unwrap();
            let vehicle = if r[1] == "no_seats" { guid.wrapping_add(0x0100_0000) } else { guid };
            let mut replay = DriverReplay::new(r.get(3).copied().unwrap_or(""), control);
            let answer = car_driver(vehicle, &mut replay);
            match replay.bad {
                Some(why) => Err(why),
                None if replay.at != replay.reads.len() => Err(format!("{} of the exe's {} reads asked for", replay.at, replay.reads.len())),
                None => Ok(answer),
            }
        };
        let mut drivers = 0;
        for r in &rows {
            let want = u32::from_str_radix(r[2], 16).unwrap();
            assert_eq!(run(r, DriverControl::None), Ok(want), "{r:?}");
            drivers += usize::from(want != 0);
        }
        let differ = |control| rows.iter().filter(|r| run(r, control) != Ok(u32::from_str_radix(r[2], 16).unwrap())).count();
        let (gunner, state, no_links) = (differ(DriverControl::GunnerBit), differ(DriverControl::StateIgnored), differ(DriverControl::NoRiderLinks));
        println!("[car-driver] rows {}, a driver on {drivers}; controls: gunner bit {gunner}, word 0 not tested {state}, no RiderLink rows {no_links}", rows.len());
        assert_eq!(drivers, 14, "the capture's 14 drivers");
        assert_eq!((gunner, state, no_links), (75, 14, 14), "the pinned counts");
    }

    /// The world's body as a car action's ([`WorldCarBody`]): what the action writes through it is the world
    /// entity's motion, and its wake marks a sleeping body's island active as the world's activate does (the
    /// island moves to the active array at the next stepBegin; a woken body then falls).
    #[test]
    fn a_car_actions_body_is_the_world_entity_and_its_wake_is_the_worlds() {
        let mut r = Rig::default();
        let body = r.unit(0, vec![cube(Vec3::ZERO, Vec3::ZERO)], ORIGIN)[0];
        r.game.flush(&mut r.world);
        assert!(!r.world.island(r.island_of(body)).is_marked_active(), "a still body is added asleep");
        let mut car = WorldCarBody { world: &mut r.world, body };
        car.body().motion.apply_linear_impulse([0.0, 0.0, 1.0, 0.0]);
        car.wake();
        assert!(r.world.motion(body).linear_velocity().z > 0.0, "the impulse reached the world's body");
        assert!(r.world.island(r.island_of(body)).is_marked_active(), "the wake marks the island");
        r.step(&Dry);
        assert!(r.world.island(r.island_of(body)).is_active());
        assert!(r.world.motion(body).translation[1] < 0.0, "the woken body falls");
    }

    /// The seat relations' view ([`ScriptSeats`]) through the driver lookup ([`car_driver`]): the rider in a
    /// vehicle's seat whose `SeatParameters` word has bit 0 is its driver whatever the other seats' order; a vehicle
    /// with riders but no driver seat, and one with no seat, answer 0; a driver seat with two RiderLink rows answers
    /// its first row's rider (the cursor's order). Through the link event slot ([`car_link_event`]): the player's
    /// character in a driver seat sets `+0x40`, an AI rider there clears it, a seat that is no driver seat or that no
    /// row names and an object that is no player's character leave it. A character past 32 bits is refused.
    #[test]
    fn the_seat_view_answers_the_driver_seats_rider() {
        const HERO: u32 = 0x4000_0002;
        let rows = [
            (0x10, 0x101, Some(2), vec![(0x4000_0001, 0)]),
            (0x10, 0x102, Some(1), vec![(HERO, 0)]),
            (0x20, 0x201, Some(0), vec![(0x4000_0003, 0)]),
            (0x30, 0x301, Some(0x1001), vec![(0x4000_0004, 0)]),
            (0x50, 0x501, Some(1), vec![(0x4000_0005, 0), (0x4000_0006, 0)]),
        ];
        let mut s = ScriptSeats::of_rows(&rows, &[HERO]);
        assert_eq!([0x10, 0x20, 0x30, 0x40, 0x50].map(|v| car_driver(v, &mut s)), [HERO, 0, 0x4000_0004, 0, 0x4000_0005]);
        assert_eq!(
            [(3, HERO, 0x102), (7, HERO, 0x301), (0xB, HERO, 0x101), (3, HERO, 0x201), (3, HERO, 0x999), (3, 0x4000_0004, 0x301), (3, 0, 0x102), (2, HERO, 0x102)]
                .map(|(k, o, seat)| car_link_event(k, o, seat, &mut s)),
            [Some(true), Some(false), None, None, None, None, None, None]
        );
        assert!(ScriptSeats::default().with_characters(&[1 << 32]).is_err());
    }

    /// The link event slot `0x433430` is every owner class's vtable `+0xE8`, and `+0x40` the base owner's
    /// byte, so [`HavokGame::link_event`] writes it on an owner of any class the port keeps: here a boat-class
    /// and a static-class owner (units under [`BOAT_OWNER`] and [`STATIC_OWNER`]), each with a driver seat. The
    /// owner's record starts at 0 with its first link (`0x42F063`); the AI rider's event and a
    /// passenger seat's leave it; the hero's event sets it on that owner alone; a seat change that leaves the
    /// hero out of the driver seat (kind 7 with the driver seat's rider an AI rider) clears it; the owner's
    /// teardown drops the record, so an event for it then errs, and a new owner of the same guid starts at 0
    /// again. Every class's `+0xE8` is the same function (PROVEN by the image: the 15 owner vtables whose
    /// `+0x30` is `0x42C090` all hold `0x433430` at `+0xE8`); the new-game capture holds the opening boat's
    /// owner `0x1F0AD280` (guid `0x000B378F`) with `+0x40` = 1 and the hero at its driver seat.
    #[test]
    fn the_link_event_slot_writes_every_owner_class() {
        const HERO: u32 = 0x4000_4E98;
        const AI: u32 = 0x4000_0001;
        const BOAT: u64 = 0x000B_378F;
        const SHED: u64 = 0x000F_0001;
        // The boat's driver seat, its passenger seat and the shed's driver seat (`SeatParameters` words 1, 0, 1).
        const BOAT_DRIVER: u32 = 0x4000_0B01;
        const BOAT_PASSENGER: u32 = 0x4000_0B02;
        const SHED_DRIVER: u32 = 0x4000_0501;
        let mut r = Rig::default();
        let at = (Vec3::ZERO, Quat::IDENTITY);
        let unit = |r: &mut Rig, guid: u64, vtable: u32| {
            let b = block(Vec3::new(guid as f32 * 1e-3, 10.0, 0.0), Quat::IDENTITY, Vec3::splat(1.0), 100.0, Vec3::ZERO, Vec3::ZERO);
            r.game.insert_unit(&mut r.world, guid, rig_owner(guid, vtable), vec![b], at).unwrap_or_else(|e| panic!("{e}"));
        };
        unit(&mut r, BOAT, BOAT_OWNER);
        unit(&mut r, SHED, STATIC_OWNER);
        let (boat, shed) = (BOAT as u32, SHED as u32);
        assert_eq!([boat, shed].map(|g| r.game.links.owner_flag_40(g)), [Some(false); 2], "zero from the base ctor");
        assert!(r.game.link_event(boat, 3, HERO, 0).expect_err("no seats yet").contains("seats"));
        // The boat's driver seat holds the hero, its passenger seat an AI rider (the hero's double is no driver seat),
        // the shed's driver seat an AI rider.
        let rows = |driver: u32| [(boat, BOAT_DRIVER, Some(1), vec![(driver, 0)]), (boat, BOAT_PASSENGER, Some(0), vec![(AI, 0)]), (shed, SHED_DRIVER, Some(1), vec![(AI, 0)])];
        r.game.car_inputs.seats = Some(ScriptSeats::of_rows(&rows(HERO), &[HERO]));
        r.game.link_event(boat, 3, AI, BOAT_PASSENGER).unwrap_or_else(|e| panic!("{e}"));
        r.game.link_event(boat, 3, HERO, BOAT_PASSENGER).unwrap_or_else(|e| panic!("{e}"));
        r.game.link_event(shed, 3, AI, SHED_DRIVER).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!([boat, shed].map(|g| r.game.links.owner_flag_40(g)), [Some(false); 2], "an AI rider and a passenger seat leave +0x40");
        r.game.link_event(boat, 3, HERO, BOAT_DRIVER).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!([boat, shed].map(|g| r.game.links.owner_flag_40(g)), [Some(true), Some(false)], "the hero at the boat's driver seat sets the boat's +0x40 alone");
        r.game.car_inputs.seats = Some(ScriptSeats::of_rows(&rows(AI), &[HERO]));
        r.game.link_event(boat, 7, HERO, BOAT_DRIVER).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(r.game.links.owner_flag_40(boat), Some(false), "no player's character at the driver seat clears it");
        r.game.car_inputs.seats = Some(ScriptSeats::of_rows(&rows(HERO), &[HERO]));
        r.game.link_event(boat, 0xB, HERO, BOAT_DRIVER).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(r.game.links.owner_flag_40(boat), Some(true), "kind 0xB sets it again");
        r.game.remove_unit(&mut r.world, BOAT).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(r.game.links.owner_flag_40(boat), None, "the teardown drops the owner's record");
        assert!(r.game.link_event(boat, 3, HERO, 0).expect_err("no owner").contains("0x433430"));
        unit(&mut r, BOAT, BOAT_OWNER);
        assert_eq!(r.game.links.owner_flag_40(boat), Some(false), "a new owner starts at 0");
    }

    /// The pump's link-event arm over the seat path's posts ([`HavokGame::pump_link_events`]): the hero seated at a
    /// boat-class owner's driver seat posts kind 3 (the seat complete `0x53A703`, whose `+0x18` is the seat), which
    /// the pump hands that owner's `0x433430` through the seat's SeatLink row: `+0x40` set, as retail sets the opening
    /// boat's on the new-game capture (`handoff/parity/ws-vehicles29/kind3_post_NG.txt`). The hero's exit posts kind 7
    /// (the leave `0x53C5A3`); its seat stays, with no RiderLink row, and the pump clears `+0x40`; on that seat the
    /// driver lookup `0x5362E0` answers no driver and the slot answers false. Controls: an event for a vehicle with no
    /// owner record is the owner map's named error; with the queue full (its other subscribers are not drained here)
    /// the next post is dropped. The player's use (kind 0, seat 0) and a seat no SeatLink row names (vehicle 0) are
    /// dropped at the pump; a seat with no frame's seats is the named error.
    #[test]
    fn the_pump_hands_the_seat_paths_events_to_the_owner() {
        const HERO: u32 = 0x4000_4E98;
        const BOAT: u64 = 0x000B_378F;
        const SEAT: u32 = 0x4000_52AB;
        const OTHER_SEAT: u32 = 0x4000_F002;
        let mut r = Rig::default();
        let b = block(Vec3::new(0.0, 10.0, 0.0), Quat::IDENTITY, Vec3::splat(1.0), 100.0, Vec3::ZERO, Vec3::ZERO);
        r.game.insert_unit(&mut r.world, BOAT, rig_owner(BOAT, BOAT_OWNER), vec![b], (Vec3::ZERO, Quat::IDENTITY)).unwrap_or_else(|e| panic!("{e}"));
        let boat = BOAT as u32;
        let seats = |r: &mut Rig, riders: Vec<(u32, u32)>| {
            r.game.car_inputs.seats = Some(ScriptSeats::of_rows(&[(boat, SEAT, Some(0x1021), riders), (0x000F_0002, OTHER_SEAT, Some(1), vec![])], &[HERO]));
        };
        use crate::subscriber_queue::LINK_PHYSICS_PUMP;
        let event = |kind: u32| LinkEvent { kind, object: HERO, seat: SEAT, word_1c: if kind == 7 { SEAT } else { 0 }, ..LinkEvent::default() };
        assert!(r.game.post_link_event(&event(3)));
        seats(&mut r, vec![(HERO, 0)]);
        r.game.pump_link_events().unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(r.game.link_queue.waiting(LINK_PHYSICS_PUMP), 0, "the pump takes every event of its own");
        assert_eq!(r.game.link_events(), &[event(3)], "the event waits for the queue's other subscribers");
        assert_eq!(r.game.links.owner_flag_40(boat), Some(true), "the hero at the boat's driver seat");
        assert!(r.game.post_link_event(&event(7)));
        seats(&mut r, vec![]);
        r.game.pump_link_events().unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(r.game.links.owner_flag_40(boat), Some(false), "the hero's exit clears it");
        let s = r.game.car_inputs.seats.as_mut().expect("the frame's seats");
        assert_eq!(car_driver(boat, s), 0, "an empty driver seat has no driver");
        assert_eq!(car_link_event(3, HERO, SEAT, s), Some(false), "the slot on an empty driver seat answers false");
        assert!(r.game.post_link_event(&event(3)));
        seats(&mut r, vec![(HERO, 0)]);
        r.game.pump_link_events().unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(r.game.links.owner_flag_40(boat), Some(true), "set again");
        assert!(r.game.post_link_event(&LinkEvent { kind: 3, object: HERO, seat: OTHER_SEAT, ..LinkEvent::default() }));
        r.game.pump_link_events().unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(r.game.link_queue.waiting(LINK_PHYSICS_PUMP), 0, "a vehicle without an owner is passed over");
        assert!(r.game.unported_notes.iter().any(|e| e.contains("0x17BF888") && e.contains("0x000F0002")), "{:?}", r.game.unported_notes);
        for _ in 0..=crate::subscriber_queue::LINK_CAPACITY {
            r.game.post_link_event(&event(3));
        }
        assert_eq!(r.game.link_events().len(), crate::subscriber_queue::LINK_CAPACITY, "the poster drops an event posted to a full queue");
        assert!(!r.game.post_link_event(&event(3)), "full");
        // The player's use (kind 0, `+0x18` 0: `0x69D24D`) reaches the pump and is dropped there as retail drops it, and
        // so is a seat no SeatLink row names (its vehicle 0); a seat with no frame's seats is an error.
        let mut r = Rig::default();
        assert!(r.game.post_link_event(&LinkEvent { kind: 0, object: HERO, target: 0x4004_9FBE, ..LinkEvent::default() }));
        r.game.pump_link_events().unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(r.game.link_queue.waiting(LINK_PHYSICS_PUMP), 0, "dropped");
        assert!(r.game.post_link_event(&LinkEvent { kind: 3, object: HERO, seat: 0x4004_9FC6, ..LinkEvent::default() }));
        let e = r.game.pump_link_events().expect_err("no frame's seats");
        assert!(e.contains("frame's seats") && e.contains("0x40049FC6"), "{e}");
        assert!(r.game.post_link_event(&LinkEvent { kind: 3, object: HERO, seat: 0x4004_9FC6, ..LinkEvent::default() }));
        seats(&mut r, vec![]);
        r.game.pump_link_events().unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(r.game.link_queue.waiting(LINK_PHYSICS_PUMP), 0, "a seat no SeatLink row names: vehicle 0, dropped");
    }

    /// A struck link's owner calls and the pump's owner-message arm through the game's links
    /// ([`HavokGame::owner_strike`], [`HavokGame::pump_owner_messages`]): a static owner's two-body unit whose second
    /// body holds `0x2003` and `0x2007` (and a third key after them) is struck on that body: `+0xB0` posts the two
    /// keys' messages with the link's serial, `+0xB4` one damage message naming the link's index; the pump finds the
    /// link by its serial and takes both keys off its body, keeping the third, and leaves the first body alone.
    /// Controls: a message whose serial names no link of the owner changes nothing; one for a guid without an owner
    /// is the owner map's named error; one for a human owner is the ragdoll swap's; kinds 1 and 2 are errors, kind 5
    /// does nothing; the 0x81st owner message is dropped; an Uncrushable owner or one with `+0x15` posts no damage
    /// message; an owner without its Uncrushable answer is an error; the stand-in's full damage queue is an error.
    #[test]
    fn the_pump_hands_owner_messages_to_the_struck_link() {
        const SHED: u64 = 0x000E_0001;
        const HUMAN: u32 = 0x4000_5398;
        let mut r = Rig::default();
        let at = (Vec3::ZERO, Quat::IDENTITY);
        let blocks = vec![block(Vec3::new(0.0, 10.0, 0.0), Quat::IDENTITY, Vec3::splat(1.0), 100.0, Vec3::ZERO, Vec3::ZERO), block(Vec3::new(5.0, 10.0, 0.0), Quat::IDENTITY, Vec3::splat(1.0), 100.0, Vec3::ZERO, Vec3::ZERO)];
        r.game.insert_unit(&mut r.world, SHED, rig_owner(SHED, STATIC_OWNER), blocks, at).unwrap_or_else(|e| panic!("{e}"));
        let bodies = r.game.unit_bodies(SHED).expect("the unit").to_vec();
        let (b0, b1) = (bodies[0], bodies[1]);
        for b in [b0, b1] {
            r.world.entities.bodies[b].add_property(PROPERTY_CRASH_ENERGY, u64::from(1000.0f32.to_bits()));
        }
        r.world.entities.bodies[b1].add_property(PROPERTY_CRASH_MASS, u64::from(5.0f32.to_bits()));
        r.world.entities.bodies[b1].add_property(0x200A, 7);
        let struck = |r: &Rig, b: usize| {
            let h = BroadphaseHandle::Entity(b);
            let body = &r.world.entities.bodies[b];
            CarStruckLink {
                owner: r.game.links.get(b).expect("a link").owner,
                index: r.game.links.link_index(h).unwrap_or_else(|e| panic!("{e}")),
                serial: r.game.links.serial(h).unwrap_or_else(|e| panic!("{e}")),
                has_2003: body.has_property(PROPERTY_CRASH_ENERGY),
                has_2007: body.has_property(PROPERTY_CRASH_MASS),
            }
        };
        let link = struck(&r, b1);
        assert_ne!(link.serial, struck(&r, b0).serial, "each link has its own serial");
        r.game.owner_strike(&link).unwrap_or_else(|e| panic!("{e}"));
        let guid = SHED as u32;
        assert_eq!(
            r.game.owner_messages(),
            &[OwnerMessage { kind: 0, guid, serial: link.serial, key: PROPERTY_CRASH_ENERGY }, OwnerMessage { kind: 0, guid, serial: link.serial, key: PROPERTY_CRASH_MASS }],
            "+0xB0: 0x2003 then 0x2007"
        );
        assert_eq!(r.game.damage_queue.queue.count, 1, "+0xB4: one damage message");
        assert_eq!(r.game.damage_queue.queue.pending, [1, 1, 1, 1, 1, 0, 0, 0], "for each of the five subscribers");
        let d = DamageMessage::from_slot(&r.game.damage_queue.queue.slots[0]);
        assert_eq!((d.guid, d.link_index, d.amount, d.record_24, d.bits), (guid, 1, 1_000_000.0, 0xEEEE_FFFF, 1));
        r.game.pump_owner_messages(&mut r.world).unwrap_or_else(|e| panic!("{e}"));
        assert!(r.game.owner_messages().is_empty(), "the arm takes every message");
        assert_eq!(r.world.entities.bodies[b1].properties, vec![mercs2_physics::hkp::entity::EntityProperty { key: 0x200A, value: 7 }], "both keys off the struck link's body");
        assert!(r.world.entities.bodies[b0].has_property(PROPERTY_CRASH_ENERGY), "the owner's other link is left alone");
        // Controls.
        let post = |r: &mut Rig, m: OwnerMessage| {
            r.game.post_owner_message(m);
            r.game.pump_owner_messages(&mut r.world)
        };
        let base = OwnerMessage { kind: 0, guid, serial: struck(&r, b0).serial, key: PROPERTY_CRASH_ENERGY };
        post(&mut r, OwnerMessage { serial: base.serial ^ 0x8000_0000, ..base }).unwrap_or_else(|e| panic!("{e}"));
        assert!(r.world.entities.bodies[b0].has_property(PROPERTY_CRASH_ENERGY), "a serial no link of the owner has");
        post(&mut r, OwnerMessage { kind: 5, ..base }).unwrap_or_else(|e| panic!("{e}"));
        assert!(r.world.entities.bodies[b0].has_property(PROPERTY_CRASH_ENERGY), "kind 5 does nothing");
        for kind in [1, 2] {
            r.game.unported_notes.clear();
            post(&mut r, OwnerMessage { kind, ..base }).unwrap_or_else(|e| panic!("{e}"));
            assert!(r.game.unported_notes.iter().any(|e| e.contains("0x433530")), "kinds 1 and 2 are not ported: {:?}", r.game.unported_notes);
        }
        post(&mut r, OwnerMessage { guid: 0x000F_0002, ..base }).unwrap_or_else(|e| panic!("{e}"));
        assert!(r.game.unported_notes.iter().any(|e| e.contains("0x17BF888") && e.contains("0x000F0002")), "no owner: {:?}", r.game.unported_notes);
        r.game.links.insert_phantom(0, Link { owner: LinkOwner { guid: HUMAN, type_id: HUMAN_TYPE, flag_15: false, uncrushable: None }, actions: Vec::new(), wake_on_add: false, physics_on: false }).unwrap_or_else(|e| panic!("{e}"));
        post(&mut r, OwnerMessage { guid: HUMAN, ..base }).unwrap_or_else(|e| panic!("{e}"));
        assert!(r.game.unported_notes.iter().any(|e| e.contains("0x17BF928")), "a human owner: {:?}", r.game.unported_notes);
        post(&mut r, base).unwrap_or_else(|e| panic!("{e}"));
        assert!(!r.world.entities.bodies[b0].has_property(PROPERTY_CRASH_ENERGY), "the first link's key off");
        for _ in 0..=OWNER_MESSAGE_CAPACITY {
            r.game.post_owner_message(base);
        }
        assert_eq!(r.game.owner_messages().len(), OWNER_MESSAGE_CAPACITY, "the post drops a message to a full queue");
        r.game.owner_messages.clear();
        let quiet = |owner: LinkOwner| owner_damage_message(&CarStruckLink { owner, ..link });
        assert_eq!(quiet(LinkOwner { uncrushable: Some(true), ..link.owner }), Ok(None), "an Uncrushable owner");
        assert_eq!(quiet(LinkOwner { flag_15: true, ..link.owner }), Ok(None), "an owner with +0x15 set");
        assert!(quiet(LinkOwner { uncrushable: None, ..link.owner }).expect_err("no Uncrushable answer").contains("0x433820"));
        // A full damage queue drops the newest message (`0x40619F`), as retail.
        r.game.damage_queue.queue.count = crate::subscriber_queue::CAPACITY as i32;
        let pending = r.game.damage_queue.queue.pending.clone();
        r.game.owner_strike(&link).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((r.game.damage_queue.queue.count, r.game.damage_queue.queue.pending.clone()), (crate::subscriber_queue::CAPACITY as i32, pending), "dropped");
    }
}

/// Game-gated: built by the `retail` feature, reads the retail `vz.wad` named by the repo-root
/// `.mercs2-local.toml`, and fails when it is absent.
#[cfg(all(test, feature = "retail"))]
mod retail {
    use super::rig::Rig;
    use super::*;
    use crate::worldutil::schema_wire_tests::retail::{open_vz_wad, vz_wad_path};
    use mercs2_core::glam::Vec2;
    use mercs2_physics::hkp::body::IDENTITY_MATRIX;
    use mercs2_vehicle::boat::BoatInput;

    /// The opening Speed Boat: placed key `0x000B378F`, template `Speed Boat` `0x80006A22`, model
    /// `0xB1EB099F`.
    const SPEED_BOAT_TEMPLATE: u32 = 0x8000_6A22;
    const SPEED_BOAT_MODEL: u32 = 0xB1EB_099F;
    /// The boat templates (template, model) whose bodies [`interim_unsupported_boat`] refuses: the
    /// output of `the_boat_colliders_hold_the_opening_boats`, pinned.
    const REFUSED_BOATS: [(u32, u32); 0] = [];
    /// The small fishing boat's templates (template, model): the one boat model with pass-1 shapes, so its
    /// body holds three hulls on layer 8 and its MOPP on layer 8 is the link's second shape
    /// ([`BOAT_TWO_PASS_MODELS`]).
    const SMALL_FISHING_BOATS: [(u32, u32); 4] = [(0x8000_75DE, 0x4D72_B2BC), (0x8000_75E0, 0x4D72_B2BC), (0x8000_9FD2, 0x4D72_B2BC), (0x8000_9FD3, 0x4D72_B2BC)];
    /// Body `0x1EBB8000` of `20261103_new-game-first-mission-start`: its motion state's translation
    /// `+0x110` and rot1 `+0x150` ([`havok_contact/README.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/README.md) §1.1).
    const CAPTURED_POSITION: [u32; 3] = [0xC4D7_DEED, 0xC211_6D8A, 0x4501_4CA7];
    const CAPTURED_ROTATION: [u32; 4] = [0x3A53_4E96, 0x3EAB_C8D4, 0x3BAC_9CC2, 0x3F71_282C];
    /// The terrain cell under it: terrainmesh `0x80EA11C2` of block `c30829_P000_Q3` (body `0x1EC16A00`).
    const CELL_MODEL: u32 = 0x80EA_11C2;

    fn unit(w: &mut crate::wad::Wad, hash: u32) -> UnitModel {
        let c = crate::wad::extract_container(w, hash).unwrap_or_else(|e| panic!("model 0x{hash:08X}: {e}"));
        UnitModel::from_container(&c).unwrap_or_else(|e| panic!("model 0x{hash:08X}: {e}")).unwrap_or_else(|| panic!("model 0x{hash:08X} has no PHY2"))
    }

    /// The intact bitset ([`UnitModel::enable_bits`] of [`UnitModel::intact`]) is the bitset the
    /// captured owners' CreatePhysics copied (`[[owner+0xB0]+0x30]` `+0x14`; the words
    /// `mercs2_physics`' construction tests take): the opening boat's first two words, and the first
    /// word of the flying-winch capture's boat-class vehicle, static, prop and car, each built intact.
    #[test]
    fn the_intact_bitset_is_the_captured_owners() {
        let mut w = open_vz_wad();
        for (model, words) in [
            (SPEED_BOAT_MODEL, &[0xFFFF_FC1Fu32, 0xFFFF_FF87][..]),
            (0xFB89_A3B1, &[0xC1FF_FFE7][..]),
            (0x1CFD_CEC5, &[0xFFFF_F807][..]),
            (0x6EC1_7D1D, &[0xFFFF_F883][..]),
            (0x7E01_3B43, &[0xE06F_FFFF][..]),
        ] {
            let m = unit(&mut w, model);
            let bits = m.enable_bits(&m.intact);
            assert_eq!(&bits.words[..words.len()], words, "model 0x{model:08X}");
        }
    }

    /// The template records and the Speed Boat's.
    fn speed_boat_physics() -> mercs2_formats::boat_physics::BoatPhysics {
        let templates = crate::worldutil::TemplateRecords::load(&mut crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap()).unwrap_or_else(|e| panic!("{e}"));
        *templates.boats.get(&SPEED_BOAT_TEMPLATE).expect("the Speed Boat template has a _BoatPhysics record")
    }

    fn captured_at() -> (Vec3, Quat) {
        (Vec3::from(CAPTURED_POSITION.map(f32::from_bits)), Quat::from_array(CAPTURED_ROTATION.map(f32::from_bits)))
    }

    /// The opening boat built as the game builds it, at its captured transform.
    fn speed_boat(w: &mut crate::wad::Wad) -> (Boat, WorldBody) {
        let m = unit(w, SPEED_BOAT_MODEL);
        let (p, q) = captured_at();
        let mut counter = 182;
        let mut slots = None;
        boat(speed_boat_physics(), &m, entity_matrix(p.to_array(), q.to_array()), m.enable_bits(&m.intact), groups(None, &mut counter), &mut slots, &[]).unwrap_or_else(|e| panic!("{e}"))
    }

    /// The Speed Boat as the streamer builds it, against body `0x1EBB8000`: its inverse inertia and mass
    /// `+0x190`, comLocal `+0x160`, objectRadius `+0x180`, friction `+0x84` (`HullFriction` 0.3), filter
    /// info `+0x2C` (group 183 of a counter that held 182), quality 3, and the owner's box `+0xC8`.
    #[test]
    fn the_speed_boat_is_built_as_the_capture_holds_it() {
        let mut w = open_vz_wad();
        let mut r = Rig::default();
        let (e, body, _) = r.boat(speed_boat(&mut w), captured_at());
        let b = r.actor(e);
        let motion = r.world.motion(body);
        assert_eq!(motion.inertia_and_mass_inv.map(f32::to_bits), [0x376F_39A3, 0x376C_107F, 0x394A_F837, 0x3903_126F]);
        assert_eq!(motion.com_local.map(f32::to_bits), [0x0000_0000, 0x3F53_A036, 0xBCD9_2000, 0x0000_0000]);
        assert_eq!(motion.object_radius.to_bits(), 0x40CF_EB04);
        assert_eq!(r.world.entities.bodies[body].material.friction.to_bits(), 0x3E99_999A);
        assert_eq!(r.world.entities.bodies[body].process_contact_callback_delay, 0);
        let boat = r.world.narrowphase.body(body);
        assert_eq!((boat.collision_filter_info, boat.quality_type), (0x00B7_0000, 3));
        let mercs2_physics::hkp::shape::RootShape::List(list) = &boat.shape else { panic!("the Speed Boat's root is a list") };
        assert_eq!(list.children.len(), 13);
        let live = (Vec3::new(-1.378_57, -0.577_66, -6.218_77), Vec3::new(1.378_57, 2.230_99, 6.165_76));
        assert!((b.box_min - live.0).abs().max_element() < 1e-5 && (b.box_max - live.1).abs().max_element() < 1e-5, "{:?} .. {:?}", b.box_min, b.box_max);
    }

    /// The boat models whose body, built with the boat slot's two-pass flag (`push ebx` = 1 at
    /// `0x4355E9`), takes its pass-1 shapes and keeps the pass-0 ones as the link's second shape: the
    /// output of `every_boat_template_builds_its_body`, pinned: the small fishing boat's model
    /// ([`SMALL_FISHING_BOATS`]).
    const BOAT_TWO_PASS_MODELS: [u32; 1] = [0x4D72_B2BC];

    /// Every boat template with a model builds its body by CreatePhysics and the hull setup but those
    /// listed, with why: a model that builds several bodies, and one model the archive has no ASET row
    /// for. Three templates have no model. The models whose body takes pass-1 shapes are pinned
    /// ([`BOAT_TWO_PASS_MODELS`]).
    #[test]
    fn every_boat_template_builds_its_body() {
        let mut w = open_vz_wad();
        let templates = crate::worldutil::TemplateRecords::load(&mut crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap()).unwrap_or_else(|e| panic!("{e}"));
        let mut failures = Vec::new();
        let mut models = std::collections::BTreeSet::new();
        let mut two_pass_models = std::collections::BTreeSet::new();
        for (&template, physics) in &templates.boats {
            let Some(&model) = templates.models.get(&template).filter(|m| **m != 0) else {
                failures.push(format!("0x{template:08X}: no model"));
                continue;
            };
            models.insert(model);
            let built = crate::wad::extract_container(&mut w, model).and_then(|c| UnitModel::from_container(&c)).and_then(|m| m.ok_or_else(|| "no PHY2".to_string())).and_then(|m| {
                let mut counter = 0;
                let (bodies, _) = create_physics(&m.physics, &build_args(class_record(BOAT_OWNER)?, IDENTITY_MATRIX, m.enable_bits(&m.intact))?, groups(None, &mut counter), physics.mass)?;
                if bodies.iter().any(|b| b.link_shape.is_some()) {
                    two_pass_models.insert(model);
                }
                let mut counter = 0;
                let mut slots = None;
                boat(*physics, &m, IDENTITY_MATRIX, m.enable_bits(&m.intact), groups(None, &mut counter), &mut slots, &[]).map(|(_, body)| {
                    // Every kind a boat's body holds is one the dynamic props' interim check tests
                    // against ([`world_moving_sides`]).
                    let (moving, side) = (world_moving_sides(), side_of(&body));
                    assert!(moving.iter().any(|s| (s.ty, s.info & 31) == (side.ty, side.info & 31)), "boat model 0x{model:08X}: root type {} layer {}", side.ty, side.info & 31);
                    for c in &side.children {
                        assert!(moving.iter().any(|s| s.children.iter().any(|k| (k.0, k.1 & 31) == (c.0, c.1 & 31))), "boat model 0x{model:08X}: child type {} layer {}", c.0, c.1 & 31);
                    }
                })
            });
            if let Err(e) = built {
                failures.push(format!("0x{template:08X}: model 0x{model:08X}: {e}"));
            }
        }
        assert_eq!((templates.boats.len(), models.len()), (110, 27), "boat templates and their models");
        println!("[boat-census] models whose body takes pass-1 shapes (a link second shape): {two_pass_models:08X?}");
        assert_eq!(two_pass_models.into_iter().collect::<Vec<_>>(), BOAT_TWO_PASS_MODELS, "boat models whose body takes the pass-1 shapes");
        assert_eq!(
            failures,
            [
                "0x8000638F: no model",
                "0x8000837F: model 0x47C472D3: no model ASET for 0x47C472D3",
                "0x80008FF3: no model",
                "0x80009003: no model",
                "0x8000A2A8: model 0x340B1CB8: the boat's model builds 3 bodies",
                "0x8000A2AA: model 0xA35416A8: the boat's model builds 2 bodies",
                "0x8000A2AD: model 0x80C357EC: the boat's model builds 3 bodies",
            ]
        );
    }

    /// The retail worldentity's `_CarPhysicsV2` records, by template.
    fn car_records() -> std::collections::BTreeMap<u32, mercs2_formats::car_physics::CarPhysics> {
        use mercs2_formats::worldentity::{WorldEntity, RETAIL_WORLDENTITY_NAME_HASH, WORLDENTITY_TYPE_HASH};
        let mut assets = crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap_or_else(|e| panic!("{e}"));
        let we = assets.ecs_container(WORLDENTITY_TYPE_HASH, RETAIL_WORLDENTITY_NAME_HASH).unwrap_or_else(|e| panic!("{e}")).expect("the retail worldentity");
        mercs2_formats::car_physics::template_car_physics(&WorldEntity::parse(&we).unwrap_or_else(|e| panic!("{e}"))).unwrap_or_else(|e| panic!("{e}"))
    }

    /// The retail worldentity's `_CarWheel` records, by template, in record order: the actor ctor's walk
    /// order for every `_CarPhysicsV2` template of the mid-mission capture
    /// ([`the_mid_mission_car_actors_are_created_as_the_capture_holds_them`]).
    fn car_wheels() -> std::collections::BTreeMap<u32, Vec<CarWheel>> {
        use mercs2_formats::worldentity::{WorldEntity, RETAIL_WORLDENTITY_NAME_HASH, WORLDENTITY_TYPE_HASH};
        let mut assets = crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap_or_else(|e| panic!("{e}"));
        let we = assets.ecs_container(WORLDENTITY_TYPE_HASH, RETAIL_WORLDENTITY_NAME_HASH).unwrap_or_else(|e| panic!("{e}")).expect("the retail worldentity");
        mercs2_formats::car_physics::template_car_wheels(&WorldEntity::parse(&we).unwrap_or_else(|e| panic!("{e}"))).unwrap_or_else(|e| panic!("{e}"))
    }

    /// `TemplateRecords::cars` holds every `_CarPhysicsV2` template of the retail worldentity (454) with its
    /// record and its `_CarWheel` records in record order; the three templates without `_CarWheel` rows
    /// (`0x80008F1F`, `0x800092CC`, `0x80009D61`) have none, and no key without a `_CarPhysicsV2` record is
    /// taken.
    #[test]
    fn the_template_records_hold_every_car_template() {
        let templates = crate::worldutil::TemplateRecords::load(&mut crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap()).unwrap_or_else(|e| panic!("{e}"));
        let (records, wheels) = (car_records(), car_wheels());
        assert_eq!(templates.cars.len(), 454);
        assert_eq!(templates.cars.keys().collect::<Vec<_>>(), records.keys().collect::<Vec<_>>());
        for (k, t) in &templates.cars {
            assert_eq!(t.physics, records[k], "template 0x{k:08X}");
            assert_eq!(t.wheels, wheels.get(k).cloned().unwrap_or_default(), "template 0x{k:08X}");
        }
        let bare: Vec<u32> = templates.cars.iter().filter(|(_, t)| t.wheels.is_empty()).map(|(&k, _)| k).collect();
        assert_eq!(bare, vec![0x8000_8F1F, 0x8000_92CC, 0x8000_9D61]);
    }

    /// G0, the census: every `_CarPhysicsV2` template of `vz.wad` through [`car`] with its model's
    /// intact bitset and its `_CarWheel` records, by the path it takes: built (by the number of links
    /// and of wheels), or refused, each refusal
    /// pinned with its reason. The `UseIkarugaShape` templates with wheels build with their extra hull
    /// ([`car_extra_hull`]); the one without wheels builds without it; no template without
    /// `UseIkarugaShape` has one. Negative control: the first built template's record with
    /// `UseIkarugaShape` set to 1 builds with the extra hull.
    #[test]
    fn every_car_template_builds_its_bodies_or_is_refused() {
        let mut w = open_vz_wad();
        let templates = crate::worldutil::TemplateRecords::load(&mut crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap()).unwrap_or_else(|e| panic!("{e}"));
        let cars = car_records();
        let wheels = car_wheels();
        let mut built: std::collections::BTreeMap<usize, usize> = Default::default();
        let mut by_wheels: std::collections::BTreeMap<usize, usize> = Default::default();
        let mut refused = Vec::new();
        let mut hull = 0;
        let mut no_wheels = Vec::new();
        let mut first_built = None;
        let moving = world_moving_sides();
        let against: Vec<Side> = world_fixed_sides().into_iter().chain(world_moving_sides()).collect();
        let mut unported: std::collections::BTreeMap<String, std::collections::BTreeSet<u32>> = Default::default();
        for (&template, record) in &cars {
            let template_wheels = wheels.get(&template).map(Vec::as_slice).unwrap_or(&[]);
            let Some(&model) = templates.models.get(&template).filter(|m| **m != 0) else {
                refused.push(format!("0x{template:08X}: no model"));
                continue;
            };
            let m = match crate::wad::extract_container(&mut w, model).and_then(|c| UnitModel::from_container(&c)) {
                Ok(Some(m)) => m,
                Ok(None) => {
                    refused.push(format!("0x{template:08X}: model 0x{model:08X}: no PHY2"));
                    continue;
                }
                Err(e) => {
                    refused.push(format!("0x{template:08X}: model 0x{model:08X}: {e}"));
                    continue;
                }
            };
            let physics = templates.physics.get(&template).copied().unwrap_or_default();
            let mut counter = 0;
            match car(CarRecords { physics: record, wheels: template_wheels }, &m, template, &physics, IDENTITY_MATRIX, m.enable_bits(&m.intact), groups(None, &mut counter)) {
                Ok(b) => {
                    *built.entry(b.bodies.len()).or_default() += 1;
                    for body in &b.bodies {
                        let Some(side) = built_side(body) else { continue };
                        // Every kind a car's body holds is one the props' interim check tests against.
                        assert!(moving.iter().any(|s| (s.ty, s.info & 31) == (side.ty, side.info & 31)), "template 0x{template:08X}: root type {} layer {}", side.ty, side.info & 31);
                        for c in &side.children {
                            assert!(moving.iter().any(|s| s.children.iter().any(|k| (k.0, k.1 & 31) == (c.0, c.1 & 31))), "template 0x{template:08X}: child type {} layer {}", c.0, c.1 & 31);
                        }
                        for why in unported_side_pairs(&side, &against) {
                            unported.entry(why).or_default().insert(template);
                        }
                    }
                    let n = b.actor.as_ref().expect("every built car has its actor").wheels.len();
                    *by_wheels.entry(n).or_default() += 1;
                    if n == 0 {
                        no_wheels.push((template, record.i32(CAR_USE_IKARUGA_SHAPE)));
                    }
                    if record.i32(CAR_USE_IKARUGA_SHAPE) == 0 {
                        assert!(car_extra_hull(&b).is_none(), "template 0x{template:08X}: an extra hull without UseIkarugaShape");
                        first_built.get_or_insert((template, *record, model));
                    } else if car_extra_hull(&b).is_some() {
                        hull += 1;
                    }
                }
                Err(e) => refused.push(format!("0x{template:08X}: model 0x{model:08X}: {e}")),
            }
        }
        for r in &refused {
            println!("[car-census] {r}");
        }
        println!("[car-census] {} templates; built by link count {built:?}, by wheel count {by_wheels:?}; built without a wheel (template, UseIkarugaShape) {no_wheels:08X?}; {hull} built with the extra hull; {} refused", cars.len(), refused.len());
        assert_eq!(cars.len(), 454, "_CarPhysicsV2 templates");
        assert_eq!(built, CAR_CENSUS_BUILT.into_iter().collect(), "built templates by link count");
        assert_eq!(by_wheels, CAR_CENSUS_WHEELS.into_iter().collect(), "built templates by wheel count");
        assert_eq!(no_wheels, CAR_CENSUS_NO_WHEELS, "templates built without a wheel, with their UseIkarugaShape");
        assert_eq!(hull, CAR_CENSUS_HULL, "templates built with the UseIkarugaShape hull");
        assert_eq!(refused, CAR_CENSUS_REFUSED, "templates refused");
        for (why, t) in &unported {
            println!("[car-census] {} templates' bodies could meet a world body in a pair the port does not collide: {why}", t.len());
        }
        let unported: Vec<(&str, usize)> = unported.iter().map(|(why, t)| (why.as_str(), t.len())).collect();
        assert_eq!(unported, CAR_CENSUS_UNPORTED_PAIRS, "the built car bodies' unported pairs with the world's sides");
        let (template, mut record, model) = first_built.expect("a template that builds");
        record.words[CAR_USE_IKARUGA_SHAPE / 4] = 1;
        let m = unit(&mut w, model);
        let mut counter = 0;
        let template_wheels = wheels.get(&template).map(Vec::as_slice).unwrap_or(&[]);
        let b = car(CarRecords { physics: &record, wheels: template_wheels }, &m, template, &crate::worldutil::EntityPhysics::default(), IDENTITY_MATRIX, m.enable_bits(&m.intact), groups(None, &mut counter))
            .unwrap_or_else(|e| panic!("template 0x{template:08X} with UseIkarugaShape = 1: {e}"));
        assert!(car_extra_hull(&b).is_some(), "template 0x{template:08X}: UseIkarugaShape = 1 builds no extra hull");
    }

    /// The extra hull of the P2b `0x4363A0` CreatePhysics appended to a car's first body
    /// (`FUN_00418200`: the list's last child), told by its convex radius [`CAR_HULL_X_PAD`] and its 8 or
    /// 16 vertices.
    fn car_extra_hull(b: &CarBuild) -> Option<&mercs2_physics::hkp::shape::ConvexVerticesShape> {
        use mercs2_physics::hkp::shape::Convex;
        let Some(BodyShape::List(l)) = b.bodies.first()?.shape.as_ref() else { return None };
        match &l.children.last()?.shape {
            BodyShape::Convex(Convex::Vertices(h)) if h.radius.to_bits() == CAR_HULL_X_PAD && matches!(h.num_vertices, 8 | 16) => Some(h),
            _ => None,
        }
    }

    /// [`every_car_template_builds_its_bodies_or_is_refused`]'s built templates, by link count. The 32
    /// with more than one link take the slot's mass rule for links after the first (`0x436FAD`), which
    /// no capture gates: every dword `0xBA94A0` (the car owner's vtable) in the memory of the five
    /// captures is one of 22 owners (19 in the mid-mission one, 3 in the flying-winch one, none in the
    /// other three), each with one link, and the actor touches no link but the first.
    const CAR_CENSUS_BUILT: [(usize, usize); 3] = [(1, 407), (2, 22), (3, 10)];
    /// [`every_car_template_builds_its_bodies_or_is_refused`]'s built templates, by their actor's wheel
    /// count: none with more than [`CAR_ACTOR_WHEELS`] (its overrun), every `SuspBone` names one node of
    /// its model's `HIER`, and one without a wheel ([`CAR_CENSUS_NO_WHEELS`]).
    const CAR_CENSUS_WHEELS: [(usize, usize); 5] = [(0, 1), (2, 32), (4, 304), (6, 82), (8, 20)];
    /// [`every_car_template_builds_its_bodies_or_is_refused`]'s templates built without a wheel, with
    /// their `UseIkarugaShape`: `0x80009D61`, whose `_CarWheel` walk is empty in the exe too (G2's walk
    /// table, `car_wheel_walk_MM.tsv`), so its hull `0x4363A0` has no point and returns 0 (CreatePhysics
    /// gets no extra shape) and its actor's centre of mass is the ctor's NaN (catalog #39).
    const CAR_CENSUS_NO_WHEELS: [(u32, i32); 1] = [(0x8000_9D61, 1)];
    /// [`every_car_template_builds_its_bodies_or_is_refused`]'s templates built with their
    /// `UseIkarugaShape` hull: its 16 points ([`car_hull_points`]), createConvexGeometry `0x906AD0` and the
    /// ctor `0x8BBAF0` ([`mercs2_physics::hkp::geometry::convex_vertices_shape`]), appended to the first
    /// body's shape.
    const CAR_CENSUS_HULL: usize = 73;
    /// [`every_car_template_builds_its_bodies_or_is_refused`]'s other refusals, pinned: templates without
    /// a model, and models the archive has no ASET row for.
    const CAR_CENSUS_REFUSED: [&str; 15] = [
        "0x80004742: no model",
        "0x80005C4E: model 0x225EE70A: no model ASET for 0x225EE70A",
        "0x80006182: model 0x225EE70A: no model ASET for 0x225EE70A",
        "0x8000637E: no model",
        "0x80006875: model 0x225EE70A: no model ASET for 0x225EE70A",
        "0x80006C9E: model 0x225EE70A: no model ASET for 0x225EE70A",
        "0x80006C9F: model 0x225EE70A: no model ASET for 0x225EE70A",
        "0x80006F72: no model",
        "0x800076A5: no model",
        "0x800081CF: no model",
        "0x800085CC: no model",
        "0x80008F1F: no model",
        "0x800092CC: no model",
        "0x8000933C: no model",
        "0x800099A1: model 0x20197359: no model ASET for 0x20197359",
    ];
    /// [`every_car_template_builds_its_bodies_or_is_refused`]'s built car bodies against every side a
    /// fixed or a moving body of the world can bring ([`world_fixed_sides`], [`world_moving_sides`]) by
    /// [`walk_top`]: each pair the port does not collide, with how many templates' bodies could meet it.
    /// What the switch-on's narrowphase meets as its own hard errors; not a refusal.
    const CAR_CENSUS_UNPORTED_PAIRS: [(&str, usize); 0] = [];

    /// A built body as a [`Side`]: its root shape's type and its filter info, and a list's children;
    /// `None` for a body without a shape (no collidable).
    fn built_side(b: &BuiltBody) -> Option<Side> {
        let shape = b.shape.as_ref()?.to_root_shape().unwrap_or_else(|e| panic!("node {}: {e}", b.node));
        let children = match &shape {
            RootShape::List(l) => l.children.iter().map(|k| (k.shape.shape_type(), k.collision_filter_info)).collect(),
            RootShape::Convex(_) => Vec::new(),
        };
        Some(Side { ty: shape.shape_type(), info: b.collision_filter_info, children })
    }

    /// One car of the G1 table (`gate_data/car_bodies/car_bodies_MM.tsv`, made by the notes repo's
    /// [`vehicle_bodies/gate/car_bodies.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/vehicle_bodies/gate/car_bodies.py)
    /// from `20261021_chris-jacobs-mid-mission`).
    struct CapturedCar {
        guid: u32,
        template: u32,
        model: u32,
        extra_hull: bool,
        enable: Vec<u32>,
        groups: [u16; GROUP_SLOTS],
        links: usize,
        mass: u32,
        suspension: [u32; 4],
        link_5a: u8,
        filter: u32,
        quality: u16,
        penetration: u32,
        motion: u8,
        inertia_mass_inv: [u32; 4],
        damping: [u32; 2],
        limits: [u8; 3],
        /// The body's shape (`+0x10`).
        shape: CapturedShape,
        /// The link's second shape (`link + 0x3C`).
        link_shape: CapturedShape,
        /// The buoyancy action's bytes `+0x28`..`+0x2D8`.
        buoyancy: Vec<u8>,
    }

    /// A captured shape: `None` for no shape; else its vtable and, for the game's list, each child (vtable,
    /// filter info, and for a hull numVertices, aabbHalfExtents, aabbCenter) and the list's
    /// aabbHalfExtents and aabbCenter.
    type CapturedShape = Option<(u32, Option<CapturedList>)>;
    type CapturedList = (Vec<(u32, u32, Option<(i32, [u32; 4], [u32; 4])>)>, [u32; 4], [u32; 4]);

    /// The vtables of the game's list (`0xBA8C44`), `hkpConvexVerticesShape` (`0xB578FC`) and
    /// `hkpMoppBvTreeShape` (`0xB6C588`).
    const LIST_VTABLE: u32 = 0x00BA_8C44;
    const HULL_VTABLE: u32 = 0x00B5_78FC;
    const MOPP_VTABLE: u32 = 0x00B6_C588;

    /// The [`CapturedShape`] of the columns `vt`, `children`, `half`, `center`.
    fn captured_shape(vt: &str, children: &str, half: &str, center: &str) -> CapturedShape {
        if vt == "-" {
            return None;
        }
        let vt = hex(vt);
        if vt != LIST_VTABLE {
            return Some((vt, None));
        }
        let children = children
            .split(';')
            .map(|c| {
                let p: Vec<&str> = c.split(':').collect();
                let hull = (p.len() == 5).then(|| (p[2].parse().expect("numVertices"), words(p[3]), words(p[4])));
                (hex(p[0]), hex(p[1]), hull)
            })
            .collect();
        Some((vt, Some((children, words(half), words(center)))))
    }

    /// Where the built shape `got` differs from the captured `want` (`what` names it in each line).
    fn shape_differences(what: &str, got: Option<&BodyShape>, want: &CapturedShape, out: &mut Vec<String>) {
        use mercs2_physics::hkp::shape::Convex;
        let mut eq = |field: &str, g: String, w: String| {
            if g != w {
                out.push(format!("{what} {field}: built {g}, captured {w}"));
            }
        };
        match (got, want) {
            (None, None) => {}
            (Some(BodyShape::List(l)), Some((LIST_VTABLE, Some((children, half, center))))) => {
                eq("children", l.children.len().to_string(), children.len().to_string());
                for (k, (g, w)) in l.children.iter().zip(children).enumerate() {
                    let (vt, hull) = match &g.shape {
                        BodyShape::Convex(Convex::Vertices(h)) => (HULL_VTABLE, Some((h.num_vertices, h.aabb_half_extents.map(f32::to_bits), h.aabb_center.map(f32::to_bits)))),
                        BodyShape::Mopp(_) => (MOPP_VTABLE, None),
                        other => (u32::from(other.shape_type()), None),
                    };
                    eq(&format!("child {k}"), format!("{vt:08X} {:08X} {hull:08X?}", g.collision_filter_info), format!("{:08X} {:08X} {:08X?}", w.0, w.1, w.2));
                }
                eq("list half extents", format!("{:08X?}", l.aabb_half_extents.map(f32::to_bits)), format!("{half:08X?}"));
                eq("list centre", format!("{:08X?}", l.aabb_center.map(f32::to_bits)), format!("{center:08X?}"));
            }
            (g, w) => eq("root", format!("shape type {:?}", g.map(|s| s.shape_type())), format!("{w:08X?}")),
        }
    }

    fn hex(s: &str) -> u32 {
        u32::from_str_radix(s, 16).unwrap_or_else(|e| panic!("{s:?}: {e}"))
    }

    fn words<const N: usize>(s: &str) -> [u32; N] {
        let v: Vec<u32> = s.split(',').map(hex).collect();
        v.try_into().unwrap_or_else(|v: Vec<u32>| panic!("{s:?}: {} words, want {N}", v.len()))
    }

    fn captured_cars() -> Vec<CapturedCar> {
        let mut lines = include_str!("../gate_data/car_bodies/car_bodies_MM.tsv").lines().filter(|l| !l.starts_with('#'));
        let head: Vec<&str> = lines.next().expect("the header").split('\t').collect();
        lines
            .map(|l| {
                let f: HashMap<&str, &str> = head.iter().copied().zip(l.split('\t')).collect();
                let g = |k: &str| *f.get(k).unwrap_or_else(|| panic!("column {k}"));
                let limits: [u32; 3] = words(g("limits"));
                let groups: [u32; GROUP_SLOTS] = words(g("groups"));
                CapturedCar {
                    guid: hex(g("guid")),
                    template: hex(g("template")),
                    model: hex(g("model")),
                    extra_hull: g("extra_hull") == "1",
                    enable: g("enable").split(',').map(hex).collect(),
                    groups: groups.map(|x| x as u16),
                    links: g("links").parse().expect("links"),
                    mass: hex(g("mass160")),
                    suspension: words(g("susp1C8")),
                    link_5a: g("link5A").parse().expect("link5A"),
                    filter: hex(g("filter")),
                    quality: g("quality").parse().expect("quality"),
                    penetration: hex(g("penetration")),
                    motion: g("motion").parse().expect("motion"),
                    inertia_mass_inv: words(g("inertia_mass_inv")),
                    damping: words(g("damping")),
                    limits: limits.map(|x| x as u8),
                    shape: captured_shape(g("root_vt"), g("children"), g("list_half"), g("list_center")),
                    link_shape: captured_shape(g("link_vt"), g("link_children"), g("link_half"), g("link_center")),
                    buoyancy: (0..g("buoyancy").len() / 2).map(|k| u8::from_str_radix(&g("buoyancy")[2 * k..2 * k + 2], 16).expect("a hex byte")).collect(),
                }
            })
            .collect()
    }

    /// Where `build` differs from the captured car `c` in what the build slot sets: every difference,
    /// or none. Not compared here: the inverse inertia (`+0x190`..`+0x198`), the centre of mass and the
    /// object radius, which the actor sets (G2,
    /// [`the_mid_mission_car_actors_are_created_as_the_capture_holds_them`]); the friction (0 on every
    /// captured car), which applyAction sets each step (`0x44DC41`–`0x44DC7C`); nor what the step changes
    /// (the transform, the buoyancy records' fractions, world points, velocities and flooding, its
    /// counter, timer and cache).
    fn car_differences(build: &CarBuild, c: &CapturedCar) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(b) = build.bodies.first() {
            shape_differences("shape", b.shape.as_ref(), &c.shape, &mut out);
            shape_differences("link shape", b.link_shape.as_ref(), &c.link_shape, &mut out);
        }
        let mut eq = |what: &str, got: String, want: String| {
            if got != want {
                out.push(format!("{what}: built {got}, captured {want}"));
            }
        };
        eq("links", build.bodies.len().to_string(), c.links.to_string());
        let Some(b) = build.bodies.first() else { return out };
        let m = &b.body.motion;
        eq("filter", format!("{:08X}", b.collision_filter_info), format!("{:08X}", c.filter));
        eq("quality", b.quality_type.to_string(), c.quality.to_string());
        eq("penetration", format!("{:08X}", b.allowed_penetration_depth.to_bits()), format!("{:08X}", c.penetration));
        eq("motion type", m.motion_type.to_string(), c.motion.to_string());
        eq("invMass", format!("{:08X}", m.inertia_and_mass_inv[3].to_bits()), format!("{:08X}", c.inertia_mass_inv[3]));
        eq("damping", format!("{:08X?}", [m.linear_damping.to_bits(), m.angular_damping.to_bits()]), format!("{:08X?}", c.damping));
        eq("limits", format!("{:?}", [m.max_linear_velocity, m.max_angular_velocity, m.deactivation_class]), format!("{:?}", c.limits));
        eq("owner +0x160", format!("{:08X}", build.mass.to_bits()), format!("{:08X}", c.mass));
        eq("owner +0x1C8", format!("{:08X?}", build.suspension.map(f32::to_bits)), format!("{:08X?}", c.suspension));
        eq("link +0x5A", format!("{:?}", build.wake_on_add.first()), format!("{:?}", Some(c.link_5a == 1)));
        let Some(a) = build.buoyancy.first() else {
            eq("buoyancy actions", build.buoyancy.len().to_string(), "1".into());
            return out;
        };
        let cap = |at: usize| u32::from_le_bytes(c.buoyancy[at - 0x28..at - 0x24].try_into().expect("4 bytes"));
        for (i, r) in a.records.iter().enumerate() {
            let at = 0x28 + 0x50 * i;
            let got = [r.local[0], r.local[1], r.local[2], r.max_quarter, r.buoyancy, r.drag, r.quarter[0], r.quarter[1], r.quarter[2], r.area[0], r.area[1], r.area[2]].map(f32::to_bits);
            let want = [0x00, 0x04, 0x08, 0x0C, 0x14, 0x18, 0x2C, 0x30, 0x34, 0x38, 0x3C, 0x40].map(|o| cap(at + o));
            eq(&format!("buoyancy record {i}"), format!("{got:08X?}"), format!("{want:08X?}"));
        }
        let got = [a.n as u32, a.drag_scale.to_bits(), a.sink_time.to_bits(), a.flood_rate.to_bits(), a.flood_falloff.to_bits(), u32::from(a.alternate)];
        let want = [cap(0x2A8), cap(0x2AC), cap(0x2B4), cap(0x2BC), cap(0x2C0), u32::from(c.buoyancy[0x2C8 - 0x28])];
        eq("buoyancy fields", format!("{got:08X?}"), format!("{want:08X?}"));
        out
    }

    /// G1: the 19 cars of `20261021_chris-jacobs-mid-mission` (every owner of vtable `0xBA94A0` among the
    /// world's bodies), each built by [`car`] from its template's record and its model with the
    /// captured bitset and groups, comes out as the capture holds it, bit for bit ([`car_differences`]).
    /// The two whose record has `UseIkarugaShape` 1 are the two whose owner holds the extra hull
    /// (`+0x164`): their first body's list holds it as its last child (vtable, filter info,
    /// numVertices, aabbHalfExtents, aabbCenter) and the list's AABB takes it in. Negative controls:
    /// built with every layer of the car's record one higher, or with the two-pass flag clear (the pass-0
    /// shapes as the body's), every one of the 19 differs.
    #[test]
    fn the_mid_mission_cars_are_built_as_the_capture_holds_them() {
        let mut w = open_vz_wad();
        let templates = crate::worldutil::TemplateRecords::load(&mut crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap()).unwrap_or_else(|e| panic!("{e}"));
        let cars = car_records();
        let wheels = car_wheels();
        let captured = captured_cars();
        assert_eq!(captured.len(), 19, "the capture's cars");
        let (mut same, mut hulls, mut differ) = (0, 0, Vec::new());
        for c in &captured {
            let record = cars.get(&c.template).unwrap_or_else(|| panic!("car 0x{:08X}: template 0x{:08X} has no _CarPhysicsV2 record", c.guid, c.template));
            assert_eq!(record.i32(CAR_USE_IKARUGA_SHAPE) == 1, c.extra_hull, "car 0x{:08X}: UseIkarugaShape against the owner's extra hull", c.guid);
            let m = unit(&mut w, c.model);
            let physics = templates.physics.get(&c.template).copied().unwrap_or_default();
            let enable = EnableBits { words: c.enable.clone() };
            let records = CarRecords { physics: record, wheels: wheels.get(&c.template).map(Vec::as_slice).unwrap_or(&[]) };
            let b = car(records, &m, c.guid, &physics, IDENTITY_MATRIX, enable.clone(), SystemGroups::Owner(c.groups)).unwrap_or_else(|e| panic!("car 0x{:08X}: {e}", c.guid));
            if c.extra_hull {
                hulls += 1;
            }
            let d = car_differences(&b, c);
            if !d.is_empty() {
                println!("[car-g1] car 0x{:08X} (template 0x{:08X}, model 0x{:08X}): {d:#?}", c.guid, c.template, c.model);
                differ.push(c.guid);
            }
            let car_args = build_args(class_record(CAR_OWNER).unwrap_or_else(|e| panic!("{e}")), IDENTITY_MATRIX, enable).unwrap_or_else(|e| panic!("{e}"));
            for (what, wrong) in [("every layer of the record one higher", BuildArgs { layer_record: CAR_LAYER_RECORD.map(|l| l.map(|v| v + 1)), ..car_args.clone() }), ("the two-pass flag clear", BuildArgs { two_pass: false, ..car_args.clone() })] {
                let control = build_car(records, &m, c.guid, &physics, &wrong, SystemGroups::Owner(c.groups)).unwrap_or_else(|e| panic!("car 0x{:08X}, {what}: {e}", c.guid));
                assert!(!car_differences(&control, c).is_empty(), "car 0x{:08X}: {what} builds what the capture holds", c.guid);
            }
            same += 1;
        }
        assert_eq!(differ, Vec::<u32>::new(), "cars built otherwise than the capture holds them");
        assert_eq!((same, hulls), (19, 2), "cars compared, of them with the extra hull");
    }

    /// The owner class of a G4 object, by its owner's vtable.
    fn owner_class(owner: u32) -> &'static str {
        match owner {
            TERRAIN_OWNER => "terrain",
            STATIC_OWNER => "static",
            DYNAMIC_PROP_OWNER => "prop",
            CAR_OWNER => "car",
            BOAT_OWNER => "boat",
            HUMAN_OWNER => "character",
            0x00BA_9720 => "aircraft",
            0 => "no owner",
            _ => "other",
        }
    }

    /// The answers of one G4 row by the decision `d(a, b)` (`FUN_006AF040`'s ECX and pushed info), in
    /// the order and with the arguments each exe entry passes it (`car_pair_filter.py`):
    /// - `T`, the broadphase's `0x6AF0B0(collA, collB)` = `d(collB, collA)`, as the port's addPairs
    ///   ([`mercs2_physics::hkp::HavokWorld`]'s `add_pairs`): per object, the car as A, then as B;
    /// - `C`, `0x6AF0D0(contA, contB, keyA, keyB)` = `d(info B, info A)`, as [`walk_top`]'s list-vs-list
    ///   and the narrowphase's child entries: per (car child, other child), the car as A, then as B;
    /// - `S`, `0x6AF110` with a parentless cdBodyA = `d(the car list's child info, A's info)`, as
    ///   [`walk_top`]'s shape-vs-list;
    /// - `M`, `0x6AF110` with the car child as cdBodyA and a MOPP's triangle container =
    ///   `d(0, the car child's info)` ([`TRIANGLE_COLLISION_FILTER_INFO`]), as [`triangles`].
    fn g4_answers(kind: &str, car: (u32, &[u32]), car_index: usize, other: &[(usize, u32, &[u32])], d: &dyn Fn(u32, u32) -> bool) -> (String, String) {
        let bit = |x: bool| if x { '1' } else { '0' };
        let (info, children) = car;
        match kind {
            "T" => (
                other.iter().map(|&(k, o, _)| if k == car_index { '-' } else { bit(d(o, info)) }).collect(),
                other.iter().map(|&(k, o, _)| if k == car_index { '-' } else { bit(d(info, o)) }).collect(),
            ),
            "C" => {
                let oc = other[0].2;
                (
                    children.iter().flat_map(|&c| oc.iter().map(move |&o| (o, c))).map(|(o, c)| bit(d(o, c))).collect(),
                    children.iter().flat_map(|&c| oc.iter().map(move |&o| (c, o))).map(|(c, o)| bit(d(c, o))).collect(),
                )
            }
            "S" => (children.iter().map(|&c| bit(d(c, other[0].1))).collect(), "-".into()),
            "M" => (children.iter().map(|&c| bit(d(TRIANGLE_COLLISION_FILTER_INFO, c))).collect(), "-".into()),
            k => panic!("G4 row kind {k}"),
        }
    }

    /// G4: the pair filtering of the 19 cars of `20261021_chris-jacobs-mid-mission`
    /// (`gate_data/car_pair_filter/pairs_MM.tsv`, made by the notes repo's
    /// [`vehicle_bodies/gate/car_pair_filter.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/vehicle_bodies/gate/car_pair_filter.py),
    /// which calls the world filter's own vtable slots `0x6AF0B0`, `0x6AF0D0` and `0x6AF110` in the
    /// emulator on the capture's objects). The capture's layer table is the world's
    /// ([`opening_level_filter`]). Each car is built by [`car`] as G1 builds it; with its body's and
    /// children's filter infos, the world filter answers every pair as the exe did, bit for bit
    /// ([`g4_answers`]): against every other object of the broadphase (terrain, statics, props, cars,
    /// boats, the aircraft, the characters' phantoms and the rest), each child pair with the lists of
    /// terrain, props, cars, boats and the aircraft, each convex root against the car's children, and
    /// each car child against the terrain MOPP's triangles. The shared-group rejections are the exe's
    /// count (each car against the phantom of its own group, both orders). Negative controls: without
    /// the shared-group rule, and with layer 11's word admitting layer 1 (a car's layer-11 hull against
    /// the terrain's layer-1 child), the pinned numbers of answers differ.
    #[test]
    fn the_mid_mission_cars_pairs_are_filtered_as_the_exe_filters_them() {
        let text = include_str!("../gate_data/car_pair_filter/pairs_MM.tsv");
        let (mut table, mut exe_group) = (None, None);
        let mut objs: Vec<(usize, u8, u32, u32, Vec<u32>)> = Vec::new();
        let mut rows = Vec::new();
        for l in text.lines() {
            if let Some(p) = l.strip_prefix("# paths group 0x6AF059=") {
                exe_group = Some(p.split(' ').next().expect("a count").parse::<usize>().expect("a count"));
                continue;
            }
            if l.starts_with('#') {
                continue;
            }
            let f: Vec<&str> = l.split('\t').collect();
            match f[0] {
                "table" => table = Some(words::<32>(f[1])),
                "obj" => {
                    let children = if f[6] == "-" { Vec::new() } else { f[6].split(';').map(|c| hex(c.split(':').nth(1).expect("a child's info"))).collect() };
                    objs.push((f[1].parse().expect("an index"), f[2].parse().expect("a type"), hex(f[3]), hex(f[4]), children));
                }
                k => rows.push((k.to_string(), f[1].parse::<usize>().expect("a car index"), f[2].to_string(), f[3].to_string(), f[4].to_string())),
            }
        }
        let table = table.expect("the table row");
        assert_eq!(table, opening_level_filter().layer_table, "the capture's layer table against the world's");
        assert_eq!(objs.len(), 1065, "the broadphase's objects");

        // The port's cars, as G1 builds them, by their object's index.
        let mut w = open_vz_wad();
        let templates = crate::worldutil::TemplateRecords::load(&mut crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap()).unwrap_or_else(|e| panic!("{e}"));
        let records = car_records();
        let wheels = car_wheels();
        let mut cars: HashMap<usize, (u32, Vec<u32>)> = HashMap::new();
        for c in captured_cars() {
            let m = unit(&mut w, c.model);
            let physics = templates.physics.get(&c.template).copied().unwrap_or_default();
            let r = CarRecords { physics: &records[&c.template], wheels: wheels.get(&c.template).map(Vec::as_slice).unwrap_or(&[]) };
            let b = car(r, &m, c.guid, &physics, IDENTITY_MATRIX, EnableBits { words: c.enable.clone() }, SystemGroups::Owner(c.groups)).unwrap_or_else(|e| panic!("car 0x{:08X}: {e}", c.guid));
            let side = built_side(&b.bodies[0]).expect("a car body with a shape");
            let o = objs.iter().find(|o| o.2 == CAR_OWNER && o.3 == c.filter).unwrap_or_else(|| panic!("car 0x{:08X}: no object with its filter info", c.guid));
            assert_eq!((side.info, side.children.iter().map(|k| k.1).collect::<Vec<_>>()), (o.3, o.4.clone()), "car 0x{:08X}: built infos against the object's", c.guid);
            cars.insert(o.0, (side.info, side.children.into_iter().map(|k| k.1).collect()));
        }
        assert_eq!(cars.len(), 19, "the capture's cars");

        let all: Vec<(usize, u32, &[u32])> = objs.iter().map(|o| (o.0, o.3, o.4.as_slice())).collect();
        let class_of: HashMap<usize, &str> = objs.iter().map(|o| (o.0, owner_class(o.2))).collect();
        let run = |d: &dyn Fn(u32, u32) -> bool| -> Vec<(String, String)> {
            rows.iter()
                .map(|(k, car, other, _, _)| {
                    let (info, children) = &cars[car];
                    let other: Vec<(usize, u32, &[u32])> = if k == "T" { all.clone() } else { all.iter().copied().filter(|o| o.0.to_string() == *other).collect() };
                    g4_answers(k, (*info, children), *car, &other, d)
                })
                .collect()
        };
        let differing = |got: &[(String, String)]| -> usize { got.iter().zip(&rows).map(|((ab, ba), r)| ab.chars().zip(r.3.chars()).chain(ba.chars().zip(r.4.chars())).filter(|(g, w)| g != w).count()).sum() };

        let filter = opening_level_filter();
        let groups = std::cell::Cell::new(0usize);
        let port = run(&|a, b| {
            if (b ^ a) & 0xFFFF_0000 == 0 && b & 0xFFFF_0000 != 0 {
                groups.set(groups.get() + 1);
            }
            filter.is_collision_enabled(a, b)
        });
        let mut tally: std::collections::BTreeMap<(String, &str), (usize, usize)> = Default::default();
        for ((ab, ba), (k, _, other, want_ab, want_ba)) in port.iter().zip(&rows) {
            assert_eq!((ab.len(), ba.len()), (want_ab.len(), want_ba.len()), "row {k} against {other}: answer counts");
            if k == "T" {
                for (o, (g, w)) in all.iter().zip(ab.chars().zip(want_ab.chars())).chain(all.iter().zip(ba.chars().zip(want_ba.chars()))) {
                    if g != '-' {
                        let e = tally.entry((k.clone(), class_of[&o.0])).or_default();
                        e.0 += usize::from(g == '1');
                        e.1 += 1;
                    }
                    assert_eq!(g, w, "T: the car against object {}", o.0);
                }
            } else {
                assert_eq!((ab, ba), (want_ab, want_ba), "row {k} against object {other}");
                let e = tally.entry((k.clone(), class_of[&other.parse::<usize>().expect("an index")])).or_default();
                e.0 += ab.chars().chain(ba.chars()).filter(|&c| c == '1').count();
                e.1 += ab.chars().chain(ba.chars()).filter(|&c| c != '-').count();
            }
        }
        for ((k, class), (on, n)) in &tally {
            println!("[car-g4] {k} against {class}: {on} of {n} answers collide");
        }
        let kinds = ["T", "C", "S", "M"].map(|k| rows.iter().filter(|r| r.0 == k).count());
        let answers: usize = tally.values().map(|t| t.1).sum();
        println!("[car-g4] rows T/C/S/M {kinds:?}, {answers} answers, {} shared-group rejections", groups.get());
        assert_eq!(kinds, [19, 1026, 4674, 19], "rows by kind");
        assert_eq!(answers, G4_ANSWERS, "answers compared");
        assert_eq!(Some(groups.get()), exe_group, "the port's shared-group rejections against the exe's");

        let t = filter.layer_table;
        let no_group = run(&|a, b| {
            let (sb, sa) = ((b >> 5) & 31, (a >> 5) & 31);
            !(sb != 0 && sa != 0 && sb != sa) && t[(b & 31) as usize] & (1 << (a & 31)) != 0
        });
        let mut wide = t;
        wide[11] |= 1 << 1;
        let wide = GroupFilter { layer_table: wide };
        let hull_on_terrain = run(&|a, b| wide.is_collision_enabled(a, b));
        let controls = [differing(&no_group), differing(&hull_on_terrain)];
        println!("[car-g4] controls: without the shared-group rule {} answers differ, layer 11 admitting layer 1 {}", controls[0], controls[1]);
        assert_eq!(controls, G4_CONTROLS, "answers the negative controls change");
    }

    /// G4's compared answers.
    const G4_ANSWERS: usize = 81_824;
    /// The answers G4's two negative controls change: without the shared-group rule, and with layer
    /// 11's word admitting layer 1.
    const G4_CONTROLS: [usize; 2] = [38, 140];

    /// `_CarWheel` records written as five hex words each, `;` between records.
    fn captured_wheels(s: &str) -> Vec<CarWheel> {
        if s.is_empty() {
            return Vec::new();
        }
        s.split(';')
            .map(|w| {
                let [susp_bone, vis_yaw_bone, vis_rot_bone, vis_pos_bone, axle]: [u32; 5] = words(w);
                CarWheel { susp_bone, vis_yaw_bone, vis_rot_bone, vis_pos_bone, axle }
            })
            .collect()
    }

    /// The rows of a gate table: each line's columns by the header's names.
    fn table_rows(text: &str) -> Vec<HashMap<String, String>> {
        let mut lines = text.lines().filter(|l| !l.starts_with('#'));
        let head: Vec<&str> = lines.next().expect("the header").split('\t').collect();
        lines.map(|l| head.iter().map(|h| h.to_string()).zip(l.split('\t').map(str::to_string)).collect()).collect()
    }

    /// G2: the car actors of `20261021_chris-jacobs-mid-mission` (`gate_data/car_actor/car_actor_MM.tsv`
    /// and `car_wheel_walk_MM.tsv`, made by the notes repo's
    /// [`vehicle_bodies/gate/car_actor.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/vehicle_bodies/gate/car_actor.py),
    /// which runs the exe's walk, bone search and bone pose in the emulator on the capture):
    ///
    /// - The `_CarWheel` walk (`0x6499F0`/`0x649A80`) of every `_CarPhysicsV2` key gives the template's
    ///   records in worldentity record order, without the parent climb; each car's walk by its guid
    ///   climbs to its template's (`0x649AF1`–`0x649B20`) and gives the same records.
    /// - Each wheel's `SuspBone` node ([`car_bone`]) is the search's node; each runtime node on its parent
    ///   chain has the `HIER` node's parent and local matrix; its model matrix ([`car_bone_matrix`]) is
    ///   `0x470620`'s, bit for bit.
    /// - The 19 cars [`car`] builds (2 with the extra hull) hold the captured inverse inertia and mass, centre of mass, object
    ///   radius, processContactCallbackDelay 0, actor `+0x25C`, wheel transforms `+0xB0` and owner
    ///   `+0x1D8` words, bit for bit; the first body's actions are the buoyancy action, then the actor.
    ///
    /// Negative controls: without the actor (the slot's steps before it), every car's inverse inertia
    /// differs; with both `SuspCmpLength`s 0, every car's centre of mass differs; with `InertiaTensorX`
    /// and `Y` swapped (they differ on all 19), every car's inverse inertia differs. Reversing a car's
    /// wheels changes none of the 17 centres of mass of the cars without the extra hull, so the wheel order
    /// is gated by the walk table alone.
    #[test]
    fn the_mid_mission_car_actors_are_created_as_the_capture_holds_them() {
        let mut w = open_vz_wad();
        let templates = crate::worldutil::TemplateRecords::load(&mut crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap()).unwrap_or_else(|e| panic!("{e}"));
        let cars = car_records();
        let wheels = car_wheels();
        let template_wheels = |t: u32| wheels.get(&t).map(Vec::as_slice).unwrap_or(&[]);

        let walks = table_rows(include_str!("../gate_data/car_actor/car_wheel_walk_MM.tsv"));
        assert_eq!(walks.len(), 454, "the walk table's keys");
        let mut walk_differs = Vec::new();
        for r in &walks {
            let key = hex(&r["key"]);
            if r["fallback"] != "0" || captured_wheels(&r["walk"]) != template_wheels(key) {
                walk_differs.push(format!("0x{key:08X}: fallback {}, walk {:08X?}", r["fallback"], captured_wheels(&r["walk"]).iter().map(|w| w.susp_bone).collect::<Vec<_>>()));
            }
        }
        assert_eq!(walk_differs, Vec::<String>::new(), "keys whose walk is not the template's records in record order");

        let rows = table_rows(include_str!("../gate_data/car_actor/car_actor_MM.tsv"));
        assert_eq!(rows.len(), 19, "the capture's cars");
        let (mut same, mut hulls, mut differ) = (0, 0, Vec::new());
        let mut swapped_tested = 0;
        for r in &rows {
            let (guid, template, model) = (hex(&r["guid"]), hex(&r["template"]), hex(&r["model"]));
            let mut d = Vec::new();
            let mut eq = |what: &str, got: String, want: String| {
                if got != want {
                    d.push(format!("{what}: built {got}, captured {want}"));
                }
            };
            eq("owner +0x130, links' +0x64", format!("{} {}", r["owner130"], r["link64"]), "1 1".into());
            eq("walk fallback", r["fallback"].clone(), "1".into());
            let walk = captured_wheels(&r["walk"]);
            eq("walk", format!("{walk:08X?}"), format!("{:08X?}", template_wheels(template)));
            let m = unit(&mut w, model);
            let bones: Vec<(usize, usize)> = r["bone"].split(';').map(|b| b.split_once(':').map(|(p, n)| (p.parse().expect("pair"), n.parse().expect("node"))).expect("pair:node")).collect();
            for (k, (wh, (_, node))) in walk.iter().zip(&bones).enumerate() {
                eq(&format!("wheel {k} bone node"), format!("{:?}", car_bone(&m.hier, wh.susp_bone)), format!("{:?}", Ok::<usize, String>(*node)));
            }
            for n in r["nodes"].split(';') {
                let p: Vec<&str> = n.splitn(3, ':').collect();
                let (k, parent): (usize, i32) = (p[0].parse().expect("node"), p[1].parse().expect("parent"));
                let local: [u32; 16] = words(p[2]);
                let h = &m.hier[k];
                eq(&format!("node {k} parent"), format!("{:?}", h.parent.map(|p| p as i32).unwrap_or(-1)), format!("{parent}"));
                eq(&format!("node {k} local"), format!("{:08X?}", h.local.map(f32::to_bits)), format!("{local:08X?}"));
            }
            for (k, (s, (_, node))) in r["bone_matrix"].split(';').zip(&bones).enumerate() {
                let want: [u32; 16] = words(s);
                let got = car_bone_matrix(&m.hier, *node).map(|x| x.map(f32::to_bits));
                eq(&format!("wheel {k} bone matrix"), format!("{got:08X?}"), format!("{:08X?}", Ok::<[u32; 16], String>(want)));
            }
            let record = cars.get(&template).unwrap_or_else(|| panic!("car 0x{guid:08X}: template 0x{template:08X} has no record"));
            let records = CarRecords { physics: record, wheels: template_wheels(template) };
            let physics = templates.physics.get(&template).copied().unwrap_or_default();
            let g1 = captured_cars().into_iter().find(|c| c.guid == guid).unwrap_or_else(|| panic!("car 0x{guid:08X} is not in the G1 table"));
            let enable = || EnableBits { words: g1.enable.clone() };
            let build = |records: CarRecords| car(records, &m, guid, &physics, IDENTITY_MATRIX, enable(), SystemGroups::Owner(g1.groups));
            if record.i32(CAR_USE_IKARUGA_SHAPE) == 1 {
                hulls += 1;
            }
            let b = build(records).unwrap_or_else(|e| panic!("car 0x{guid:08X}: {e}"));
            let actor = b.actor.as_ref().expect("the car's actor");
            let motion = &b.bodies[0].body.motion;
            let inertia = |m: &mercs2_physics::hkp::Motion| format!("{:08X?}", m.inertia_and_mass_inv.map(f32::to_bits));
            let com = |m: &mercs2_physics::hkp::Motion| format!("{:08X?}", m.com_local.map(f32::to_bits));
            eq("inertiaAndMassInv", inertia(motion), format!("{:08X?}", words::<4>(&r["inertia_mass_inv"])));
            eq("comLocal", com(motion), format!("{:08X?}", words::<4>(&r["com_local"])));
            eq("objectRadius", format!("{:08X}", motion.object_radius.to_bits()), r["radius"].clone());
            eq("processContactCallbackDelay", format!("{:04X}", b.bodies[0].body.process_contact_callback_delay), r["delay96"].clone());
            eq("actor +0x25C", format!("{:08X}", actor.volume.to_bits()), r["volume25C"].clone());
            eq("owner +0x1D8", actor.wheels.iter().map(|w| format!("{:08X}", w.record.susp_bone)).collect::<Vec<_>>().join(","), r["susp1D8"].clone());
            eq("wheels", actor.wheels.len().to_string(), r["wheels"].clone());
            let transforms: Vec<[u32; 16]> = r["wheel_transform"].split(';').map(words).collect();
            eq("wheel transforms", format!("{:08X?}", actor.wheels.iter().map(|w| w.transform.map(f32::to_bits)).collect::<Vec<_>>()), format!("{transforms:08X?}"));
            eq("first body's actions", format!("{BUOYANCY_ACTION:08X},{CAR_ACTOR:08X}"), r["actions"].clone());
            if !d.is_empty() {
                println!("[car-g2] car 0x{guid:08X} (template 0x{template:08X}, model 0x{model:08X}): {d:#?}");
                differ.push(guid);
            }
            let groups_of = SystemGroups::Owner(g1.groups);
            let args = build_args(class_record(CAR_OWNER).unwrap_or_else(|e| panic!("{e}")), IDENTITY_MATRIX, enable()).unwrap_or_else(|e| panic!("{e}"));
            let without = car_links(records, &m, guid, &physics, &args, groups_of).unwrap_or_else(|e| panic!("car 0x{guid:08X}, without the actor: {e}"));
            assert_ne!(inertia(&without.bodies[0].body.motion), inertia(motion), "car 0x{guid:08X}: the slot without the actor gives the actor's inertia");
            let mut flat = *record;
            flat.words[CAR_FRONT_SUSP_CMP_LENGTH / 4] = 0;
            flat.words[CAR_REAR_SUSP_CMP_LENGTH / 4] = 0;
            let control = build(CarRecords { physics: &flat, ..records }).unwrap_or_else(|e| panic!("car 0x{guid:08X}, SuspCmpLength 0: {e}"));
            assert_ne!(com(&control.bodies[0].body.motion), com(motion), "car 0x{guid:08X}: SuspCmpLength 0 gives the captured centre of mass");
            if record.words[CAR_INERTIA_TENSOR / 4] != record.words[CAR_INERTIA_TENSOR / 4 + 1] {
                let mut swapped = *record;
                swapped.words.swap(CAR_INERTIA_TENSOR / 4, CAR_INERTIA_TENSOR / 4 + 1);
                let control = build(CarRecords { physics: &swapped, ..records }).unwrap_or_else(|e| panic!("car 0x{guid:08X}, InertiaTensor X and Y swapped: {e}"));
                assert_ne!(inertia(&control.bodies[0].body.motion), inertia(motion), "car 0x{guid:08X}: InertiaTensor X and Y swapped gives the captured inertia");
                swapped_tested += 1;
            }
            same += 1;
        }
        assert_eq!(differ, Vec::<u32>::new(), "car actors created otherwise than the capture holds them");
        assert_eq!((same, hulls), (19, 2), "car actors compared, of them with the extra hull");
        assert_eq!(swapped_tested, 19, "cars whose InertiaTensorX and Y differ");
    }

    /// applyAction part (a) on the car actors of `20261021_chris-jacobs-mid-mission`: the tables
    /// `gate_data/car_apply/{frame,slope,listener}_MM.tsv`, made by the notes repo's
    /// [`vehicle_bodies/gate/car_apply_frame.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/vehicle_bodies/gate/car_apply_frame.py),
    /// which runs the exe's own functions in the emulator on the capture with each row's inputs written
    /// over it (MSVCR80's `_CIasin` from the capture's module):
    ///
    /// - The ctor's copies: each of the 19 cars [`car`] builds holds the captured actor's `+0x200`,
    ///   `+0x204` and listener `+0x18` (`PitAttack`), bit for bit (`capture` rows). The captured `+0x180`
    ///   is the owner update's later copy (`0x437E90` → `0x449C70`): the record's `MaxSpeed` on 6 cars,
    ///   the AI record's 200 (`0x4360C0`, [`car_ai_record`]) on 13; the ctor's own copy is held by the bytes
    ///   (`0x4495B5`) only.
    /// - The frame: applyAction `0x44DB60` stopped at its call of `0x449DC0`, 12 variants per car (228
    ///   rows: the capture; dt 1/30 with the timer at 0.02; the timer at 0.5; friction 0.3; up y −0.25
    ///   and 0; friction NaN; fast; 65 m/s; a spin about an offset centre of mass; no wheel in contact;
    ///   wheels on a slope): `CarActor::frame_suspension` (applyAction up to its call of the drive
    ///   `0x44A970` / `0x44A6A0`, which the owner's `+0x40` chooses) leaves the body's friction and the
    ///   actor's `+0x26C`, `+0x174`, `+0x16C`, `+0x178`, `+0x27C` as the exe's frame does, bit for bit
    ///   (the suspension writes none of them), and the exe reaches `0x449DC0` with bl = the owner's `+0x40`. The script
    ///   checks that the frame writes nothing else outside the stack.
    /// - The ground slope `0x44CC90` alone on 760 random wheel states and normals:
    ///   [`CarActor::ground_slope`] gives each `+0x178` bit for bit.
    /// - The listener: the added slot `0x448FE0` on 532 events (the listener's `+0x14` 0 and 1, the
    ///   partner fixed, keyframed or another car's dynamic body, speeds around 5 m/s and exactly
    ///   (5, 0, 0)) and the removed slot `0x449120` on 57: [`CarContactListener::point_added`] gives each
    ///   restitution byte and count, and errs exactly on the rows where the exe goes on to the partner's
    ///   link `0x407BC0`.
    ///
    /// Negative controls (pinned counts, each computed): the speed at the centre of mass (ω × r left out)
    /// changes frame rows; the slope's length summed (x² + y²) + z² changes sweep rows; the listener
    /// without its speed test, and with `≥` 5 in place of `>`, changes rows; with `+0x14` ignored it does
    /// not err where the exe reaches `0x407BC0`.
    #[test]
    fn the_mid_mission_cars_apply_action_part_a_is_the_exes() {
        use mercs2_physics::hkp::sse;
        let mut w = open_vz_wad();
        let templates = crate::worldutil::TemplateRecords::load(&mut crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap()).unwrap_or_else(|e| panic!("{e}"));
        let cars = car_records();
        let wheels = car_wheels();
        let mut built: HashMap<u32, CarBuild> = HashMap::new();
        for c in captured_cars() {
            let record = cars.get(&c.template).unwrap_or_else(|| panic!("template 0x{:08X} has no record", c.template));
            let m = unit(&mut w, c.model);
            let physics = templates.physics.get(&c.template).copied().unwrap_or_default();
            let records = CarRecords { physics: record, wheels: wheels.get(&c.template).map(Vec::as_slice).unwrap_or(&[]) };
            let b = car(records, &m, c.guid, &physics, IDENTITY_MATRIX, EnableBits { words: c.enable.clone() }, SystemGroups::Owner(c.groups)).unwrap_or_else(|e| panic!("car 0x{:08X}: {e}", c.guid));
            built.insert(c.guid, b);
        }
        assert_eq!(built.len(), 19, "the capture's cars");
        let f = |s: &str| f32::from_bits(hex(s));
        let v3 = |s: &str| words::<3>(s).map(f32::from_bits);
        let wheel_state = |s: &str| -> Vec<(f32, [f32; 3])> {
            s.split(';')
                .map(|w| {
                    let [c, x, y, z]: [u32; 4] = words(w);
                    (f32::from_bits(c), [x, y, z].map(f32::from_bits))
                })
                .collect()
        };
        let set_wheels = |actor: &mut CarActor, s: &str| {
            let st = wheel_state(s);
            assert_eq!(st.len(), actor.wheels.len(), "the row's wheels");
            for (wh, (c, n)) in actor.wheels.iter_mut().zip(st) {
                wh.state_00 = c;
                wh.normal = n;
            }
        };

        // The frame.
        let rows = table_rows(include_str!("../gate_data/car_apply/frame_MM.tsv"));
        assert_eq!(rows.len(), 228, "the frame rows");
        let (mut copies, mut differ, mut no_spin) = ([0, 0], Vec::new(), 0);
        for r in &rows {
            let guid = hex(&r["guid"]);
            let b = &built[&guid];
            let mut actor = b.actor.clone().expect("the car's actor");
            if r["variant"] == "capture" {
                let got = format!("{:08X} {:08X} {:08X}", actor.slope_end.to_bits(), actor.slope_range.to_bits(), actor.listener.pit_attack.to_bits());
                let pit = format!("{:08X}", cars[&captured_cars().into_iter().find(|c| c.guid == guid).expect("a G1 car").template].f32(CAR_PIT_ATTACK).to_bits());
                assert_eq!(got, format!("{} {} {pit}", r["slope_start"], r["slope_range"]), "car 0x{guid:08X}: the ctor's copies +0x200, +0x204, listener +0x18");
                // +0x180 is rewritten after the ctor by the owner's update 0x437E90 through 0x449C70: with the
                // template's record for a car in a player slot, else with the record 0x437F90 / 0x4360C0 make,
                // whose MaxSpeed is f32 [0xB984A8] = 200 (0x4360D0); the capture holds one or the other.
                let held = hex(&r["max_speed"]);
                if held == actor.max_speed.to_bits() {
                    copies[0] += 1;
                } else {
                    assert_eq!(held, 0x4348_0000, "car 0x{guid:08X}: +0x180 is neither the record's MaxSpeed nor 0x4360C0's 200");
                    copies[1] += 1;
                }
            }
            let first = &b.bodies[0].body;
            let fresh = || mercs2_physics::hkp::RigidBody::new(first.motion.clone(), first.material, first.uid, first.process_contact_callback_delay);
            let mut body = fresh();
            body.motion.rotation[1][1] = f(&r["up_y"]);
            body.material.friction = f(&r["friction"]);
            let [p, c, l, a] = [v3(&r["position"]), v3(&r["com"]), v3(&r["linear"]), v3(&r["angular"])];
            body.motion.translation[..3].copy_from_slice(&p);
            body.motion.com1[..3].copy_from_slice(&c);
            body.motion.linear_velocity[..3].copy_from_slice(&l);
            body.motion.angular_velocity[..3].copy_from_slice(&a);
            actor.max_speed = f(&r["max_speed"]);
            actor.slope_end = f(&r["slope_start"]);
            actor.slope_range = f(&r["slope_range"]);
            actor.age = f(&r["age"]);
            actor.timer = f(&r["timer"]);
            set_wheels(&mut actor, &r["wheels"]);
            let dt = f(&r["dt"]);
            let control = {
                let mut ctl = actor.clone();
                let mut cb = fresh();
                cb.motion = body.motion.clone();
                cb.material = body.material;
                cb.motion.com1 = cb.motion.translation;
                ctl.frame_suspension(&mut TestCarBody { body: cb, wakes: 0 }, dt, &mut CarGripLatch::default()).unwrap_or_else(|e| panic!("car 0x{guid:08X} {}: {e}", r["variant"]));
                ctl.speed_kmh.to_bits()
            };
            let mut car_body = TestCarBody { body, wakes: 0 };
            actor.frame_suspension(&mut car_body, dt, &mut CarGripLatch::default()).unwrap_or_else(|e| panic!("car 0x{guid:08X} {}: {e}", r["variant"]));
            let body = car_body.body;
            let got = [body.material.friction, actor.age, actor.speed_kmh, actor.speed_ratio, actor.slope_factor, actor.timer].map(|x| format!("{:08X}", x.to_bits())).join(" ");
            let want = [&r["friction_out"], &r["age_out"], &r["kmh"], &r["speed_ratio"], &r["slope"], &r["timer_out"]].map(|s| s.as_str()).join(" ");
            if got != want {
                differ.push(format!("car 0x{guid:08X} {}: friction, +0x26C, +0x174, +0x16C, +0x178, +0x27C {got}, the exe's {want}", r["variant"]));
            }
            if r["bl"] != r["flag40"] {
                differ.push(format!("car 0x{guid:08X} {}: bl {} at 0x449DC0, owner +0x40 {}", r["variant"], r["bl"], r["flag40"]));
            }
            if control != hex(&r["kmh"]) {
                no_spin += 1;
            }
        }
        assert_eq!(differ, Vec::<String>::new(), "frames otherwise than the exe's");
        assert_eq!(copies, [6, 13], "cars whose +0x180 is the record's MaxSpeed, and 0x4360C0's 200");
        assert_eq!(no_spin, 188, "rows whose km/h the speed at the centre of mass changes");

        // The ground slope alone.
        let rows = table_rows(include_str!("../gate_data/car_apply/slope_MM.tsv"));
        assert_eq!(rows.len(), 760, "the slope rows");
        let (mut differ, mut reordered, mut mid) = (Vec::new(), 0, 0);
        for r in &rows {
            let guid = hex(&r["guid"]);
            let mut actor = built[&guid].actor.clone().expect("the car's actor");
            actor.slope_end = f(&r["slope_start"]);
            actor.slope_range = f(&r["slope_range"]);
            set_wheels(&mut actor, &r["wheels"]);
            let got = actor.ground_slope();
            if got.to_bits() != hex(&r["slope"]) {
                differ.push(format!("car 0x{guid:08X} wheels {}: {:08X}, the exe's {}", r["wheels"], got.to_bits(), r["slope"]));
            }
            if got != 0.0 && got != 1.0 {
                mid += 1;
            }
            // Control: the length's squares summed (x² + y²) + z².
            let on: Vec<_> = actor.wheels.iter().filter(|w| w.state_00 > 0.0).collect();
            if !on.is_empty() {
                let inv = sse::div(ONE, on.len() as f32);
                let mut s = [0.0f32; 3];
                for wh in &on {
                    for (k, x) in s.iter_mut().enumerate() {
                        *x = sse::add(wh.normal[k], *x);
                    }
                }
                let a = s.map(|x| sse::mul(inv, x));
                let (x2, y2, z2) = (sse::mul(a[0], a[0]), sse::mul(a[1], a[1]), sse::mul(a[2], a[2]));
                let len = f64::from(sse::add(sse::add(x2, y2), z2)).sqrt();
                let angle = mercs2_core::math::ci_asin(f64::from(sse::add(z2, x2)).sqrt() / f64::from(len as f32)) as f32;
                let t = sse::div(sse::sub(angle, sse::sub(actor.slope_end, actor.slope_range)), actor.slope_range).clamp(0.0, 1.0);
                if sse::sub(ONE, t).to_bits() != hex(&r["slope"]) {
                    reordered += 1;
                }
            }
        }
        assert_eq!(differ, Vec::<String>::new(), "ground slopes otherwise than the exe's");
        assert_eq!((mid, reordered), (175, 21),"rows strictly between 0 and 1; rows the (x² + y²) + z² length changes");

        // The slope's asin domain arm: `0x44CC90` run in the emulator on car 0x000D4ECE with its four wheels in
        // contact (+0x00 = 0.5) on one horizontal normal (`handoff/parity/ws-vehicles14/slope_domain.py`, output
        // `slope_domain.txt`): (normal x, normal z, the exe's +0x178). Two quotients land above 1 (`_CIasin`'s
        // default NaN, errno EDOM), the others at 1 exactly (asin = π/2, t clamped to 1).
        let domain = [
            (0x3F19_999A, 0x3F4C_CCCD, 0x0000_0000u32),
            (0x3E8F_5C29, 0x3F75_C28F, 0x0000_0000),
            (0x3DCC_CCCD, 0x3F7E_B852, 0x0000_0000),
            (0x3F80_0000, 0x0000_0000, 0x0000_0000),
            (0x3F35_04F3, 0x3F35_04F3, 0xFFC0_0000),
            (0x3E99_999A, 0x3F33_3333, 0x0000_0000),
            (0x3DFB_E76D, 0x3EE9_78D5, 0xFFC0_0000),
        ];
        let mut actor = built[&0x000D_4ECE].actor.clone().expect("the car's actor");
        assert_eq!((actor.slope_end.to_bits(), actor.slope_range.to_bits(), actor.wheels.len()), (0x3F49_0FDB, 0x3EB2_B8C2, 4), "the run's car");
        let mut nan = 0;
        for (nx, nz, want) in domain {
            for wh in &mut actor.wheels {
                wh.state_00 = 0.5;
                wh.normal = [f32::from_bits(nx), 0.0, f32::from_bits(nz)];
            }
            let got = actor.ground_slope().to_bits();
            assert_eq!(got, want, "normal {nx:08X},0,{nz:08X}: +0x178 {got:08X}, the exe's {want:08X}");
            nan += usize::from(got == 0xFFC0_0000);
        }
        assert_eq!(nan, 2, "the domain arm's rows");

        // The listener.
        let rows = table_rows(include_str!("../gate_data/car_apply/listener_MM.tsv"));
        assert_eq!(rows.len(), 589, "the listener rows");
        // The script's dynamic partner is another car's body: every car's first body has one motion type.
        let dynamic: BTreeSet<u8> = built.values().map(|b| b.bodies[0].body.motion.motion_type).collect();
        assert_eq!(dynamic.len(), 1, "the cars' first bodies' motion types {dynamic:?}");
        let dynamic = *dynamic.first().expect("one motion type");
        let (mut differ, mut no_test, mut at_least, mut ungated) = (Vec::new(), 0, 0, 0);
        for r in &rows {
            let guid = hex(&r["guid"]);
            let mut l = built[&guid].actor.clone().expect("the car's actor").listener;
            l.points = hex(&r["count_in"]) as i32;
            if r["slot"] == "removed" {
                l.point_removed();
                if format!("{:08X}", l.points as u32) != r["count_out"] {
                    differ.push(format!("car 0x{guid:08X} removed from {}: {:08X}, the exe's {}", r["count_in"], l.points as u32, r["count_out"]));
                }
                continue;
            }
            l.owner_flag_40 = r["gate14"] == "1";
            // The script's partners are linked: the dynamic one is another car's body (its pit test, which the run
            // stops at, is `the_car_listener_arms_are_the_exes`').
            let car = CarPartnerLink::Car(CarPartnerCar { guid: 0, owner_flag_40: true, pit_defence: None, velocity: [0.0; 4], translation: [0.0; 4] });
            let partner = match r["partner"].as_str() {
                "fixed" => CarContactPartner::Entity { motion_type: mercs2_physics::hkp::MOTION_FIXED, link: car },
                "keyframed" => CarContactPartner::Entity { motion_type: mercs2_physics::hkp::motion::MOTION_KEYFRAMED, link: car },
                "dynamic" => CarContactPartner::Entity { motion_type: dynamic, link: car },
                p => panic!("partner {p}"),
            };
            let v = v3(&r["velocity"]);
            let velocity = [v[0], v[1], v[2], 0.0];
            let mut restitution = u8::from_str_radix(&r["restitution_in"], 16).expect("restitution");
            let got = l.point_added(velocity, partner, [0.0; 4], &mut restitution);
            let what = format!("car 0x{guid:08X} +0x14 {} {} partner, velocity {}", r["gate14"], r["partner"], r["velocity"]);
            let arm = |a: &Result<CarContactArm, String>| match a {
                Ok(CarContactArm::Pit(_)) => "pit",
                Ok(CarContactArm::MassChanger) => "mass",
                _ => "-",
            };
            if arm(&got) != r["arm"] {
                differ.push(format!("{what}: arm {}, the exe's {}", arm(&got), r["arm"]));
            }
            match (got, r["reached_407BC0"].as_str()) {
                (Ok(_), "0" | "1") => {
                    let g = format!("{restitution:02X} {:08X}", l.points as u32);
                    if g != format!("{} {}", r["restitution_out"], r["count_out"]) {
                        differ.push(format!("{what}: restitution, count {g}, the exe's {} {}", r["restitution_out"], r["count_out"]));
                    }
                    // Controls: no speed test (the byte kept), and the test as √s ≥ 5.
                    if r["restitution_out"] != r["restitution_in"] {
                        no_test += 1;
                    }
                    let s = sse::add(sse::add(sse::mul(v[0], v[0]), sse::mul(v[1], v[1])), sse::mul(v[2], v[2]));
                    let ge = if f64::from(s).sqrt() >= 5.0 { "00" } else { r["restitution_in"].as_str() };
                    if ge != r["restitution_out"] {
                        at_least += 1;
                    }
                }
                (g, reached) => differ.push(format!("{what}: {g:?}, the exe reached 0x407BC0 {reached} times")),
            }
            let mut ctl = built[&guid].actor.clone().expect("the car's actor").listener;
            if r["reached_407BC0"] == "1" && arm(&ctl.point_added(velocity, partner, [0.0; 4], &mut 0x33)) != r["arm"] {
                ungated += 1;
            }
        }
        assert_eq!(differ, Vec::<String>::new(), "listener answers otherwise than the exe's");
        // The first two counts take the 133 car-arm rows too since the arms are ported (they were errors before).
        assert_eq!((no_test, at_least, ungated), (196, 124, 133),"rows the listener without its speed test changes; with ≥ 5; car-arm rows whose arm the control ignoring +0x14 changes");
    }

    /// A car's body for the gates: the rigid body, and the wakes `0x8DDA50` counted.
    struct TestCarBody {
        body: mercs2_physics::hkp::RigidBody,
        wakes: u32,
    }

    impl CarBody for TestCarBody {
        fn body(&mut self) -> &mut mercs2_physics::hkp::RigidBody {
            &mut self.body
        }
        fn wake(&mut self) {
            self.wakes += 1;
        }
    }

    /// The suspension gate's actor words, body words and wheel words in and out (the notes repo's
    /// `car_suspension.py` `ACTOR`, `BODY`, `WHEEL_IN`, `WHEEL_OUT`).
    const SUSP_ACTOR: [usize; 25] = [0x28, 0x2C, 0x30, 0x34, 0x50, 0x98, 0x16C, 0x174, 0x178, 0x188, 0x18C, 0x190, 0x194, 0x198, 0x19C, 0x1A0, 0x1B0, 0x1B4, 0x1C8, 0x1CC, 0x208, 0x20C, 0x210, 0x278, 0x27C];
    fn susp_body_words() -> Vec<usize> {
        (0xE0..0x140).step_by(4).chain((0x190..0x1C0).step_by(4)).collect()
    }
    fn susp_wheel_in() -> Vec<usize> {
        [0x00, 0x04, 0x08, 0x0C, 0x10, 0x14, 0x18, 0x1C, 0x20, 0x24, 0x28, 0x2C, 0x30, 0x34, 0x84, 0x90].into_iter().chain((0xB0..0x120).step_by(4)).chain([0x120]).collect()
    }
    fn susp_wheel_out() -> Vec<usize> {
        [0x00, 0x04, 0x08, 0x0C, 0x10, 0x14, 0x18, 0x34].into_iter().chain((0x48..0x78).step_by(4)).chain([0x84, 0x90, 0x94, 0x98]).collect()
    }
    /// `0x44F050`'s static: its guard word and its value word.
    const SUSP_GUARD: usize = 0x19C_614C;
    const SUSP_LATCH: usize = 0x19C_6148;

    fn hex_words(s: &str) -> Vec<u32> {
        s.split(',').map(hex).collect()
    }

    fn set_actor_word(a: &mut CarActor, off: usize, bits: u32) {
        let f = f32::from_bits(bits);
        match off {
            0x28 => a.steer_input = f,
            0x2C => a.throttle = f,
            0x30 => a.brake = f,
            0x34 => a.handbrake = f,
            0x50 => a.handbrake_ramp = f,
            0x3C => a.donut_steer = f,
            0x40 => a.donut_time = f,
            0x44 => a.donut_ramp = f,
            0x94..=0x168 => set_gearbox_word(&mut a.gearbox, off - 0x94, bits),
            0x184 => a.reverse_max_speed = f,
            0x1E8 => a.donut_side_power = f,
            0x1EC => a.donut_boost = f,
            0x274 => a.reverse_timer = f,
            0x16C => a.speed_ratio = f,
            0x174 => a.speed_kmh = f,
            0x178 => a.slope_factor = f,
            0x188 => a.steer_speed = f,
            0x18C => a.steering_inertia = f,
            0x190 | 0x194 | 0x198 => a.high_speed_steer_loss[(off - 0x190) / 4] = f,
            0x19C => a.steer_no_input_inertia = f,
            0x1A0 => a.steer_diff_sign_inertia = f,
            0x1A4 => a.max_steer_angle = f,
            0x1B0 => a.susp_steer_sway_amp = f,
            0x1B4 => a.hi_speed_grip = f,
            0x1C8 => a.low_speed_steer_speed = f,
            0x1CC => a.low_speed_limit = f,
            0x208 => {
                assert!(bits as usize <= a.wheels.len(), "+0x208 {bits} past the actor's {} wheels", a.wheels.len());
                a.wheels.truncate(bits as usize);
            }
            0x20C | 0x210 => a.pit_wheel_friction[(off - 0x20C) / 4] = f,
            0x278 => a.pit_blend_span = f,
            0x27C => a.timer = f,
            0x180 => a.max_speed = f,
            0x200 => a.slope_end = f,
            0x204 => a.slope_range = f,
            0x26C => a.age = f,
            0x38 => a.pitch_input = f,
            0x48 => a.handbrake_charge = f,
            0x4C => a.low_speed_steer = f,
            0x1B8 => a.linear_dampening = f,
            0x1BC..=0x1C4 => a.ang_dampening[(off - 0x1BC) / 4] = f,
            0x1F4 => a.handbrake_extra_boost = f,
            0x1F8 => a.gravity_factor = f,
            0x1FC => a.low_speed_steer_boost = f,
            0x218..=0x254 => *bike_word(&mut a.bike, off) = f,
            0x270 => a.bike_steer = f,
            _ => panic!("actor word +0x{off:X}"),
        }
    }

    /// The `Bike*` copy at actor offset `off` (`+0x218`..`+0x254`).
    fn bike_word(b: &mut CarBikeTuning, off: usize) -> &mut f32 {
        match off {
            0x218 => &mut b.roll_ang_vel_for_max_roll,
            0x21C => &mut b.roll_angle_at_lo_speed,
            0x220 => &mut b.roll_angle_at_hi_speed,
            0x224 => &mut b.roll_angle_from_input,
            0x228 => &mut b.roll_stability_strength,
            0x22C => &mut b.wheelie_pitch,
            0x230 => &mut b.wheelie_pitch_strength_up,
            0x234 => &mut b.wheelie_pitch_strength_down,
            0x238 => &mut b.wheelie_pitch_hi_speed_ratio,
            0x23C => &mut b.wheelie_steer_ability,
            0x240 => &mut b.wheelie_side_damp,
            0x244 => &mut b.extra_damp_roll,
            0x248 => &mut b.extra_damp_pitch,
            0x24C => &mut b.extra_damp_yaw,
            0x250 => &mut b.air_control_yaw,
            0x254 => &mut b.air_control_pitch,
            _ => panic!("bike word +0x{off:X}"),
        }
    }

    /// The gearbox block's word at `off` (`0x44FC10`'s layout).
    fn gearbox_word(g: &CarGearbox, off: usize) -> u32 {
        match off {
            0x00 => g.clutch.to_bits(),
            0x04 => g.gear as u32,
            0x08 => g.drive.to_bits(),
            0x0C => g.rpm.to_bits(),
            0x10..=0x4C => g.torques[(off - 0x10) / 4].to_bits(),
            0x50 => g.count,
            0x54..=0x68 => g.ratios[(off - 0x54) / 4].to_bits(),
            0x6C => g.upshift_rpm.to_bits(),
            0x70 => g.downshift_rpm.to_bits(),
            0x74 => g.min_rpm.to_bits(),
            0x78 => g.opt_rpm.to_bits(),
            0x7C => g.max_rpm.to_bits(),
            0x80 => g.slip_rpm.to_bits(),
            0x84 => g.clutch_delay.to_bits(),
            0x88 => g.primary.to_bits(),
            0x8C..=0xC8 => g.shares[(off - 0x8C) / 4].to_bits(),
            0xCC => g.engine_torque.to_bits(),
            0xD0 | 0xD4 => g.torque_factors[(off - 0xD0) / 4].to_bits(),
            _ => panic!("gearbox word +0x{off:X}"),
        }
    }

    fn set_gearbox_word(g: &mut CarGearbox, off: usize, bits: u32) {
        let f = f32::from_bits(bits);
        match off {
            0x00 => g.clutch = f,
            0x04 => g.gear = bits as i32,
            0x08 => g.drive = f,
            0x0C => g.rpm = f,
            0x10..=0x4C => g.torques[(off - 0x10) / 4] = f,
            0x50 => g.count = bits,
            0x54..=0x68 => g.ratios[(off - 0x54) / 4] = f,
            0x6C => g.upshift_rpm = f,
            0x70 => g.downshift_rpm = f,
            0x74 => g.min_rpm = f,
            0x78 => g.opt_rpm = f,
            0x7C => g.max_rpm = f,
            0x80 => g.slip_rpm = f,
            0x84 => g.clutch_delay = f,
            0x88 => g.primary = f,
            0x8C..=0xC8 => g.shares[(off - 0x8C) / 4] = f,
            0xCC => g.engine_torque = f,
            0xD0 | 0xD4 => g.torque_factors[(off - 0xD0) / 4] = f,
            _ => panic!("gearbox word +0x{off:X}"),
        }
    }

    fn set_wheel_word(w: &mut CarActorWheel, off: usize, bits: u32) {
        let f = f32::from_bits(bits);
        match off {
            0x00 => w.state_00 = f,
            0x04 => w.ramp_04 = f,
            0x08 => w.extension = f,
            0x0C => w.steer_share = f,
            0x10 => w.fwd_share = f,
            0x14 => w.side_share = f,
            0x18 => w.rev_blend = f,
            0x1C..=0x24 => w.normal[(off - 0x1C) / 4] = f,
            0x28..=0x30 => w.hit_point[(off - 0x28) / 4] = f,
            0x34 => w.hit_guid = bits,
            0x38 => w.surface = [bits as u16, (bits >> 16) as u16],
            0x3C => w.surface_flag = bits as u8,
            0x40 => w.link_index = bits,
            0x84 => w.shown_steer = f,
            0x90 => w.steer_angle = f,
            0xB0..=0xEC => w.transform[(off - 0xB0) / 4] = f,
            0xF0 => w.cast_length = f,
            0xF4 => w.strength = f,
            0xF8 => w.damp = f,
            0xFC => w.friction_fwd = f,
            0x100 => w.friction_side = f,
            0x104 => w.grip = f,
            0x108 => w.radius = f,
            0x10C => w.steer_max_angle = f,
            0x110 => w.emergency_brake = f,
            0x114 => w.brake = f,
            0x118 => w.brake_override = f,
            0x11C => w.rev180_friction = f,
            0x120 => w.steers = bits & 0xFF != 0,
            _ => panic!("wheel word +0x{off:X}"),
        }
    }

    fn wheel_word(w: &CarActorWheel, off: usize) -> u32 {
        match off {
            0x00 => w.state_00.to_bits(),
            0x04 => w.ramp_04.to_bits(),
            0x08 => w.extension.to_bits(),
            0x0C => w.steer_share.to_bits(),
            0x10 => w.fwd_share.to_bits(),
            0x14 => w.side_share.to_bits(),
            0x18 => w.rev_blend.to_bits(),
            0x1C..=0x24 => w.normal[(off - 0x1C) / 4].to_bits(),
            0x28..=0x30 => w.hit_point[(off - 0x28) / 4].to_bits(),
            0x34 => w.hit_guid,
            0x38 => u32::from(w.surface[0]) | u32::from(w.surface[1]) << 16,
            0x40 => w.link_index,
            0x48..=0x50 => w.hardpoint[(off - 0x48) / 4].to_bits(),
            0x54..=0x5C => w.contact[(off - 0x54) / 4].to_bits(),
            0x60..=0x68 => w.forward[(off - 0x60) / 4].to_bits(),
            0x6C..=0x74 => w.side[(off - 0x6C) / 4].to_bits(),
            0x84 => w.shown_steer.to_bits(),
            0x90 => w.steer_angle.to_bits(),
            0x94 => w.fwd_coef.to_bits(),
            0x98 => w.side_coef.to_bits(),
            0xFC => w.friction_fwd.to_bits(),
            0x100 => w.friction_side.to_bits(),
            0x104 => w.grip.to_bits(),
            0x110 => w.emergency_brake.to_bits(),
            0x114 => w.brake.to_bits(),
            _ => panic!("wheel word +0x{off:X}"),
        }
    }

    fn set_body_word(b: &mut mercs2_physics::hkp::RigidBody, off: usize, bits: u32) {
        let (m, f) = (&mut b.motion, f32::from_bits(bits));
        match off {
            0xE0..=0x10C => m.rotation[(off - 0xE0) / 16][(off - 0xE0) % 16 / 4] = f,
            0x110..=0x11C => m.translation[(off - 0x110) / 4] = f,
            0x120..=0x12C => m.com0[(off - 0x120) / 4] = f,
            0x130..=0x13C => m.com1[(off - 0x130) / 4] = f,
            0x190..=0x19C => m.inertia_and_mass_inv[(off - 0x190) / 4] = f,
            0x1A0..=0x1AC => m.linear_velocity[(off - 0x1A0) / 4] = f,
            0x1B0..=0x1BC => m.angular_velocity[(off - 0x1B0) / 4] = f,
            _ => panic!("body word +0x{off:X}"),
        }
    }

    /// One suspension gate row's state: the actor, its body, and `0x44F050`'s static (guard, value).
    struct SuspState {
        actor: CarActor,
        car: TestCarBody,
        guard: u32,
        value: u32,
    }

    /// The capture's state of car `guid` (the base table's row `base`) on the actor and body `b` builds,
    /// with the row's overrides `over` written over it, as the script writes them.
    fn susp_state(b: &CarBuild, base: &HashMap<String, String>, over: &str) -> SuspState {
        let mut actor = b.actor.clone().expect("the car's actor");
        for (off, w) in SUSP_ACTOR.iter().zip(hex_words(&base["actor"])) {
            set_actor_word(&mut actor, *off, w);
        }
        actor.moving_forward = u8::from_str_radix(&base["byte280"], 16).expect("byte +0x280");
        let wheels: Vec<&str> = base["wheels"].split(';').collect();
        assert_eq!(wheels.len(), actor.wheels.len(), "the base row's wheels");
        for (wh, s) in actor.wheels.iter_mut().zip(wheels) {
            for (off, w) in susp_wheel_in().into_iter().zip(hex_words(s)) {
                set_wheel_word(wh, off, w);
            }
        }
        let first = &b.bodies[0].body;
        let mut body = mercs2_physics::hkp::RigidBody::new(first.motion.clone(), first.material, first.uid, first.process_contact_callback_delay);
        for (off, w) in susp_body_words().into_iter().zip(hex_words(&base["body"])) {
            set_body_word(&mut body, off, w);
        }
        let (mut guard, mut value) = (hex(&base["guard"]), hex(&base["latch"]));
        if over != "-" {
            for o in over.split(',') {
                let (k, v) = o.split_once('=').expect("an override");
                let (kind, off) = k.split_once('+').expect("an override's offset");
                let (off, bits) = (usize::from_str_radix(off, 16).expect("offset"), hex(v));
                match kind {
                    "a" if off == 0x280 => actor.moving_forward = bits as u8,
                    "a" => set_actor_word(&mut actor, off, bits),
                    "b" => set_body_word(&mut body, off, bits),
                    "w*" => actor.wheels.iter_mut().for_each(|w| set_wheel_word(w, off, bits)),
                    "g" if off == SUSP_GUARD => guard = bits,
                    "g" if off == SUSP_LATCH => value = bits,
                    w => set_wheel_word(&mut actor.wheels[w.trim_start_matches('w').parse::<usize>().expect("a wheel index")], off, bits),
                }
            }
        }
        SuspState { actor, car: TestCarBody { body, wakes: 0 }, guard, value }
    }

    /// What the suspension left, as the rows table words it: `+0x50`, the velocities, the static's
    /// two words, the wakes and the wheels' out words.
    fn susp_out(s: &SuspState, latch: CarGripLatch) -> [String; 6] {
        let m = &s.car.body.motion;
        let (guard, value) = match latch.value {
            Some(v) => (s.guard | 1, v.to_bits()),
            None => (s.guard, s.value),
        };
        [
            format!("{:08X}", s.actor.handbrake_ramp.to_bits()),
            m.linear_velocity.iter().chain(&m.angular_velocity).map(|x| format!("{:08X}", x.to_bits())).collect::<Vec<_>>().join(","),
            format!("{guard:08X}"),
            format!("{value:08X}"),
            s.car.wakes.to_string(),
            s.actor.wheels.iter().map(|w| susp_wheel_out().into_iter().map(|o| format!("{:08X}", wheel_word(w, o))).collect::<Vec<_>>().join(",")).collect::<Vec<_>>().join(";"),
        ]
    }

    /// applyAction part (b), the suspension and tyres `0x449DC0`, on the car actors of
    /// `20261021_chris-jacobs-mid-mission`: the tables `gate_data/car_susp/{base,rows,counts}_MM.tsv`, made
    /// by the notes repo's
    /// [`vehicle_bodies/gate/car_suspension.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/vehicle_bodies/gate/car_suspension.py),
    /// which runs the exe's `0x449DC0` and its whole tree in the emulator on the capture (the wake
    /// `0x8DDA50` hooked and counted) with each row's overrides written over the capture's actor, body,
    /// wheels and `0x44F050`'s static:
    ///
    /// - 45 variants per car (855 rows: the capture; throttle, brake, handbrake and their arms; the
    ///   handbrake ramp's four arms; reverse; the pit blend; dt 1/30, 0.1 and 20; no hits, hits above,
    ///   far below and across the cast, lapsed contacts; both steering modes and their arms; no low-speed
    ///   limit, no steering lock; rebound with and without the pit timer; no grip, no cast length; two
    ///   wheels, split axles, none; the static unset with and without the brake, and held at 0.5; the body
    ///   rolled 30°): [`CarActor::suspension`] leaves `+0x50`, the body's velocities, the static, the
    ///   number of wakes and every wheel's out words as the exe does, bit for bit. The script checks the
    ///   exe writes nothing else outside the stack, and lists the branches: every conditional jump of the
    ///   tree runs both ways but the null-wheel tests of `0x44A550`, the signed count `fild` of `0x44F39E`,
    ///   `0 > |y|·5` (`0x44F53B`) and `1 + |q|² = 0` (`0x44F792`), none of which a held value can take.
    /// - `0x44A550` alone on 247 rows (0 to 16 wheel slots, states 0.4, 0.2, 0.4 ± an ulp and a NaN):
    ///   [`car_contacts`] gives each count.
    /// - The ctor's copies that the owner update's reload `0x449C70` leaves alone (actor `+0x194`,
    ///   `+0x198`, `+0x19C`, `+0x1A0`, `+0x1B0`, `+0x1C8`, `+0x1CC`, `+0x20C`, `+0x210`, `+0x278`; each
    ///   wheel's `+0xF0`..`+0xF8`, `+0x108`, `+0x10C`, `+0x118`, `+0x11C`, `+0x120`) are the capture's on
    ///   all 19 cars.
    ///
    /// Negative controls (pinned counts, each computed): every wheel's steering flag flipped changes
    /// rows; the static held at 0.9 where the capture holds it at 0 changes rows.
    #[test]
    fn the_mid_mission_cars_suspension_is_the_exes() {
        let mut w = open_vz_wad();
        let templates = crate::worldutil::TemplateRecords::load(&mut crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap()).unwrap_or_else(|e| panic!("{e}"));
        let cars = car_records();
        let wheels = car_wheels();
        let mut built: HashMap<u32, CarBuild> = HashMap::new();
        for c in captured_cars() {
            let record = cars.get(&c.template).unwrap_or_else(|| panic!("template 0x{:08X} has no record", c.template));
            let m = unit(&mut w, c.model);
            let physics = templates.physics.get(&c.template).copied().unwrap_or_default();
            let records = CarRecords { physics: record, wheels: wheels.get(&c.template).map(Vec::as_slice).unwrap_or(&[]) };
            let b = car(records, &m, c.guid, &physics, IDENTITY_MATRIX, EnableBits { words: c.enable.clone() }, SystemGroups::Owner(c.groups)).unwrap_or_else(|e| panic!("car 0x{:08X}: {e}", c.guid));
            built.insert(c.guid, b);
        }
        assert_eq!(built.len(), 19, "the capture's cars");
        let base: HashMap<u32, HashMap<String, String>> = table_rows(include_str!("../gate_data/car_susp/base_MM.tsv")).into_iter().map(|r| (hex(&r["guid"]), r)).collect();
        assert_eq!(base.len(), 19, "the base rows");

        // The ctor's copies the reload 0x449C70 leaves alone.
        let mut copies = Vec::new();
        for (guid, b) in &built {
            let a = b.actor.as_ref().expect("the car's actor");
            let got = [a.high_speed_steer_loss[1], a.high_speed_steer_loss[2], a.steer_no_input_inertia, a.steer_diff_sign_inertia, a.susp_steer_sway_amp, a.low_speed_steer_speed, a.low_speed_limit, a.pit_wheel_friction[0], a.pit_wheel_friction[1], a.pit_blend_span].map(f32::to_bits);
            let want: Vec<u32> = SUSP_ACTOR.iter().zip(hex_words(&base[guid]["actor"])).filter(|(o, _)| [0x194, 0x198, 0x19C, 0x1A0, 0x1B0, 0x1C8, 0x1CC, 0x20C, 0x210, 0x278].contains(*o)).map(|(_, w)| w).collect();
            if got.to_vec() != want {
                copies.push(format!("car 0x{guid:08X}: actor copies {got:08X?}, the capture's {want:08X?}"));
            }
            for (k, (wh, s)) in a.wheels.iter().zip(base[guid]["wheels"].split(';')).enumerate() {
                let held: HashMap<usize, u32> = susp_wheel_in().into_iter().zip(hex_words(s)).collect();
                let got = [wh.cast_length, wh.strength, wh.damp, wh.radius, wh.steer_max_angle, wh.brake_override, wh.rev180_friction].map(f32::to_bits);
                let want = [0xF0, 0xF4, 0xF8, 0x108, 0x10C, 0x118, 0x11C].map(|o| held[&o]);
                if got != want || wh.steers != (held[&0x120] & 0xFF != 0) {
                    copies.push(format!("car 0x{guid:08X} wheel {k}: {got:08X?} steers {}, the capture's {want:08X?} {:08X}", wh.steers, held[&0x120]));
                }
            }
        }
        assert_eq!(copies, Vec::<String>::new(), "ctor copies otherwise than the capture's");

        // The suspension.
        let rows = table_rows(include_str!("../gate_data/car_susp/rows_MM.tsv"));
        assert_eq!(rows.len(), 855, "the suspension rows");
        let (mut differ, mut flipped, mut held_latch) = (Vec::new(), 0, 0);
        for r in &rows {
            let guid = hex(&r["guid"]);
            let dt = f32::from_bits(hex(&r["dt"]));
            let run = |s: &mut SuspState| {
                let mut latch = CarGripLatch { value: (s.guard & 1 == 1).then_some(f32::from_bits(s.value)) };
                s.actor.suspension(&mut s.car, dt, &mut latch);
                susp_out(s, latch)
            };
            let want = [&r["a50"], &r["velocities"], &r["guard"], &r["latch"], &r["wakes"], &r["wheels"]].map(|s| s.to_string());
            let mut s = susp_state(&built[&guid], &base[&guid], &r["overrides"]);
            let got = run(&mut s);
            if got != want {
                let names = ["+0x50", "velocities", "guard", "static", "wakes", "wheels"];
                let which: Vec<String> = names.iter().zip(got.iter().zip(&want)).filter(|(_, (g, w))| g != w).map(|(n, (g, w))| format!("{n} {g}, the exe's {w}")).collect();
                differ.push(format!("car 0x{guid:08X} {}: {}", r["variant"], which.join("; ")));
            }
            // Controls.
            let mut c = susp_state(&built[&guid], &base[&guid], &r["overrides"]);
            c.actor.wheels.iter_mut().for_each(|w| w.steers = !w.steers);
            if run(&mut c) != want {
                flipped += 1;
            }
            let mut c = susp_state(&built[&guid], &base[&guid], &r["overrides"]);
            if c.guard & 1 == 1 && c.value == 0 {
                c.value = f32::from_bits(CAR_RAMP_04_RATE).to_bits();
                if run(&mut c) != want {
                    held_latch += 1;
                }
            }
        }
        assert_eq!(differ, Vec::<String>::new(), "suspensions otherwise than the exe's");
        assert_eq!((flipped, held_latch), (833, 561), "rows the steering flags flipped change; rows the static held at 0.9 changes");

        // 0x44A550 alone.
        let rows = table_rows(include_str!("../gate_data/car_susp/counts_MM.tsv"));
        assert_eq!(rows.len(), 247, "the count rows");
        for r in &rows {
            let guid = hex(&r["guid"]);
            let proto = built[&guid].actor.as_ref().expect("the car's actor").wheels[0].clone();
            let states: Vec<CarActorWheel> = if r["states"] == "-" { Vec::new() } else { hex_words(&r["states"]) }
                .into_iter()
                .map(|s| CarActorWheel { state_00: f32::from_bits(s), ..proto.clone() })
                .collect();
            assert_eq!(car_contacts(&states).to_string(), r["count"], "car 0x{guid:08X} n {} states {}", r["n"], r["states"]);
        }
    }

    /// One addRayHit `0x412D70` of the exe's phantom cast: the root collidable, the cdBody chain's keys
    /// from the leaf up to the root, and the output's normal, hitFraction and extraInfo words, then the
    /// collector's earlyOut (`+0x4`) as the call found it.
    struct CastAdd {
        root: u32,
        chain: Vec<u32>,
        out: Vec<u32>,
    }

    /// The phantom casts `0x8DE750` of one wheel-cast gate row, replayed in order: each request (from, to,
    /// the enable byte, filterInfo) is compared with the exe's, and the addRayHit calls the exe's cast made
    /// are fed to the port's collector in the exe's order, the collector's earlyOut before each compared
    /// with the exe's (what the real cast prunes by). A request or earlyOut otherwise than the exe's, or a
    /// cast the exe did not make, is counted in `differ` (the controls count it).
    struct CastReplay {
        casts: std::collections::VecDeque<(Vec<u32>, Vec<CastAdd>)>,
        differ: Vec<String>,
    }

    /// `f` on the cdBody chain whose keys, root first, are `keys` (the leaf the last). The collectors read
    /// the keys and the parents alone, so the transforms are zero.
    fn cd_chain<R>(keys: &[u32], parent: Option<&mercs2_physics::hkp::raycast::CdBody>, f: &mut dyn FnMut(&mercs2_physics::hkp::raycast::CdBody) -> R) -> R {
        let b = mercs2_physics::hkp::raycast::CdBody { key: keys[0], motion: [0.0; 16], parent };
        if keys.len() == 1 {
            f(&b)
        } else {
            cd_chain(&keys[1..], Some(&b), f)
        }
    }

    impl PhantomRayCast<u32> for CastReplay {
        fn cast_ray(&mut self, input: &mercs2_physics::hkp::raycast::WorldRayCastInput, collector: &mut dyn mercs2_physics::hkp::raycast::WorldRayHitCollector<u32>) -> Result<(), String> {
            let Some((want, adds)) = self.casts.pop_front() else {
                self.differ.push("a castRay the exe did not make".into());
                return Ok(());
            };
            let got: Vec<u32> = input.from.iter().chain(&input.to).map(|x| x.to_bits()).chain([u32::from(input.enable_shape_collection_filter), input.filter_info]).collect();
            if got != want {
                self.differ.push(format!("castRay request {got:08X?}, the exe's {want:08X?}"));
            }
            for a in adds {
                if collector.early_out().to_bits() != a.out[6] {
                    self.differ.push(format!("earlyOut {:08X} before an addRayHit, the exe's {:08X}", collector.early_out().to_bits(), a.out[6]));
                }
                let mut out = mercs2_physics::hkp::raycast::RayOutput::new();
                out.normal = [0, 1, 2, 3].map(|k| f32::from_bits(a.out[k]));
                out.hit_fraction = f32::from_bits(a.out[4]);
                out.extra_info = a.out[5];
                let root_first: Vec<u32> = a.chain.iter().rev().copied().collect();
                cd_chain(&root_first, None, &mut |leaf| collector.add_ray_hit(a.root, leaf, &out))?;
            }
            Ok(())
        }
    }

    /// The hit roots of the wheel-cast gate: each one's link owner and link index as the capture holds
    /// them, and its shape: the port's terrain tile at the root's place, built as the streamer builds it.
    struct CastLinks {
        roots: HashMap<u32, (u32, u32, RootShape)>,
    }

    /// The phantom casts of a wheel-cast gate row ([`CastReplay`]) on a world that holds the owner's
    /// phantom: the replay stands in for its castRay `0x8DE750`, and `links` answers the hit roots.
    struct CastReplayWorld<'a> {
        world: &'a mut HavokWorld,
        listener: mercs2_physics::hkp::NoListener,
        replay: std::cell::RefCell<CastReplay>,
        links: &'a CastLinks,
    }

    impl CarRayWorld<u32> for CastReplayWorld<'_> {
        fn havok(&mut self) -> (&mut HavokWorld, &mut dyn EntityListener) {
            (&mut *self.world, &mut self.listener)
        }
        fn cast_ray(&self, _phantom: usize, input: &mercs2_physics::hkp::raycast::WorldRayCastInput, collector: &mut dyn mercs2_physics::hkp::raycast::WorldRayHitCollector<u32>) -> Result<(), String> {
            self.replay.borrow_mut().cast_ray(input, collector)
        }
        fn owner_of(&self, root: u32) -> Option<u32> {
            self.links.roots.get(&root).map(|r| r.0)
        }
        fn link_index(&self, root: u32) -> Result<u32, String> {
            self.links.roots.get(&root).map(|r| r.1).ok_or_else(|| format!("root 0x{root:08X} is not in the roots table"))
        }
        fn shape(&self, root: u32) -> Result<&RootShape, String> {
            self.links.roots.get(&root).map(|r| &r.2).ok_or_else(|| format!("root 0x{root:08X} is not in the roots table"))
        }
    }

    /// One wheel-cast gate row's state: the actor, its body, the owner and its byte `+0x40`, the world that
    /// holds the owner's phantom (the captured box, not in the world's broadphase: the replay reads no
    /// member), and the main link's shape (the port's first body's).
    struct CastState {
        actor: CarActor,
        body: mercs2_physics::hkp::RigidBody,
        owner: CarRayOwner,
        flag40: bool,
        world: HavokWorld,
        root: RootShape,
    }

    /// The wheel words the wheel-cast tables hold in (the notes repo's `car_wheel_cast.py` `WHEEL_IN`).
    fn cast_wheel_in() -> Vec<usize> {
        (0x00..0x44).step_by(4).chain((0xB0..0xF4).step_by(4)).chain([0x108]).collect()
    }

    /// The capture's state of car `guid` (the base row `base`) on the actor `b` builds, with the row's
    /// overrides `over` written over it, as `car_wheel_cast.py` writes them.
    fn cast_state(b: &CarBuild, guid: u32, base: &HashMap<String, String>, over: &str) -> CastState {
        let mut actor = b.actor.clone().expect("the car's actor");
        actor.cast_index = hex(&base["cast_index"]) as i32;
        actor.can_crush = hex(&base["can_crush"]) != 0;
        let wheels: Vec<&str> = base["wheels"].split(';').collect();
        assert_eq!(wheels.len(), actor.wheels.len(), "the base row's wheels");
        for (wh, s) in actor.wheels.iter_mut().zip(wheels) {
            for (off, w) in cast_wheel_in().into_iter().zip(hex_words(s)) {
                set_wheel_word(wh, off, w);
            }
        }
        let first = &b.bodies[0].body;
        let mut body = mercs2_physics::hkp::RigidBody::new(first.motion.clone(), first.material, first.uid, first.process_contact_callback_delay);
        for (off, w) in susp_body_words().into_iter().zip(hex_words(&base["body"])) {
            set_body_word(&mut body, off, w);
        }
        let p = hex_words(&base["phantom"]);
        let mut aabb = [[0.0f32; 4]; 2];
        for (k, w) in p.iter().enumerate() {
            aabb[k / 4][k % 4] = f32::from_bits(*w);
        }
        let mut owner = CarRayOwner::new(guid, b.groups[0]);
        let phantom_on = hex(&base["phantom_on"]) != 0;
        let mut flag40 = hex(&base["flag40"]) != 0;
        if over != "-" {
            for o in over.split(',') {
                let (k, v) = o.split_once('=').expect("an override");
                let (kind, off) = k.split_once('+').expect("an override's offset");
                let (off, bits) = (usize::from_str_radix(off, 16).expect("offset"), hex(v));
                match kind {
                    "a" if off == 0x170 => actor.cast_index = bits as i32,
                    "a" => set_actor_word(&mut actor, off, bits),
                    "a8" if off == 0x258 => actor.can_crush = bits != 0,
                    "b" => set_body_word(&mut body, off, bits),
                    "w*" => actor.wheels.iter_mut().for_each(|w| set_wheel_word(w, off, bits)),
                    "o" if off == 0x10 => owner.guid = bits,
                    "o8" if off == 0x40 => flag40 = bits != 0,
                    "p" => {
                        assert!(phantom_on, "a box override on an owner without its phantom");
                        let k = (off - 0xA0) / 4;
                        aabb[k / 4][k % 4] = f32::from_bits(bits);
                    }
                    w if w.starts_with('w') => set_wheel_word(&mut actor.wheels[w.trim_start_matches('w').parse::<usize>().expect("a wheel index")], off, bits),
                    _ => panic!("override {o}"),
                }
            }
        }
        let mut world = HavokWorld::default();
        if phantom_on {
            owner.phantom = Some(world.create_aabb_phantom(AabbPhantom::new(&FloatAabb { min: aabb[0], max: aabb[1] }, 0)));
        }
        let root = b.bodies[0].shape.as_ref().expect("the car's body shape").to_root_shape().unwrap_or_else(|e| panic!("{e}"));
        CastState { actor, body, owner, flag40, world, root }
    }

    /// The exe's casts of a row's `casts` column.
    fn cast_script(text: &str) -> std::collections::VecDeque<(Vec<u32>, Vec<CastAdd>)> {
        if text == "-" {
            return Default::default();
        }
        text.split(';')
            .map(|c| {
                let mut parts = c.split('|');
                let request = hex_words(parts.next().expect("a request"));
                let adds = parts
                    .filter(|a| *a != "-")
                    .map(|a| {
                        let f: Vec<&str> = a.split(':').collect();
                        CastAdd { root: hex(f[0]), chain: f[1].split('.').map(hex).collect(), out: f[2].split('.').map(hex).collect() }
                    })
                    .collect();
                (request, adds)
            })
            .collect()
    }

    /// The row's stop as the rows table words it (0 none, 1 `0x44CE10`, 2 the crush `0x412710`): a run that
    /// returns with the owner's `+0x40` set reaches the forward cast `0x44CE10` at the schedule's tail, where the
    /// exe runs stop ([`CarActor::after_casts`] is not run here; the forward cast's own gate is
    /// `the_mid_mission_cars_forward_cast_is_the_exes`).
    fn cast_stop(r: &Result<(), String>, flag40: bool) -> String {
        match r {
            Ok(()) if flag40 => "1".to_string(),
            Ok(()) => "0".to_string(),
            Err(e) if e.contains("0x412710") => "2".to_string(),
            Err(e) => format!("error: {e}"),
        }
    }

    /// The row's outcome as the rows table words it: the cast index, the stop ([`cast_stop`]), each counted
    /// wheel's words `+0x1C`..`+0x40` (`+0x3C` as its byte), and what the replay counted.
    fn cast_run(s: &mut CastState, links: &CastLinks, casts: std::collections::VecDeque<(Vec<u32>, Vec<CastAdd>)>, dt: f32, first: bool) -> (String, String, String, Vec<String>) {
        let mut rw = CastReplayWorld { world: &mut s.world, listener: mercs2_physics::hkp::NoListener, replay: std::cell::RefCell::new(CastReplay { casts, differ: Vec::new() }), links };
        let main_link = Some(CarMainLink { shape: &s.root, transform: body_transform(&s.body) });
        let r = s.actor.wheel_casts(&s.body, s.flag40, &mut CarRays { owner: &mut s.owner, main_link, world: &mut rw }, dt, first);
        let mut replay = rw.replay.into_inner();
        let stop = cast_stop(&r, s.flag40);
        if !replay.casts.is_empty() {
            replay.differ.push(format!("{} castRay calls of the exe not made", replay.casts.len()));
        }
        let wheels = s
            .actor
            .wheels
            .iter()
            .map(|w| {
                (0x1C..0x44)
                    .step_by(4)
                    .map(|o| if o == 0x3C { format!("{:02X}", w.surface_flag) } else { format!("{:08X}", wheel_word(w, o)) })
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .collect::<Vec<_>>()
            .join(";");
        (format!("{:08X}", s.actor.cast_index as u32), stop, if wheels.is_empty() { "-".into() } else { wheels }, replay.differ)
    }

    /// applyAction's companion in part (b): the wheel cast schedule `0x44D9B0` (the actor's slot 9, which
    /// the substep walker `0x416AD0` runs), the per-wheel cast `0x44E2C0`, the owner raycast `0x432A30` and
    /// the phantom toggle `0x4327D0` on the car actors of `20261021_chris-jacobs-mid-mission`: the tables
    /// `gate_data/car_cast/{base,roots,rows}_MM.tsv`, made by the notes repo's
    /// [`vehicle_bodies/gate/car_wheel_cast.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/vehicle_bodies/gate/car_wheel_cast.py),
    /// which runs the exe's `0x44D9B0` and its whole tree in the emulator on the capture, the phantom's
    /// castRay `0x8DE750` included over the capture's own overlap lists (`+0xC0`, `+0xC4`), and records each
    /// `0x8DE750` request and each addRayHit its collidables made. The port's phantom cast is the replay of
    /// those calls ([`CastReplay`]); the rest is the port's: the schedule, the ray, the phantom box's
    /// inset and the clip `0x414090`, the game collector `0x435190` with the owner's guid as its ignore key
    /// and Havok's closest hit, the record `0x414530` (its point and fraction on the caller's segment, the
    /// surface `0x40E240` on the port's terrain tile at the root's place) and the wheel's stores.
    ///
    /// 20 variants per car (380 rows: the capture with `first` 1 and 0; every wheel with `first` 0 and 1;
    /// fast, a squared speed of exactly 625, a diverging normal, a cosine of exactly 0.95; the round robin's
    /// last index; the owner's `+0x40` set (stopped at `0x44CE10`) and clear; the body moved out of the
    /// phantom's box; the box's top and bottom cut into the rays, and the box above them; the owner's
    /// ignore key set to the ground's owner; no wheels, one wheel; `CanCrush` (stopped at `0x412710`); a
    /// wheel's lapsed hit resetting the round robin): each row's requests, cast index, stop and every
    /// wheel's `+0x1C`..`+0x40` (`+0x3C` its byte; `+0x3D` is the exe's undefined stack byte, catalog #56)
    /// are the exe's, bit for bit.
    ///
    /// Negative controls (pinned counts, each computed): `first` flipped changes 145 rows; the ignore key
    /// one above the owner's guid changes the 19 rows whose key is the ground's owner; the body 0.01 m
    /// higher changes every one of the 269 rows with a cast (its requests).
    #[test]
    fn the_mid_mission_cars_wheel_casts_are_the_exes() {
        let mut w = open_vz_wad();
        let templates = crate::worldutil::TemplateRecords::load(&mut crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap()).unwrap_or_else(|e| panic!("{e}"));
        let cars = car_records();
        let wheels = car_wheels();
        let mut built: HashMap<u32, CarBuild> = HashMap::new();
        for c in captured_cars() {
            let record = cars.get(&c.template).unwrap_or_else(|| panic!("template 0x{:08X} has no record", c.template));
            let m = unit(&mut w, c.model);
            let physics = templates.physics.get(&c.template).copied().unwrap_or_default();
            let records = CarRecords { physics: record, wheels: wheels.get(&c.template).map(Vec::as_slice).unwrap_or(&[]) };
            let b = car(records, &m, c.guid, &physics, IDENTITY_MATRIX, EnableBits { words: c.enable.clone() }, SystemGroups::Owner(c.groups)).unwrap_or_else(|e| panic!("car 0x{:08X}: {e}", c.guid));
            built.insert(c.guid, b);
        }
        assert_eq!(built.len(), 19, "the capture's cars");
        let base: HashMap<u32, HashMap<String, String>> = table_rows(include_str!("../gate_data/car_cast/base_MM.tsv")).into_iter().map(|r| (hex(&r["guid"]), r)).collect();
        assert_eq!(base.len(), 19, "the base rows");
        for (guid, r) in &base {
            let a = built[guid].actor.as_ref().expect("the car's actor");
            assert_eq!(a.can_crush, hex(&r["can_crush"]) != 0, "car 0x{guid:08X}: CanCrush against the capture's +0x258");
        }

        // The roots: the port's terrain tile placed where the capture's root body is.
        let placed = tiles();
        let mut roots = HashMap::new();
        for r in table_rows(include_str!("../gate_data/car_cast/roots_MM.tsv")) {
            let at = hex_words(&r["position"]);
            let here: Vec<&mercs2_formats::placement::TerrainTile> = placed.iter().filter(|t| t.pos.map(f32::to_bits).to_vec() == at).collect();
            let [tile] = here[..] else { panic!("root {}: {} placed tiles at {at:08X?}", r["root"], here.len()) };
            let model = tile_model(&mut w, tile.terrainmesh_hash);
            let mut counter = 0;
            let (bodies, _) = tile_bodies(&model, tile, &mut counter);
            let [body] = <[WorldBody; 1]>::try_from(bodies).unwrap_or_else(|b| panic!("root {}: the tile builds {} bodies", r["root"], b.len()));
            assert_eq!(body.shape.shape_type().to_string(), r["shape_type"], "root {}: the shape's type", r["root"]);
            roots.insert(hex(&r["root"]), (hex(&r["owner_guid"]), hex(&r["link_index"]), body.shape));
        }
        assert_eq!(roots.len(), 2, "the roots the casts hit");
        let links = CastLinks { roots };

        let rows = table_rows(include_str!("../gate_data/car_cast/rows_MM.tsv"));
        assert_eq!(rows.len(), 380, "the wheel cast rows");
        let (mut differ, mut flipped, mut ignored, mut moved, mut casting) = (Vec::new(), 0, 0, 0, 0);
        for r in &rows {
            let guid = hex(&r["guid"]);
            let (dt, first) = (f32::from_bits(hex(&r["dt"])), r["first"] == "1");
            let state = || cast_state(&built[&guid], guid, &base[&guid], &r["overrides"]);
            let want = (r["cast_index"].clone(), r["stopped"].clone(), r["wheels"].clone(), Vec::<String>::new());
            let got = cast_run(&mut state(), &links, cast_script(&r["casts"]), dt, first);
            if got != want {
                differ.push(format!("car 0x{guid:08X} {}: got {got:?}, the exe's {want:?}", r["variant"]));
            }
            if r["casts"] != "-" {
                casting += 1;
            }
            // Controls.
            if cast_run(&mut state(), &links, cast_script(&r["casts"]), dt, !first) != want {
                flipped += 1;
            }
            let mut s = state();
            s.owner.guid = s.owner.guid.wrapping_add(1);
            if cast_run(&mut s, &links, cast_script(&r["casts"]), dt, first) != want {
                ignored += 1;
            }
            let mut s = state();
            s.body.motion.translation[1] += 0.01;
            if cast_run(&mut s, &links, cast_script(&r["casts"]), dt, first) != want {
                moved += 1;
            }
        }
        for d in &differ {
            println!("[car-cast] {d}");
        }
        assert_eq!(differ, Vec::<String>::new(), "wheel casts otherwise than the exe's");
        println!("[car-cast] rows {}, with a cast {casting}; controls: first flipped {flipped}, ignore key moved {ignored}, body moved {moved}", rows.len());
        assert_eq!(casting, 269, "rows with a cast");
        assert_eq!((flipped, ignored, moved), (145, 19, casting), "rows first flipped changes; the ignore key moved changes (one ignore_ground row a car); the body 0.01 m higher changes");
    }

    /// The members of the 19 mid-mission car phantoms' overlap arrays (`+0xC0`), as the scratch reader
    /// `handoff/parity/ws-vehicles18/members.py` read them from `20261021_chris-jacobs-mid-mission`
    /// (`members_MM.txt`): the broadphase handle (`collidable + 0x14`, the address the `mercs2_physics`
    /// tables `car_phantom/{overlaps,casts}_MM.tsv` and `bp_f32_MM_pre.txt` key them by), the collidable
    /// (the root the wheel-cast table's addRayHit rows name), its `0x2001` link's owner (guid, owner
    /// vtable), the link's index in its owner's list (`link + 0x54`) and the collidable's filter info
    /// (`+0x1C`).
    const CAST_MEMBERS: [(u32, u32, u32, u32, u32, u32); 12] = [
        (0x1D3D_AE24, 0x1D3D_AE10, 0x0012_329E, STATIC_OWNER, 0, 0xF8BF_0003),
        (0x1D4A_E224, 0x1D4A_E210, 0x4004_B00B, CAR_OWNER, 0, 0x01B5_0000),
        (0x1D95_3224, 0x1D95_3210, 0x0007_46B9, TERRAIN_OWNER, 0, 0x82A3_0001),
        (0x1D95_3424, 0x1D95_3410, 0x000D_6C4C, STATIC_OWNER, 0, 0xF9F3_0003),
        (0x1D99_5224, 0x1D99_5210, 0x000D_6BD5, STATIC_OWNER, 2, 0xF727_0003),
        (0x1E06_F424, 0x1E06_F410, 0x4004_9FBC, CAR_OWNER, 0, 0xFBC1_0008),
        (0x1E23_5024, 0x1E23_5010, 0x4004_AA0B, CAR_OWNER, 0, 0x0149_0000),
        (0x1E39_B024, 0x1E39_B010, 0x000D_3F3C, STATIC_OWNER, 0, 0x81FF_0003),
        (0x1E39_B824, 0x1E39_B810, 0x0012_329E, STATIC_OWNER, 1, 0xF8BF_0003),
        (0x1E45_F224, 0x1E45_F210, 0x0012_24EE, STATIC_OWNER, 0, 0x022B_0003),
        (0x1E71_2424, 0x1E71_2410, 0x0007_46BA, TERRAIN_OWNER, 0, 0x54C9_0001),
        (0x1ED4_D224, 0x1ED4_D210, 0x000D_4ECE, CAR_OWNER, 0, 0xFB5D_0000),
    ];

    /// The layer each static member's owner is placed in: `mercs2_probe layer --near <x> <z> 15` at each
    /// one's captured translation lists one placement of the key in `vz.wad`'s 925 layers
    /// (`handoff/parity/ws-vehicles20/near_*.txt`).
    const CAST_STATIC_LAYERS: [(u32, u32); 5] = [(0x0012_329E, 0xC9DC_992F), (0x000D_6BD5, 0xC9DC_992F), (0x000D_6C4C, 0x535C_3517), (0x000D_3F3C, 0x8708_017F), (0x0012_24EE, 0x50B3_FC92)];

    /// One body of the phantom-cast world, in parts (a built body holds no contact listener): its entity
    /// (motion, material, uid, delay), shape, filter info and quality type.
    #[derive(Clone)]
    struct CastPartBody {
        motion: mercs2_physics::hkp::Motion,
        material: mercs2_physics::hkp::Material,
        uid: u32,
        delay: u16,
        shape: RootShape,
        filter: u32,
        quality: u16,
    }

    impl CastPartBody {
        fn of(b: &WorldBody) -> CastPartBody {
            let e = &b.body;
            CastPartBody { motion: e.motion.clone(), material: e.material, uid: e.uid, delay: e.process_contact_callback_delay, shape: b.shape.clone(), filter: b.collision_filter_info, quality: b.quality_type }
        }
        fn world_body(&self) -> WorldBody {
            WorldBody { body: mercs2_physics::hkp::RigidBody::new(self.motion.clone(), self.material, self.uid, self.delay), shape: self.shape.clone(), collision_filter_info: self.filter, quality_type: self.quality }
        }
    }

    /// One owner of the phantom-cast world: its guid, owner vtable, entity place and its links' bodies
    /// in link order.
    #[derive(Clone)]
    struct CastPartUnit {
        guid: u32,
        owner_vtable: u32,
        at: (Vec3, Quat),
        bodies: Vec<CastPartBody>,
    }

    /// The port-built world of the phantom-cast gate: the world and the game's side of it, each member's
    /// broadphase handle by its captured handle address, each member's root (its collidable address) by
    /// its handle, and each car's phantom by the car's guid.
    struct CastWorld {
        world: HavokWorld,
        game: HavokGame,
        member: HashMap<u32, BroadphaseHandle>,
        roots: HashMap<BroadphaseHandle, u32>,
        phantoms: HashMap<u32, usize>,
    }

    /// The world of `units` (each one's bodies woken under its owner as the streamer wakes them,
    /// [`HavokGame::insert_unit`] or [`HavokGame::insert_terrain_unit`], then one flush), in `units`'
    /// order, then each car's phantom of `boxes` (guid, box, filter info) as the create arm makes it
    /// (`AabbPhantom::new(box, 0)`, the filter store, addPhantom), in `boxes`' order.
    fn cast_world(units: &[CastPartUnit], boxes: &[(u32, FloatAabb, u32)]) -> CastWorld {
        let mut cw = CastWorld { world: HavokWorld::default(), game: HavokGame::default(), member: HashMap::new(), roots: HashMap::new(), phantoms: HashMap::new() };
        for u in units {
            let owner = link_owner(u.guid, u.owner_vtable, false).unwrap_or_else(|e| panic!("{e}"));
            let bodies: Vec<WorldBody> = u.bodies.iter().map(CastPartBody::world_body).collect();
            let r = if u.owner_vtable == TERRAIN_OWNER { cw.game.insert_terrain_unit(&mut cw.world, u64::from(u.guid), owner, bodies, u.at) } else { cw.game.insert_unit(&mut cw.world, u64::from(u.guid), owner, bodies, u.at) };
            r.unwrap_or_else(|e| panic!("owner 0x{:08X}: {e}", u.guid));
            let handles = cw.game.unit_bodies(u64::from(u.guid)).expect("the unit was inserted").to_vec();
            for &(addr, root, guid, _, link, _) in &CAST_MEMBERS {
                if guid == u.guid {
                    let h = BroadphaseHandle::Entity(handles[link as usize]);
                    cw.member.insert(addr, h);
                    cw.roots.insert(h, root);
                }
            }
        }
        cw.game.flush(&mut cw.world);
        for (guid, aabb, filter) in boxes {
            let p = cw.world.create_aabb_phantom(AabbPhantom::new(aabb, 0));
            cw.world.set_phantom_filter_info(p, *filter);
            assert!(cw.world.add_phantom(p, &mut mercs2_physics::hkp::NoListener), "car 0x{guid:08X}: the world is unlocked");
            cw.phantoms.insert(*guid, p);
        }
        cw
    }

    /// The overlap array of phantom `p` of `cw`, each entry its captured handle address (a collidable
    /// that is no member of the capture's arrays as `?` and its handle).
    fn cast_array(cw: &CastWorld, p: usize) -> String {
        let addr: HashMap<BroadphaseHandle, u32> = cw.member.iter().map(|(a, h)| (*h, *a)).collect();
        let l: Vec<String> = cw.world.aabb_phantom(p).overlapping_collidables().iter().map(|h| addr.get(h).map_or(format!("?{h:?}"), |a| format!("{a:08X}"))).collect();
        if l.is_empty() { "-".into() } else { l.join(",") }
    }

    /// One phantom cast's request (from, to, the enable byte, filterInfo) and its addRayHit calls (the
    /// root's address, the cdBody chain's keys from the leaf up, and the output's normal, hitFraction,
    /// extraInfo and the collector's earlyOut as the call found it).
    type CastCall = (Vec<u32>, Vec<(u32, Vec<u32>, Vec<u32>)>);

    /// The game collector as the phantom cast hands it its hits, each call recorded.
    struct RecordingCollector<'c, 'r> {
        inner: &'c mut dyn mercs2_physics::hkp::raycast::WorldRayHitCollector<BroadphaseHandle>,
        roots: &'r HashMap<BroadphaseHandle, u32>,
        adds: Vec<(u32, Vec<u32>, Vec<u32>)>,
    }

    impl mercs2_physics::hkp::raycast::WorldRayHitCollector<BroadphaseHandle> for RecordingCollector<'_, '_> {
        fn early_out(&self) -> f32 {
            self.inner.early_out()
        }
        fn add_ray_hit(&mut self, root: BroadphaseHandle, body: &mercs2_physics::hkp::raycast::CdBody, out: &mercs2_physics::hkp::raycast::RayOutput) -> Result<(), String> {
            let r = *self.roots.get(&root).ok_or_else(|| format!("an addRayHit on {root:?}, which is no member of the capture's arrays"))?;
            let mut chain = Vec::new();
            let mut b = Some(body);
            while let Some(c) = b {
                chain.push(c.key);
                b = c.parent;
            }
            let words = out.normal.iter().map(|x| x.to_bits()).chain([out.hit_fraction.to_bits(), out.extra_info, self.inner.early_out().to_bits()]).collect();
            self.adds.push((r, chain, words));
            self.inner.add_ray_hit(root, body, out)
        }
    }

    /// The game's world ([`CarRayHavok`]) with each phantom cast recorded, and the hit roots answered by
    /// `links`.
    struct RecordedCasts<'a> {
        havok: CarRayHavok<'a>,
        roots: &'a HashMap<BroadphaseHandle, u32>,
        casts: std::cell::RefCell<Vec<CastCall>>,
        links: &'a WorldCastLinks,
    }

    impl CarRayWorld<BroadphaseHandle> for RecordedCasts<'_> {
        fn havok(&mut self) -> (&mut HavokWorld, &mut dyn EntityListener) {
            self.havok.havok()
        }
        fn cast_ray(&self, phantom: usize, input: &mercs2_physics::hkp::raycast::WorldRayCastInput, collector: &mut dyn mercs2_physics::hkp::raycast::WorldRayHitCollector<BroadphaseHandle>) -> Result<(), String> {
            let request = input.from.iter().chain(&input.to).map(|x| x.to_bits()).chain([u32::from(input.enable_shape_collection_filter), input.filter_info]).collect();
            let mut rc = RecordingCollector { inner: collector, roots: self.roots, adds: Vec::new() };
            let r = self.havok.cast_ray(phantom, input, &mut rc);
            self.casts.borrow_mut().push((request, rc.adds));
            r
        }
        fn owner_of(&self, root: BroadphaseHandle) -> Option<u32> {
            self.links.roots.get(&root).map(|r| r.0)
        }
        fn link_index(&self, root: BroadphaseHandle) -> Result<u32, String> {
            self.links.roots.get(&root).map(|r| r.1).ok_or_else(|| format!("root {root:?} is no member"))
        }
        fn shape(&self, root: BroadphaseHandle) -> Result<&RootShape, String> {
            self.links.roots.get(&root).map(|r| &r.2).ok_or_else(|| format!("root {root:?} is no member"))
        }
    }

    /// The hit roots of the port-built world: each member's link owner, link index and shape.
    struct WorldCastLinks {
        roots: HashMap<BroadphaseHandle, (u32, u32, RootShape)>,
    }

    /// One wheel-cast gate row `r` of car build `b` (base row `base`) on the port-built world `cw`: the
    /// row's state ([`cast_state`]) with the owner's phantom the world's, its box the row's (stored as the
    /// words are, no broadphase update, when `raw`, else through setAabb `0x8DE700`), `first` the
    /// schedule's flag, the casts through the game's world ([`CarRayHavok`]) recorded; then, when `raw`,
    /// the box back. The cast index, the stop, every wheel's `+0x1C`..`+0x40` and the casts.
    fn cast_on_world(cw: &mut CastWorld, links: &WorldCastLinks, b: &CarBuild, base: &HashMap<String, String>, r: &HashMap<String, String>, first: bool, raw: bool) -> (String, String, String, Vec<CastCall>) {
        let guid = hex(&r["guid"]);
        let mut s = cast_state(b, guid, base, &r["overrides"]);
        let local = s.owner.phantom.expect("every base row's phantom is on");
        let row_box = s.world.aabb_phantom(local).aabb;
        let p = cw.phantoms[&guid];
        let held = cw.world.aabb_phantom(p).aabb;
        if raw {
            cw.world.store_aabb_phantom_box(p, &row_box);
        } else {
            cw.world.set_aabb_phantom_aabb(p, &row_box, &mut mercs2_physics::hkp::NoListener);
        }
        let mut owner = CarRayOwner { phantom: Some(p), ..s.owner };
        let main_link = Some(CarMainLink { shape: &s.root, transform: body_transform(&s.body) });
        let mut rec = RecordedCasts { havok: CarRayHavok { world: &mut cw.world, links: &mut cw.game.links }, roots: &cw.roots, casts: std::cell::RefCell::new(Vec::new()), links };
        let result = s.actor.wheel_casts(&s.body, s.flag40, &mut CarRays { owner: &mut owner, main_link, world: &mut rec }, f32::from_bits(hex(&r["dt"])), first);
        let casts = rec.casts.into_inner();
        if raw {
            cw.world.store_aabb_phantom_box(p, &held);
        }
        (format!("{:08X}", s.actor.cast_index as u32), cast_stop(&result, s.flag40), cast_wheel_words(&s.actor), casts)
    }

    /// Every wheel's `+0x1C`..`+0x40` as the rows table words them (`+0x3C` its byte).
    fn cast_wheel_words(actor: &CarActor) -> String {
        let wheels = actor
            .wheels
            .iter()
            .map(|w| (0x1C..0x44).step_by(4).map(|o| if o == 0x3C { format!("{:02X}", w.surface_flag) } else { format!("{:08X}", wheel_word(w, o)) }).collect::<Vec<_>>().join(","))
            .collect::<Vec<_>>()
            .join(";");
        if wheels.is_empty() { "-".into() } else { wheels }
    }

    /// The parts of the port-built world of the mid-mission car phantoms' gates, and the tables they
    /// are checked against: the units (in the members' captured node order, then the other cars), the
    /// car builds, each car's phantom (guid, captured box, filter info) in its captured node order, the
    /// wheel-cast base rows, the members' captured motions, the `C` rows and the recreate rows (box,
    /// array, filter info).
    struct CastGate {
        units: Vec<CastPartUnit>,
        built: HashMap<u32, CarBuild>,
        boxes: Vec<(u32, FloatAabb, u32)>,
        base: HashMap<u32, HashMap<String, String>>,
        motions: HashMap<u32, Vec<u32>>,
        phantom_rows: Vec<Vec<&'static str>>,
        recreate: HashMap<u32, (String, String, u32)>,
    }

    /// The box of eight hex words.
    fn cast_aabb(s: &str) -> FloatAabb {
        let b = hex_words(s);
        FloatAabb { min: [0, 1, 2, 3].map(|k| f32::from_bits(b[k])), max: [4, 5, 6, 7].map(|k| f32::from_bits(b[k])) }
    }

    /// [`CastGate`]: the members built as the streamer builds them (the 2 terrain cells from their tiles
    /// as terrain owners'; the 6 bodies of the 5 static owners from their placement
    /// ([`CAST_STATIC_LAYERS`], [`static_record`], [`fixed_unit`] at [`placed_entity_matrix`]); the 19
    /// cars' bodies ([`car`]) at the base rows' body words), each with its captured system group (the
    /// counter's state; the layer bits are the port's). Checks that the placement's f32 quaternion
    /// ([`entity_matrix`] alone) turns all six static member bodies otherwise than the capture.
    fn cast_gate() -> CastGate {
        let mut w = open_vz_wad();
        let templates = crate::worldutil::TemplateRecords::load(&mut crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap()).unwrap_or_else(|e| panic!("{e}"));
        let cars = car_records();
        let wheels = car_wheels();
        let base: HashMap<u32, HashMap<String, String>> = table_rows(include_str!("../gate_data/car_cast/base_MM.tsv")).into_iter().map(|r| (hex(&r["guid"]), r)).collect();
        let group_of = |guid: u32| -> u16 { (CAST_MEMBERS.iter().find(|m| m.2 == guid).expect("a member's owner").5 >> 16) as u16 };

        // The members' captured node order (`bp_f32_MM_pre.txt`'s `N` rows: node index, then handle).
        let node: HashMap<u32, usize> = include_str!("../../mercs2_physics/src/hkp/gate_data/broadphase/bp_f32_MM_pre.txt")
            .lines()
            .filter(|l| l.starts_with("N "))
            .map(|l| {
                let t: Vec<&str> = l.split_whitespace().collect();
                (hex(t[8]), t[1].parse().expect("node index"))
            })
            .collect();
        // The members' captured motions (`casts_MM.tsv`'s `M` rows: handle, motion, its 16 words).
        let motions: HashMap<u32, Vec<u32>> =
            include_str!("../../mercs2_physics/src/hkp/gate_data/car_phantom/casts_MM.tsv").lines().filter(|l| l.starts_with("M\t")).map(|l| l.split('\t').collect::<Vec<_>>()).map(|t| (hex(t[1]), hex_words(t[3]))).collect();
        // The car phantoms (`overlaps_MM.tsv`'s `C` rows: guid, handle, box, filter info, array) and the
        // recreate rows' box, array and filter info.
        let overlaps = include_str!("../../mercs2_physics/src/hkp/gate_data/car_phantom/overlaps_MM.tsv");
        let phantom_rows: Vec<Vec<&str>> = overlaps.lines().filter(|l| l.starts_with("C\t")).map(|l| l.split('\t').collect()).collect();
        assert_eq!(phantom_rows.len(), 19, "the capture's car phantoms");
        let recreate: HashMap<u32, (String, String, u32)> = overlaps
            .lines()
            .filter(|l| l.starts_with("R\t"))
            .map(|l| l.split('\t').collect::<Vec<_>>())
            .filter(|t| t[2] == "recreate")
            .map(|t| {
                let (bx, list) = t[4].split_once('|').expect("box|array");
                (hex(t[1]), (bx.to_string(), list.to_string(), hex(t[5])))
            })
            .collect();
        assert_eq!(recreate.len(), 19, "the recreate rows");

        // The units: the terrain cells, the static owners, the cars.
        let mut units: Vec<CastPartUnit> = Vec::new();
        let placed = tiles();
        for guid in [0x0007_46B9, 0x0007_46BA] {
            let tile = placed.iter().find(|t| t.key == guid).unwrap_or_else(|| panic!("terrain owner 0x{guid:08X} is no placed tile"));
            let model = tile_model(&mut w, tile.terrainmesh_hash);
            let g = group_of(guid);
            let FixedUnit::Bodies { bodies, .. } = fixed_unit(&model, class_record(TERRAIN_OWNER).unwrap_or_else(|e| panic!("{e}")), placed_entity_matrix(tile.pos, tile.quat), model.enable_bits(&model.intact), SystemGroups::Owner([g; GROUP_SLOTS]), &[]).unwrap_or_else(|e| panic!("{e}")) else {
                panic!("terrain owner 0x{guid:08X} is refused by the interim check")
            };
            units.push(CastPartUnit { guid, owner_vtable: TERRAIN_OWNER, at: (Vec3::from(tile.pos), Quat::from_array(tile.quat)), bodies: bodies.iter().map(CastPartBody::of).collect() });
        }
        let mut raw_turns = 0;
        for (guid, layer) in CAST_STATIC_LAYERS {
            let mut catalog = crate::worldutil::PlacedCatalog::default();
            let held = crate::worldutil::layer_container(&mut w, layer).unwrap_or_else(|e| panic!("{e}")).unwrap_or_else(|| panic!("vz.wad carries no layer 0x{layer:08X}"));
            catalog.add_block(&held, &templates).unwrap_or_else(|e| panic!("layer 0x{layer:08X}: {e}"));
            let o = catalog.get(guid).unwrap_or_else(|| panic!("layer 0x{layer:08X} places no 0x{guid:08X}"));
            assert!(matches!(placed_owner(&o.physics), PlacedOwner::Static), "0x{guid:08X}: a static owner's entity");
            let model = o.model.unwrap_or_else(|| panic!("0x{guid:08X} has no model"));
            let m = unit(&mut w, model);
            let record = static_record(o.physics.building.as_ref()).unwrap_or_else(|e| panic!("{e}"));
            let g = group_of(guid);
            // Control: the placement's f32 quaternion instead of the SceneObject row's.
            if let FixedUnit::Bodies { bodies, .. } = fixed_unit(&m, &record, entity_matrix(o.pos, o.quat), m.enable_bits(&m.intact), SystemGroups::Owner([g; GROUP_SLOTS]), &[]).unwrap_or_else(|e| panic!("0x{guid:08X}: {e}")) {
                for &(addr, _, _, _, link, _) in CAST_MEMBERS.iter().filter(|mm| mm.2 == guid) {
                    let t: Vec<u32> = motion_transform(&bodies[link as usize].body.motion).iter().map(|x| x.to_bits()).collect();
                    raw_turns += usize::from(t != motions[&addr]);
                }
            }
            let FixedUnit::Bodies { bodies, .. } = fixed_unit(&m, &record, placed_entity_matrix(o.pos, o.quat), m.enable_bits(&m.intact), SystemGroups::Owner([g; GROUP_SLOTS]), &[]).unwrap_or_else(|e| panic!("0x{guid:08X}: {e}")) else {
                panic!("static owner 0x{guid:08X} (model 0x{model:08X}) is refused by the interim check")
            };
            units.push(CastPartUnit { guid, owner_vtable: STATIC_OWNER, at: (Vec3::from(o.pos), Quat::from_array(o.quat)), bodies: bodies.iter().map(CastPartBody::of).collect() });
        }
        assert_eq!(raw_turns, 6, "static member bodies the placement's f32 quaternion turns otherwise than the capture");
        let mut built: HashMap<u32, CarBuild> = HashMap::new();
        for c in captured_cars() {
            let record = cars.get(&c.template).unwrap_or_else(|| panic!("template 0x{:08X} has no record", c.template));
            let m = unit(&mut w, c.model);
            let physics = templates.physics.get(&c.template).copied().unwrap_or_default();
            let records = CarRecords { physics: record, wheels: wheels.get(&c.template).map(Vec::as_slice).unwrap_or(&[]) };
            let b = car(records, &m, c.guid, &physics, IDENTITY_MATRIX, EnableBits { words: c.enable.clone() }, SystemGroups::Owner(c.groups)).unwrap_or_else(|e| panic!("car 0x{:08X}: {e}", c.guid));
            let first = &b.bodies[0];
            let mut body = mercs2_physics::hkp::RigidBody::new(first.body.motion.clone(), first.body.material, first.body.uid, first.body.process_contact_callback_delay);
            for (off, word) in susp_body_words().into_iter().zip(hex_words(&base[&c.guid]["body"])) {
                set_body_word(&mut body, off, word);
            }
            let shape = first.shape.as_ref().expect("the car's body shape").to_root_shape().unwrap_or_else(|e| panic!("{e}"));
            let wb = WorldBody { body, shape, collision_filter_info: first.collision_filter_info, quality_type: first.quality_type };
            let at = wb.body.motion.transform();
            units.push(CastPartUnit { guid: c.guid, owner_vtable: CAR_OWNER, at, bodies: vec![CastPartBody::of(&wb)] });
            built.insert(c.guid, b);
        }
        assert_eq!(built.len(), 19, "the capture's cars");
        // Each unit with members in its first member's captured node order; the other cars after them.
        let first_node = |u: &CastPartUnit| CAST_MEMBERS.iter().filter(|m| m.2 == u.guid).map(|m| node[&m.0]).min().unwrap_or(usize::MAX);
        units.sort_by_key(first_node);
        let boxes: Vec<(u32, FloatAabb, u32)> = {
            let mut rows: Vec<&Vec<&str>> = phantom_rows.iter().collect();
            rows.sort_by_key(|t| node[&hex(t[2])]);
            rows.iter().map(|t| (hex(t[1]), cast_aabb(t[3]), (u32::from(built[&hex(t[1])].groups[0]) << 16) | CAR_PHANTOM_LAYER)).collect()
        };
        CastGate { units, built, boxes, base, motions, phantom_rows, recreate }
    }

    /// The hit roots of world `cw` (built of `units`): each member it holds, with its link owner, link
    /// index and shape.
    fn cast_links(cw: &CastWorld, units: &[CastPartUnit]) -> WorldCastLinks {
        let mut links = WorldCastLinks { roots: HashMap::new() };
        for &(addr, _, guid, _, link, _) in &CAST_MEMBERS {
            if let (Some(&h), Some(u)) = (cw.member.get(&addr), units.iter().find(|u| u.guid == guid)) {
                links.roots.insert(h, (guid, link, u.bodies[link as usize].shape.clone()));
            }
        }
        links
    }

    /// The wheel-cast gate re-run end to end on the port's own world: the rows of
    /// [`the_mid_mission_cars_wheel_casts_are_the_exes`] (`gate_data/car_cast/rows_MM.tsv`, the exe's
    /// `0x44D9B0` and its whole tree on the capture, `0x8DE750` over the capture's own arrays), with
    /// nothing replayed: the port builds the members of the 19 car phantoms' arrays ([`CAST_MEMBERS`],
    /// [`cast_gate`]), wakes them into a world, adds each car's phantom at its captured box and filter
    /// info, and casts through [`CarRayHavok`] (`0x8DE750` over the phantom's array as the port's
    /// broadphase made it, each member's own shape and the game collector). Each row's requests, every
    /// addRayHit (root, cdBody keys, normal, fraction, extraInfo, the earlyOut before it), cast index,
    /// stop and wheel words are the exe's, bit for bit.
    ///
    /// Also gated: each member's motion transform is its `casts_MM.tsv` `M` row and its filter info the
    /// capture's; each car's phantom filter info is its `overlaps_MM.tsv` `C` row's; each port-built
    /// array holds the captured array's members. The order: a fresh add's array is in the broadphase's
    /// order, the capture's is its history's (a box move appends, a removal swaps the last in): the
    /// arrays whose order differs are pinned, and each car's array after the toggle's recreate (the
    /// exe's addPhantom on the capture's world with its create box, `overlaps_MM.tsv`'s `recreate` rows)
    /// is the exe's in order. No castRay of the table hands hits from two roots, so a member order
    /// cannot change a row.
    ///
    /// The clip rows write the box `+0xA0` with no broadphase update; the port stores them with
    /// [`HavokWorld::store_aabb_phantom_box`] (no exe routine: a departure). Negative controls (pinned
    /// counts, each computed): `first` flipped changes 145 rows; the terrain cells left out of the world
    /// change 250. Not discriminated: the clip rows' boxes through setAabb instead (the array following
    /// the box) change none of the 57.
    #[test]
    fn the_mid_mission_cars_wheel_casts_on_the_ports_world_are_the_exes() {
        let CastGate { units, built, boxes, base, motions, phantom_rows, recreate } = cast_gate();
        let mut cw = cast_world(&units, &boxes);
        let links = cast_links(&cw, &units);

        // The members as built: motion transforms and filter infos.
        let mut built_differ = Vec::new();
        for &(addr, _, guid, _, link, filter) in &CAST_MEMBERS {
            let c = cw.world.collidable(cw.member[&addr]);
            let got: Vec<u32> = c.motion.iter().map(|x| x.to_bits()).collect();
            if got != motions[&addr] {
                built_differ.push(format!("member {addr:08X} (0x{guid:08X} link {link}): transform {got:08X?}, the capture's {:08X?}", motions[&addr]));
            }
            if c.filter_info != filter {
                built_differ.push(format!("member {addr:08X} (0x{guid:08X} link {link}): filter info {:08X}, the capture's {filter:08X}", c.filter_info));
            }
        }
        for t in &phantom_rows {
            let got = cw.world.aabb_phantom(cw.phantoms[&hex(t[1])]).collision_filter_info;
            if got != hex(t[4]) {
                built_differ.push(format!("car {}: phantom filter info {got:08X}, the capture's {}", t[1], t[4]));
            }
        }
        for d in &built_differ {
            println!("[car-cast-world] {d}");
        }
        assert_eq!(built_differ, Vec::<String>::new(), "members built otherwise than the capture holds them");

        // The arrays: the port's fresh adds against the capture's history.
        let (mut sets_differ, mut order_differs) = (Vec::new(), Vec::new());
        for t in &phantom_rows {
            let got = cast_array(&cw, cw.phantoms[&hex(t[1])]);
            let mut g: Vec<&str> = got.split(',').collect();
            let mut c: Vec<&str> = t[5].split(',').collect();
            if got != t[5] {
                order_differs.push(hex(t[1]));
            }
            g.sort_unstable();
            c.sort_unstable();
            if g != c {
                sets_differ.push(format!("car {}: the port's array {got}, the capture's {}", t[1], t[5]));
            }
        }
        for d in &sets_differ {
            println!("[car-cast-world] {d}");
        }
        assert_eq!(sets_differ, Vec::<String>::new(), "port-built arrays holding other members than the capture's");
        order_differs.sort_unstable();
        println!("[car-cast-world] arrays in another order than the capture's: {order_differs:08X?}");
        // The three whose captured array is not in node order (`handoff/parity/ws-vehicles18/survey_MM.txt`).
        assert_eq!(order_differs, [0x4004_9FBC, 0x4004_AA0B, 0x4004_B00B], "the arrays whose captured order is history's");
        // The recreate rows: each car's phantom taken out and released, then a new one at its create box.
        let mut re = cast_world(&units, &boxes);
        let mut recreate_differ = Vec::new();
        for t in &phantom_rows {
            let guid = hex(t[1]);
            let (bx, list, filter) = &recreate[&guid];
            let p = re.phantoms[&guid];
            re.world.remove_phantom(p, &mut mercs2_physics::hkp::NoListener);
            re.world.release_phantom(p);
            let q = re.world.create_aabb_phantom(AabbPhantom::new(&cast_aabb(bx), 0));
            re.world.set_phantom_filter_info(q, *filter);
            assert!(re.world.add_phantom(q, &mut mercs2_physics::hkp::NoListener), "unlocked");
            re.phantoms.insert(guid, q);
            let got = cast_array(&re, q);
            if got != *list {
                recreate_differ.push(format!("car {}: the port's array {got}, the exe's {list}", t[1]));
            }
        }
        for d in &recreate_differ {
            println!("[car-cast-world] recreate {d}");
        }
        assert_eq!(recreate_differ, Vec::<String>::new(), "recreated arrays otherwise than the exe's");

        // The rows.
        let without_terrain: Vec<CastPartUnit> = units.iter().filter(|u| u.owner_vtable != TERRAIN_OWNER).cloned().collect();
        let mut no_terrain = cast_world(&without_terrain, &boxes);
        let no_terrain_links = cast_links(&no_terrain, &without_terrain);
        let rows = table_rows(include_str!("../gate_data/car_cast/rows_MM.tsv"));
        assert_eq!(rows.len(), 380, "the wheel cast rows");
        let (mut differ, mut hits, mut flipped, mut terrain_out, mut clip_rows, mut clip_moved) = (Vec::new(), 0, 0, 0, 0, 0);
        for r in &rows {
            let guid = hex(&r["guid"]);
            let first = r["first"] == "1";
            let want = (r["cast_index"].clone(), r["stopped"].clone(), r["wheels"].clone(), cast_script(&r["casts"]).into_iter().map(|(q, adds)| (q, adds.into_iter().map(|a| (a.root, a.chain, a.out)).collect())).collect::<Vec<CastCall>>());
            let (b, bs) = (&built[&guid], &base[&guid]);
            let got = cast_on_world(&mut cw, &links, b, bs, r, first, true);
            if got != want {
                differ.push(format!("car 0x{guid:08X} {}: got {got:?}\n  the exe's {want:?}", r["variant"]));
            }
            hits += want.3.iter().map(|c| c.1.len()).sum::<usize>();
            // Controls.
            flipped += usize::from(cast_on_world(&mut cw, &links, b, bs, r, !first, true) != want);
            terrain_out += usize::from(cast_on_world(&mut no_terrain, &no_terrain_links, b, bs, r, first, true) != want);
            if r["overrides"].split(',').any(|o| o.starts_with("p+")) {
                clip_rows += 1;
                let mut fresh = cast_world(&units, &boxes);
                clip_moved += usize::from(cast_on_world(&mut fresh, &links, b, bs, r, first, false) != want);
            }
        }
        for d in &differ {
            println!("[car-cast-world] {d}");
        }
        assert_eq!(differ, Vec::<String>::new(), "wheel casts on the port's world otherwise than the exe's");
        println!("[car-cast-world] rows {}, addRayHit calls {hits}; controls: first flipped {flipped}, terrain left out {terrain_out}, clip rows through setAabb {clip_moved} of {clip_rows}", rows.len());
        assert_eq!((flipped, terrain_out, clip_moved, clip_rows), (145, 250, 0, 57), "rows the controls change");
    }

    /// The phantom toggle's off arm `0x4327D0(0)` ([`CarRayOwner::phantom_off`]) on the port-built world of
    /// [`the_mid_mission_cars_wheel_casts_on_the_ports_world_are_the_exes`]: the table
    /// `gate_data/car_phantom/off_MM.tsv`, made by the notes repo's
    /// [`vehicle_bodies/gate/car_phantom.py off`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/vehicle_bodies/gate/car_phantom.py),
    /// which runs `0x4327D0(0)` from the exe's bytes on each of the 19 car owners of
    /// `20261021_chris-jacobs-mid-mission` (removePhantom `0x8D66D0` run from its bytes with its world and
    /// phantom recorded; each removeReference `0x8DC750` recorded with its caller, the phantom's
    /// references and world; the toggle's own not run): `capture` (`+0x68` set) and `clear` (`+0x68`
    /// cleared: the equal arm, no call). Per row the exe's `+0x68`, whether the world's array `+0xE4` still
    /// holds the phantom and the phantom's array length; for `capture` its `+0x6C` is 0, removePhantom
    /// finds the phantom with 2 references (the maker's and the world's) and drops the world's, and the
    /// toggle's removeReference finds 1, its last: the port's phantom is no longer in the world, its
    /// references before the arm are the exe's and it is deleted after. For `clear` the port's owner has
    /// no phantom (its `phantom` is `+0x68` and `+0x6C` together; the exe's stale `+0x6C` is not held):
    /// the world's phantom stays with the port's array of the exe's length.
    ///
    /// Negative control (pinned, computed): removeReference left out changes the 19 `capture` rows.
    #[test]
    fn the_mid_mission_cars_phantom_off_arm_is_the_exes() {
        use mercs2_physics::hkp::NoListener;
        let gate = cast_gate();
        let rows: Vec<Vec<&str>> = include_str!("../gate_data/car_phantom/off_MM.tsv").lines().filter(|l| l.starts_with("R\t")).map(|l| l.split('\t').collect()).collect();
        assert_eq!(rows.len(), 38, "the off-arm rows (19 cars, 2 variants)");
        let run = |r: &[&str], release: bool| -> String {
            let mut cw = cast_world(&gate.units, &gate.boxes);
            let guid = hex(r[1]);
            let p = cw.phantoms[&guid];
            let mut owner = CarRayOwner::new(guid, gate.built[&guid].groups[0]);
            let refs = cw.world.aabb_phantom(p).references();
            let array = cw.world.aabb_phantom(p).overlapping_collidables().len();
            if r[2] == "capture" {
                owner.phantom = Some(p);
            }
            if release {
                owner.phantom_off(&mut cw.world, &mut NoListener);
            } else if let Some(q) = owner.phantom.take() {
                cw.world.remove_phantom(q, &mut NoListener);
            }
            let held = usize::from(cw.world.world_phantoms().contains(&p));
            let exists = cw.world.phantom_exists(p);
            let len = if exists { cw.world.aabb_phantom(p).overlapping_collidables().len() } else { 0 };
            if r[2] == "capture" {
                format!("{:02X}|{}|{held}|{len}|refs {refs:04X} deleted {}", u8::from(owner.phantom.is_some()), if owner.phantom.is_some() { "set" } else { "00000000" }, !exists)
            } else {
                assert_eq!(array, len, "car {}: the equal arm leaves the array", r[1]);
                format!("{:02X}|{held}|{len}", u8::from(owner.phantom.is_some()))
            }
        };
        let (mut differ, mut kept) = (Vec::new(), 0);
        for r in &rows {
            let after: Vec<&str> = r[4].split('|').collect();
            let want = if r[2] == "capture" {
                let calls: Vec<Vec<&str>> = r[3].split(';').map(|c| c.split(':').collect()).collect();
                assert_eq!(calls.len(), 3, "car {}: removePhantom and two removeReference calls", r[1]);
                assert_eq!((calls[0][0], calls[1][1], calls[2][1]), ("remove", "008D6789", "0043280A"), "car {}: removePhantom's own removeReference, then the toggle's", r[1]);
                assert_eq!(calls[2][3], "0001", "car {}: the toggle's removeReference finds the last reference", r[1]);
                format!("{}|{}|{}|{}|refs {} deleted true", after[0], after[1], after[2], after[3], calls[1][3])
            } else {
                assert_eq!(r[3], "-", "car {}: the equal arm makes no call", r[1]);
                format!("{}|{}|{}", after[0], after[2], after[3])
            };
            let got = run(r, true);
            if got != want {
                differ.push(format!("car {} {}: port {got}, the exe's {want}", r[1], r[2]));
            }
            kept += usize::from(run(r, false) != want);
        }
        for d in &differ {
            println!("[car-phantom-off] {d}");
        }
        assert_eq!(differ, Vec::<String>::new(), "off arms otherwise than the exe's");
        assert_eq!(kept, 19, "rows removeReference left out changes");
    }

    /// The phantom box rows of `gate_data/car_phantom/boxes_MM.tsv`: per car the base (`B`: owner `+0x16`,
    /// `+0x50`, `+0x54`, `+0x70`..`+0x8C`, the main link body's `+0xE0`..`+0x11C`), and the rows (`R`: arm,
    /// variant, overrides, the exe's result).
    fn phantom_box_rows() -> (HashMap<u32, Vec<String>>, Vec<Vec<String>>) {
        let table = include_str!("../gate_data/car_phantom/boxes_MM.tsv");
        let fields = |prefix: &str| -> Vec<Vec<String>> { table.lines().filter(|l| l.starts_with(prefix)).map(|l| l.split('\t').map(str::to_string).collect()).collect() };
        (fields("B\t").into_iter().map(|f| (hex(&f[1]), f)).collect(), fields("R\t"))
    }

    /// The phantom's box words as the boxes table words them: min, then max.
    fn box_words(a: &FloatAabb) -> String {
        a.min.iter().chain(&a.max).map(|x| format!("{:08X}", x.to_bits())).collect::<Vec<_>>().join(",")
    }

    /// The car owner's phantom boxes, the toggle's create arm `0x43281C` and the box move `0x432940`
    /// ([`CarRayOwner::phantom_on`], [`CarRayOwner::move_phantom`]), on the car owners of
    /// `20261021_chris-jacobs-mid-mission`: the table `gate_data/car_phantom/boxes_MM.tsv`, made by the notes
    /// repo's [`vehicle_bodies/gate/car_phantom.py boxes`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/vehicle_bodies/gate/car_phantom.py),
    /// which runs `0x4327D0(1)` (owner `+0x68` cleared) and `0x432940` from the exe's bytes on each owner,
    /// the ctor `0x8DEEA0` and setAabb `0x8DE700` hooked for the box they are handed (and addPhantom
    /// `0x8D7760` a stop, the new phantom's `+0x2C` recorded). Per car and arm: the capture; the body moved;
    /// the body turned; owner `+0x70`..`+0x8C` set to eight other words; owner `+0x16` another group (create
    /// only); the link list in its array form (`+0x54` set, `+0x4C` an array holding the link); no link
    /// (`+0x50` 0: the move returns, the create arm reads address 0x38 at `0x43282A`, catalog #73); `+0x68`
    /// clear (move only: it returns). The port builds the 19 cars ([`car`]) and takes the main link's shape
    /// from its first body: every box word (w lanes too), the filter info and the two returns are the exe's,
    /// bit for bit; the base rows' owner `+0x16` is the port's first group slot and `+0x70`..`+0x8C` the base
    /// ctor's [`CAR_PHANTOM_BOX_OFFSET`].
    ///
    /// Negative controls (pinned counts, each computed): the two arms' tolerances swapped changes every one
    /// of the 209 rows with a box; the offsets left out changes 209; the body at the build's transform
    /// instead of the capture's changes 209.
    #[test]
    fn the_mid_mission_cars_phantom_boxes_are_the_exes() {
        use mercs2_physics::hkp::NoListener;
        let mut w = open_vz_wad();
        let templates = crate::worldutil::TemplateRecords::load(&mut crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap()).unwrap_or_else(|e| panic!("{e}"));
        let cars = car_records();
        let wheels = car_wheels();
        let mut roots: HashMap<u32, Vec<RootShape>> = HashMap::new();
        let mut built: HashMap<u32, CarBuild> = HashMap::new();
        for c in captured_cars() {
            let record = cars.get(&c.template).unwrap_or_else(|| panic!("template 0x{:08X} has no record", c.template));
            let m = unit(&mut w, c.model);
            let physics = templates.physics.get(&c.template).copied().unwrap_or_default();
            let records = CarRecords { physics: record, wheels: wheels.get(&c.template).map(Vec::as_slice).unwrap_or(&[]) };
            let b = car(records, &m, c.guid, &physics, IDENTITY_MATRIX, EnableBits { words: c.enable.clone() }, SystemGroups::Owner(c.groups)).unwrap_or_else(|e| panic!("car 0x{:08X}: {e}", c.guid));
            roots.insert(c.guid, b.bodies.iter().map(|x| x.shape.as_ref().expect("a body shape").to_root_shape().unwrap_or_else(|e| panic!("{e}"))).collect());
            built.insert(c.guid, b);
        }
        let (base, rows) = phantom_box_rows();
        assert_eq!((base.len(), rows.len()), (19, 266), "the base rows and the box rows (19 cars, 7 create and 7 move variants)");
        for (guid, f) in &base {
            let b = &built[guid];
            assert_eq!(f[2], format!("{:04X}", b.groups[0]), "car 0x{guid:08X}: owner +0x16 against the port's first group slot");
            assert_eq!((hex(&f[3]) as usize, hex(&f[4])), (b.bodies.len(), 0), "car 0x{guid:08X}: +0x50 the link count, +0x54 the inline form");
            assert_eq!(hex_words(&f[5]), CAR_PHANTOM_BOX_OFFSET.to_vec(), "car 0x{guid:08X}: +0x70..+0x8C");
        }
        // One row's inputs: the owner, its main link's transform and links, and whether +0x68 is set.
        let state = |r: &[String]| -> (CarRayOwner, Transform, usize, bool) {
            let (guid, f) = (hex(&r[1]), &base[&hex(&r[1])]);
            let mut owner = CarRayOwner { guid, group: u16::from_str_radix(&f[2], 16).expect("+0x16"), box_offset: [0.0; 8], phantom: None };
            for (k, x) in hex_words(&f[5]).into_iter().enumerate() {
                owner.box_offset[k] = f32::from_bits(x);
            }
            let mut t: Transform = [0.0; 16];
            for (k, x) in hex_words(&f[6]).into_iter().enumerate() {
                t[k] = f32::from_bits(x);
            }
            let (mut links, mut on) = (hex(&f[3]) as usize, true);
            if r[4] != "-" {
                for o in r[4].split(',') {
                    let (k, v) = o.split_once('=').expect("an override");
                    match k {
                        "o16+16" => owner.group = u16::from_str_radix(v, 16).expect("a group"),
                        "o+50" => links = hex(v) as usize,
                        // The array form: 0x42C040 answers the link the array holds, link 0 still.
                        "o+54" | "o+4C" => {}
                        "o8+68" => on = hex(v) != 0,
                        _ => {
                            let (kind, off) = k.split_once('+').expect("an override's offset");
                            let off = usize::from_str_radix(off, 16).expect("offset");
                            match kind {
                                "o" => owner.box_offset[(off - 0x70) / 4] = f32::from_bits(hex(v)),
                                "b" => t[(off - 0xE0) / 4] = f32::from_bits(hex(v)),
                                _ => panic!("override {o}"),
                            }
                        }
                    }
                }
            }
            (owner, t, links, on)
        };
        let run = |r: &[String]| -> String {
            let (mut owner, transform, links, on) = state(r);
            let shapes = &roots[&owner.guid][..links];
            let main = car_main_link(shapes).map(|shape| CarMainLink { shape, transform });
            let mut world = HavokWorld::default();
            if r[2] == "create" {
                assert!(on, "a create row with +0x68 set");
                match owner.phantom_on(&mut world, main, &mut NoListener) {
                    Ok(p) => {
                        let ph = world.aabb_phantom(p);
                        assert!(ph.in_world() && ph.references() == 2 && owner.phantom == Some(p), "the phantom in the world, held by the owner and the world");
                        format!("{}|{:08X}|{:08X}", box_words(&ph.aabb), 0, ph.collision_filter_info)
                    }
                    Err(e) => {
                        assert!(e.contains("0x43282A") && main.is_none(), "{e}");
                        "fault 00000038 0043282A".into()
                    }
                }
            } else {
                // A phantom in the world at a box no move gives; the move either sets it or leaves it.
                let held = FloatAabb { min: [-7.0; 4], max: [7.0; 4] };
                if on {
                    let p = world.create_aabb_phantom(AabbPhantom::new(&held, 0));
                    world.add_phantom(p, &mut NoListener);
                    owner.phantom = Some(p);
                }
                owner.move_phantom(&mut world, main, &mut NoListener);
                match owner.phantom.map(|p| world.aabb_phantom(p).aabb) {
                    Some(b) if b != held => box_words(&b),
                    _ => "none".into(),
                }
            }
        };
        let (mut differ, mut swapped, mut no_offset, mut identity, mut boxed) = (Vec::new(), 0, 0, 0, 0);
        for r in &rows {
            let got = run(r);
            if got != r[5] {
                differ.push(format!("car {} {} {}: port {got}, exe {}", r[1], r[2], r[3], r[5]));
            }
            // Controls on the rows with a box.
            if r[5] == "none" || r[5].starts_with("fault") {
                continue;
            }
            boxed += 1;
            let want = r[5].split('|').next().expect("the box");
            let (owner, transform, links, _) = state(r);
            let shape = car_main_link(&roots[&owner.guid][..links]).expect("a main link");
            let tolerance = if r[2] == "create" { CAR_PHANTOM_MOVE_TOLERANCE } else { CAR_PHANTOM_CREATE_TOLERANCE };
            swapped += usize::from(box_words(&car_phantom_box(&CarMainLink { shape, transform }, tolerance, &owner.box_offset)) != want);
            let tolerance = if r[2] == "create" { CAR_PHANTOM_CREATE_TOLERANCE } else { CAR_PHANTOM_MOVE_TOLERANCE };
            no_offset += usize::from(box_words(&car_phantom_box(&CarMainLink { shape, transform }, tolerance, &[0.0; 8])) != want);
            identity += usize::from(box_words(&car_phantom_box(&CarMainLink { shape, transform: body_transform(&built[&owner.guid].bodies[0].body) }, tolerance, &owner.box_offset)) != want);
        }
        for d in &differ {
            println!("[car-phantom-box] {d}");
        }
        assert!(differ.is_empty(), "{} of {} rows differ from the exe", differ.len(), rows.len());
        println!("[car-phantom-box] rows {}, with a box {boxed}; controls: tolerances swapped {swapped}, no offset {no_offset}, identity transform {identity}", rows.len());
        assert_eq!((boxed, swapped, no_offset, identity), (209, 209, 209, 209), "rows with a box; rows the controls change");
    }

    /// The forward cast's game shape cast answering as a `car_forward_cast.py` row scripts it, the query
    /// recorded (once: the exe calls `0x414CD0` once).
    struct ScriptedForward {
        hit: Option<CarForwardHit>,
        query: Option<CarForwardCastQuery>,
    }

    impl CarForwardCast for ScriptedForward {
        fn cast(&mut self, query: &CarForwardCastQuery) -> Result<Option<CarForwardHit>, String> {
            assert!(self.query.is_none(), "a second cast");
            self.query = Some(*query);
            Ok(self.hit)
        }
    }

    /// A row's `script` column: `-` (no cast scripted) and `miss` answer a miss; `hit:<0x2003>:<0x2007>:<link>:<owner>`
    /// a hit (an absent property answers 0, as `0x407BC0` does; the owner a scratch guid).
    fn forward_script(text: &str) -> Option<CarForwardHit> {
        let f: Vec<&str> = text.split(':').collect();
        if f[0] != "hit" {
            return None;
        }
        let prop = |s: &str| if s == "-" { 0.0 } else { f32::from_bits(hex(s)) };
        let link = match (f[3], f[4]) {
            ("0", _) => CarForwardHitLink::None,
            ("1", "0") => CarForwardHitLink::Ownerless,
            ("1", "1") => CarForwardHitLink::Owner(CarStruckLink { owner: LinkOwner { guid: 0x7000_1300, type_id: 6, flag_15: false, uncrushable: Some(false) }, index: 0, serial: 1, has_2003: true, has_2007: false }),
            l => panic!("script link {l:?}"),
        };
        Some(CarForwardHit { property_2003: prop(f[1]), property_2007: prop(f[2]), link })
    }

    /// One forward-cast row on state `s`: the outcome as the rows table words it and the cast's words
    /// (radius, start, end; `-` when the cast is not reached).
    fn forward_run(s: &CastState, script: &str, dt: f32) -> (String, String) {
        let mut f = ScriptedForward { hit: forward_script(script), query: None };
        let outcome = match CarActor::forward_cast(&s.body, &s.root, dt, &mut f) {
            Ok(CarForwardExit::Slow) => "slow",
            Ok(CarForwardExit::Miss) => "miss",
            Ok(CarForwardExit::Property2003) => "p2003",
            Ok(CarForwardExit::Energy) => "energy",
            Ok(CarForwardExit::Mass) => "mass",
            Ok(CarForwardExit::NoLink) => "nolink",
            Ok(CarForwardExit::NoOwner) => "noowner",
            Ok(CarForwardExit::Struck(_)) => "owner",
            Err(e) => panic!("{e}"),
        };
        let cast = f.query.map_or("-".to_string(), |q| {
            assert_eq!(q.filter, CAR_FORWARD_CAST_FILTER);
            [q.radius].iter().chain(&q.start).chain(&q.end).map(|x| format!("{:08X}", x.to_bits())).collect::<Vec<_>>().join(",")
        });
        (outcome.to_string(), cast)
    }

    /// The forward cast `0x44CE10` on the mid-mission cars (notes `vehicle_bodies/gate/car_forward_cast.py`, table
    /// `gate_data/car_forward_cast/rows_MM.tsv`): each car built by [`car`] in its captured state (the wheel-cast
    /// base table's body words), each row's body overrides written over it, the game shape cast answering as the
    /// row scripts it. Every row's return (or the owner's call, [`CarForwardExit::Struck`]) and the cast's radius,
    /// start and end are the exe's bit for bit; the exe passes the owner's call the row's dt. Controls (pinned):
    /// dt doubled, the rotation's first column for its second, the two properties swapped.
    #[test]
    fn the_mid_mission_cars_forward_cast_is_the_exes() {
        let mut w = open_vz_wad();
        let templates = crate::worldutil::TemplateRecords::load(&mut crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap()).unwrap_or_else(|e| panic!("{e}"));
        let cars = car_records();
        let wheels = car_wheels();
        let mut built: HashMap<u32, CarBuild> = HashMap::new();
        for c in captured_cars() {
            let record = cars.get(&c.template).unwrap_or_else(|| panic!("template 0x{:08X} has no record", c.template));
            let m = unit(&mut w, c.model);
            let physics = templates.physics.get(&c.template).copied().unwrap_or_default();
            let records = CarRecords { physics: record, wheels: wheels.get(&c.template).map(Vec::as_slice).unwrap_or(&[]) };
            let b = car(records, &m, c.guid, &physics, IDENTITY_MATRIX, EnableBits { words: c.enable.clone() }, SystemGroups::Owner(c.groups)).unwrap_or_else(|e| panic!("car 0x{:08X}: {e}", c.guid));
            built.insert(c.guid, b);
        }
        assert_eq!(built.len(), 19, "the capture's cars");
        let base: HashMap<u32, HashMap<String, String>> = table_rows(include_str!("../gate_data/car_cast/base_MM.tsv")).into_iter().map(|r| (hex(&r["guid"]), r)).collect();
        let rows = table_rows(include_str!("../gate_data/car_forward_cast/rows_MM.tsv"));
        assert_eq!(rows.len(), 494, "the forward cast rows");
        let (mut differ, mut doubled, mut first_column, mut swapped, mut casting) = (Vec::new(), 0, 0, 0, 0);
        for r in &rows {
            let guid = hex(&r["guid"]);
            let dt = f32::from_bits(hex(&r["dt"]));
            let mut s = cast_state(&built[&guid], guid, &base[&guid], "-");
            if r["overrides"] != "-" {
                for o in r["overrides"].split(';') {
                    let (k, v) = o.split_once('=').expect("an override");
                    let off = usize::from_str_radix(k.strip_prefix("b+").expect("a body override"), 16).expect("offset");
                    set_body_word(&mut s.body, off, hex(v));
                }
            }
            let want = (r["outcome"].clone(), r["cast"].clone());
            let got = forward_run(&s, &r["script"], dt);
            if got != want {
                differ.push(format!("car 0x{guid:08X} {}: got {got:?}, the exe's {want:?}", r["variant"]));
            }
            if r["outcome"] == "owner" {
                assert_eq!(r["owner"], format!("{:08X},70001200,EEEEFFFF,00001234", dt.to_bits()), "car 0x{guid:08X} {}: the owner call's words", r["variant"]);
            }
            if r["cast"] != "-" {
                casting += 1;
            }
            // Controls.
            if forward_run(&s, &r["script"], dt * 2.0) != want {
                doubled += 1;
            }
            let mut c = cast_state(&built[&guid], guid, &base[&guid], "-");
            c.body.motion = s.body.motion.clone();
            c.body.motion.rotation[1] = c.body.motion.rotation[0];
            if forward_run(&c, &r["script"], dt) != want {
                first_column += 1;
            }
            let f: Vec<&str> = r["script"].split(':').collect();
            let script = if f[0] == "hit" { format!("hit:{}:{}:{}:{}", f[2], f[1], f[3], f[4]) } else { r["script"].clone() };
            if forward_run(&s, &script, dt) != want {
                swapped += 1;
            }
        }
        for d in &differ {
            println!("[car-forward] {d}");
        }
        assert!(differ.is_empty(), "{} of {} rows differ from the exe", differ.len(), rows.len());
        println!("[car-forward] rows {}, casting {casting}; controls: dt doubled {doubled}, first column {first_column}, properties swapped {swapped}", rows.len());
        assert_eq!((casting, doubled, first_column, swapped), (419, 381, 438, 152), "rows that cast; rows the controls change");
    }

    /// The property entries of a `car_owner_strike.py` column (`key=lo:hi`, `;` joined, `-` for none) as the port's
    /// body holds them: without the `0x2001` link entry, which the port keeps by body ([`Links`]).
    fn strike_entries(text: &str) -> Vec<mercs2_physics::hkp::entity::EntityProperty> {
        if text == "-" {
            return Vec::new();
        }
        text.split(';')
            .map(|e| {
                let (k, v) = e.split_once('=').expect("key=lo:hi");
                let (lo, hi) = v.split_once(':').expect("lo:hi");
                mercs2_physics::hkp::entity::EntityProperty { key: hex(k), value: u64::from(hex(lo)) | (u64::from(hex(hi)) << 32) }
            })
            .filter(|p| p.key != 0x2001)
            .collect()
    }

    /// The `PhysicsPropertyUncrushable` rows the owner's `+0xB4` asks for are read from `vz.wad`'s worldentity by
    /// their class name, whose hash `pandemic_hash_m2("PhysicsPropertyUncrushable")` = `0xA61BD97B` is the container
    /// `0x17BC098`'s `+0x10` in both captures (`ws-vehicles30/capwords.txt`); the templates that carry one, counted
    /// (pinned).
    #[test]
    fn the_uncrushable_templates_are_read() {
        assert_eq!(mercs2_formats::hash::pandemic_hash_m2(mercs2_formats::physics_components::UNCRUSHABLE), 0xA61B_D97B);
        let templates = crate::worldutil::TemplateRecords::load(&mut crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap()).unwrap_or_else(|e| panic!("{e}"));
        let uncrushable: Vec<u32> = templates.physics.iter().filter(|(_, p)| p.uncrushable).map(|(&k, _)| k).collect();
        println!("[uncrushable] {} templates: {uncrushable:08X?}", uncrushable.len());
        assert_eq!(uncrushable, [0x8000_5FD3, 0x8000_5FD4], "the templates with a PhysicsPropertyUncrushable row");
    }

    /// The struck link's owner calls and their delivery against the exe on the mid-mission capture's world objects
    /// (notes `vehicle_bodies/gate/car_owner_strike.py`, table `gate_data/car_owner_strike/rows_MM.tsv`: the exe's
    /// `0x433770`, `0x433820` and `0x433530` with its queues `0x1235E80` / `0x1194470` on every body link of the
    /// capture, 999 links, and five variants on the 378 whose object holds `0x2003` or `0x2007`). Each row's link
    /// ([`CarStruckLink`]: the row's guid, index and serial, the object's entries, the owner's `+0x15` and
    /// Uncrushable answer) through [`HavokGame::owner_strike`] and each posted message through
    /// [`owner_message_take_property`] when its serial is the link's: the owner messages, the damage message's
    /// words (`+0x14`'s low byte: its high byte is the cast record's uninitialised byte, the exe run's marker 0x5A,
    /// retail-defect catalog #89) and the object's entries after, bit for bit. Variants: `full80` (the owner queue
    /// holds [`OWNER_MESSAGE_CAPACITY`]: the messages are dropped), `full400` (the damage queue holds
    /// [`crate::subscriber_queue::CAPACITY`]: the damage message is dropped), `uncrush` (Uncrushable answers a row), `flag15` (owner `+0x15` set),
    /// `serial_miss` (each message's serial with bit 31 flipped, no link's). Controls (pinned): the Uncrushable
    /// answer ignored, `+0x15` ignored, the two keys posted in the other order.
    #[test]
    fn the_owner_strike_calls_are_the_exes() {
        let rows = table_rows(include_str!("../gate_data/car_owner_strike/rows_MM.tsv"));
        assert_eq!(rows.len(), 2889, "the owner strike rows");
        let damage_words = |d: &DamageMessage| -> Vec<u32> {
            let mut w = vec![d.guid, d.word_04, d.amount.to_bits(), d.link_index, d.record_24, u32::from(d.record_28)];
            w.extend(d.words_18);
            w.extend(d.vector_24.map(f32::to_bits));
            w.extend(d.vector_30.map(f32::to_bits));
            w.push(u32::from(d.bits));
            w
        };
        let (mut differ, mut variants) = (Vec::new(), std::collections::BTreeMap::<String, usize>::new());
        let (mut no_uncrushable, mut no_flag_15, mut keys_swapped) = (0, 0, 0);
        for r in &rows {
            let variant = r["variant"].as_str();
            *variants.entry(variant.to_string()).or_default() += 1;
            let guid = hex(&r["guid"]);
            let material = mercs2_physics::hkp::Material { response_type: mercs2_physics::hkp::entity::RESPONSE_SIMPLE_CONTACT, friction: 0.5, restitution: 0.0 };
            let mut body = mercs2_physics::hkp::RigidBody::new(mercs2_physics::hkp::Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2), material, 1, 0);
            body.properties = strike_entries(&r["before"]);
            let owner = LinkOwner { guid, type_id: 6, flag_15: r["flag15"] == "1" || variant == "flag15", uncrushable: Some(r["uncr"] == "1" || variant == "uncrush") };
            let link = CarStruckLink { owner, index: hex(&r["index"]), serial: hex(&r["serial"]), has_2003: body.has_property(PROPERTY_CRASH_ENERGY), has_2007: body.has_property(PROPERTY_CRASH_MASS) };
            let mut game = HavokGame::default();
            if variant == "full80" {
                game.owner_messages = vec![OwnerMessage { kind: 0, guid: 0, serial: 0, key: 0 }; OWNER_MESSAGE_CAPACITY];
            }
            if variant == "full400" {
                game.damage_queue.queue.count = crate::subscriber_queue::CAPACITY as i32;
            }
            let (held, damaged) = (game.owner_messages.len(), game.damage_queue.queue.count);
            if let Err(e) = game.owner_strike(&link) {
                differ.push(format!("0x{guid:08X} {variant}: the strike answered {e}"));
            }
            let posts: Vec<OwnerMessage> = game.owner_messages[held..].to_vec();
            let got = posts.iter().map(|m| format!("{:08X}:{:08X}:{:08X}:{:08X}", m.kind, m.guid, m.serial, m.key)).collect::<Vec<_>>().join(";");
            let want_posts = if r["posts"] == "-" { String::new() } else { r["posts"].clone() };
            if got != want_posts {
                differ.push(format!("0x{guid:08X} {variant}: posts {got:?}, the exe's {want_posts:?}"));
            }
            let damage = (game.damage_queue.queue.count > damaged).then(|| damage_words(&DamageMessage::from_slot(&game.damage_queue.queue.slots[damaged as usize])));
            let want_damage = (r["damage"] != "-").then(|| r["damage"].split(',').map(hex).collect::<Vec<u32>>());
            match (&damage, &want_damage) {
                (Some(g), Some(w)) => {
                    let low = |v: &[u32]| v.iter().enumerate().map(|(i, &x)| if i == 5 { x & 0xFF } else { x }).collect::<Vec<u32>>();
                    if low(g) != low(w) || w[5] >> 8 != 0x5A {
                        differ.push(format!("0x{guid:08X} {variant}: damage {g:08X?}, the exe's {w:08X?}"));
                    }
                }
                (None, None) => {}
                (g, w) => differ.push(format!("0x{guid:08X} {variant}: damage {g:08X?}, the exe's {w:08X?}")),
            }
            for m in &posts {
                let m = if variant == "serial_miss" { OwnerMessage { serial: m.serial ^ 0x8000_0000, ..*m } } else { *m };
                if m.serial == link.serial {
                    owner_message_take_property(&m, &mut body);
                }
            }
            if body.properties != strike_entries(&r["after"]) {
                differ.push(format!("0x{guid:08X} {variant}: after {:?}, the exe's {}", body.properties, r["after"]));
            }
            // Controls.
            if variant == "uncrush" && owner_damage_message(&CarStruckLink { owner: LinkOwner { uncrushable: Some(false), ..owner }, ..link }).expect("an answer").is_some() != want_damage.is_some() {
                no_uncrushable += 1;
            }
            if owner.flag_15 && owner_damage_message(&CarStruckLink { owner: LinkOwner { flag_15: false, ..owner }, ..link }).expect("an answer").is_some() != want_damage.is_some() {
                no_flag_15 += 1;
            }
            let swapped: Vec<u32> = owner_crash_messages(&link).iter().rev().map(|m| m.key).collect();
            if variant == "base" && swapped != owner_crash_messages(&link).iter().map(|m| m.key).collect::<Vec<u32>>() {
                keys_swapped += 1;
            }
        }
        for d in differ.iter().take(20) {
            println!("[owner-strike] {d}");
        }
        assert!(differ.is_empty(), "{} of {} rows differ from the exe", differ.len(), rows.len());
        println!("[owner-strike] rows {} {variants:?}; controls: Uncrushable ignored {no_uncrushable}, +0x15 ignored {no_flag_15}, keys swapped {keys_swapped}", rows.len());
        assert_eq!((no_uncrushable, no_flag_15, keys_swapped), (378, 380, 89), "rows the controls change");
    }

    /// The contact listener's car arms with `+0x14` set (notes `vehicle_bodies/gate/car_listener_arms.py`, table
    /// `gate_data/car_listener_arms/rows_MM.tsv`): the added slot `0x448FE0` through the partner's link and class and
    /// the pit test `0x4491F0` to the queue push `0x450020`, each row's arm, pushed record, restitution byte and
    /// point count bit for bit; and the car owner's message slot `0x437710` with the pit message `0x44D3B0`
    /// (`message_MM.tsv`): the timer `+0x27C` and byte `+0x280`. Controls (pinned): the partner's `PitDefence`
    /// read as 1, its velocity read as 0, the pit message's dot product with the body's first column.
    #[test]
    fn the_car_listener_arms_are_the_exes() {
        use mercs2_physics::hkp::motion::MOTION_BOX_INERTIA;
        let words = |s: &str| -> [f32; 4] {
            let w = hex_words(s);
            [f32::from_bits(w[0]), f32::from_bits(w[1]), f32::from_bits(w[2]), 0.0]
        };
        let run = |r: &HashMap<String, String>, ctl: u8| -> String {
            let mut l = CarContactListener { owner_flag_40: true, pit_attack: f32::from_bits(hex(&r["pit_attack"])), points: 2 };
            let link = match r["link"].as_str() {
                "car" => CarPartnerLink::Car(CarPartnerCar {
                    guid: hex(&r["partner"]),
                    owner_flag_40: r["pflag40"] == "1",
                    pit_defence: match (r["pdef"].as_str(), ctl) {
                        (_, 1) => Some(1.0),
                        ("-", _) => None,
                        (w, _) => Some(f32::from_bits(hex(w))),
                    },
                    velocity: if ctl == 2 { [0.0; 4] } else { words(&r["pv"]) },
                    translation: words(&r["ptrans"]),
                }),
                "none" => CarPartnerLink::None,
                "ownerless" => CarPartnerLink::Ownerless,
                "other" => CarPartnerLink::Other,
                k => panic!("link {k}"),
            };
            let mut restitution = 0x33;
            let arm = l.point_added(words(&r["v"]), CarContactPartner::Entity { motion_type: MOTION_BOX_INERTIA, link }, words(&r["point"]), &mut restitution).unwrap_or_else(|e| panic!("{e}"));
            let (outcome, record) = match arm {
                CarContactArm::None => ("none", "-".to_string()),
                CarContactArm::MassChanger => ("mass", "-".to_string()),
                CarContactArm::Pit(None) => ("pit", "-".to_string()),
                CarContactArm::Pit(Some(p)) => ("push", [p.guid, p.hash].into_iter().chain(p.offset.map(f32::to_bits)).map(|w| format!("{w:08X}")).collect::<Vec<_>>().join(",")),
            };
            format!("{outcome} {record} {restitution:02X} {:08X}", l.points as u32)
        };
        let rows = table_rows(include_str!("../gate_data/car_listener_arms/rows_MM.tsv"));
        assert_eq!(rows.len(), 684, "the listener arm rows");
        let (mut differ, mut pushes, mut defence, mut still) = (Vec::new(), 0, 0, 0);
        for r in &rows {
            let want = format!("{} {} {} {}", r["outcome"], r["record"], r["restitution"], r["points"]);
            let got = run(r, 0);
            if got != want {
                differ.push(format!("car {} side {} partner {} link {}: got {got}, the exe's {want}", r["guid"], r["side"], r["partner"], r["link"]));
            }
            pushes += usize::from(r["outcome"] == "push");
            defence += usize::from(run(r, 1) != want);
            still += usize::from(run(r, 2) != want);
        }
        for d in &differ {
            println!("[car-listener-arms] {d}");
        }
        assert!(differ.is_empty(), "{} of {} rows differ from the exe", differ.len(), rows.len());

        // The message slot 0x437710 and the pit message 0x44D3B0, on each car's body as built (its third column
        // the capture's: G1).
        let mut w = open_vz_wad();
        let templates = crate::worldutil::TemplateRecords::load(&mut crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap()).unwrap_or_else(|e| panic!("{e}"));
        let cars = car_records();
        let wheels = car_wheels();
        let base: HashMap<u32, HashMap<String, String>> = table_rows(include_str!("../gate_data/car_cast/base_MM.tsv")).into_iter().map(|r| (hex(&r["guid"]), r)).collect();
        let mut built: HashMap<u32, CarBuild> = HashMap::new();
        for c in captured_cars() {
            let m = unit(&mut w, c.model);
            let physics = templates.physics.get(&c.template).copied().unwrap_or_default();
            let records = CarRecords { physics: &cars[&c.template], wheels: wheels.get(&c.template).map(Vec::as_slice).unwrap_or(&[]) };
            built.insert(c.guid, car(records, &m, c.guid, &physics, IDENTITY_MATRIX, EnableBits { words: c.enable.clone() }, SystemGroups::Owner(c.groups)).unwrap_or_else(|e| panic!("car 0x{:08X}: {e}", c.guid)));
        }
        // Each car's first rows (36 a car: 18 variants on both sides) hold its partner's captured +0x214: the
        // ctor's copy of `PitDefence` on the built actor is it, so the pit test reads the capture's value.
        for r in rows.iter().step_by(36) {
            let partner = hex(&r["partner"]);
            let a = built[&partner].actor.as_ref().expect("the partner's actor");
            assert_eq!(format!("{:08X}", a.pit_defence.to_bits()), r["pdef"], "car 0x{partner:08X}: PitDefence against the capture's +0x214");
        }
        let messages = table_rows(include_str!("../gate_data/car_listener_arms/message_MM.tsv"));
        assert_eq!(messages.len(), 266, "the message rows");
        let mut first_column = 0;
        for r in &messages {
            let guid = hex(&r["guid"]);
            let s = cast_state(&built[&guid], guid, &base[&guid], "-");
            let message = |body: &mercs2_physics::hkp::RigidBody| {
                let mut actor = (r["actor"] == "1").then(|| s.actor.clone());
                if let Some(a) = actor.as_mut() {
                    a.pit_blend_span = f32::from_bits(hex(&r["span"]));
                    a.timer = f32::from_bits(0x3E00_0001);
                    a.moving_forward = 0x77;
                }
                // The slot 0x437710: the pit hash to an owner with an actor.
                if hex(&r["hash"]) == CAR_PIT_MESSAGE {
                    if let Some(a) = actor.as_mut() {
                        let o = hex_words(&r["offset"]);
                        a.pit_message(body, [f32::from_bits(o[0]), f32::from_bits(o[1]), f32::from_bits(o[2])]);
                    }
                }
                actor.map_or(("3E000001".to_string(), "77".to_string()), |a| (format!("{:08X}", a.timer.to_bits()), format!("{:02X}", a.moving_forward)))
            };
            let got = message(&s.body);
            assert_eq!(got, (r["timer"].clone(), r["byte280"].clone()), "car 0x{guid:08X} message {} offset {}", r["hash"], r["offset"]);
            let mut b = mercs2_physics::hkp::RigidBody::new(s.body.motion.clone(), s.body.material, s.body.uid, s.body.process_contact_callback_delay);
            b.motion.rotation[2] = b.motion.rotation[0];
            first_column += usize::from(message(&b) != got);
        }
        println!("[car-listener-arms] rows {}, pushes {pushes}, messages {}; controls: PitDefence 1 {defence}, partner still {still}, first column {first_column}", rows.len(), messages.len());
        assert_eq!((pushes, defence, still, first_column), (190, 114, 38, 84), "pushes; rows the controls change");
    }

    /// The wheel casts' error arms and the phantom's create arm in the cast, each run on the first
    /// mid-mission car in its captured state (every wheel due), on the game's world ([`CarRayHavok`]):
    /// an owner without its phantom has the toggle's create arm `0x43281C` make it, and its box and filter
    /// info are the exe's (the `create` / `capture` row of `gate_data/car_phantom/boxes_MM.tsv`, the same
    /// capture's body), in the world with the owner's and the world's references, the cast then running over
    /// its overlap array (empty: the world holds nothing else); a guid of 0 errs naming `0x8DE940` (the
    /// captured box holds the rays, so the clip passes); the template without wheels (`0x80009D61`) casts
    /// nothing on its first call (the index then 0) and errs naming `0x44DA9C` on the next one that is due
    /// (catalog #57).
    #[test]
    fn the_wheel_casts_unported_arms_are_errors() {
        use mercs2_physics::hkp::NoListener;
        let mut w = open_vz_wad();
        let templates = crate::worldutil::TemplateRecords::load(&mut crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap()).unwrap_or_else(|e| panic!("{e}"));
        let cars = car_records();
        let wheels = car_wheels();
        let c = captured_cars().into_iter().next().expect("a captured car");
        let record = cars.get(&c.template).unwrap_or_else(|| panic!("template 0x{:08X} has no record", c.template));
        let m = unit(&mut w, c.model);
        let physics = templates.physics.get(&c.template).copied().unwrap_or_default();
        let records = CarRecords { physics: record, wheels: wheels.get(&c.template).map(Vec::as_slice).unwrap_or(&[]) };
        let b = car(records, &m, c.guid, &physics, IDENTITY_MATRIX, EnableBits { words: c.enable.clone() }, SystemGroups::Owner(c.groups)).unwrap_or_else(|e| panic!("car 0x{:08X}: {e}", c.guid));
        let base = table_rows(include_str!("../gate_data/car_cast/base_MM.tsv")).into_iter().find(|r| hex(&r["guid"]) == c.guid).expect("the car's base row");
        /// The game's world whose casts hit nothing: its roots are never asked.
        struct NoRoots<'a>(CarRayHavok<'a>);
        impl CarRayWorld<BroadphaseHandle> for NoRoots<'_> {
            fn havok(&mut self) -> (&mut HavokWorld, &mut dyn EntityListener) {
                self.0.havok()
            }
            fn cast_ray(&self, phantom: usize, input: &mercs2_physics::hkp::raycast::WorldRayCastInput, collector: &mut dyn mercs2_physics::hkp::raycast::WorldRayHitCollector<BroadphaseHandle>) -> Result<(), String> {
                self.0.cast_ray(phantom, input, collector)
            }
            fn owner_of(&self, root: BroadphaseHandle) -> Option<u32> {
                panic!("a hit on {root:?}")
            }
            fn link_index(&self, root: BroadphaseHandle) -> Result<u32, String> {
                panic!("a hit on {root:?}")
            }
            fn shape(&self, root: BroadphaseHandle) -> Result<&RootShape, String> {
                panic!("a hit on {root:?}")
            }
        }
        let dt = f32::from_bits(0x3C88_8889);
        // On the game's world (CarRayHavok, whose casts hit nothing: its roots are never asked): the
        // state's world and its captured-box phantom (not in the broadphase) moved into a world where the
        // owner's phantom is added as the create arm adds it.
        let run = |s: &mut CastState| {
            let main_link = Some(CarMainLink { shape: &s.root, transform: body_transform(&s.body) });
            let mut links = Links::default();
            s.actor.wheel_casts(&s.body, s.flag40, &mut CarRays { owner: &mut s.owner, main_link, world: &mut NoRoots(CarRayHavok { world: &mut s.world, links: &mut links }) }, dt, false)
        };
        let all = |s: &mut CastState| s.actor.cast_index = -1;

        // The create arm: the owner's phantom made in the world, the exe's box and filter info.
        let (box_base, box_rows) = phantom_box_rows();
        let row = box_rows.iter().find(|r| hex(&r[1]) == c.guid && r[2] == "create" && r[3] == "capture").expect("the car's create row");
        assert_eq!(hex_words(&box_base[&c.guid][6]), hex_words(&base["body"])[..16].to_vec(), "the two tables' body transform");
        let mut s = cast_state(&b, c.guid, &base, "-");
        all(&mut s);
        s.owner.phantom = None;
        s.world = HavokWorld::default();
        run(&mut s).unwrap_or_else(|e| panic!("{e}"));
        let p = s.owner.phantom.expect("the create arm's phantom");
        let ph = s.world.aabb_phantom(p);
        assert_eq!(format!("{}|00000000|{:08X}", box_words(&ph.aabb), ph.collision_filter_info), row[5], "the created phantom against the exe's create row");
        assert!(ph.in_world() && ph.references() == 2 && ph.overlapping_collidables().is_empty() && s.world.world_phantoms() == [p], "the phantom alone in the world, held by the owner and the world");
        assert!(s.actor.wheels.iter().all(|w| w.hit_guid == 0), "every ray missed: the array is empty");

        // The guid-0 arm.
        let mut s = cast_state(&b, c.guid, &base, "-");
        all(&mut s);
        s.owner.guid = 0;
        let e = run(&mut s).expect_err("the guid-0 arm");
        assert!(e.contains("0x8DE940"), "{e}");

        // The template without wheels.
        let template = 0x8000_9D61;
        let model = templates.models[&template];
        let m = crate::wad::extract_container(&mut w, model).and_then(|c| UnitModel::from_container(&c)).unwrap_or_else(|e| panic!("{e}")).expect("a model");
        let physics = templates.physics.get(&template).copied().unwrap_or_default();
        let mut counter = 0;
        let b = car(CarRecords { physics: &cars[&template], wheels: &[] }, &m, template, &physics, IDENTITY_MATRIX, m.enable_bits(&m.intact), groups(None, &mut counter)).unwrap_or_else(|e| panic!("{e}"));
        let mut actor = b.actor.expect("the actor");
        assert_eq!((actor.wheels.len(), actor.cast_index), (0, -1), "no wheels, every wheel due");
        let mut world = HavokWorld::default();
        let root = b.bodies[0].shape.as_ref().expect("the body shape").to_root_shape().unwrap_or_else(|e| panic!("{e}"));
        let body = &b.bodies[0].body;
        let main_link = Some(CarMainLink { shape: &root, transform: body_transform(body) });
        let mut owner = CarRayOwner::new(template, b.groups[0]);
        owner.phantom_on(&mut world, main_link, &mut NoListener).unwrap_or_else(|e| panic!("{e}"));
        let mut links = Links::default();
        let mut cast = |actor: &mut CarActor, first: bool| {
            actor.wheel_casts(body, false, &mut CarRays { owner: &mut owner, main_link, world: &mut NoRoots(CarRayHavok { world: &mut world, links: &mut links }) }, dt, first)
        };
        cast(&mut actor, false).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(actor.cast_index, 0, "the index after casting no wheel");
        cast(&mut actor, false).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(actor.cast_index, 0, "no cast due: nothing changes");
        let e = cast(&mut actor, true).expect_err("the unwritten wheel slot");
        assert!(e.contains("0x44DA9C"), "{e}");
    }

    /// applyAction `0x44DB60` from its entry through the frame (part a) and the suspension `0x449DC0`
    /// (part b) as one exe run, up to its call of the drive, on the car actors of
    /// `20261021_chris-jacobs-mid-mission`: the tables `gate_data/car_frame_susp/{base,rows}_MM.tsv`, made
    /// by the notes repo's
    /// [`vehicle_bodies/gate/car_frame_suspension.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/vehicle_bodies/gate/car_frame_suspension.py)
    /// (8 variants per car, 152 rows: the capture; dt 1/30 with the timer running; fast with a spin;
    /// upside down; throttle and steering; handbrake; no wheel in contact; the owner's `+0x40` set).
    /// `CarActor::frame_suspension` leaves the body's friction (and whether setFriction ran), `+0x26C`,
    /// `+0x174`, `+0x16C`, `+0x178`, `+0x27C`, `+0x50`, the body's velocities, `0x44F050`'s static, the wakes
    /// and every wheel's out words as the exe does, bit for bit, and the drive the exe called is the one
    /// the owner's `+0x40` chooses (`0x44A970` set, else `0x44A6A0`): the frame's values reach the
    /// suspension as the exe hands them over.
    ///
    /// Negative control (pinned count): the suspension run on the row's state without the frame before it
    /// (so with the row's own `+0x174`, `+0x16C`, `+0x178`, `+0x27C`) gives other velocities or wheel words
    /// on 132 rows.
    #[test]
    fn the_mid_mission_cars_frame_then_suspension_is_the_exes() {
        let mut w = open_vz_wad();
        let templates = crate::worldutil::TemplateRecords::load(&mut crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap()).unwrap_or_else(|e| panic!("{e}"));
        let cars = car_records();
        let wheels = car_wheels();
        let mut built: HashMap<u32, CarBuild> = HashMap::new();
        for c in captured_cars() {
            let record = cars.get(&c.template).unwrap_or_else(|| panic!("template 0x{:08X} has no record", c.template));
            let m = unit(&mut w, c.model);
            let physics = templates.physics.get(&c.template).copied().unwrap_or_default();
            let records = CarRecords { physics: record, wheels: wheels.get(&c.template).map(Vec::as_slice).unwrap_or(&[]) };
            let b = car(records, &m, c.guid, &physics, IDENTITY_MATRIX, EnableBits { words: c.enable.clone() }, SystemGroups::Owner(c.groups)).unwrap_or_else(|e| panic!("car 0x{:08X}: {e}", c.guid));
            built.insert(c.guid, b);
        }
        assert_eq!(built.len(), 19, "the capture's cars");
        let base: HashMap<u32, HashMap<String, String>> = table_rows(include_str!("../gate_data/car_frame_susp/base_MM.tsv")).into_iter().map(|r| (hex(&r["guid"]), r)).collect();
        assert_eq!(base.len(), 19, "the base rows");
        let actor_words: Vec<usize> = SUSP_ACTOR.iter().copied().chain([0x180, 0x200, 0x204, 0x26C]).collect();
        // The row's state: the actor, the body (its friction the base's last word), the static and the
        // owner's +0x40.
        let state = |guid: u32, over: &str| -> (CarActor, TestCarBody, u32, u32, bool) {
            let (b, base) = (&built[&guid], &base[&guid]);
            let mut actor = b.actor.clone().expect("the car's actor");
            for (off, w) in actor_words.iter().zip(hex_words(&base["actor"])) {
                set_actor_word(&mut actor, *off, w);
            }
            actor.moving_forward = u8::from_str_radix(&base["byte280"], 16).expect("byte +0x280");
            let wheels: Vec<&str> = base["wheels"].split(';').collect();
            assert_eq!(wheels.len(), actor.wheels.len(), "the base row's wheels");
            for (wh, s) in actor.wheels.iter_mut().zip(wheels) {
                for (off, w) in susp_wheel_in().into_iter().zip(hex_words(s)) {
                    set_wheel_word(wh, off, w);
                }
            }
            let first = &b.bodies[0].body;
            let mut body = mercs2_physics::hkp::RigidBody::new(first.motion.clone(), first.material, first.uid, first.process_contact_callback_delay);
            let bw = hex_words(&base["body"]);
            let (friction, motion) = bw.split_last().expect("the body's words");
            for (off, w) in susp_body_words().into_iter().zip(motion.iter().copied()) {
                set_body_word(&mut body, off, w);
            }
            body.material.friction = f32::from_bits(*friction);
            let mut flag40 = hex(&base["flag40"]) != 0;
            if over != "-" {
                for o in over.split(',') {
                    let (k, v) = o.split_once('=').expect("an override");
                    let (kind, off) = k.split_once('+').expect("an override's offset");
                    let (off, bits) = (usize::from_str_radix(off, 16).expect("offset"), hex(v));
                    match kind {
                        "a" => set_actor_word(&mut actor, off, bits),
                        "b" => set_body_word(&mut body, off, bits),
                        "w*" => actor.wheels.iter_mut().for_each(|w| set_wheel_word(w, off, bits)),
                        "o8" if off == 0x40 => flag40 = bits != 0,
                        _ => panic!("override {o}"),
                    }
                }
            }
            (actor, TestCarBody { body, wakes: 0 }, hex(&base["guard"]), hex(&base["latch"]), flag40)
        };
        let out = |actor: &CarActor, car: &TestCarBody, friction_in: u32, guard: u32, value: u32, latch: CarGripLatch| -> Vec<String> {
            let m = &car.body.motion;
            let (guard, value) = match latch.value {
                Some(v) => (guard | 1, v.to_bits()),
                None => (guard, value),
            };
            vec![
                format!("{:08X}", car.body.material.friction.to_bits()),
                u8::from(car.body.material.friction.to_bits() != friction_in).to_string(),
                [actor.age, actor.speed_kmh, actor.speed_ratio, actor.slope_factor, actor.timer, actor.handbrake_ramp].map(|x| format!("{:08X}", x.to_bits())).join(","),
                m.linear_velocity.iter().chain(&m.angular_velocity).map(|x| format!("{:08X}", x.to_bits())).collect::<Vec<_>>().join(","),
                format!("{guard:08X}"),
                format!("{value:08X}"),
                car.wakes.to_string(),
                actor.wheels.iter().map(|w| susp_wheel_out().into_iter().map(|o| format!("{:08X}", wheel_word(w, o))).collect::<Vec<_>>().join(",")).collect::<Vec<_>>().join(";"),
            ]
        };
        let rows = table_rows(include_str!("../gate_data/car_frame_susp/rows_MM.tsv"));
        assert_eq!(rows.len(), 152, "the frame and suspension rows");
        let (mut differ, mut alone) = (Vec::new(), 0);
        for r in &rows {
            let guid = hex(&r["guid"]);
            let dt = f32::from_bits(hex(&r["dt"]));
            let want: Vec<String> = ["friction", "set_friction", "actor_out", "velocities", "guard", "latch", "wakes", "wheels"].iter().map(|k| r[*k].clone()).collect();
            let (mut actor, mut car, guard, value, flag40) = state(guid, &r["overrides"]);
            let friction_in = car.body.material.friction.to_bits();
            let mut latch = CarGripLatch { value: (guard & 1 == 1).then_some(f32::from_bits(value)) };
            actor.frame_suspension(&mut car, dt, &mut latch).unwrap_or_else(|e| panic!("car 0x{guid:08X} {}: {e}", r["variant"]));
            // applyAction calls 0x44A970 with the owner's +0x40 set, else 0x44A6A0 (0x44DDD2).
            if (r["drive"] == "A970") != flag40 {
                differ.push(format!("car 0x{guid:08X} {}: the exe called {} with the owner's +0x40 {flag40}", r["variant"], r["drive"]));
            }
            let got = out(&actor, &car, friction_in, guard, value, latch);
            if got != want {
                differ.push(format!("car 0x{guid:08X} {}: got {got:?}, the exe's {want:?}", r["variant"]));
            }
            // Control: the suspension alone on the row's state, without the frame's hand-off.
            let (mut actor, mut car, guard, value, _) = state(guid, &r["overrides"]);
            let mut latch = CarGripLatch { value: (guard & 1 == 1).then_some(f32::from_bits(value)) };
            actor.suspension(&mut car, dt, &mut latch);
            let o = out(&actor, &car, friction_in, guard, value, latch);
            if (&o[3], &o[7]) != (&want[3], &want[7]) {
                alone += 1;
            }
        }
        for d in &differ {
            println!("[car-frame-susp] {d}");
        }
        assert_eq!(differ, Vec::<String>::new(), "applyAction's frame and suspension otherwise than the exe's");
        println!("[car-frame-susp] rows {}; control: the suspension alone changes the velocities or wheels of {alone}", rows.len());
        assert_eq!(alone, 132, "rows whose velocities or wheels the suspension alone changes");
    }

    /// applyAction part (c), the drives, on the car actors of `20261021_chris-jacobs-mid-mission`: the
    /// tables `gate_data/car_drive/{base,rows,gearbox}_MM.tsv`, made by the notes repo's
    /// [`vehicle_bodies/gate/car_drive.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/vehicle_bodies/gate/car_drive.py):
    ///
    /// - The gearbox block `0x44FC10` run in the emulator on each car's record over a block of 0xA5 and
    ///   of 0x5A bytes: [`car_gearbox`] (the ctor's [`CarActor::gearbox`]) holds every word it writes, bit
    ///   for bit, on all 19 cars, and the words it leaves are exactly `+0x08`, the 16 torques and the
    ///   shares past the wheel count. The ctor's `DonutSidePower` / `DonutBoost` copies equal the capture's
    ///   `+0x1E8` / `+0x1EC` on all 19; its `ReverseMaxSpeed` equals the captured `+0x184` (which the
    ///   owner's reload `0x449C70` rewrites) on a pinned count.
    /// - applyAction `0x44DB60` from its entry through the frame, the suspension and the drive as one
    ///   exe run, up to its call of the attitude (`0x44B4C0` after `0x44A970`, `0x44B430` after
    ///   `0x44A6A0`): 40 variants per car each with the owner's `+0x40` clear and set (1520 rows: the
    ///   capture, throttle, speed, up- and downshifts, top gear, the clutch held, a brake of exactly 1,
    ///   into and out of reverse, the reverse timer at its bounds, past and near the top speed, the
    ///   handbrake, no or half the wheels in contact, the pit timer, wrong way both ways, rolling with no
    ///   pedal, the donut idle, starting, running, at its ramp's and time's bounds, with a clock past the
    ///   int range, in reverse and off, no wheels, a gearbox count of 0, the third column zero, dt
    ///   1/30). [`CarActor::frame_suspension_drive`] leaves `+0x16C`, `+0x174`, `+0x178`, `+0x50`, `+0x3C`,
    ///   `+0x40`, `+0x44`, `+0x274`, the gearbox's clutch, gear, drive, rpm and each wheel's torque, the
    ///   body's velocities and the wakes as the exe does, bit for bit, and the attitude the exe reached is
    ///   the one the owner's `+0x40` chooses. 124 of the tree's 125 conditional jumps ran (not the lerp's long-dt rate test `0x714DAB`),
    ///   all both ways but the null wheel pointers of
    ///   `0x44A550` / `0x44AD0B`, the second pass of the unrolled loops (`0x44A5E3`, `0x44D849`: no MM car
    ///   has eight wheels), `0x44AF92` (1 − 2·`+0x16C` above 1: the frame clamps `+0x16C` to [0, 1]) and the
    ///   lerp's long dt (gated by the suspension's rows); `car_drive_branches.txt`.
    ///
    /// Negative controls (pinned counts): the clock one second later changes the running donut's rows;
    /// `GearRatioPrimary` doubled changes the driving rows; the gearbox built with the steered and the
    /// other wheels' roles swapped changes shares on the cars whose axles differ.
    #[test]
    fn the_mid_mission_cars_drives_are_the_exes() {
        let mut w = open_vz_wad();
        let templates = crate::worldutil::TemplateRecords::load(&mut crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap()).unwrap_or_else(|e| panic!("{e}"));
        let cars = car_records();
        let wheels = car_wheels();
        let mut built: HashMap<u32, CarBuild> = HashMap::new();
        let mut template_of: HashMap<u32, u32> = HashMap::new();
        for c in captured_cars() {
            let record = cars.get(&c.template).unwrap_or_else(|| panic!("template 0x{:08X} has no record", c.template));
            let m = unit(&mut w, c.model);
            let physics = templates.physics.get(&c.template).copied().unwrap_or_default();
            let records = CarRecords { physics: record, wheels: wheels.get(&c.template).map(Vec::as_slice).unwrap_or(&[]) };
            let b = car(records, &m, c.guid, &physics, IDENTITY_MATRIX, EnableBits { words: c.enable.clone() }, SystemGroups::Owner(c.groups)).unwrap_or_else(|e| panic!("car 0x{:08X}: {e}", c.guid));
            template_of.insert(c.guid, c.template);
            built.insert(c.guid, b);
        }
        assert_eq!(built.len(), 19, "the capture's cars");

        // The gearbox block 0x44FC10.
        let mut differ = Vec::new();
        let (mut swapped, mut reverse_speed) = (0, [0, 0]);
        let gear_rows = table_rows(include_str!("../gate_data/car_drive/gearbox_MM.tsv"));
        assert_eq!(gear_rows.len(), 19, "the gearbox rows");
        for r in &gear_rows {
            let guid = hex(&r["guid"]);
            let actor = built[&guid].actor.as_ref().expect("the car's actor");
            let words: Vec<&str> = r["block"].split(',').collect();
            assert_eq!(words.len(), 0xD8 / 4, "car 0x{guid:08X}: the block's words");
            let nw = actor.wheels.len();
            for (k, s) in words.iter().enumerate() {
                let off = 4 * k;
                let unwritten = off == 0x08 || (0x10..=0x4C).contains(&off) || ((0x8C..=0xC8).contains(&off) && (off - 0x8C) / 4 >= nw);
                if *s == "-" {
                    if !unwritten {
                        differ.push(format!("car 0x{guid:08X}: 0x44FC10 leaves +0x{off:02X}, which the port holds as written"));
                    }
                    continue;
                }
                if unwritten {
                    differ.push(format!("car 0x{guid:08X}: 0x44FC10 writes +0x{off:02X}"));
                }
                if gearbox_word(&actor.gearbox, off) != hex(s) {
                    differ.push(format!("car 0x{guid:08X}: gearbox +0x{off:02X} {:08X}, the exe's {s}", gearbox_word(&actor.gearbox, off)));
                }
            }
            let mut flipped = actor.wheels.clone();
            flipped.iter_mut().for_each(|w| w.steers = !w.steers);
            if car_gearbox(&cars[&template_of[&guid]], &flipped).shares != actor.gearbox.shares {
                swapped += 1;
            }
        }
        let base: HashMap<u32, HashMap<String, String>> = table_rows(include_str!("../gate_data/car_drive/base_MM.tsv")).into_iter().map(|r| (hex(&r["guid"]), r)).collect();
        assert_eq!(base.len(), 19, "the base rows");
        let actor_words: Vec<usize> = SUSP_ACTOR.iter().copied().chain([0x180, 0x200, 0x204, 0x26C]).collect();
        let drive_words: Vec<usize> = [0x3C, 0x40, 0x44, 0x184, 0x1E8, 0x1EC, 0x274].into_iter().chain((0x94..0x16C).step_by(4)).collect();
        for (guid, b) in &base {
            let actor = built[guid].actor.as_ref().expect("the car's actor");
            let held = hex_words(&b["drive"]);
            let got = [actor.donut_side_power.to_bits(), actor.donut_boost.to_bits()];
            if got != [held[4], held[5]] {
                differ.push(format!("car 0x{guid:08X}: the ctor's +0x1E8, +0x1EC {got:08X?}, the capture's {:08X?}", [held[4], held[5]]));
            }
            reverse_speed[usize::from(actor.reverse_max_speed.to_bits() != held[3])] += 1;
        }

        // The drives.
        let state = |guid: u32, over: &str| -> (CarActor, TestCarBody, u32, u32, bool, f32) {
            let (b, base) = (&built[&guid], &base[&guid]);
            let mut actor = b.actor.clone().expect("the car's actor");
            for (off, w) in actor_words.iter().zip(hex_words(&base["actor"])) {
                set_actor_word(&mut actor, *off, w);
            }
            for (off, w) in drive_words.iter().zip(hex_words(&base["drive"])) {
                set_actor_word(&mut actor, *off, w);
            }
            actor.moving_forward = u8::from_str_radix(&base["byte280"], 16).expect("byte +0x280");
            let wheels: Vec<&str> = base["wheels"].split(';').collect();
            assert_eq!(wheels.len(), actor.wheels.len(), "the base row's wheels");
            for (wh, s) in actor.wheels.iter_mut().zip(wheels) {
                for (off, w) in susp_wheel_in().into_iter().zip(hex_words(s)) {
                    set_wheel_word(wh, off, w);
                }
            }
            let first = &b.bodies[0].body;
            let mut body = mercs2_physics::hkp::RigidBody::new(first.motion.clone(), first.material, first.uid, first.process_contact_callback_delay);
            let bw = hex_words(&base["body"]);
            let (friction, motion) = bw.split_last().expect("the body's words");
            for (off, w) in susp_body_words().into_iter().zip(motion.iter().copied()) {
                set_body_word(&mut body, off, w);
            }
            body.material.friction = f32::from_bits(*friction);
            let (mut flag40, mut clock) = (hex(&base["flag40"]) != 0, f32::from_bits(hex(&base["clock"])));
            if over != "-" {
                for o in over.split(',') {
                    let (k, v) = o.split_once('=').expect("an override");
                    let (kind, off) = k.split_once('+').expect("an override's offset");
                    let (off, bits) = (usize::from_str_radix(off, 16).expect("offset"), hex(v));
                    match kind {
                        "a" => set_actor_word(&mut actor, off, bits),
                        "b" => set_body_word(&mut body, off, bits),
                        "w*" => actor.wheels.iter_mut().for_each(|w| set_wheel_word(w, off, bits)),
                        "o8" if off == 0x40 => flag40 = bits != 0,
                        "g" if off == 0xDF_BD84 => clock = f32::from_bits(bits),
                        _ if kind.starts_with('w') => {
                            let k: usize = kind[1..].parse().unwrap_or_else(|_| panic!("override {o}"));
                            set_wheel_word(&mut actor.wheels[k], off, bits);
                        }
                        _ => panic!("override {o}"),
                    }
                }
            }
            (actor, TestCarBody { body, wakes: 0 }, hex(&base["guard"]), hex(&base["latch"]), flag40, clock)
        };
        let words = |xs: &[u32]| xs.iter().map(|x| format!("{x:08X}")).collect::<Vec<_>>().join(",");
        let out = |actor: &CarActor, car: &TestCarBody| -> Vec<String> {
            let m = &car.body.motion;
            let g = &actor.gearbox;
            let torques = words(&g.torques[..actor.wheels.len()].iter().map(|t| t.to_bits()).collect::<Vec<_>>());
            vec![
                words(&[actor.speed_ratio, actor.speed_kmh, actor.slope_factor, actor.handbrake_ramp].map(f32::to_bits)),
                words(&[actor.donut_steer, actor.donut_time, actor.donut_ramp, actor.reverse_timer].map(f32::to_bits)),
                words(&[g.clutch.to_bits(), g.gear as u32, g.drive.to_bits(), g.rpm.to_bits()]),
                if torques.is_empty() { "-".into() } else { torques },
                words(&m.linear_velocity.iter().chain(&m.angular_velocity).map(|x| x.to_bits()).collect::<Vec<_>>()),
                car.wakes.to_string(),
            ]
        };
        // The exe's run stops at applyAction's call of the attitude, so the port's at the same place.
        let run = |guid: u32, over: &str, dt: f32, tweak: &dyn Fn(&mut CarActor, &mut f32)| -> (Vec<String>, bool) {
            let (mut actor, mut car, guard, value, flag40, mut clock) = state(guid, over);
            tweak(&mut actor, &mut clock);
            let mut latch = CarGripLatch { value: (guard & 1 == 1).then_some(f32::from_bits(value)) };
            actor.frame_suspension_drive(&mut car, flag40, dt, clock, &mut latch).unwrap_or_else(|e| panic!("car 0x{guid:08X}: {e}"));
            (out(&actor, &car), flag40)
        };
        let rows = table_rows(include_str!("../gate_data/car_drive/rows_MM.tsv"));
        assert_eq!(rows.len(), 1520, "the drive rows");
        let (mut later_clock, mut doubled) = (0, 0);
        for r in &rows {
            let guid = hex(&r["guid"]);
            let dt = f32::from_bits(hex(&r["dt"]));
            let want: Vec<String> = ["frame", "actor_out", "gearbox", "torques", "velocities", "wakes"].iter().map(|k| r[*k].clone()).collect();
            let (got, flag40) = run(guid, &r["overrides"], dt, &|_, _| {});
            // applyAction calls 0x44B4C0 with the owner's +0x40 set, else 0x44B430 (0x44DDEA, 0x44DE1D).
            if (r["attitude"] == "B4C0") != flag40 {
                differ.push(format!("car 0x{guid:08X} {}: the exe reached {} with the owner's +0x40 {flag40}", r["variant"], r["attitude"]));
            }
            if got != want {
                differ.push(format!("car 0x{guid:08X} {}: got {got:?}, the exe's {want:?}", r["variant"]));
            }
            if run(guid, &r["overrides"], dt, &|_, c| *c = mercs2_physics::hkp::sse::add(*c, ONE)).0 != want {
                later_clock += 1;
            }
            if run(guid, &r["overrides"], dt, &|a, _| a.gearbox.primary = mercs2_physics::hkp::sse::mul(a.gearbox.primary, f32::from_bits(TWO))).0 != want {
                doubled += 1;
            }
        }
        for d in &differ {
            println!("[car-drive] {d}");
        }
        assert_eq!(differ, Vec::<String>::new(), "the gearbox block or the drives otherwise than the exe's");
        println!(
            "[car-drive] rows {}; +0x184 as captured {} / rewritten {}; controls: clock + 1 s changes {later_clock}, primary doubled {doubled}, axles swapped {swapped} cars",
            rows.len(),
            reverse_speed[0],
            reverse_speed[1]
        );
        assert_eq!((reverse_speed, later_clock, doubled, swapped), ([8, 11], 114, 1310, 15), "the pinned counts");
    }

    /// The car owner's command slot `0x437300` on the car owners of `20261021_chris-jacobs-mid-mission`: the
    /// tables `gate_data/car_command/{rows,shaping}_MM.tsv`, made by the notes repo's
    /// [`vehicle_bodies/gate/car_command.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/vehicle_bodies/gate/car_command.py),
    /// which runs the slot in the emulator from its entry with the island test `0x8DD630`, the owner's vtable
    /// `+0x30` and the shaping `0x436030` from their bytes, the wake `0x8DDA50` counted, the upright arm stopped at
    /// its first call, and checks it writes nothing but the actor's `+0x28`..`+0x38` and `+0x26C`:
    ///
    /// - 3486 rows: 14 hashes (the nine the slot takes, five it does not, one in each of its compare tree's
    ///   fall-through arms) × 24 values (0, −0, the 1e-4 square's and the −0.01 dead zone's neighbours, 0.6's
    ///   neighbours for the shaping's knee, ±1, ±1.5, ±∞, both default NaNs, a signalling NaN) × the owner's
    ///   `+0x40` × reverse or first gear × the island marked or not on one car, gear 3, no island and no actor
    ///   (`+0x158` 0: the slot returns at `0x437316`, nothing written) per hash, and three values per hash on
    ///   the other 18 cars. [`CarActor::command`] over the sentinel inputs leaves the six words, the wake and the
    ///   upright arm as the exe does, bit for bit.
    /// - `0x436030` alone on 231 values (the rows' and a seeded sweep): [`car_steer_shaping`] bit for bit.
    /// - 29 of the two functions' 31 conditional jumps ran both ways; not the owner without a link
    ///   (`0x4373B0`) and the link array's other form (`0x4373BA`), neither of which a port car has.
    ///
    /// Negative controls (pinned counts): the island test ignored (every body woken); the owner's `+0x40`
    /// ignored (no shaping); the gear read the other way; the shaping as s · 0.5 throughout.
    #[test]
    fn the_mid_mission_cars_command_slot_is_the_exes() {
        const SENTINEL: [u32; 6] = [0x3E00_0001, 0x3E00_0002, 0x3E00_0003, 0x3E00_0004, 0x3E00_0005, 0x4020_0000];
        const WORDS: [usize; 6] = [0x28, 0x2C, 0x30, 0x34, 0x38, 0x26C];
        let mut w = open_vz_wad();
        let templates = crate::worldutil::TemplateRecords::load(&mut crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap()).unwrap_or_else(|e| panic!("{e}"));
        let cars = car_records();
        let wheels = car_wheels();
        let c = captured_cars().into_iter().next().expect("a captured car");
        let m = unit(&mut w, c.model);
        let physics = templates.physics.get(&c.template).copied().unwrap_or_default();
        let records = CarRecords { physics: &cars[&c.template], wheels: wheels.get(&c.template).map(Vec::as_slice).unwrap_or(&[]) };
        let built = car(records, &m, c.guid, &physics, IDENTITY_MATRIX, EnableBits { words: c.enable.clone() }, SystemGroups::Owner(c.groups)).unwrap_or_else(|e| panic!("{e}"));
        let actor = built.actor.expect("the car's actor");
        let text = include_str!("../gate_data/car_command/rows_MM.tsv");
        assert!(text.lines().next().is_some_and(|l| l.ends_with("sentinels=3E000001,3E000002,3E000003,3E000004,3E000005,40200000")), "the table's sentinels");
        let rows = table_rows(text);
        assert_eq!(rows.len(), 3486, "the command rows");
        let run = |gear: i32, hash: u32, value: f32, o40: bool, marked: bool| -> (Vec<u32>, u32, u32) {
            let mut a = actor.clone();
            for (off, s) in WORDS.iter().zip(SENTINEL) {
                set_actor_word(&mut a, *off, s);
            }
            a.gearbox.gear = gear;
            let c = a.command(hash, value, o40, marked);
            ([a.steer_input, a.throttle, a.brake, a.handbrake, a.pitch_input, a.age].iter().map(|f| f.to_bits()).collect(), u32::from(c.wake), u32::from(c.upright))
        };
        let (mut differ, mut no_actor) = (Vec::new(), 0);
        let (mut unmarked, mut unshaped, mut gear_flipped) = (0, 0, 0);
        for r in &rows {
            let (hash, value, gear) = (hex(&r["hash"]), f32::from_bits(hex(&r["value"])), hex(&r["gear"]) as i32);
            let o40 = r["o40"] == "1";
            let want = (hex_words(&r["words"]), r["wakes"].parse::<u32>().expect("wakes"), r["upright"].parse::<u32>().expect("upright"));
            let marked = match r["island"].as_str() {
                "m" => true,
                "u" | "n" => false,
                "-" => {
                    // No actor: HavokGame::car_command returns before CarActor::command, as the slot at 0x437316.
                    if want != (SENTINEL.to_vec(), 0, 0) {
                        differ.push(format!("{} 0x{hash:08X}: with no actor the exe left {want:?}", r["guid"]));
                    }
                    no_actor += 1;
                    continue;
                }
                other => panic!("island {other}"),
            };
            let got = run(gear, hash, value, o40, marked);
            if got != want {
                differ.push(format!("{} 0x{hash:08X} {:08X} o40 {o40} gear {gear} island {}: got {got:08X?}, the exe's {want:08X?}", r["guid"], value.to_bits(), r["island"]));
            }
            unmarked += usize::from(run(gear, hash, value, o40, false) != want);
            unshaped += usize::from(run(gear, hash, value, false, marked) != want);
            gear_flipped += usize::from(run(i32::from(gear == 0), hash, value, o40, marked) != want);
        }
        let shaping = table_rows(include_str!("../gate_data/car_command/shaping_MM.tsv"));
        assert_eq!(shaping.len(), 231, "the shaping rows");
        let mut halved = 0;
        for r in &shaping {
            let (s, want) = (f32::from_bits(hex(&r["s"])), hex(&r["result"]));
            let got = car_steer_shaping(s).to_bits();
            if got != want {
                differ.push(format!("0x436030({:08X}): got {got:08X}, the exe's {want:08X}", s.to_bits()));
            }
            halved += usize::from(mercs2_physics::hkp::sse::mul(s, f32::from_bits(HALF)).to_bits() != want);
        }
        for d in &differ {
            println!("[car-command] {d}");
        }
        assert_eq!(differ, Vec::<String>::new(), "the command slot or the shaping otherwise than the exe's");
        println!("[car-command] rows {}, no actor {no_actor}; controls: island ignored {unmarked}, +0x40 ignored {unshaped}, gear flipped {gear_flipped}, shaping halved {halved}", rows.len());
        assert_eq!((no_actor, unmarked, unshaped, gear_flipped, halved), (14, 1612, 74, 744, 89), "the pinned counts");
    }

    /// applyAction part (d), the whole of `0x44DB60`, on the car actors of
    /// `20261021_chris-jacobs-mid-mission`: the tables `gate_data/car_attitude/{base,rows}_MM.tsv`, made by
    /// the notes repo's
    /// [`vehicle_bodies/gate/car_drive.py --return`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/vehicle_bodies/gate/car_drive.py),
    /// which runs the exe's `0x44DB60` in the emulator from its entry to its return (the attitude
    /// `0x44B4C0` / `0x44B430`, the bike attitude `0x44BF00` and the listener's `+0x14` store after the
    /// drive; the motion's virtuals and MSVCR80's `floor` and `__libm_sse2_asin` from their bytes, the wake
    /// counted), twice per row with the emulator's stack filled with 0xA5 and 0x5A bytes (the same words
    /// both times), and checks that the attitude part writes nothing but the body's velocities, actor
    /// `+0x48`, `+0x4C`, `+0x270` and the listener's byte `+0x14`:
    ///
    /// - The ctor's attitude copies (`+0x1B8`..`+0x1C4`, `+0x1F4`..`+0x1FC`, `+0x218`..`+0x254`) are the
    ///   capture's on all 19 cars (the owner's reload `0x449C70` does not touch them).
    /// - 53 variants per car (the drives' main cases; the braking yaw forward, slow and in reverse; the
    ///   handbrake push charged, at a standstill and at the direction's 1e-4 bound; no low-speed limit; a
    ///   spin; level ground with each of its targets and rates; the bike block of the capture's bike
    ///   `0x4004AA15` on every car: on the ground, braking, in reverse, airborne and not (the listener's
    ///   points), part of the wheels down, standing, dt 1/30, 0.1, 0.2, 0.5 and 120 (the step count's
    ///   clamp; the lerp's convergence, repeated steps and long dt), the steering's dead zone, steering
    ///   and pitch inputs past 1, no low-speed limit, no roll rate scale, no side damping, a spin; each of
    ///   `0x44BF00`'s nine tested words alone; and 3 with `+0x178` the slope's NaN, every wheel in contact on a
    ///   horizontal normal: throttle, brake, donut), each with the
    ///   owner's `+0x40` clear and set: [`CarActor::apply_action`] returns Ok and leaves `+0x16C`, `+0x174`,
    ///   `+0x178`, `+0x50`, `+0x48`, `+0x4C`, `+0x270`, the body's velocities, the wakes and the listener's
    ///   `+0x14` as the exe does, bit for bit; the drive and attitude the exe ran are the ones the owner's
    ///   `+0x40` chooses.
    ///
    /// The bike car `0x4004AA15`'s 6 slope-NaN rows reach, at `0x8DF54D` (applyLinearImpulse's `faddp`), an x87
    /// add of the default NaN and its negation (the velocity after the suspension, the bike attitude's impulse):
    /// the tie the SDM gives no rule for, which the emulator refuses; they are unresolved, and the port stops
    /// there too ([`mercs2_physics::hkp::x87::nan`]'s hard error).
    ///
    /// Negative controls (pinned counts): `AngDampeningX` and `Z` swapped; the listener with a point (no
    /// car airborne); `GravityFactor` one ulp up.
    #[test]
    fn the_mid_mission_cars_apply_action_is_the_exes() {
        let mut w = open_vz_wad();
        let templates = crate::worldutil::TemplateRecords::load(&mut crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap()).unwrap_or_else(|e| panic!("{e}"));
        let cars = car_records();
        let wheels = car_wheels();
        let mut built: HashMap<u32, CarBuild> = HashMap::new();
        for c in captured_cars() {
            let record = cars.get(&c.template).unwrap_or_else(|| panic!("template 0x{:08X} has no record", c.template));
            let m = unit(&mut w, c.model);
            let physics = templates.physics.get(&c.template).copied().unwrap_or_default();
            let records = CarRecords { physics: record, wheels: wheels.get(&c.template).map(Vec::as_slice).unwrap_or(&[]) };
            let b = car(records, &m, c.guid, &physics, IDENTITY_MATRIX, EnableBits { words: c.enable.clone() }, SystemGroups::Owner(c.groups)).unwrap_or_else(|e| panic!("car 0x{:08X}: {e}", c.guid));
            built.insert(c.guid, b);
        }
        assert_eq!(built.len(), 19, "the capture's cars");
        let base: HashMap<u32, HashMap<String, String>> = table_rows(include_str!("../gate_data/car_attitude/base_MM.tsv")).into_iter().map(|r| (hex(&r["guid"]), r)).collect();
        assert_eq!(base.len(), 19, "the base rows");
        let actor_words: Vec<usize> = SUSP_ACTOR.iter().copied().chain([0x180, 0x200, 0x204, 0x26C]).collect();
        let drive_words: Vec<usize> = [0x3C, 0x40, 0x44, 0x184, 0x1E8, 0x1EC, 0x274].into_iter().chain((0x94..0x16C).step_by(4)).collect();
        let att_words: Vec<usize> = [0x38, 0x48, 0x4C, 0x1B8, 0x1BC, 0x1C0, 0x1C4, 0x1F4, 0x1F8, 0x1FC].into_iter().chain((0x218..0x258).step_by(4)).chain([0x270]).collect();

        // The ctor's copies against the capture.
        let mut differ = Vec::new();
        for (guid, b) in &base {
            let ctor = built[guid].actor.clone().expect("the car's actor");
            let held = hex_words(&b["attitude"]);
            assert_eq!(held.len(), att_words.len(), "car 0x{guid:08X}: the attitude words");
            let mut copy = ctor.clone();
            for (off, w) in att_words.iter().zip(&held) {
                if ![0x38, 0x48, 0x4C, 0x270].contains(off) {
                    set_actor_word(&mut copy, *off, *w);
                }
            }
            if copy != ctor {
                differ.push(format!("car 0x{guid:08X}: the ctor's attitude copies are not the capture's"));
            }
        }

        let state = |guid: u32, over: &str| -> (CarActor, TestCarBody, u32, u32, bool, f32) {
            let (b, base) = (&built[&guid], &base[&guid]);
            let mut actor = b.actor.clone().expect("the car's actor");
            for (words, column) in [(&actor_words, "actor"), (&drive_words, "drive"), (&att_words, "attitude")] {
                for (off, w) in words.iter().zip(hex_words(&base[column])) {
                    set_actor_word(&mut actor, *off, w);
                }
            }
            actor.listener.points = hex(&base["listener"]) as i32;
            actor.moving_forward = u8::from_str_radix(&base["byte280"], 16).expect("byte +0x280");
            let wheels: Vec<&str> = base["wheels"].split(';').collect();
            assert_eq!(wheels.len(), actor.wheels.len(), "the base row's wheels");
            for (wh, s) in actor.wheels.iter_mut().zip(wheels) {
                for (off, w) in susp_wheel_in().into_iter().zip(hex_words(s)) {
                    set_wheel_word(wh, off, w);
                }
            }
            let first = &b.bodies[0].body;
            let mut body = mercs2_physics::hkp::RigidBody::new(first.motion.clone(), first.material, first.uid, first.process_contact_callback_delay);
            let bw = hex_words(&base["body"]);
            let (friction, motion) = bw.split_last().expect("the body's words");
            for (off, w) in susp_body_words().into_iter().zip(motion.iter().copied()) {
                set_body_word(&mut body, off, w);
            }
            body.material.friction = f32::from_bits(*friction);
            let (mut flag40, mut clock) = (hex(&base["flag40"]) != 0, f32::from_bits(hex(&base["clock"])));
            if over != "-" {
                for o in over.split(',') {
                    let (k, v) = o.split_once('=').expect("an override");
                    let (kind, off) = k.split_once('+').expect("an override's offset");
                    let (off, bits) = (usize::from_str_radix(off, 16).expect("offset"), hex(v));
                    match kind {
                        "a" => set_actor_word(&mut actor, off, bits),
                        "b" => set_body_word(&mut body, off, bits),
                        "w*" => actor.wheels.iter_mut().for_each(|w| set_wheel_word(w, off, bits)),
                        "o8" if off == 0x40 => flag40 = bits != 0,
                        "g" if off == 0xDF_BD84 => clock = f32::from_bits(bits),
                        "l" if off == 0x1C => actor.listener.points = bits as i32,
                        _ if kind.starts_with('w') => {
                            let k: usize = kind[1..].parse().unwrap_or_else(|_| panic!("override {o}"));
                            set_wheel_word(&mut actor.wheels[k], off, bits);
                        }
                        _ => panic!("override {o}"),
                    }
                }
            }
            (actor, TestCarBody { body, wakes: 0 }, hex(&base["guard"]), hex(&base["latch"]), flag40, clock)
        };
        let words = |xs: &[u32]| xs.iter().map(|x| format!("{x:08X}")).collect::<Vec<_>>().join(",");
        let run = |guid: u32, over: &str, dt: f32, tweak: &dyn Fn(&mut CarActor)| -> (Vec<String>, bool) {
            let (mut actor, mut car, guard, value, flag40, clock) = state(guid, over);
            tweak(&mut actor);
            let mut latch = CarGripLatch { value: (guard & 1 == 1).then_some(f32::from_bits(value)) };
            actor.apply_action(&mut car, flag40, dt, clock, &mut latch).unwrap_or_else(|e| panic!("car 0x{guid:08X}: {e}"));
            let m = &car.body.motion;
            let out = vec![
                words(&[actor.speed_ratio, actor.speed_kmh, actor.slope_factor, actor.handbrake_ramp].map(f32::to_bits)),
                words(&[actor.handbrake_charge, actor.low_speed_steer, actor.bike_steer].map(f32::to_bits)),
                words(&m.linear_velocity.iter().chain(&m.angular_velocity).map(|x| x.to_bits()).collect::<Vec<_>>()),
                car.wakes.to_string(),
                format!("{:02X}", u8::from(actor.listener.owner_flag_40)),
            ];
            (out, flag40)
        };
        let rows = table_rows(include_str!("../gate_data/car_attitude/rows_MM.tsv"));
        assert_eq!(rows.len(), 19 * 56 * 2, "the attitude rows");
        let (mut swapped, mut grounded, mut heavier, mut unresolved, mut nan_rows) = (0, 0, 0, 0, 0);
        for r in &rows {
            let guid = hex(&r["guid"]);
            let dt = f32::from_bits(hex(&r["dt"]));
            if r["variant"].starts_with("slope_nan") {
                nan_rows += 1;
            }
            // A row the emulator refused at an x87 operation on two NaNs of equal significand and opposite signs
            // (the tie the SDM leaves open): the port stops there too, with `hkp::x87::nan`'s hard error.
            if r["attitude"].starts_with("x87_tie@") {
                let stop = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(guid, &r["overrides"], dt, &|_| {})));
                match stop {
                    Ok(got) => differ.push(format!("car 0x{guid:08X} {}: the exe stops at the x87 tie ({}), the port ran to {:?}", r["variant"], r["attitude"], got.0)),
                    Err(p) => {
                        let msg = p.downcast_ref::<String>().cloned().unwrap_or_default();
                        assert!(msg.starts_with("x87 QNaN tie"), "car 0x{guid:08X} {}: the port stopped otherwise: {msg}", r["variant"]);
                    }
                }
                unresolved += 1;
                continue;
            }
            let want: Vec<String> = ["frame", "attitude_out", "velocities", "wakes", "listener14"].iter().map(|k| r[*k].clone()).collect();
            let (got, flag40) = run(guid, &r["overrides"], dt, &|_| {});
            // applyAction calls 0x44A970 then 0x44B4C0 with the owner's +0x40 set, else 0x44A6A0 then 0x44B430.
            if (r["drive"] == "A970") != flag40 || (r["attitude"] == "B4C0") != flag40 {
                differ.push(format!("car 0x{guid:08X} {}: the exe ran {} and {} with the owner's +0x40 {flag40}", r["variant"], r["drive"], r["attitude"]));
            }
            if got != want {
                differ.push(format!("car 0x{guid:08X} {}: got {got:?}, the exe's {want:?}", r["variant"]));
            }
            if run(guid, &r["overrides"], dt, &|a| a.ang_dampening.swap(0, 2)).0 != want {
                swapped += 1;
            }
            if run(guid, &r["overrides"], dt, &|a| a.listener.points = a.listener.points.wrapping_add(1)).0 != want {
                grounded += 1;
            }
            if run(guid, &r["overrides"], dt, &|a| a.gravity_factor = f32::from_bits(a.gravity_factor.to_bits() + 1)).0 != want {
                heavier += 1;
            }
        }
        for d in &differ {
            println!("[car-attitude] {d}");
        }
        assert_eq!(differ, Vec::<String>::new(), "applyAction otherwise than the exe's");
        println!("[car-attitude] rows {}, slope NaN rows {nan_rows}, unresolved at the x87 tie {unresolved}; controls: AngDampening X/Z swapped {swapped}, a listener point {grounded}, GravityFactor + 1 ulp {heavier}", rows.len());
        assert_eq!((nan_rows, unresolved), (19 * 3 * 2, 6), "the slope NaN rows, and those the x87 tie leaves unresolved");
        assert_eq!((swapped, grounded, heavier), (787, 44, 1515), "the pinned counts");
    }

    /// The owner update `0x437E90` and its reload `0x449C70` on the car owners of
    /// `20261021_chris-jacobs-mid-mission`: the tables `gate_data/car_reload/{base,rows}_MM.tsv`, made by the notes
    /// repo's
    /// [`vehicle_bodies/gate/car_reload.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/vehicle_bodies/gate/car_reload.py),
    /// which runs the exe's `0x437E90` in the emulator (the reload's tree from the bytes; `0x5362E0` answered,
    /// `0x5857E0` answered with the record its bytes find, `0x432940` counted):
    ///
    /// - Each car's record as the capture holds it is the template's `_CarPhysicsV2` record, word for word.
    /// - The capture: the 13 cars whose `+0x15C` is set hold the AI reload's words ([`car_ai_record`]) and the 6
    ///   whose byte is clear the template reload's, bit for bit on the actor's `+0x180`..`+0x1B4` words, each
    ///   wheel's `+0xFC`, `+0x100`, `+0x104`, `+0x110`, `+0x114` and the gearbox's words `0x44FC10` writes but the
    ///   clutch, gear and rpm: the port's ctor, updated as an AI's car (and then as a player's for the 6), gives
    ///   them. On those 6 the ctor's own words are the same (their `SteerMaxAngle` is not above 3 and their
    ///   `HighSpeedSteerLoss` is within [0, 1]), so the capture does not tell a template reload from none: the
    ///   template arm is gated by the variant rows.
    /// - 8 variants per car (152 rows: the capture; the AI arm; the player arm with the guid in entry 0 and in
    ///   entry 4; each latched the other way; no actor; `0x5362E0` 0): [`car_owner_update`] leaves the byte, the
    ///   actor words, the wheels' words and all 0x36 gearbox words as the exe does, and the exe calls `0x432940`
    ///   once on every row. The port's update runs on a world holding the owner's phantom (the create arm at
    ///   the main link's captured transform, the boxes table's base row): after it the phantom's box is the
    ///   exe's box move's (the boxes table's `move` `capture` row) on every row; control: without the move
    ///   the box (the create arm's) differs on all 152.
    ///
    /// Negative controls (pinned counts): the ctor's words against the capture (13 cars); the AI arm reloading the
    /// template (13); a scan of four entries (19 rows); the gearbox's `+0x08` and torques zeroed as a whole new
    /// block would (62 rows); `+0x190` clamped as the ctor clamps it (0: no MM record's `HighSpeedSteerLoss` or the
    /// AI's 0 lies outside [0, 1], so the clamp is not discriminated).
    #[test]
    fn the_mid_mission_cars_owner_update_reloads_as_the_exe_does() {
        let mut w = open_vz_wad();
        let templates = crate::worldutil::TemplateRecords::load(&mut crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap()).unwrap_or_else(|e| panic!("{e}"));
        let cars = car_records();
        let wheels = car_wheels();
        let mut built: HashMap<u32, (CarActor, u32)> = HashMap::new();
        // Each car's main link body shape and system group (owner +0x16), for its phantom.
        let mut phantom_parts: HashMap<u32, (RootShape, u16)> = HashMap::new();
        for c in captured_cars() {
            let record = cars.get(&c.template).unwrap_or_else(|| panic!("template 0x{:08X} has no record", c.template));
            let m = unit(&mut w, c.model);
            let physics = templates.physics.get(&c.template).copied().unwrap_or_default();
            let records = CarRecords { physics: record, wheels: wheels.get(&c.template).map(Vec::as_slice).unwrap_or(&[]) };
            let b = car(records, &m, c.guid, &physics, IDENTITY_MATRIX, EnableBits { words: c.enable.clone() }, SystemGroups::Owner(c.groups)).unwrap_or_else(|e| panic!("car 0x{:08X}: {e}", c.guid));
            assert!(!b.ai_record, "car 0x{:08X}: the owner ctor's +0x15C", c.guid);
            let shape = b.bodies[0].shape.as_ref().expect("the car's body shape").to_root_shape().unwrap_or_else(|e| panic!("{e}"));
            phantom_parts.insert(c.guid, (shape, b.groups[0]));
            built.insert(c.guid, (b.actor.expect("the car's actor"), c.template));
        }
        // The phantom box move's input (the boxes table's base rows: the main link body's +0xE0..+0x11C) and
        // the exe's box from it (the `move` `capture` rows).
        let (box_base, box_rows) = phantom_box_rows();
        let moved: HashMap<u32, String> = box_rows.iter().filter(|f| f[2] == "move" && f[3] == "capture").map(|f| (hex(&f[1]), f[5].clone())).collect();
        assert_eq!(moved.len(), 19, "the boxes table's move rows");
        assert_eq!(built.len(), 19, "the capture's cars");
        let base: HashMap<u32, HashMap<String, String>> = table_rows(include_str!("../gate_data/car_reload/base_MM.tsv")).into_iter().map(|r| (hex(&r["guid"]), r)).collect();
        assert_eq!(base.len(), 19, "the base rows");
        const ACTOR: [usize; 7] = [0x180, 0x184, 0x188, 0x18C, 0x190, 0x1A4, 0x1B4];
        const WHEEL_IN: [usize; 7] = [0xFC, 0x100, 0x104, 0x110, 0x114, 0x118, 0x11C];
        const WHEEL_OUT: [usize; 5] = [0xFC, 0x100, 0x104, 0x110, 0x114];
        let actor_word = |a: &CarActor, off: usize| -> u32 {
            match off {
                0x180 => a.max_speed,
                0x184 => a.reverse_max_speed,
                0x188 => a.steer_speed,
                0x18C => a.steering_inertia,
                0x190 => a.high_speed_steer_loss[0],
                0x1A4 => a.max_steer_angle,
                0x1B4 => a.hi_speed_grip,
                _ => panic!("actor word +0x{off:X}"),
            }
            .to_bits()
        };
        // (actor words, each wheel's words, the gearbox's 0x36 words)
        let words_of = |a: &CarActor| -> (Vec<u32>, Vec<Vec<u32>>, Vec<u32>) {
            (
                ACTOR.iter().map(|&o| actor_word(a, o)).collect(),
                a.wheels.iter().map(|w| WHEEL_OUT.iter().map(|&o| wheel_word(w, o)).collect()).collect(),
                (0..0xD8).step_by(4).map(|o| gearbox_word(&a.gearbox, o)).collect(),
            )
        };
        let wheel_words = |s: &str| -> Vec<Vec<u32>> { s.split(';').map(|w| hex_words(w)[..WHEEL_OUT.len()].to_vec()).collect() };
        // The gearbox words 0x44FC10 writes but the clutch, gear and rpm: +0x50..+0x88, the first n shares
        // (+0x8C..; the rest is the allocator block's old bytes in the capture) and +0xCC..+0xD4.
        let static_gear = |g: &[u32], n: usize| -> Vec<u32> { g[0x50 / 4..0x8C / 4 + n].iter().chain(&g[0xCC / 4..]).copied().collect() };

        // The capture's records, and its static words against the port's ctor updated once (13) or twice (6).
        let (mut arms, mut differ, mut ctor_differs, mut template_ai) = ([0, 0], Vec::new(), 0, 0);
        for (guid, b) in &base {
            let (ctor, template) = &built[guid];
            let record = &cars[template];
            assert_eq!(hex_words(&b["record_words"]), record.words.to_vec(), "car 0x{guid:08X}: the capture's record is the template's");
            let n = ctor.wheels.len();
            let want = (hex_words(&b["actor_words"]), wheel_words(&b["wheels"]), static_gear(&hex_words(&b["gearbox"]), n));
            let held = |a: &CarActor| {
                let (x, y, z) = words_of(a);
                (x, y, static_gear(&z, n))
            };
            if held(ctor) != want {
                ctor_differs += 1;
            }
            let latched = b["latch"] == "01";
            let (mut actor, mut l) = (ctor.clone(), false);
            car_owner_reload(Some(&mut actor), &mut l, *guid, record, 1, &[None; CAR_PLAYER_SLOTS]);
            assert!(l, "car 0x{guid:08X}: the AI arm sets +0x15C");
            if !latched {
                car_owner_reload(Some(&mut actor), &mut l, *guid, record, 1, &[Some(*guid), None, None, None, None]);
                assert!(!l, "car 0x{guid:08X}: the player arm clears +0x15C");
            } else {
                let mut t = ctor.clone();
                t.reload(record);
                if held(&t) != want {
                    template_ai += 1;
                }
            }
            arms[usize::from(!latched)] += 1;
            if held(&actor) != want {
                differ.push(format!("car 0x{guid:08X} latch {}: the reload's words {:?}, the capture's {want:?}", b["latch"], held(&actor)));
            }
        }
        assert_eq!(differ, Vec::<String>::new(), "captured words otherwise than the port's reloads");
        assert_eq!(arms, [13, 6], "cars holding the AI's record, and the template's");

        // The exe's runs.
        let rows = table_rows(include_str!("../gate_data/car_reload/rows_MM.tsv"));
        assert_eq!(rows.len(), 19 * 8, "the owner update rows");
        let (mut four, mut zeroed, mut clamped, mut unmoved) = (0, 0, 0, 0);
        for r in &rows {
            let (guid, variant) = (hex(&r["guid"]), r["variant"].as_str());
            let (b, (ctor, template)) = (&base[&guid], &built[&guid]);
            let record = &cars[template];
            let mut start = ctor.clone();
            for (off, bits) in ACTOR.iter().zip(hex_words(&b["actor_words"])) {
                set_actor_word(&mut start, *off, bits);
            }
            let ws: Vec<&str> = b["wheels"].split(';').collect();
            assert_eq!(ws.len(), start.wheels.len(), "car 0x{guid:08X}: the base row's wheels");
            for (wh, s) in start.wheels.iter_mut().zip(ws) {
                let v = hex_words(s);
                for (off, bits) in WHEEL_IN.iter().zip(&v) {
                    set_wheel_word(wh, *off, *bits);
                }
                assert_eq!(wh.steers, v[WHEEL_IN.len()] != 0, "car 0x{guid:08X}: a wheel's +0x120");
            }
            for (k, bits) in hex_words(&b["gearbox"]).into_iter().enumerate() {
                set_gearbox_word(&mut start.gearbox, 4 * k, bits);
            }
            let latch = match variant {
                "capture" => b["latch"] == "01",
                "player" | "player_slot4" | "ai_latched" => true,
                _ => false,
            };
            let mut players: [Option<u32>; CAR_PLAYER_SLOTS] = [None; CAR_PLAYER_SLOTS];
            for (p, s) in players.iter_mut().zip(b["players"].split(',')) {
                *p = (s != "-").then(|| hex(s));
            }
            if variant != "capture" {
                players.iter_mut().filter(|p| **p == Some(guid)).for_each(|p| *p = None);
                match variant {
                    "player" | "player_unlatched" => players[0] = Some(guid),
                    "player_slot4" => players[4] = Some(guid),
                    _ => {}
                }
            }
            let driver = hex(&r["live"]);
            // The owner's phantom on (the create arm, tolerance 0) in a world, the main link at its captured
            // transform; the update, then the phantom's box words.
            let (shape, group) = &phantom_parts[&guid];
            let transform: Transform = hex_words(&box_base[&guid][6]).into_iter().map(f32::from_bits).collect::<Vec<_>>().try_into().expect("16 words");
            let run_moving = |players: &[Option<u32>; CAR_PLAYER_SLOTS], update: bool| -> (CarActor, bool, String) {
                let (mut a, mut l) = (start.clone(), latch);
                let mut world = HavokWorld::default();
                let mut owner = CarRayOwner::new(guid, *group);
                let main_link = Some(CarMainLink { shape, transform });
                let p = owner.phantom_on(&mut world, main_link, &mut mercs2_physics::hkp::NoListener).unwrap_or_else(|e| panic!("{e}"));
                if update {
                    let mut links = Links::default();
                    let mut havok = CarRayHavok { world: &mut world, links: &mut links };
                    car_owner_update((variant != "no_actor").then_some(&mut a), &mut l, record, driver, players, &mut CarRays { owner: &mut owner, main_link, world: &mut havok });
                }
                (a, l, box_words(&world.aabb_phantom(p).aabb))
            };
            let run = |players: &[Option<u32>; CAR_PLAYER_SLOTS]| -> (CarActor, bool) {
                let (a, l, _) = run_moving(players, true);
                (a, l)
            };
            let want = (hex_words(&r["actor_words"]), wheel_words(&r["wheels"]), hex_words(&r["gearbox"]));
            let (actor, l, phantom_box) = run_moving(&players, true);
            assert_eq!(r["moved"], "1", "car 0x{guid:08X} {variant}: the exe's calls of 0x432940");
            assert_eq!(phantom_box, moved[&guid], "car 0x{guid:08X} {variant}: the phantom's box after the update (the exe's box move)");
            unmoved += usize::from(run_moving(&players, false).2 != moved[&guid]);
            assert_eq!(format!("{:02X}", u8::from(l)), r["latch"], "car 0x{guid:08X} {variant}: +0x15C");
            assert_eq!(words_of(&actor), want, "car 0x{guid:08X} {variant}: the reload's words");
            let mut four_players = players;
            four_players[4] = None;
            if words_of(&run(&four_players).0) != want {
                four += 1;
            }
            let reloaded = actor != start;
            let mut z = actor.clone();
            if reloaded {
                z.gearbox.drive = 0.0;
                z.gearbox.torques = [0.0; 16];
            }
            if words_of(&z) != want {
                zeroed += 1;
            }
            let mut c = actor.clone();
            if reloaded {
                c.high_speed_steer_loss[0] = c.high_speed_steer_loss[0].clamp(0.0, ONE);
            }
            if words_of(&c) != want {
                clamped += 1;
            }
        }
        println!("[car-reload] rows {}; controls: ctor words {ctor_differs}, AI arm on the template {template_ai}, four entries {four}, gearbox drive/torques zeroed {zeroed}, +0x190 clamped {clamped}, no box move {unmoved}", rows.len());
        assert_eq!((ctor_differs, template_ai, four, zeroed, clamped), (13, 13, 19, 62, 0), "the pinned counts");
        assert_eq!(unmoved, 152, "rows whose phantom box the update's move changes");
    }

    /// A car with no `_CarWheel` record carries on, as retail does (catalog #39): the actor ctor's centre
    /// of mass is the SSE default NaN on x, y and z, w 0, the words the ctor's own arithmetic
    /// (`0x4499C7`–`0x449A84`, wheel count 0) pushes for setCenterOfMassLocal in the emulator on the
    /// mid-mission capture (the notes repo's `vehicle_bodies/gate/car_nan_com.py` →
    /// `car_nan_com_MM.txt`: `com FFC00000,FFC00000,FFC00000,00000000`); the object radius is a NaN (its
    /// bits are not gated: the emulator does not store an x87 NaN as a qword, `0x8D4E00`). The first
    /// mid-mission car that builds is built with no wheels; control: with its wheels the centre of mass
    /// is a number.
    #[test]
    fn a_car_without_wheels_carries_on_with_the_ctors_nan_centre_of_mass() {
        let mut w = open_vz_wad();
        let templates = crate::worldutil::TemplateRecords::load(&mut crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap()).unwrap_or_else(|e| panic!("{e}"));
        let cars = car_records();
        let wheels = car_wheels();
        let c = captured_cars().into_iter().find(|c| !c.extra_hull).expect("a captured car without the extra hull");
        let record = cars.get(&c.template).unwrap_or_else(|| panic!("template 0x{:08X} has no record", c.template));
        let m = unit(&mut w, c.model);
        let physics = templates.physics.get(&c.template).copied().unwrap_or_default();
        let build = |wheels: &[CarWheel]| car(CarRecords { physics: record, wheels }, &m, c.guid, &physics, IDENTITY_MATRIX, EnableBits { words: c.enable.clone() }, SystemGroups::Owner(c.groups)).unwrap_or_else(|e| panic!("car 0x{:08X}: {e}", c.guid));
        let b = build(&[]);
        let motion = &b.bodies[0].body.motion;
        assert_eq!(b.actor.as_ref().map(|a| a.wheels.len()), Some(0), "the actor without wheels");
        assert_eq!(motion.com_local.map(f32::to_bits), [0xFFC0_0000, 0xFFC0_0000, 0xFFC0_0000, 0], "the ctor's centre of mass with no wheel");
        assert!(motion.object_radius.is_nan(), "the object radius from a NaN centre of mass: {}", motion.object_radius);
        let control = build(wheels.get(&c.template).map(Vec::as_slice).unwrap_or(&[]));
        assert!(control.bodies[0].body.motion.com_local.iter().all(|v| !v.is_nan()), "car 0x{:08X} with its wheels: {:?}", c.guid, control.bodies[0].body.motion.com_local);
    }

    /// G3a: the P2b hull's points. `gate_data/car_hull/car_hull_{MM,WI}.tsv` (the notes repo's
    /// `vehicle_bodies/gate/car_hull.py`) run the exe's `0x4363A0`, which does not read `UseIkarugaShape`,
    /// in the emulator on every car of `20261021_chris-jacobs-mid-mission` (19, 13 templates) and
    /// `20261021_chris-jacobs-flying-winch` (3), with the slot's own arguments, and record at its call of
    /// `0x906AD0` the wheel box, the model box `0x41B1E0` left and the 16 points; then the rest
    /// (createConvexGeometry `0x906AD0`, the ctor `0x8BBAF0`). On the two mid-mission cars whose owner holds
    /// the hull (`+0x164`, the two whose record has `UseIkarugaShape` = 1) the returned shape equals the
    /// captured one (radius, aabb, the 16 vertices' blocks, the 10 planes), so the hull columns are the
    /// exe's own. [`car_hull_points`] with the template's records, the model and the captured bitset gives
    /// every car's wheel box, model box and points bit for bit. Negative controls on every car: with the
    /// record's `SuspCmpLength`s (`+0x60`, `+0x88`, the actor's field) in place of the `Radius`es, the
    /// wheel box differs; with no node enabled, the model box differs.
    #[test]
    fn the_captured_cars_hull_points_are_the_exes() {
        let mut w = open_vz_wad();
        let cars = car_records();
        let wheels = car_wheels();
        let mut rows = table_rows(include_str!("../gate_data/car_hull/car_hull_MM.tsv"));
        assert_eq!(rows.len(), 19, "the mid-mission capture's cars");
        rows.extend(table_rows(include_str!("../gate_data/car_hull/car_hull_WI.tsv")));
        assert_eq!(rows.len(), 22, "the two captures' cars");
        let mut held = 0;
        for r in &rows {
            let (guid, template, model) = (hex(&r["guid"]), hex(&r["template"]), hex(&r["model"]));
            let record = cars.get(&template).unwrap_or_else(|| panic!("template 0x{template:08X} has no record"));
            assert_eq!(record.i32(CAR_USE_IKARUGA_SHAPE) == 1, r["cap_vt"] != "-", "car 0x{guid:08X}: UseIkarugaShape against the owner's +0x164");
            if r["cap_vt"] != "-" {
                for k in ["vt", "radius", "half", "center", "nverts", "blocks", "planes"] {
                    assert_eq!(r[&format!("hull_{k}")], r[&format!("cap_{k}")], "car 0x{guid:08X}: the emulated hull's {k} against the captured one");
                }
                held += 1;
            }
            let m = unit(&mut w, model);
            let records = CarRecords { physics: record, wheels: wheels.get(&template).map(Vec::as_slice).unwrap_or(&[]) };
            let enable = EnableBits { words: r["enable"].split(',').map(hex).collect() };
            let h = car_hull_points(records, &m, &enable, guid).unwrap_or_else(|e| panic!("{e}")).unwrap_or_else(|| panic!("car 0x{guid:08X}: no hull points"));
            let six = |b: [f32; 6]| b.map(f32::to_bits);
            assert_eq!(six(h.wheel_box), words::<6>(&r["wheel_box"]), "car 0x{guid:08X}: the wheel box");
            assert_eq!(six(h.model_box), words::<6>(&r["model_box"]), "car 0x{guid:08X}: the model box (0x41B1E0)");
            let want: Vec<[u32; 4]> = r["points"].split(';').map(words).collect();
            assert_eq!(h.points.iter().map(|p| p.map(f32::to_bits)).collect::<Vec<_>>(), want, "car 0x{guid:08X}: the 16 points");
            let mut susp = *record;
            susp.words[CAR_FRONT_RADIUS / 4] = record.words[CAR_FRONT_SUSP_CMP_LENGTH / 4];
            susp.words[CAR_REAR_RADIUS / 4] = record.words[CAR_REAR_SUSP_CMP_LENGTH / 4];
            let control = car_hull_points(CarRecords { physics: &susp, ..records }, &m, &enable, guid).unwrap_or_else(|e| panic!("{e}")).expect("points");
            assert_ne!(six(control.wheel_box), words::<6>(&r["wheel_box"]), "car 0x{guid:08X}: SuspCmpLength for Radius gives the exe's wheel box");
            let none = EnableBits { words: vec![0; enable.words.len()] };
            let control = car_hull_points(records, &m, &none, guid).unwrap_or_else(|e| panic!("{e}")).expect("points");
            assert_ne!(six(control.model_box), words::<6>(&r["model_box"]), "car 0x{guid:08X}: no node enabled gives the exe's model box");
        }
        assert_eq!(held, 2, "cars whose owner holds the hull");
    }

    /// The placed hi-res terrain tiles of `layers_static`.
    fn tiles() -> Vec<mercs2_formats::placement::TerrainTile> {
        mercs2_formats::placement::load_terrain_tiles(&crate::worldutil::schema_wire_tests::retail::retail_layers_static()).unwrap_or_else(|e| panic!("{e}"))
    }

    /// A tile's Havok model, from its terrainmesh container as the streamer's asset thread reads it.
    fn tile_model(w: &mut crate::wad::Wad, hash: u32) -> UnitModel {
        let c = crate::wad::extract_container_typed(w, hash, crate::worldutil::TERRAINMESH_TYPE_HASH).unwrap_or_else(|e| panic!("terrainmesh 0x{hash:08X}: {e}"));
        UnitModel::from_container(&c).unwrap_or_else(|e| panic!("{e}")).unwrap_or_else(|| panic!("terrainmesh 0x{hash:08X} has no PHY2"))
    }

    /// Every boat template's body (as [`boat`] builds it before its interim check) against the world's
    /// fixed bodies ([`interim_unsupported_boat`]): the colliders each brings (printed with the models
    /// that bring them) and the templates refused, each with every pair the port does not collide. The
    /// opening Speed Boat is not refused, and brings a list root on layer 0, hulls on layers 29 and 28
    /// and its MOPP on 29 (`0x1EB93480`'s children in the capture). The small fishing boat brings a
    /// list root and hull children on layer 8 and is not refused either. The refused list is this run's
    /// output, pinned so a change to it shows: no capture holds a boat against these bodies.
    #[test]
    fn the_boat_colliders_hold_the_opening_boats() {
        use mercs2_physics::hkp::shape::{SHAPE_CONVEX_VERTICES, SHAPE_LIST, SHAPE_MOPP};
        let mut w = open_vz_wad();
        let templates = crate::worldutil::TemplateRecords::load(&mut crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap()).unwrap_or_else(|e| panic!("{e}"));
        let mut by: std::collections::BTreeMap<(&str, u8, u32), std::collections::BTreeSet<u32>> = Default::default();
        let mut refused: std::collections::BTreeMap<u32, (u32, Vec<String>)> = Default::default();
        for (&template, physics) in &templates.boats {
            let Some(&model) = templates.models.get(&template).filter(|m| **m != 0) else { continue };
            let Ok(Some(m)) = crate::wad::extract_container(&mut w, model).and_then(|c| UnitModel::from_container(&c)) else { continue };
            let mut counter = 0;
            let Ok((_, h)) = build_boat(*physics, &m, IDENTITY_MATRIX, m.enable_bits(&m.intact), groups(None, &mut counter), &mut None, &[]) else { continue };
            let c = &h;
            by.entry(("root", c.shape.shape_type(), c.collision_filter_info & 31)).or_default().insert(model);
            if let RootShape::List(l) = &c.shape {
                for k in &l.children {
                    by.entry(("child", k.shape.shape_type(), k.collision_filter_info & 31)).or_default().insert(model);
                }
            }
            let why = interim_unsupported_boat(&h);
            if !why.is_empty() {
                refused.insert(template, (model, why));
            }
        }
        for ((what, t, l), models) in &by {
            println!("[boat-colliders] {what} type {t} layer {l}: {} models {models:08X?}", models.len());
        }
        for (template, (model, why)) in &refused {
            for r in why {
                println!("[boat-refused] template 0x{template:08X} model 0x{model:08X}: {r}");
            }
        }
        assert!(by.get(&("root", SHAPE_LIST, 0)).is_some_and(|m| m.contains(&SPEED_BOAT_MODEL)));
        for c in [("child", SHAPE_CONVEX_VERTICES, 29), ("child", SHAPE_CONVEX_VERTICES, 28), ("child", SHAPE_MOPP, 29)] {
            assert!(by.get(&c).is_some_and(|m| m.contains(&SPEED_BOAT_MODEL)), "{c:?}");
        }
        assert!(!refused.contains_key(&SPEED_BOAT_TEMPLATE));
        for c in [("root", SHAPE_LIST, 8), ("child", SHAPE_CONVEX_VERTICES, 8)] {
            assert!(by.get(&c).is_some_and(|m| SMALL_FISHING_BOATS.iter().all(|(_, model)| m.contains(model))), "{c:?}");
        }
        assert_eq!(by.get(&("child", SHAPE_MOPP, 8)), None, "no boat body holds a MOPP child on layer 8 (the small fishing boat's is its link's second shape)");
        let pinned: Vec<(u32, u32)> = refused.iter().map(|(&t, (m, _))| (t, *m)).collect();
        assert_eq!(pinned, REFUSED_BOATS);
    }

    /// A tile's fixed bodies as the streamer builds them: a terrain owner's at the tile's transform.
    fn tile_bodies(model: &UnitModel, tile: &mercs2_formats::placement::TerrainTile, counter: &mut u16) -> (Vec<WorldBody>, [u16; GROUP_SLOTS]) {
        match fixed_unit(model, class_record(TERRAIN_OWNER).unwrap_or_else(|e| panic!("{e}")), placed_entity_matrix(tile.pos, tile.quat), model.enable_bits(&model.intact), groups(None, counter), &[]).unwrap_or_else(|e| panic!("{e}")) {
            FixedUnit::Bodies { bodies, groups } => (bodies, groups),
            FixedUnit::Interim(r) => panic!("terrainmesh 0x{:08X} is refused by the interim check: {r}", tile.terrainmesh_hash),
        }
    }

    /// The level's water.
    fn level_water() -> crate::water_sim::WaterWorld {
        let mut water = crate::water_sim::WaterWorld::new();
        water.set_watermap(crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap().load_watermap().unwrap_or_else(|e| panic!("{e}")).expect("the level's watermap"));
        water
    }

    /// The captured terrain cell is placed where the capture holds its body (−1800, 0, 2200), and it
    /// builds as that body: one fixed body in system group 5 (a counter that held 4; the owner's
    /// `+0x16` holds 5, 6), filter info `0x00050001`, friction 1.0, quality 1.
    #[test]
    fn the_captured_terrain_cell_is_built_as_the_capture_holds_it() {
        let mut w = open_vz_wad();
        let tile = tiles().into_iter().find(|t| t.terrainmesh_hash == CELL_MODEL).expect("the cell is placed");
        assert_eq!(tile.pos, [-1800.0, 0.0, 2200.0]);
        let model = tile_model(&mut w, CELL_MODEL);
        let mut counter = 4;
        let (bodies, g) = tile_bodies(&model, &tile, &mut counter);
        assert_eq!((g[0], g[1], bodies.len()), (5, 6, 1));
        let b = &bodies[0];
        assert_eq!((b.collision_filter_info, b.quality_type, b.body.material.friction), (0x0005_0001, 1, 1.0));
        let RootShape::List(list) = &b.shape else { panic!("the cell's root is a list") };
        assert_eq!(list.children.iter().map(|c| c.collision_filter_info).collect::<Vec<_>>(), [0x0005_0001]);
    }

    /// The surface materials of the two cells the mid-mission capture's cars stand on (the shape record behind a wheel's hit,
    /// `+0x04`, `+0x08`), and the one the exe's slot `0x4383F0` answers for all 14 cars, whose hits name surface {0, 1}.
    #[test]
    fn the_ground_materials_under_the_captured_cars_are_the_cells() {
        const ROAD: u32 = 0x0EEC_28B8;
        let mut w = open_vz_wad();
        for (key, want) in [(0x0007_46B9, [0xBFFD_E8F8, ROAD, 0x8BAD_EBCF, 0xB727_8F60]), (0x0007_46BA, [ROAD, 0x8BAD_EBCF, 0xBFFD_E8F8, 0xB727_8F60])] {
            let tile = tiles().into_iter().find(|t| t.key == key).expect("the cell is placed");
            let (bodies, _) = tile_bodies(&tile_model(&mut w, tile.terrainmesh_hash), &tile, &mut 4);
            let RootShape::List(list) = &bodies[0].shape else { panic!("the cell's root is a list") };
            assert_eq!(list.materials, [want]);
            assert_eq!((list.material([0, 1]), list.material([0, 9]), list.material([1, 0])), (want[1], want[0], 0));
        }
    }

    /// The terrain cell `key` of the captured scene woken into a rig, and for each surface material the cell holds a point
    /// on its ground (x, y, z) where [`HavokGame::surface_under`] answers it.
    fn cell_surfaces(w: &mut crate::wad::Wad, key: u32) -> (Rig, Vec<(u32, [f32; 3])>) {
        let tile = tiles().into_iter().find(|t| t.key == key).expect("the cell is placed");
        let (bodies, _) = tile_bodies(&tile_model(w, tile.terrainmesh_hash), &tile, &mut 4);
        let mut r = Rig::default();
        r.terrain(1, bodies, (Vec3::from(tile.pos), Quat::from_array(tile.quat)));
        r.game.flush(&mut r.world);
        let mut found: Vec<(u32, [f32; 3])> = Vec::new();
        for i in -32..=32 {
            for k in -32..=32 {
                let (x, z) = (tile.pos[0] + 4.0 * i as f32, tile.pos[2] + 4.0 * k as f32);
                let Ok(g) = r.game.ground(&r.world, x, z) else { continue };
                if !g.al {
                    continue;
                }
                let feet = Vec3::new(x, g.h, z);
                if let Some(m) = r.game.surface_under(&r.world, feet).unwrap_or_else(|e| panic!("{e}")) {
                    if !found.iter().any(|f| f.0 == m) {
                        found.push((m, feet.to_array()));
                    }
                }
            }
        }
        (r, found)
    }

    /// The material under a foot is the one the cell's list names for the struck subpart: every answer over the cells the
    /// captured cars stand on is one of the cell's own four, the cell holds more than one of them under its ground, and a
    /// ray that starts 10 m over the ground finds none (the ray is 2 m long).
    #[test]
    fn the_surface_under_a_foot_is_a_material_of_the_cell() {
        let mut w = open_vz_wad();
        for (key, own) in [(0x0007_46B9, [0xBFFD_E8F8u32, 0x0EEC_28B8, 0x8BAD_EBCF, 0xB727_8F60]), (0x0007_46BA, [0x0EEC_28B8, 0x8BAD_EBCF, 0xBFFD_E8F8, 0xB727_8F60])] {
            let (r, found) = cell_surfaces(&mut w, key);
            println!("cell 0x{key:08X}: surfaces under the ground {found:08X?}");
            assert!(found.len() >= 2, "{found:08X?}");
            assert!(found.iter().all(|(m, _)| own.contains(m)), "{found:08X?} against {own:08X?}");
            let [x, y, z] = found[0].1;
            assert_eq!(r.game.surface_under(&r.world, Vec3::new(x, y + 10.0, z)), Ok(None));
        }
    }

    /// Clip events through the translator and the lookup to the mixer, on retail data and a retail terrain cell: the hero
    /// walks and runs on asphalt and on grass (`sound_surface`), a rifle and a pistol in hand reload and stow
    /// (`sound_weapon`). The cue ids are `HANDOVER_SOUNDS_1S.md` section 4's rows, read from the shipped `Sounds` table by a
    /// decode that does not go through the port's lookup. Controls: the same events on a cell the ray cannot reach
    /// stay silent, and a `sound_suface`, a `camera` event and a marker post nothing.
    #[test]
    fn clip_events_play_the_cues_the_tables_name() {
        use mercs2_anim::graph::QueuedClipEvent;
        use mercs2_formats::hash::pandemic_hash_m2 as h;
        use mercs2_script::EngineHost;
        const ASPHALT: u32 = 0x0EEC_28B8;
        const GRASS: u32 = 0x8BAD_EBCF;
        const RIFLE_PARAM: u32 = 0x7473_FE68;
        const PISTOL_PARAM: u32 = 0xD48C_7D34;
        const DT: f32 = 1.0 / 30.0;
        let mut w = open_vz_wad();
        let (mut r, found) = cell_surfaces(&mut w, 0x0007_46B9);
        let ground = |m: u32| found.iter().find(|f| f.0 == m).map(|f| f.1).unwrap_or_else(|| panic!("no 0x{m:08X} under the cell: {found:08X?}"));
        let path = vz_wad_path();
        let mut assets = crate::asset::AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
        let templates = crate::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
        let weapon_with = |set: u32| templates.sound_effects.iter().find(|(k, row)| **k >> 28 == 8 && row.sound_set == set).map(|(k, _)| *k);
        let (rifle_t, pistol_t) = (weapon_with(RIFLE_PARAM), weapon_with(PISTOL_PARAM));
        println!("templates whose SoundEffect set is the rifle's 0x{RIFLE_PARAM:08X}: {rifle_t:08X?}; the pistol's 0x{PISTOL_PARAM:08X}: {pistol_t:08X?}");
        let (rifle_t, pistol_t) = (rifle_t.expect("a rifle template"), pistol_t.expect("a pistol template"));
        let data = crate::game_world::load_streaming_world_data(&path, templates, &crate::render::LoadProgress::new(8)).unwrap_or_else(|e| panic!("{e}"));
        let host = std::rc::Rc::new(std::cell::RefCell::new(crate::script_host::GameScriptHost::new("vz")));
        let (guids, ecs) = (host.borrow().guids(), std::rc::Rc::new(std::cell::RefCell::new(mercs2_core::World::new())));
        host.borrow_mut().attach_world(ecs.clone());
        let lua = crate::script::ScriptHost::bare().expect("a script host");
        lua.register_engine(host.clone()).expect("the bindings");
        lua.exec("Player.BindToLocal(0, 0)", "@join").expect("the join");
        let stream = data.into_streaming_world(guids.clone(), Some(ecs.clone()), std::rc::Rc::new(std::cell::RefCell::new(0)), crate::scene::WorldScope::new()).1;
        let stream = std::rc::Rc::new(std::cell::RefCell::new(stream));
        let start = ground(ASPHALT);
        {
            let mut hb = host.borrow_mut();
            hb.attach_stream(stream.clone());
            hb.attach_sound_assets(std::rc::Rc::new(std::cell::RefCell::new(assets)));
            for table in ["Sounds", "SoundsAppendix"] {
                hb.request_sound_table(table, "animationtable", true);
            }
            // The gameplay banks `MrxSoundBootstrap.LoadBanks` loads each as a sound bank and a wave bank.
            for bank in ["wpn_shared", "fol_shared", "collision_shared"] {
                for wave in [false, true] {
                    assert!(hb.sound_bank_op_with_callback(bank, wave, true, 1), "{bank}");
                }
            }
            hb.audio().borrow_mut().set_listener(0, crate::audio::Listener::from_record(start.into(), [0.0, 0.0, 0.0, 1.0], start.into(), 0.0));
            hb.audio().borrow_mut().set_rng_seed(1);
        }
        stream.borrow_mut().step_headless(start, &|_| false).unwrap_or_else(|e| panic!("{e}"));
        let hero = u32::try_from(host.borrow().hero_key()).expect("a 32-bit key");
        let someone = 0x4001_2345u32;
        for character in [hero, someone] {
            guids.borrow_mut().set_scene(character, mercs2_core::SceneRow { pos: start, quat: [0.0, 0.0, 0.0, 1.0], template: 0, state: 2 });
            let e = ecs.borrow_mut().spawn((crate::combat::components::RuntimeInventory::default(),));
            host.borrow().bind_entity(u64::from(character), e);
        }
        let spawn = |template: u32| {
            let mut s = stream.borrow_mut();
            let key = s.spawn_unit(template, start, [0.0, 0.0, 0.0, 1.0], 1).unwrap_or_else(|e| panic!("{e}")).expect("a key");
            s.physics_headless().unwrap_or_else(|e| panic!("{e}"));
            s.collision_headless().unwrap_or_else(|e| panic!("{e}"));
            key
        };
        // The loudest mixed sample of `n` frames.
        let frames = |r: &mut Rig, n: usize| {
            let mut peak = 0;
            for _ in 0..n {
                host.borrow_mut().serve_sound_banks().unwrap_or_else(|e| panic!("{e}"));
                host.borrow_mut().update_sound_events(&mut r.game, &r.world, DT).unwrap_or_else(|e| panic!("{e}"));
                host.borrow().update_sound_emitters(DT);
                let audio = host.borrow().audio();
                audio.borrow_mut().tick(DT);
                let mix = audio.borrow_mut().render(1600);
                peak = peak.max(mix.iter().map(|s| i32::from(*s).abs()).max().unwrap_or(0));
            }
            peak
        };
        let cues = |object: u32| host.borrow().audio().borrow().object_cues(u64::from(object));
        let ev = |category: &str, name: &str, guid: u32| QueuedClipEvent { a: h(category), b: h(name), guid, mask: 0 };
        // The hero stands at `pos` and the listener is there with it.
        let place = |guid: u32, pos: [f32; 3]| {
            guids.borrow_mut().set_scene(guid, mercs2_core::SceneRow { pos, quat: [0.0, 0.0, 0.0, 1.0], template: 0, state: 2 });
            host.borrow().audio().borrow_mut().set_listener(0, crate::audio::Listener::from_record(pos.into(), [0.0, 0.0, 0.0, 1.0], pos.into(), 0.0));
        };
        frames(&mut r, 2);
        println!("hero 0x{hero:08X}: SoundEffect row {:?}", stream.borrow().sound_effect_row(hero));
        // Walk, run, jump on asphalt and on grass.
        let mut played = Vec::new();
        for (surface, name) in [(ASPHALT, "asphalt"), (GRASS, "grass")] {
            place(hero, ground(surface));
            for event in ["footstep_walk", "footstep_run", "footstep_jumpland", "footstep_jumptakeoff"] {
                host.borrow_mut().post_clip_events(&[ev("sound_surface", event, hero)]);
                let first = frames(&mut r, 1);
                let now = cues(hero);
                let peak = first.max(frames(&mut r, 30));
                println!("{name} {event}: cues on the hero {now:08X?}, loudest mixed sample {peak}");
                assert!(peak > 0, "{name} {event} is audible");
                played.push((surface, event, now));
                frames(&mut r, 300);
            }
        }
        let want = |surface: u32, event: &str| played.iter().find(|p| p.0 == surface && p.1 == event).map(|p| p.2.clone()).unwrap();
        assert_eq!(want(ASPHALT, "footstep_walk"), [0x826A_81CE]);
        assert_eq!(want(ASPHALT, "footstep_run"), [0xCD7C_87BE]);
        assert_eq!(want(GRASS, "footstep_walk"), [0xD31D_2FBD]);
        assert_eq!(want(GRASS, "footstep_run"), [0xC22B_19AD]);
        // Reload and stow with a rifle, then a pistol, in the hero's hand.
        for (template, param, reload) in [(rifle_t, RIFLE_PARAM, 0xA198_CCEEu32), (pistol_t, PISTOL_PARAM, 0x4DED_8D4A)] {
            let weapon = spawn(template);
            assert!(host.borrow_mut().inventory_set_weapons(u64::from(hero), vec![u64::from(weapon)]), "the loadout applied");
            frames(&mut r, 2);
            println!("weapon 0x{weapon:08X} (template 0x{template:08X}, param 0x{param:08X}): held {:#010X?}", crate::sound_events::SoundSource::held_weapon(&*host.borrow(), hero));
            for (event, cue) in [("reload", reload), ("stow", 0x8B16_BC2C)] {
                host.borrow_mut().post_clip_events(&[ev("sound_weapon", event, hero)]);
                let first = frames(&mut r, 1);
                let now = cues(hero);
                let peak = first.max(frames(&mut r, 30));
                println!("0x{param:08X} {event}: cues on the hero {now:08X?}, loudest mixed sample {peak}");
                assert_eq!(now, [cue], "{event} with 0x{param:08X} in hand");
                assert!(peak > 0, "{event} is audible");
                frames(&mut r, 300);
            }
        }
        // Controls: nothing posts for these.
        place(hero, ground(ASPHALT));
        host.borrow_mut().post_clip_events(&[ev("sound_suface", "footstep_walk", hero), ev("camera", "footstep_walk", hero), ev("", "reload", hero), ev("sound_surface", "mod_nothing", hero)]);
        frames(&mut r, 1);
        assert!(cues(hero).is_empty(), "{:08X?}", cues(hero));
        // Off the ground the ray reaches, the footstep stays silent.
        place(hero, [start[0], start[1] + 50.0, start[2]]);
        host.borrow_mut().post_clip_events(&[ev("sound_surface", "footstep_walk", hero)]);
        frames(&mut r, 1);
        assert!(cues(hero).is_empty(), "{:08X?}", cues(hero));
    }

    /// The opening scene: the captured cell's fixed bodies woken into a Havok world as a terrain owner's
    /// (its cell in the table), the boat as it is built, and the water.
    fn scene(w: &mut crate::wad::Wad) -> (Rig, (Boat, WorldBody), crate::water_sim::WaterWorld) {
        let tile = tiles().into_iter().find(|t| t.terrainmesh_hash == CELL_MODEL).expect("the cell is placed");
        let model = tile_model(w, CELL_MODEL);
        let mut counter = 4;
        let (bodies, _) = tile_bodies(&model, &tile, &mut counter);
        let mut r = Rig::default();
        r.terrain(1, bodies, (Vec3::from(tile.pos), Quat::from_array(tile.quat)));
        (r, speed_boat(w), level_water())
    }

    const STEP: f32 = super::rig::STEP;

    /// The opening boat at its captured place on the real cell and water, left alone for ten seconds:
    /// it floats within 0.3 m of its captured height and its listener never counts a contact point.
    /// The floating is the springs'; the gate is that the terrain's Havok body, 60 m under it, is in its
    /// island's narrowphase and adds nothing (the capture's manager holds no point, README §2).
    #[test]
    fn the_opening_boat_floats_at_its_captured_height_without_contact() {
        let mut w = open_vz_wad();
        let (mut r, boat, mut water) = scene(&mut w);
        let (e, body, _) = r.boat(boat, captured_at());
        let y0 = captured_at().0.y;
        for n in 0..600 {
            r.frame(&mut water);
            let at = r.at(e);
            assert_eq!(r.contact_points(e), 0, "step {n}");
            assert!((at.0.y - y0).abs() < 0.3, "step {n}: at {} against the captured {y0}", at.0.y);
        }
        assert_eq!(r.entries(body).len(), 1, "the cell overlaps the boat's box");
        assert_eq!(r.actor(e).drive.contacts, 0);
    }

    /// Every body's link owner of two captures (the owner census,
    /// [`character_proxy/gates/owner_census.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/character_proxy/gates/owner_census.py):
    /// `[link + 0x40]`'s `+0x10`, its vtable slot `+0xE0`
    /// constant and `u8 [owner + 0x15]`), one row per distinct owner: `20261103_new-game-first-mission-start`.
    const NG_BODY_OWNERS: [(u32, i32, bool); 84] = [
        (0x0007_46D6, 13, false), (0x0007_46C2, 13, false), (0x0007_46D7, 13, false), (0x0007_46D8, 13, false), (0x0007_46D9, 13, false), (0x0007_46B0, 13, false),
        (0x0007_46AF, 13, false), (0x0007_46AE, 13, false), (0x0007_46C3, 13, false), (0x0007_46C4, 13, false), (0x0007_46C5, 13, false), (0x0007_46EB, 13, false),
        (0x0007_46EA, 13, false), (0x0007_46EC, 13, false), (0x0013_DB76, 6, false), (0x0012_FBCF, 6, false), (0x0012_DE76, 6, false), (0x0012_F9B8, 6, false),
        (0x0012_BBC9, 6, false), (0x0012_BBC5, 6, false), (0x0012_BBC1, 6, false), (0x0012_FC14, 6, false), (0x0012_BBBA, 6, false), (0x0012_FBC7, 6, false),
        (0x0012_BBBF, 6, false), (0x0012_BBBE, 6, false), (0x0012_BBBD, 6, false), (0x0012_FBC5, 6, false), (0x0012_BBBC, 6, false), (0x0012_BBBB, 6, false),
        (0x0012_F9B4, 6, false), (0x0012_F9B7, 6, false), (0x0012_BBC3, 6, false), (0x0012_FBC9, 6, false), (0x0012_BBC7, 6, false), (0x0012_F9DA, 6, false),
        (0x0012_F9D8, 6, false), (0x0012_FAD2, 6, false), (0x0012_FBCB, 6, false), (0x0012_BBC0, 6, false), (0x0012_BBC2, 6, false), (0x0012_BBC4, 6, false),
        (0x0012_BBC6, 6, false), (0x0012_BBC8, 6, false), (0x0012_F9B5, 6, false), (0x0012_F9B6, 6, false), (0x0012_FAE6, 6, false), (0x0012_FBD0, 6, false),
        (0x0012_FBD1, 6, false), (0x0012_FC1A, 6, false), (0x0012_FC1C, 6, false), (0x0012_F9BA, 6, false), (0x0012_FC15, 6, false), (0x0012_FAE5, 6, false),
        (0x0012_FAE2, 6, false), (0x0012_FAE3, 6, false), (0x0012_F9B9, 6, false), (0x0012_F9CE, 6, false), (0x0012_F9CF, 6, false), (0x0012_F9D0, 6, false),
        (0x0012_F9D7, 6, false), (0x0012_FAD5, 6, false), (0x0012_FAD7, 6, false), (0x0012_FAE0, 6, false), (0x0012_FAE1, 6, false), (0x0013_C66D, 6, false),
        (0x0013_C676, 6, false), (0x0013_C677, 6, false), (0x0012_F9CD, 6, false), (0x0012_F9AB, 6, false), (0x0013_C67C, 6, false), (0x0012_FAD8, 6, false),
        (0x0012_FAD9, 6, false), (0x0012_FADF, 6, false), (0x0012_FAE7, 6, false), (0x0012_FAF0, 6, false), (0x0012_FC12, 6, false), (0x0012_FC13, 6, false),
        (0x0012_FC16, 6, false), (0x000B_378F, 10, false), (0x000C_C787, 0, false), (0x000C_C786, 0, false), (0x000C_C785, 0, false), (0x000C_C784, 0, false),
    ];

    /// [`NG_BODY_OWNERS`] of `20261021_clean-load-chris-jacobs-7-percent` (its one phantom, the hero's, is
    /// not a body).
    const CL_BODY_OWNERS: [(u32, i32, bool); 34] = [
        (0x000C_73AD, 6, false), (0x0003_FCF9, 13, false), (0x0003_FCFA, 13, false), (0x000C_73DA, 0, false), (0x0003_FCE6, 13, false), (0x0003_FCE5, 13, false),
        (0x0003_FCE4, 13, false), (0x000C_7435, 6, false), (0x000C_73DB, 0, false), (0x000C_7438, 0, false), (0x000C_7439, 0, false), (0x0012_B307, 0, false),
        (0x0012_B308, 0, false), (0x000C_73E4, 0, false), (0x000C_73DF, 0, false), (0x000C_C77F, 0, false), (0x000C_73DE, 0, false), (0x0009_F31B, 0, false),
        (0x000C_743C, 0, false), (0x000B_593A, 6, false), (0x000B_5939, 6, false), (0x000C_73EF, 6, false), (0x000C_73E5, 0, false), (0x000C_73DC, 0, false),
        (0x000C_7436, 0, false), (0x000C_743D, 0, false), (0x000C_73D9, 0, false), (0x000C_73DD, 0, false), (0x0012_B309, 0, false), (0x000C_7437, 0, false),
        (0x000C_7446, 0, false), (0x000C_7445, 0, false), (0x0012_B306, 0, false), (0x000C_7442, 0, false),
    ];

    /// The owner record the streamer gives the links of the placed entity `o`, by the owner class its
    /// physics is built under: a terrain tile's terrain owner, a boat's boat owner, a prop's static or
    /// dynamic prop owner ([`placed_owner`]); another entity builds no body.
    fn streamed_owner(o: &crate::worldutil::PlacedObject) -> Result<LinkOwner, String> {
        let vtable = match (o.terrain_mesh, o.archetype) {
            (Some(_), _) => TERRAIN_OWNER,
            (None, crate::spawn::Archetype::Vehicle(crate::vehicle::VehicleClass::Boat)) => BOAT_OWNER,
            (None, crate::spawn::Archetype::Prop) => match placed_owner(&o.physics) {
                PlacedOwner::Static => STATIC_OWNER,
                PlacedOwner::Prop => DYNAMIC_PROP_OWNER,
                PlacedOwner::Out(why) => return Err(format!("entity 0x{:08X} builds no body: {why}", o.key)),
            },
            (None, other) => return Err(format!("entity 0x{:08X} is a {other:?}, whose owner the streamer does not build", o.key)),
        };
        link_owner(o.key, vtable, o.physics.uncrushable)
    }

    /// Every body's owner in the new-game and clean-load captures is an entity the port catalogues
    /// from the base layer (`layers_static`) and the other layers that capture's owners' entities are
    /// placed in (each owner's key has one placement record in `vz.wad`: `0x43DC30EE`, block `vz_state_vzacon001`, in the new-game capture; `0xE1E7A07A`,
    /// block `vz_state_pmcinterior`, and `0x69FE9DFD`, block `vz_state_pmcinterior_mecabsent` (the
    /// static owner 0x000C73EF), in the clean-load one): its guid is the placement's entity key, and
    /// the owner the streamer would give its links has the captured kind and `+0x15`. An owner the
    /// port does not catalogue is an error naming it.
    /// The crash properties `0x2003` / `0x2007` ([`crash_properties`], the writer `0x432060`) against the
    /// mid-mission capture's world objects, bit for bit. `gate_data/crash_properties/links_MM.tsv` is every world
    /// object of `20261021_chris-jacobs-mid-mission` with a `0x2001` link (`ws-vehicles26/props_links.py`): its
    /// owner's vtable and guid, the link's `+0x38` (the object for a body's link) and `+0x4C` → `+0x20` (the
    /// body's root node name), the object's `0x2003` / `0x2007` entries in array order, and the guid's
    /// `SceneObject` parent (container `0x17C02D8` `+0x14`, its template). Each guid's rows are the port's
    /// ([`crate::worldutil::PlacedCatalog::crashable`]) from every block of vz.wad that places it (the static
    /// placements and the 923 layers: they agree, and each placement's parent is the capture's), or, for the
    /// 102 runtime spawns no block places, from a spawn of the capture's parent
    /// ([`crate::worldutil::PlacedCatalog::add_spawn`]). For all 999 body links [`crash_properties`] on a body
    /// without properties gives exactly the capture's entries (378 links carry some); the 41 phantom links (the
    /// humans': `+0x38` is not the object) carry none. Controls (pinned): the `CrashResistivity` values 1 and 2
    /// swapped, the root name ignored (every lookup by `NAME` 0), and `0x2007` written without the `> 0.0` test.
    /// Then the builder's own root names ([`built_crash_properties`]): the 170 placed static owners whose capture
    /// links carry a property, built by [`fixed_unit`] with their rows, give their bodies the capture's
    /// properties (as multisets: link order aside).
    #[test]
    fn the_mid_mission_crash_properties_are_the_captures() {
        use mercs2_formats::physics_components::Crashable;
        let templates = crate::worldutil::TemplateRecords::load(&mut crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap()).unwrap_or_else(|e| panic!("{e}"));
        let rows: Vec<Vec<&str>> = include_str!("../gate_data/crash_properties/links_MM.tsv").lines().skip(1).map(|l| l.split('\t').collect()).collect();
        assert_eq!(rows.len(), 1040, "the capture's linked objects");
        // Each guid's rows by every block that places it: the static placements and every layer of vz.wad.
        let wanted: std::collections::HashSet<u32> = rows.iter().map(|r| hex(r[2])).collect();
        let mut w = open_vz_wad();
        let layers: Vec<u32> = crate::wad::all_asets(&w).into_iter().filter(|a| a.1 == 9).map(|a| a.0).collect::<std::collections::BTreeSet<_>>().into_iter().collect();
        let parent_of: HashMap<u32, u32> = rows.iter().map(|r| (hex(r[2]), hex(r[7]))).collect();
        let mut placed: HashMap<u32, Vec<(String, Vec<Crashable>)>> = HashMap::new();
        let mut objects: HashMap<u32, crate::worldutil::PlacedObject> = HashMap::new();
        let mut add = |block: &[u8], from: String| {
            let mut catalog = crate::worldutil::PlacedCatalog::default();
            let keys = catalog.add_block(block, &templates).unwrap_or_else(|e| panic!("{from}: {e}"));
            for k in keys.into_iter().filter(|k| wanted.contains(k)) {
                let o = *catalog.get(k).expect("add_block catalogued it");
                assert_eq!(o.parent, parent_of[&k], "0x{k:08X} in {from}: the placement's parent is the capture's SceneObject +0x14");
                objects.entry(k).or_insert(o);
                placed.entry(k).or_default().push((from.clone(), catalog.crashable(k, &templates).unwrap_or_else(|e| panic!("{e}"))));
            }
        };
        add(&crate::worldutil::schema_wire_tests::retail::retail_layers_static(), "the static placements".to_string());
        for &layer in &layers {
            let held = crate::worldutil::layer_container(&mut w, layer).unwrap_or_else(|e| panic!("{e}")).unwrap_or_else(|| panic!("vz.wad carries no layer 0x{layer:08X}"));
            add(&held, format!("layer 0x{layer:08X}"));
        }
        let mut ambiguous = 0;
        let mut catalog: HashMap<u32, Vec<Crashable>> = placed
            .into_iter()
            .filter_map(|(k, v)| {
                if v.iter().all(|(_, c)| *c == v[0].1) {
                    Some((k, v[0].1.clone()))
                } else {
                    ambiguous += 1;
                    println!("[crash-properties] 0x{k:08X}: its blocks give different rows: {:?}", v.iter().map(|x| &x.0).collect::<Vec<_>>());
                    None
                }
            })
            .collect();
        println!("[crash-properties] {} layers; {} capture guids placed, {ambiguous} with blocks that disagree", layers.len(), catalog.len());
        assert_eq!(ambiguous, 0, "every capture guid's blocks give it one set of rows");
        // The guids no block places are runtime spawns: their template is the capture's SceneObject parent.
        let mut spawns = crate::worldutil::PlacedCatalog::default();
        let mut spawned = 0;
        for (&guid, &parent) in &parent_of {
            if catalog.contains_key(&guid) {
                continue;
            }
            spawns.add_spawn(guid, parent, [0.0; 3], [0.0, 0.0, 0.0, 1.0], false, false, &templates).unwrap_or_else(|e| panic!("0x{guid:08X}: {e}"));
            catalog.insert(guid, spawns.crashable(guid, &templates).unwrap_or_else(|e| panic!("{e}")));
            spawned += 1;
        }
        println!("[crash-properties] {spawned} capture guids are runtime spawns");
        let shown = |b: &mercs2_physics::hkp::RigidBody| {
            let s: Vec<String> = b.properties.iter().map(|p| format!("{:X}={:08X},{:08X}", p.key, p.value as u32, (p.value >> 32) as u32)).collect();
            if s.is_empty() {
                "-".to_string()
            } else {
                s.join(" ")
            }
        };
        let fresh = || mercs2_physics::hkp::RigidBody::new(mercs2_physics::hkp::Motion::new_fixed([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1), mercs2_physics::hkp::Material { response_type: 0, friction: 0.0, restitution: 0.0 }, 0xFFFF_FFFF, 0xFFFF);
        let run = |crash: &[Crashable], root: u32| {
            let mut b = fresh();
            crash_properties([(&mut b, root)], crash);
            b
        };
        let (mut compared, mut with_props, mut phantoms) = (0, 0, 0);
        let (mut swapped, mut nameless, mut untested) = (0, 0, 0);
        let mut failures = Vec::new();
        for r in &rows {
            let (guid, sub, want) = (hex(r[2]), hex(r[5]), r[6]);
            if r[3] != r[0] {
                phantoms += 1;
                assert_eq!(want, "-", "object {}: a phantom's link carries no crash property", r[0]);
                continue;
            }
            let crash = &catalog[&guid];
            compared += 1;
            with_props += usize::from(want != "-");
            let got = shown(&run(crash, sub));
            if got != want {
                failures.push(format!("object {} guid 0x{guid:08X} root 0x{sub:08X}: the port's {got}, the capture's {want}", r[0]));
            }
            let flipped: Vec<Crashable> = crash.iter().map(|c| Crashable { resistivity: match c.resistivity { 1 => 2, 2 => 1, v => v }, ..*c }).collect();
            swapped += usize::from(shown(&run(&flipped, sub)) != want);
            nameless += usize::from(shown(&run(crash, 0)) != want);
            let mut always = run(crash, sub);
            if let Some(row) = crashable_row(crash, sub).filter(|row| row.min_mass_for_crashing <= 0.0 || row.min_mass_for_crashing.is_nan()) {
                always.add_property(PROPERTY_CRASH_MASS, u64::from(row.min_mass_for_crashing.to_bits()));
            }
            untested += usize::from(shown(&always) != want);
        }
        println!("[crash-properties] {compared} body links compared ({with_props} with properties), {phantoms} phantom links; controls: resistivity swapped {swapped}, root name ignored {nameless}, 0x2007 untested {untested}");
        assert!(failures.is_empty(), "{} of {compared} body links differ:\n{}", failures.len(), failures.join("\n"));
        assert_eq!((compared, with_props, phantoms), (999, 378, 41), "the capture's body links, those with properties, its phantom links");
        assert_eq!((swapped, nameless, untested), (133, 85, 289), "the body links each control gets wrong");
        // The builder's own root names: every placed static owner whose capture links carry a property, built by
        // `fixed_unit` with its rows; its bodies' properties are the capture's, as multisets (link order aside).
        let mut by_guid: std::collections::BTreeMap<u32, Vec<String>> = std::collections::BTreeMap::new();
        for r in rows.iter().filter(|r| r[1] == "00BA9368" && r[3] == r[0]) {
            by_guid.entry(hex(r[2])).or_default().push(r[6].to_string());
        }
        let (mut built, mut refused, mut same) = (0, 0, 0);
        let mut counter = 0u16;
        for (guid, mut want) in by_guid.into_iter().filter(|(_, p)| p.iter().any(|s| s != "-")) {
            let Some(o) = objects.get(&guid) else { continue };
            let m = unit(&mut w, o.model.unwrap_or_else(|| panic!("0x{guid:08X} has no model")));
            let record = static_record(o.physics.building.as_ref()).unwrap_or_else(|e| panic!("{e}"));
            match fixed_unit(&m, &record, placed_entity_matrix(o.pos, o.quat), m.enable_bits(&m.intact), groups(None, &mut counter), &catalog[&guid]).unwrap_or_else(|e| panic!("0x{guid:08X}: {e}")) {
                FixedUnit::Bodies { bodies, .. } => {
                    built += 1;
                    let mut got: Vec<String> = bodies.iter().map(|b| shown(&b.body)).collect();
                    got.sort();
                    want.sort();
                    if got == want {
                        same += 1;
                    } else {
                        failures.push(format!("built 0x{guid:08X}: the port's {got:?}, the capture's {want:?}"));
                    }
                }
                FixedUnit::Interim(_) => refused += 1,
            }
        }
        println!("[crash-properties] built static owners with properties: {built} built ({same} as the capture), {refused} refused by the interim check");
        assert!(failures.is_empty(), "{}", failures.join("\n"));
        assert_eq!((built, same, refused), (170, 170, 0), "the static owners built through fixed_unit");
    }

    #[test]
    fn the_captured_body_owners_are_the_streamed_entities_owners() {
        let mut w = open_vz_wad();
        let templates = crate::worldutil::TemplateRecords::load(&mut crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap()).unwrap_or_else(|e| panic!("{e}"));
        let mut failures = Vec::new();
        let captures: [(&str, &[u32], &[(u32, i32, bool)]); 2] = [
            ("20261103_new-game-first-mission-start", &[0x43DC_30EE], &NG_BODY_OWNERS),
            ("20261021_clean-load-chris-jacobs-7-percent", &[0xE1E7_A07A, 0x69FE_9DFD], &CL_BODY_OWNERS),
        ];
        for (capture, layers, rows) in captures {
            let mut catalog = crate::worldutil::PlacedCatalog::default();
            catalog.add_block(&crate::worldutil::schema_wire_tests::retail::retail_layers_static(), &templates).unwrap_or_else(|e| panic!("{e}"));
            for &layer in layers {
                let held = crate::worldutil::layer_container(&mut w, layer).unwrap_or_else(|e| panic!("{e}")).unwrap_or_else(|| panic!("vz.wad carries no layer 0x{layer:08X}"));
                catalog.add_block(&held, &templates).unwrap_or_else(|e| panic!("layer 0x{layer:08X}: {e}"));
            }
            for &(guid, kind, flag_15) in rows {
                // The rows hold no Uncrushable answer: compared without it.
                let want = LinkOwner { guid, type_id: kind, flag_15, uncrushable: None };
                match catalog.get(guid).ok_or_else(|| "no catalogued entity has the key".to_string()).and_then(streamed_owner) {
                    Ok(got) if LinkOwner { uncrushable: None, ..got } == want => {}
                    Ok(got) => failures.push(format!("{capture}: owner 0x{guid:08X}: the port's {got:?}, the capture's {want:?}")),
                    Err(e) => failures.push(format!("{capture}: owner 0x{guid:08X}: {e}")),
                }
            }
        }
        assert!(failures.is_empty(), "{} of {} owners differ:\n{}", failures.len(), NG_BODY_OWNERS.len() + CL_BODY_OWNERS.len(), failures.join("\n"));
    }

    /// What the streamer gives the Havok world around the opening boat, from the base layer
    /// (`layers_static`) within 300 m of it: every placed Prop entity with a model (a static owner),
    /// and every placed terrain tile (a terrain owner). Each model either builds or is refused by the interim check; none is an error.
    /// Prints the counts by reason.
    #[test]
    fn the_opening_area_builds_or_is_refused_by_the_interim_check() {
        let mut w = open_vz_wad();
        let units = opening_area_units(&mut w);
        let mut counter = 0;
        let mut built = 0;
        let mut reasons: std::collections::BTreeMap<String, std::collections::BTreeSet<u32>> = Default::default();
        let mut instances: std::collections::BTreeMap<String, usize> = Default::default();
        for (hash, kind, owner, m, pos, quat) in &units {
            match fixed_unit(m, owner, placed_entity_matrix(*pos, *quat), m.enable_bits(&m.intact), groups(None, &mut counter), &[]).unwrap_or_else(|e| panic!("{kind} 0x{hash:08X}: {e}")) {
                FixedUnit::Bodies { .. } => built += 1,
                FixedUnit::Interim(r) => {
                    // The reason without its node, so models group by cause.
                    let cause = r.split_once(": ").map_or(r.clone(), |(_, c)| c.to_string());
                    let cause = format!("{kind}: {cause}");
                    reasons.entry(cause.clone()).or_default().insert(*hash);
                    *instances.entry(cause).or_default() += 1;
                }
            }
        }
        println!("[census] {} units with a PHY2 within {OPENING_RADIUS} m: {built} built", units.len());
        for (cause, models) in &reasons {
            println!("[census] {} instances, {} models {models:08X?}: {cause}", instances[cause], models.len());
        }
        assert!(built > 0, "the opening area builds some fixed bodies");
    }

    /// The radius of the opening area around the captured boat.
    const OPENING_RADIUS: f32 = 300.0;

    /// One unit of the streamed world: its model hash, kind, the class record its owner's build slot
    /// passes, model, place and turn.
    type AreaUnit = (u32, &'static str, ClassRecord, UnitModel, [f32; 3], [f32; 4]);

    /// The units with a `PHY2` the streamer gives the Havok world around the opening boat, from the base
    /// layer (`layers_static`) within [`OPENING_RADIUS`] of it.
    fn opening_area_units(w: &mut crate::wad::Wad) -> Vec<AreaUnit> {
        area_units(w, captured_at().0, OPENING_RADIUS)
    }

    /// [`opening_area_units`] around `start`, within `radius`.
    fn area_units(w: &mut crate::wad::Wad, start: Vec3, radius: f32) -> Vec<AreaUnit> {
        let path = vz_wad_path();
        let templates = crate::worldutil::TemplateRecords::load(&mut crate::asset::AssetSource::discover(&path, &[]).unwrap()).unwrap_or_else(|e| panic!("{e}"));
        let mut catalog = crate::worldutil::PlacedCatalog::default();
        catalog.add_block(&crate::worldutil::schema_wire_tests::retail::retail_layers_static(), &templates).unwrap_or_else(|e| panic!("{e}"));
        let mut units: Vec<AreaUnit> = Vec::new();
        for o in catalog.iter() {
            if Vec3::from(o.pos).distance(start) > radius {
                continue;
            }
            if let Some(tm) = o.terrain_mesh {
                units.push((tm, "terrain tile", *class_record(TERRAIN_OWNER).unwrap_or_else(|e| panic!("{e}")), tile_model(w, tm), o.pos, o.quat));
            } else if let (Some(model), crate::spawn::Archetype::Prop, PlacedOwner::Static) = (o.model, o.archetype, placed_owner(&o.physics)) {
                let c = crate::wad::extract_container(w, model).unwrap_or_else(|e| panic!("model 0x{model:08X}: {e}"));
                if let Some(m) = UnitModel::from_container(&c).unwrap_or_else(|e| panic!("model 0x{model:08X}: {e}")) {
                    units.push((model, "prop", static_record(o.physics.building.as_ref()).unwrap_or_else(|e| panic!("{e}")), m, o.pos, o.quat));
                }
            }
        }
        units
    }

    /// One placed dynamic prop: its entity key, model hash, model, physics rows, place and turn.
    type AreaProp = (u32, u32, UnitModel, crate::worldutil::EntityPhysics, [f32; 3], [f32; 4]);

    /// The placed entities of the base layer (`layers_static`) within `radius` of `start` whose
    /// physics component gives them the dynamic prop's owner ([`placed_owner`]) and whose model has a
    /// `PHY2`, in the layer's order.
    fn area_props(w: &mut crate::wad::Wad, start: Vec3, radius: f32) -> Vec<AreaProp> {
        let templates = crate::worldutil::TemplateRecords::load(&mut crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap()).unwrap_or_else(|e| panic!("{e}"));
        let mut catalog = crate::worldutil::PlacedCatalog::default();
        catalog.add_block(&crate::worldutil::schema_wire_tests::retail::retail_layers_static(), &templates).unwrap_or_else(|e| panic!("{e}"));
        let mut props = Vec::new();
        for o in catalog.iter() {
            if Vec3::from(o.pos).distance(start) > radius || o.terrain_mesh.is_some() {
                continue;
            }
            if let (Some(model), crate::spawn::Archetype::Prop, PlacedOwner::Prop) = (o.model, o.archetype, placed_owner(&o.physics)) {
                let c = crate::wad::extract_container(w, model).unwrap_or_else(|e| panic!("model 0x{model:08X}: {e}"));
                if let Some(m) = UnitModel::from_container(&c).unwrap_or_else(|e| panic!("model 0x{model:08X}: {e}")) {
                    props.push((o.key, model, m, o.physics, o.pos, o.quat));
                }
            }
        }
        props
    }

    /// The placed dynamic prop `key` of the base layer, which stands at `near`.
    fn placed_prop(w: &mut crate::wad::Wad, key: u32, near: [f32; 3]) -> AreaProp {
        area_props(w, Vec3::from(near), 1.0).into_iter().find(|p| p.0 == key).unwrap_or_else(|| panic!("no dynamic prop 0x{key:08X} is placed at {near:?}"))
    }

    /// The dynamic prop `prop` built as the streamer builds it, with its entity at `pos`.
    fn build_prop(prop: &AreaProp, pos: [f32; 3], counter: &mut u16) -> UnitBuild {
        let (key, model, m, physics, _, quat) = prop;
        match prop_unit(m, *key, physics, placed_entity_matrix(pos, *quat), m.enable_bits(&m.intact), groups(None, counter), &[]).unwrap_or_else(|e| panic!("model 0x{model:08X}: {e}")) {
            PropUnit::Built(b) => b,
            PropUnit::Interim(why) => panic!("the prop 0x{key:08X} of model 0x{model:08X} is refused: {why}"),
        }
    }

    /// A Havok world with the fixed bodies of every unit of the base layer within `radius` of `at`
    /// that the interim check admits (units 0, 1, ..).
    fn fixed_area(w: &mut crate::wad::Wad, at: Vec3, radius: f32, counter: &mut u16) -> Rig {
        let mut r = Rig::default();
        for (i, (hash, kind, owner, m, pos, quat)) in area_units(w, at, radius).iter().enumerate() {
            if let FixedUnit::Bodies { bodies, .. } = fixed_unit(m, owner, placed_entity_matrix(*pos, *quat), m.enable_bits(&m.intact), groups(None, counter), &[]).unwrap_or_else(|e| panic!("{kind} 0x{hash:08X}: {e}")) {
                let at = (Vec3::from(*pos), Quat::from_array(*quat));
                if owner.owner_vtable == TERRAIN_OWNER {
                    r.terrain(i as u64, bodies, at);
                } else {
                    r.unit(i as u64, bodies, at);
                }
            }
        }
        r
    }

    /// The cached water heights of the flying-winch capture's stepped buoyancy actions against the
    /// level's watermap (`mercs2_physics`' `gate_data/n10_buoyancy/construct_WI.txt`, whose generator is
    /// <https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n10/gate/buoyancy_construct.py>):
    /// of the 38 actions whose counter has left the guid, the 20 that cache −1000.0 have their body's
    /// centre of mass where the waterline's static height (`FUN_00481710`) finds no wet cell, and the
    /// other 18 cache a height within the first wave record's amplitude of the static height there,
    /// the cull's query (`FUN_004803A0`) adding that record alone. The wave phase at each refresh is not
    /// in the capture, so this bounds the cached value; the queries' bits have their own gate in
    /// `mercs2_water`.
    #[test]
    fn the_captured_actions_cached_heights_are_the_levels_water() {
        let water = level_water();
        let line = water.waterline();
        let amplitude = line.waves.records[0].amplitude.abs();
        let (mut dry, mut wet) = (0, 0);
        for l in include_str!("../../mercs2_physics/src/hkp/gate_data/n10_buoyancy/construct_WI.txt").lines().filter(|l| !l.starts_with('#')) {
            let w: Vec<u32> = l.split(' ').take(35).map(|x| u32::from_str_radix(x, 16).expect("a hex word")).collect();
            let (action, guid, counter, cache) = (w[0], w[2], w[24], f32::from_bits(w[26]));
            if counter == guid {
                continue;
            }
            let still = line.static_height(f32::from_bits(w[32]), f32::from_bits(w[34]));
            if cache == -1000.0 {
                assert_eq!(still, None, "action 0x{action:08X} caches no water over a wet cell");
                dry += 1;
            } else {
                let still = still.unwrap_or_else(|| panic!("action 0x{action:08X} caches {cache} over dry cells"));
                assert!((cache - still).abs() <= amplitude * 1.0001, "action 0x{action:08X} caches {cache} against the still water {still} and an amplitude of {amplitude}");
                wet += 1;
            }
        }
        assert_eq!((dry, wet), (20, 18));
    }

    /// The unit key the scene tests give their prop.
    const PROP_UNIT: u64 = 0x1_0000_0000;

    /// A shipping container of the docks east of the opening (entity `0x000EB16B`, a `_PropPhysics`
    /// entity of `layers_static`: one moving body of 20,000 kg, 3.18 m tall).
    const CONTAINER: (u32, [f32; 3]) = (0x000E_B16B, [-1094.1132, -31.650158, 2011.5707]);
    /// A prop of the villa north of the opening on dry ground (entity `0x000B2F66`, one moving body of
    /// 200 kg): no wet cell of the watermap is near it.
    const PROP_ON_DRY_LAND: (u32, [f32; 3]) = (0x000B_2F66, [-1707.3334, 30.014942, 1189.2736]);

    /// The opening boat driven at a sleeping prop of the game's data ([`CONTAINER`], built by its
    /// owner's course with its buoyancy action), stood across the hull's path on a fixed slab under
    /// the water so shallow that under a quarter of the prop is submerged (the action then applies
    /// nothing, `0x458C0B`). Until the boat reaches it the prop is asleep: not stepped, its action's
    /// counter still the guid. The boat's broadphase overlap merges the two islands, which wakes the
    /// prop; the boat pushes it; reversed away, the islands split and the prop goes back to sleep by
    /// its own counters, its action having run every step it was awake. No retail gate: no capture
    /// holds a boat against a prop.
    #[test]
    fn the_opening_boat_wakes_a_sleeping_real_prop_it_rams() {
        use super::rig::fixed_block;
        let mut w = open_vz_wad();
        let (mut r, boat, mut water) = scene(&mut w);
        let (start, turn) = captured_at();
        let surface = water.water_surface_height(start.x, start.z).expect("water at the captured place");
        let heading = (turn * Vec3::Z).with_y(0.0).normalize();
        let prop = placed_prop(&mut w, CONTAINER.0, CONTAINER.1);
        let mut counter = 300;
        // The prop's foot and height from a build at the origin.
        let probe = build_prop(&prop, [0.0; 3], &mut counter);
        let moving = probe.bodies.iter().find(|b| !b.body.is_fixed()).expect("the container has a body that moves");
        let a = moving.shape.get_aabb(&mercs2_physics::hkp::shape::motion_transform(&moving.body.motion), 0.0);
        let (foot, height) = (a.min[1], a.max[1] - a.min[1]);
        let centre = start + heading * 40.0;
        let top = surface - 0.12 * height;
        r.unit(2, vec![fixed_block(Vec3::new(centre.x - 40.0, top - 1.0, centre.z - 40.0), Vec3::new(centre.x + 40.0, top, centre.z + 40.0))], (Vec3::ZERO, Quat::IDENTITY));
        let stands = Vec3::new(centre.x, top - foot + 0.02, centre.z);
        let build = build_prop(&prop, stands.to_array(), &mut counter);
        let at = (stands, Quat::from_array(prop.5));
        r.game.insert_owner(&mut r.world, PROP_UNIT, build, at).unwrap_or_else(|e| panic!("{e}"));
        let bodies = r.game.unit_bodies(PROP_UNIT).expect("the prop is in").to_vec();
        let prop_body = *bodies.iter().find(|&&b| !r.world.entities.bodies[b].is_fixed()).expect("a body that moves");
        let (rest, rest_turn) = r.world.motion(prop_body).transform();
        let (e, body, _) = r.boat(boat, (start, turn));
        r.drive(e, BoatInput { throttle: 1.0, ..BoatInput::default() });
        let (mut merged_at, mut parted_at, mut slept_at, mut pushed, mut wettest) = (None, None, None, 0.0f32, 0.0f32);
        let mut awake_steps = 0u32;
        for n in 0..(120.0 / STEP) as usize {
            // The actions of a step are those of the islands that are active once its stepBegin has
            // moved the marked ones to the active array.
            if r.world.entities.bodies[prop_body].in_world() {
                let island = r.world.island(r.island_of(prop_body));
                if island.is_active() || island.is_marked_active() {
                    awake_steps += 1;
                }
            }
            r.frame(&mut water);
            let together = r.island_of(prop_body) == r.island_of(body);
            let moved = (Vec3::from_slice(&r.world.motion(prop_body).translation[..3]) - rest).length();
            let linked = r.game.buoyancy_of(prop_body).expect("the prop's body carries its buoyancy action");
            wettest = wettest.max(linked.submerged);
            match (merged_at, parted_at) {
                (None, _) if together => {
                    merged_at = Some(n);
                    assert_eq!(moved, 0.0, "the prop has not moved before the merge");
                    r.drive(e, BoatInput { brake: 1.0, ..BoatInput::default() });
                }
                (None, _) => {
                    assert_eq!(moved, 0.0, "step {n}: a sleeping body is not stepped");
                    assert!(!r.world.island(r.island_of(prop_body)).is_active(), "step {n}");
                    assert_eq!(linked.action.counter, CONTAINER.0, "step {n}: the action of a sleeping island is not applied");
                }
                (Some(_), None) if !together => {
                    parted_at = Some(n);
                    r.drive(e, BoatInput::default());
                }
                _ => {}
            }
            pushed = pushed.max(moved);
            if parted_at.is_some() && !together && !r.world.island(r.island_of(prop_body)).is_active() {
                slept_at = Some(n);
                break;
            }
        }
        let linked = r.game.buoyancy_of(prop_body).expect("the prop's body carries its buoyancy action");
        println!(
            "container 0x{:08X} ({} kg, {height} m tall): merged at step {merged_at:?}, parted at {parted_at:?}, asleep at {slept_at:?}, pushed {pushed} m, at most {wettest} submerged, its action ran {} steps; the boat at {:?}",
            CONTAINER.0,
            r.world.motion(prop_body).mass(),
            linked.action.counter.wrapping_sub(CONTAINER.0),
            r.at(e).0
        );
        assert!(merged_at.is_some(), "the boat never reached the prop");
        assert!(pushed > 0.05, "the prop was pushed {pushed} m");
        assert!(slept_at.is_some(), "the prop never went back to sleep");
        assert!(wettest < 0.25, "the prop was {wettest} submerged: the action applies forces from a quarter");
        // The island the last step put to sleep is still in the active array before the step that
        // finds it asleep: that step's stepBegin moves it out before the actions.
        assert_eq!(linked.action.counter.wrapping_sub(CONTAINER.0), awake_steps - 1, "the action runs once in each step its island is active");
        let m = r.world.motion(prop_body);
        assert_eq!((m.linear_velocity, m.angular_velocity), ([0.0; 4], [0.0; 4]));
        let (bp, bq) = m.transform();
        let placed = r.game.unit_transforms(&r.world);
        let (_, p, q) = placed.iter().find(|t| t.0 == PROP_UNIT).expect("the prop's unit follows its body");
        // The body keeps the place in its entity's frame it was built with.
        let turn = bq * (at.1.inverse() * rest_turn).inverse();
        let expected = (bp - turn * (at.1.inverse() * (rest - stands)), turn);
        assert!((*p - expected.0).length() < 1e-2 && q.dot(expected.1).abs() > 1.0 - 1e-4, "the unit at {p:?} {q:?} against {expected:?}");
        assert_eq!((r.game.buoyancy_events.splashes, r.game.buoyancy_events.sunk.len()), (0, 0));
    }

    /// OBSERVATION, with what the spec proves asserted. A prop of the game's data
    /// ([`PROP_ON_DRY_LAND`]'s, built by its owner's course) set in the sea at the opening boat's
    /// captured place, its foot half a metre under the still water, over the captured cell: asleep it
    /// is not stepped; woken, its buoyancy action runs every step, writes a fraction in 0..=1 to its
    /// link, and adds each step's dt to its timer on the steps whose fraction is a quarter or more
    /// (`0x458C0B`, `0x458FF0`). Where it goes is printed: no capture holds a wet body to hold it to
    /// (spec §18 item 1).
    #[test]
    fn a_real_prop_set_in_the_sea_is_observed() {
        const PROP_UNDER_WATER: (u32, [f32; 3]) = PROP_ON_DRY_LAND;
        let mut w = open_vz_wad();
        let (mut r, _, mut water) = scene(&mut w);
        let start = captured_at().0;
        let mut counter = 300;
        let prop = placed_prop(&mut w, PROP_UNDER_WATER.0, PROP_UNDER_WATER.1);
        let probe = build_prop(&prop, [0.0; 3], &mut counter);
        let moving = probe.bodies.iter().find(|b| !b.body.is_fixed()).expect("the prop has a body that moves");
        let foot = moving.shape.get_aabb(&mercs2_physics::hkp::shape::motion_transform(&moving.body.motion), 0.0).min[1];
        let still = water.waterline().static_height(start.x, start.z).expect("the sea at the captured place");
        let at = Vec3::new(start.x, still - 0.5 - foot, start.z);
        let build = build_prop(&prop, at.to_array(), &mut counter);
        r.game.insert_owner(&mut r.world, PROP_UNIT, build, (at, Quat::from_array(prop.5))).unwrap_or_else(|e| panic!("{e}"));
        let body = *r.game.unit_bodies(PROP_UNIT).expect("the prop is in").iter().find(|&&b| !r.world.entities.bodies[b].is_fixed()).expect("a body that moves");
        for _ in 0..30 {
            r.frame(&mut water);
        }
        let rest = r.world.motion(body).translation;
        assert!(!r.world.island(r.island_of(body)).is_active(), "the prop is added asleep");
        assert_eq!(r.game.buoyancy_of(body).expect("its action").action.counter, PROP_UNDER_WATER.0, "a sleeping prop's action is not applied");
        r.world.activate(body);
        let (mut timer, mut lowest, mut highest, mut first, mut asleep_at) = (0.0f32, f32::MAX, f32::MIN, None, None);
        let surface = water.waterline().static_height(at.x, at.z);
        for n in 0..(30.0 / STEP) as usize {
            r.frame(&mut water);
            if !r.world.island(r.island_of(body)).is_active() {
                asleep_at = Some(n);
                break;
            }
            let linked = r.game.buoyancy_of(body).expect("its action");
            assert!((0.0..=1.0).contains(&linked.submerged), "step {n}: fraction {}", linked.submerged);
            assert_eq!(linked.action.counter, PROP_UNDER_WATER.0 + n as u32 + 1, "step {n}: the action runs once a step");
            // The step's dt is the world's (the difference of its two times), a few ulps off 1/60.
            if linked.submerged >= 0.25 {
                assert!(linked.action.timer > timer && (linked.action.timer - timer - STEP).abs() < 1e-5, "step {n}: the timer took {} s", linked.action.timer - timer);
            } else {
                assert_eq!(linked.action.timer, timer, "step {n}: the timer stands on a step under a quarter submerged");
            }
            timer = linked.action.timer;
            first.get_or_insert(linked.submerged);
            let y = r.world.motion(body).translation[1];
            (lowest, highest) = (lowest.min(y), highest.max(y));
        }
        let linked = r.game.buoyancy_of(body).expect("its action");
        println!(
            "[observation] prop 0x{:08X} woken at y {} under static water {surface:?}: first fraction {first:?}, y from {lowest} to {highest}, now y {} fraction {} average {}, timer {} s, flooding {:?}, asleep at step {asleep_at:?}, splashes {}, sunk records {}",
            PROP_UNDER_WATER.0,
            rest[1],
            r.world.motion(body).translation[1],
            linked.submerged,
            linked.action.fraction_average,
            linked.action.timer,
            linked.action.records.map(|x| x.flood),
            r.game.buoyancy_events.splashes,
            r.game.buoyancy_events.sunk.len()
        );
        assert!(r.game.buoyancy_events.sunk.is_empty(), "a prop never latches sunk (its owner's type is 0)");
    }

    /// A prop of the game's data at its authored place on dry ground ([`PROP_ON_DRY_LAND`]) among the
    /// fixed bodies of its surroundings: added asleep, it is not stepped; woken, it settles on what
    /// it stands on and goes back to sleep by its own counters within 30 s, having moved less than
    /// half a metre, its action having run each step with a fraction of 0.0 and nothing applied. No
    /// retail gate: no capture holds this prop.
    #[test]
    fn a_real_prop_on_dry_land_woken_settles_and_sleeps() {
        let mut w = open_vz_wad();
        let mut water = level_water();
        let at = Vec3::from(PROP_ON_DRY_LAND.1);
        let mut counter = 0;
        let mut r = fixed_area(&mut w, at, OPENING_RADIUS, &mut counter);
        let prop = placed_prop(&mut w, PROP_ON_DRY_LAND.0, PROP_ON_DRY_LAND.1);
        let build = build_prop(&prop, prop.4, &mut counter);
        r.game.insert_owner(&mut r.world, PROP_UNIT, build, (at, Quat::from_array(prop.5))).unwrap_or_else(|e| panic!("{e}"));
        let body = *r.game.unit_bodies(PROP_UNIT).expect("the prop is in").iter().find(|&&b| !r.world.entities.bodies[b].is_fixed()).expect("a body that moves");
        for _ in 0..30 {
            r.frame(&mut water);
        }
        let rest = Vec3::from_slice(&r.world.motion(body).translation[..3]);
        assert!(!r.world.island(r.island_of(body)).is_active(), "the prop is added asleep");
        assert_eq!(r.game.buoyancy_of(body).expect("its action").action.counter, PROP_ON_DRY_LAND.0);
        r.world.activate(body);
        let (mut asleep_at, mut steps) = (None, 0u32);
        for n in 0..(30.0 / STEP) as usize {
            r.frame(&mut water);
            if !r.world.island(r.island_of(body)).is_active() {
                asleep_at = Some(n);
                break;
            }
            steps += 1;
            assert_eq!(r.game.buoyancy_of(body).expect("its action").submerged, 0.0, "step {n}");
        }
        let m = r.world.motion(body);
        let moved = Vec3::from_slice(&m.translation[..3]) - rest;
        let linked = r.game.buoyancy_of(body).expect("its action");
        println!("prop 0x{:08X} ({} kg) woken on dry land: asleep at step {asleep_at:?}, moved {moved:?}, its action ran {} steps, radius {}, cache {}", PROP_ON_DRY_LAND.0, m.mass(), linked.action.counter - PROP_ON_DRY_LAND.0, linked.action.radius, linked.action.cache_height);
        assert!(asleep_at.is_some(), "the prop never slept");
        assert!(moved.length() < 0.5, "the prop moved {moved:?}");
        assert_eq!((m.linear_velocity, m.angular_velocity), ([0.0; 4], [0.0; 4]));
        assert_eq!(linked.action.counter - PROP_ON_DRY_LAND.0, steps);
        assert_eq!((linked.action.timer, linked.action.fraction_average, linked.action.cache_height), (0.0, 0.0, -1000.0));
        assert!(linked.action.radius > 0.0 && !linked.action.cache_dirty);
        assert_eq!((r.game.buoyancy_events.splashes, r.game.buoyancy_events.sunk.len()), (0, 0));
    }

    /// Hibernating an area takes its props out and waking it brings them back: the dynamic props
    /// within 60 m of [`PROP_ON_DRY_LAND`], put in as the streamer puts them in (one
    /// [`HavokGame::insert_owner`] each, then the flush), each have their bodies in the world asleep
    /// with a buoyancy action on every body; taken out (the owner's physics off), none of their
    /// bodies, links or actions is left; put in again, they are back with later uids and actions that
    /// start at their guids. No retail gate: no capture holds a removal.
    #[test]
    fn a_hibernated_areas_props_leave_the_world_and_come_back() {
        let mut w = open_vz_wad();
        let props: Vec<AreaProp> = area_props(&mut w, Vec3::from(PROP_ON_DRY_LAND.1), 60.0);
        let mut r = Rig::default();
        let mut counter = 0;
        let mut built = Vec::new();
        let put_in = |r: &mut Rig, counter: &mut u16| -> Vec<(u64, u32, Vec<usize>)> {
            let mut units = Vec::new();
            for p in &props {
                let PropUnit::Built(b) = prop_unit(&p.2, p.0, &p.3, placed_entity_matrix(p.4, p.5), p.2.enable_bits(&p.2.intact), groups(None, counter), &[]).unwrap_or_else(|e| panic!("{e}")) else { continue };
                r.game.insert_owner(&mut r.world, u64::from(p.0), b, (Vec3::from(p.4), Quat::from_array(p.5))).unwrap_or_else(|e| panic!("{e}"));
                units.push((u64::from(p.0), p.0, r.game.unit_bodies(u64::from(p.0)).expect("the unit is in").to_vec()));
            }
            r.game.flush(&mut r.world);
            units
        };
        built.extend(put_in(&mut r, &mut counter));
        assert!(built.len() >= 3, "{} dynamic props within 60 m", built.len());
        let bodies: usize = built.iter().map(|u| u.2.len()).sum();
        assert_eq!(r.game.buoyancy_actions(), bodies, "one action on every link body");
        let mut highest_uid = 0;
        for (_, guid, handles) in &built {
            for &b in handles {
                assert!(r.world.entities.bodies[b].in_world(), "entity {b} of 0x{guid:08X}");
                let island = r.world.island(r.island_of(b));
                let wakes = r.game.links.get(b).expect("the body's link").wake_on_add;
                assert!(r.world.entities.bodies[b].is_fixed() || (!island.is_active() && island.is_marked_active() == wakes), "entity {b} of 0x{guid:08X}: active {}, marked {}, its link wakes on add {wakes}", island.is_active(), island.is_marked_active());
                let linked = r.game.buoyancy_of(b).expect("the body's action");
                let owner = r.game.links.get(b).expect("the body's link").owner;
                assert_eq!((linked.action.counter, owner.guid, owner.type_id, owner.flag_15), (*guid, *guid, DYNAMIC_PROP_TYPE, false));
                let actions = &r.game.links.get(b).expect("the body's link").actions;
                assert!(actions.len() == 1 && r.world.action(actions[0]).in_world(), "the link's entity-added callback added the action");
                highest_uid = highest_uid.max(r.world.entities.bodies[b].uid);
            }
        }
        for (unit, _, handles) in &built {
            r.game.remove_unit(&mut r.world, *unit).unwrap_or_else(|e| panic!("{e}"));
            assert!(handles.iter().all(|&b| r.world.entities.bodies.get(b).is_none() && r.game.links.get(b).is_none()));
        }
        assert_eq!(r.game.buoyancy_actions(), 0);
        assert!(r.world.inactive_islands().is_empty() && r.world.active_islands().is_empty());
        assert!(r.game.unit_transforms(&r.world).is_empty());
        let again = put_in(&mut r, &mut counter);
        assert_eq!(again.len(), built.len());
        assert_eq!(r.game.buoyancy_actions(), bodies);
        for (_, guid, handles) in &again {
            for &b in handles {
                assert!(r.world.entities.bodies[b].in_world() && r.world.entities.bodies[b].uid > highest_uid);
                assert_eq!(r.game.buoyancy_of(b).expect("the body's action").action.counter, *guid);
            }
        }
    }

    /// A bare-hull boat (template `0x80006A1D`, model `0xECEFD1CD`: its body's root is one
    /// `hkpConvexVerticesShape` on layer 8) set on the level's water at the opening boat's captured
    /// place, over the captured cell, left alone for ten seconds of frames, the water clock running: it
    /// floats (its vertical speed over the last two seconds under the fastest the surface's own waves
    /// rise, and it within 2 m of the surface it was set on), its listener counts no
    /// contact point, and its pair with the cell is the shape-vs-list agent #8 with the boat as A (the
    /// boat added after the cell: (new, other)). No retail gate: no capture holds this boat.
    #[test]
    fn a_bare_hull_boat_floats_on_the_level_water() {
        const TEMPLATE: u32 = 0x8000_6A1D;
        const MODEL: u32 = 0xECEF_D1CD;
        let mut w = open_vz_wad();
        let (mut r, _, mut water) = scene(&mut w);
        let templates = crate::worldutil::TemplateRecords::load(&mut crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap()).unwrap_or_else(|e| panic!("{e}"));
        let m = unit(&mut w, MODEL);
        let (p, q) = captured_at();
        let mut counter = 182;
        let built = boat(templates.boats[&TEMPLATE], &m, entity_matrix(p.to_array(), q.to_array()), m.enable_bits(&m.intact), groups(None, &mut counter), &mut None, &[]).unwrap_or_else(|e| panic!("{e}"));
        assert!(matches!(built.1.shape, RootShape::Convex(_)), "a bare hull");
        let surface = water.water_surface_height(p.x, p.z).expect("water at the captured place");
        let (e, body, _) = r.boat(built, (Vec3::new(p.x, surface, p.z), q));
        // The fastest the surface itself rises or falls: the sum of amplitude × phase speed over the
        // wave records the waterline query adds (the first, then each whose amplitude is over 0.05).
        let records = &water.waterline().waves.records;
        let applied = 1 + records[1..].iter().take_while(|w| w.amplitude > 0.05).count();
        let rise: f32 = records[..applied].iter().map(|w| (w.amplitude * w.omega).abs()).sum();
        let mut fastest = 0.0f32;
        for n in 0..600 {
            r.frame(&mut water);
            assert_eq!(r.contact_points(e), 0, "step {n}");
            if n >= 480 {
                fastest = fastest.max(r.world.motion(body).linear_velocity().y.abs());
            }
        }
        let at = r.at(e);
        println!("bare hull 0x{MODEL:08X}: at {:?}, the water at {surface}; fastest vertical speed over the last two seconds {fastest}, the surface's fastest {rise} ({applied} wave records)", at.0);
        assert!(fastest < rise, "vertical speed {fastest} against the surface's fastest {rise}");
        assert!((at.0.y - surface).abs() < 2.0, "at {} against the water at {surface}", at.0.y);
        let entries = r.entries(body);
        assert_eq!(entries.len(), 1, "the cell overlaps the boat");
        assert_eq!(entries[0].0, body);
        assert_eq!(r.world.entry_kind(entries[0].0, entries[0].1), (2, mercs2_physics::hkp::dispatch::AGENT_SHAPE_LIST));
    }

    /// The opening boat at full throttle from its captured place, turned and steered toward the nearest fixed body
    /// of the opening area ([`opening_area_units`], every unit the interim check admits in the world)
    /// that is not terrain and whose box spans the water's surface at its centre and rises 5 m over it
    /// (a lower rock, 0xA143D0EE, the hull rides over): it reaches it and is
    /// stopped by contact points (the target's manager holds points at some step, the boat loses most
    /// of the speed it had, and its centre never passes the target's far face along the heading).
    /// Prints what it hit. No retail gate: no capture holds a boat against a prop.
    #[test]
    fn the_opening_boat_rammed_into_the_nearest_prop_is_stopped_by_contact() {
        use mercs2_physics::hkp::shape::motion_transform;
        // How far the target's box rises over the water: the hull stands 2.23 m over its origin.
        const TALLER_THAN_THE_HULL: f32 = 5.0;
        let mut w = open_vz_wad();
        let mut water = level_water();
        let start = captured_at().0;
        let units = opening_area_units(&mut w);
        let mut r = Rig::default();
        let mut counter = 0;
        let mut best: Option<(f32, u64, usize, u32, &str)> = None;
        for (i, (hash, kind, owner, m, pos, quat)) in units.iter().enumerate() {
            let FixedUnit::Bodies { bodies, .. } = fixed_unit(m, owner, placed_entity_matrix(*pos, *quat), m.enable_bits(&m.intact), groups(None, &mut counter), &[]).unwrap_or_else(|e| panic!("{e}")) else { continue };
            if owner.owner_vtable != TERRAIN_OWNER {
                for (j, b) in bodies.iter().enumerate() {
                    let a = b.shape.get_aabb(&motion_transform(&b.body.motion), 0.0);
                    let c = Vec3::new((a.min[0] + a.max[0]) * 0.5, 0.0, (a.min[2] + a.max[2]) * 0.5);
                    let Some(s) = water.water_surface_height(c.x, c.z) else { continue };
                    let d = Vec2::new(c.x - start.x, c.z - start.z).length();
                    if a.min[1] < s && s + TALLER_THAN_THE_HULL < a.max[1] && best.as_ref().is_none_or(|x| d < x.0) {
                        best = Some((d, i as u64, j, *hash, kind));
                    }
                }
            }
            let at = (Vec3::from(*pos), Quat::from_array(*quat));
            if owner.owner_vtable == TERRAIN_OWNER {
                r.terrain(i as u64, bodies, at);
            } else {
                r.unit(i as u64, bodies, at);
            }
        }
        let (distance, unit, index, hash, kind) = best.expect("a fixed body across the water near the opening boat");
        let id = r.game.unit_bodies(unit).expect("the target's unit is in the world")[index];
        let target = r.world.narrowphase.body(id);
        let (target_type, target_info) = (target.shape.shape_type(), target.collision_filter_info);
        let ta = target.shape.get_aabb(&motion_transform(r.world.motion(id)), 0.0);
        let centre = Vec3::new((ta.min[0] + ta.max[0]) * 0.5, start.y, (ta.min[2] + ta.max[2]) * 0.5);
        let heading = (centre - start).with_y(0.0).normalize();
        let far = [ta.min[0], ta.max[0]].iter().flat_map(|&x| [ta.min[2], ta.max[2]].map(|z| Vec3::new(x, 0.0, z))).map(|c| (c - start.with_y(0.0)).dot(heading)).fold(f32::MIN, f32::max);
        let children: Vec<(u8, u32)> = match &target.shape {
            RootShape::List(l) => l.children.iter().map(|c| (c.shape.shape_type(), c.collision_filter_info)).collect(),
            RootShape::Convex(_) => Vec::new(),
        };
        println!("target: {kind} 0x{hash:08X} unit {unit} body {index}, {distance} m away, root type {target_type} info 0x{target_info:08X}, children (type, info) {children:X?}, box {:?}..{:?}", ta.min, ta.max);
        let (e, boat_body, _) = r.boat(speed_boat(&mut w), (start, Quat::from_rotation_y(heading.x.atan2(heading.z))));
        r.drive(e, BoatInput { throttle: 1.0, ..BoatInput::default() });
        let (mut fastest, mut touched, mut hit) = (0.0f32, 0usize, None);
        let (mut last_speed, mut before, mut slowest_after) = (0.0f32, 0.0f32, f32::MAX);
        let mut at = r.at(e);
        for n in 0..(40.0 / STEP) as usize {
            // The helm holds the bow on the target: on the level's waves a boat left alone does not
            // keep its heading over the 180 m.
            let (bow, to) = ((at.1 * Vec3::Z).with_y(0.0).normalize(), (centre - at.0).with_y(0.0).normalize());
            r.drive(e, BoatInput { throttle: 1.0, turn: (4.0 * (bow.z * to.x - bow.x * to.z)).clamp(-1.0, 1.0), ..BoatInput::default() });
            r.frame(&mut water);
            at = r.at(e);
            let speed = r.world.motion(boat_body).linear_velocity().length();
            fastest = fastest.max(speed);
            if hit.as_ref().is_some_and(|(k, _, _): &(usize, _, _)| n < k + (2.0 / STEP) as usize) {
                slowest_after = slowest_after.min(speed);
            }
            let entries = r.entries(boat_body);
            let met = entries.iter().any(|&(x, y)| x == id || y == id);
            let entry = met.then(|| (r.world.entry_kind(boat_body, id), entries.clone()));
            assert!((at.0 - start).with_y(0.0).dot(heading) < far, "step {n}: the boat at {:?} is past the target's far face; hit {hit:?}, at most {touched} points, the target's entry {entry:?}", at.0);
            if met {
                let m = r.world.entry_manager(boat_body, id);
                let points = r.world.entities.managers[m].atom.num_contact_points() as usize;
                if points > 0 && hit.is_none() {
                    hit = Some((n, r.world.entry_kind(boat_body, id), entries));
                    before = last_speed;
                }
                touched = touched.max(points);
            }
            last_speed = speed;
        }
        let speed = r.world.motion(boat_body).linear_velocity().length();
        println!("hit {hit:?}: at most {touched} points; fastest {fastest} m/s, {before} m/s before the hit, at least {slowest_after} m/s in the 2 s after, last {speed} m/s, at {:?}", at.0);
        assert!(touched > 0, "the target's manager never held a point");
        assert!(slowest_after < 0.5 * before, "the boat kept its speed: {slowest_after} of {before} m/s");
    }

    /// The entry types the c3 blocks of the retail `vz.wad` hold, sorted, with their entry counts:
    /// animation, facefxactor, model, scrub, terrainmesh, sequencetable, texture and scaleformgfx
    /// (`mercs2_formats::types`), each an asset.
    const C3_CELL_ENTRY_TYPES: [(u32, usize); 8] = [
        (0x1816_6555, 13),
        (0x1CF6_49BB, 3),
        (0x5B72_4250, 3877),
        (0x600B_904E, 1026),
        (0x7C56_9307, 400),
        (0xACCE_47F2, 1),
        (0xF011_157A, 31126),
        (0xFE0E_8320, 4),
    ];

    /// The c3 models of the retail `vz.wad` that no placed entity and no worldentity template names
    /// as its model, sorted. Outside the c3 blocks only the resident block (3185) and `pmc_interior`
    /// (3490, a FaceFX actor of the same name) hold any of their hashes, and only `0xC16D6907`
    /// (`mercs2_probe find-ref`). Names from `docs/data/aset_export.csv`, each equal to its hash
    /// under `pandemic_hash_m2`: `0x0B76A8FC` oc_veh_helicopter_wz10, `0x0D4FA498`
    /// global_weapon_c4water, `0x186EE929` global_weapon_qbzlmg, `0x374AA73F` global_weapon_anm14,
    /// `0x42740E1B` global_veh_winch_magnet, `0x4985FF3E` al_hum_pilot, `0x540D1A15`
    /// global_default_soundsphere, `0x62661F6C` global_weapon_emplaced_tow, `0x6599888D`
    /// oc_hum_mercenary_a, `0x7655C427` global_weapon_xm84, `0x945C0657` global_cable_telephonecable01,
    /// `0xBDA63F13` oc_hum_executive, `0xC16D6907` pmc_hum_eva, `0xE9887E92` oc_hum_mercenaryheavy_a,
    /// `0xF5CEDCD6` oc_hum_mercenaryelite_a, `0xF668FF7A` al_hum_officer_a; the other six have no
    /// name in the export.
    const C3_UNNAMED_MODELS: [u32; 22] = [
        0x07B9_82D6, 0x0B76_A8FC, 0x0D4F_A498, 0x181A_318F, 0x186E_E929, 0x2664_B8A5, 0x374A_A73F, 0x4274_0E1B, 0x4985_FF3E, 0x540D_1A15, 0x54BC_61A2,
        0x6266_1F6C, 0x6599_888D, 0x7655_C427, 0x8F6B_0AFC, 0x945C_0657, 0xBDA6_3F13, 0xC16D_6907, 0xE988_7E92, 0xF5CE_DCD6, 0xF668_FF7A, 0xFFB1_CE7A,
    ];

    /// CreatePhysics's mass-0 refusal follows the first LINK's body: a base-layer dynamic prop whose first
    /// enabled root builds a fixed body and a later root a moving one, with a _PropPhysics Mass of 0, is
    /// built as it is (the first link is the fixed body); with that later root's hash made one of body
    /// construction's front hashes (`0x41AAD8`), its moving body is the first link and the unit is refused
    /// naming its node.
    #[test]
    fn the_mass_zero_refusal_follows_the_first_link() {
        let mut w = open_vz_wad();
        let props = area_props(&mut w, Vec3::ZERO, f32::INFINITY);
        let mut found = None;
        for (key, model, u, physics, _, _) in &props {
            let Some(row) = physics.prop else { continue };
            let record = prop_record(&row).unwrap_or_else(|e| panic!("{e}"));
            let mut counter = 0;
            let (built, _) = build_bodies(&u.physics, &build_args(&record, IDENTITY_MATRIX, u.enable_bits(&u.intact)).unwrap_or_else(|e| panic!("{e}")), groups(None, &mut counter)).unwrap_or_else(|e| panic!("prop 0x{key:08X} model 0x{model:08X}: {e}"));
            let nodes = &u.physics.records.nodes;
            let enabled: Vec<usize> = u.physics.records.roots().into_iter().filter(|&r| u.enable_bits(&u.intact).test(nodes, r).unwrap_or_else(|e| panic!("{e}"))).collect();
            if built.len() < 2 || built.len() != enabled.len() || !built[0].body.is_fixed() {
                continue;
            }
            if let Some(j) = (1..built.len()).find(|&j| !built[j].body.is_fixed()) {
                found = Some((*key, *model, u.physics.clone(), u.intact.clone(), u.hier.clone(), *physics, row, enabled[j], built[j].node));
                break;
            }
        }
        let (key, model, physics, intact, hier, entity, row, root, node) = found.expect("a base-layer dynamic prop whose first link is fixed and a later one moves");
        println!("[mass-zero] prop 0x{key:08X} model 0x{model:08X}: root {root} (node {node}) builds the later moving body");
        let massless = crate::worldutil::EntityPhysics { prop: Some(mercs2_formats::physics_components::PropPhysics { mass: 0.0, ..row }), ..entity };
        let unit = UnitModel { physics, intact, hier };
        let mut counter = 0;
        let as_is = prop_unit(&unit, key, &massless, IDENTITY_MATRIX, unit.enable_bits(&unit.intact), groups(None, &mut counter), &[]).unwrap_or_else(|e| panic!("{e}"));
        assert!(!matches!(&as_is, PropUnit::Interim(r) if r.contains("Mass is 0")), "the first link is the fixed body: no mass-0 refusal");
        let mut front = UnitModel { physics: unit.physics.clone(), intact: unit.intact.clone(), hier: unit.hier.clone() };
        front.physics.records.nodes[root].hash = 0x255E_AB53;
        let mut counter = 0;
        match prop_unit(&front, key, &massless, IDENTITY_MATRIX, front.enable_bits(&front.intact), groups(None, &mut counter), &[]).unwrap_or_else(|e| panic!("{e}")) {
            PropUnit::Interim(r) => assert!(r.starts_with(&format!("node {node}: the _PropPhysics Mass is 0 on the first link's body")), "{r}"),
            PropUnit::Built(_) => panic!("the moving body is the first link with Mass 0: refused"),
        }
    }

    /// How many bodies `model` builds under `record`, intact and at the identity, and whether they come
    /// out of [`build_bodies`] (in the owner's link order) in another order than their roots'.
    fn links_reordered(model: &UnitModel, record: &ClassRecord) -> Result<(usize, bool), String> {
        let mut counter = 0;
        let (built, _) = build_bodies(&model.physics, &build_args(record, IDENTITY_MATRIX, model.enable_bits(&model.intact))?, groups(None, &mut counter))?;
        let roots = model.physics.records.roots();
        let at = |n: usize| roots.iter().position(|&r| r == n);
        Ok((built.len(), built.windows(2).any(|w| at(w[0].node) > at(w[1].node))))
    }

    /// Every model a placement block of the archive (blocks `0..=MAX_PLACEMENT_BLOCK`: `layers_static`,
    /// the `vz_state_*` and mission layers) places as a Prop or a terrain tile decodes and either builds
    /// its fixed bodies or is refused by the interim check: none is an error that would stop the
    /// streamer. Prints the distinct models by outcome; asserts what the c3 blocks hold and which of
    /// their models the placements and templates name.
    #[test]
    fn every_placed_model_builds_or_is_refused_by_the_interim_check() {
        let mut w = open_vz_wad();
        let path = vz_wad_path();
        let templates = crate::worldutil::TemplateRecords::load(&mut crate::asset::AssetSource::open(&path, &[]).unwrap()).unwrap_or_else(|e| panic!("{e}"));
        let mut catalog = crate::worldutil::PlacedCatalog::default();
        for b in 0..=crate::worldutil::MAX_PLACEMENT_BLOCK {
            let dec = crate::wad::decompress_block_index(&mut w, b).unwrap_or_else(|e| panic!("block {b}: {e}"));
            catalog.add_block(&dec, &templates).unwrap_or_else(|e| panic!("block {b}: {e}"));
        }
        let mut models: std::collections::BTreeMap<(u32, &str), Result<Option<UnitModel>, String>> = Default::default();
        let mut placed: std::collections::BTreeMap<(u32, &str), usize> = Default::default();
        let mut c3_entry_types: std::collections::BTreeMap<u32, usize> = Default::default();
        let mut c3_models: std::collections::BTreeSet<u32> = Default::default();
        let mut components: std::collections::BTreeMap<Vec<&str>, usize> = Default::default();
        let mut prop_entities: Vec<(u32, u32, crate::worldutil::EntityPhysics)> = Vec::new();
        let mut out: std::collections::BTreeMap<String, (std::collections::BTreeSet<u32>, usize)> = Default::default();
        for o in catalog.iter() {
            if let Some(tm) = o.terrain_mesh {
                models.entry((tm, "terrain tile")).or_insert_with(|| crate::wad::extract_container_typed(&mut w, tm, crate::worldutil::TERRAINMESH_TYPE_HASH).and_then(|c| UnitModel::from_container(&c)));
                *placed.entry((tm, "terrain tile")).or_default() += 1;
            } else if let (Some(model), crate::spawn::Archetype::Prop) = (o.model, o.archetype) {
                *components.entry(o.physics.owner_classes()).or_default() += 1;
                let kind = match placed_owner(&o.physics) {
                    PlacedOwner::Static => "prop",
                    PlacedOwner::Prop => "dynamic prop",
                    PlacedOwner::Out(_) => "prop of an owner class that is not built",
                };
                let m = models.entry((model, kind)).or_insert_with(|| crate::wad::extract_container(&mut w, model).and_then(|c| UnitModel::from_container(&c)));
                *placed.entry((model, kind)).or_default() += 1;
                if matches!(m, Ok(Some(_))) {
                    match placed_owner(&o.physics) {
                        PlacedOwner::Static => {}
                        PlacedOwner::Prop => prop_entities.push((o.key, model, o.physics)),
                        PlacedOwner::Out(reason) => {
                            let e = out.entry(reason).or_default();
                            e.0.insert(model);
                            e.1 += 1;
                        }
                    }
                }
            }
        }
        for (classes, n) in &components {
            println!("[census-components] {n} placed prop entities with a model carry the physics components {classes:?}");
        }
        for (reason, (models, n)) in &out {
            println!("[census-out] {} models with a PHY2, {n} placed instances: {reason}", models.len());
        }
        // Each dynamic prop entity through its owner's build; the outcomes by cause.
        let mut prop_outcomes: std::collections::BTreeMap<String, (std::collections::BTreeSet<u32>, usize)> = Default::default();
        let mut prop_errors = Vec::new();
        let mut moving_kinds: std::collections::BTreeMap<(&str, u8, u32), std::collections::BTreeSet<u32>> = Default::default();
        let mut cache: std::collections::HashMap<(u32, String), Result<String, String>> = Default::default();
        let (mut links_moved, mut multi_link): (std::collections::BTreeSet<(u32, &str)>, std::collections::BTreeSet<(u32, &str)>) = Default::default();
        for (key, model, physics) in &prop_entities {
            let Ok(Some(u)) = &models[&(*model, "dynamic prop")] else { unreachable!("only models with a PHY2 are listed") };
            let outcome = cache.entry((*model, format!("{physics:?}"))).or_insert_with(|| {
                let mut counter = 0;
                Ok(match prop_unit(u, *key, physics, IDENTITY_MATRIX, u.enable_bits(&u.intact), groups(None, &mut counter), &[])? {
                    PropUnit::Built(b) => {
                        let (n, moved) = links_reordered(u, &prop_record(&physics.prop.expect("a built dynamic prop has its _PropPhysics row"))?)?;
                        if n > 1 {
                            multi_link.insert((*model, "dynamic prop"));
                        }
                        if moved {
                            links_moved.insert((*model, "dynamic prop"));
                        }
                        for body in &b.bodies {
                            moving_kinds.entry(("root", body.shape.shape_type(), body.collision_filter_info & 31)).or_default().insert(*model);
                            if let RootShape::List(l) = &body.shape {
                                for c in &l.children {
                                    moving_kinds.entry(("child", c.shape.shape_type(), c.collision_filter_info & 31)).or_default().insert(*model);
                                }
                            }
                        }
                        let moving = b.bodies.iter().filter(|x| !x.body.is_fixed()).count();
                        let moves = match moving {
                            0 => "none with a body that moves".to_string(),
                            1 => "one with a body that moves".to_string(),
                            n => format!("{n} bodies that move, the first link's places the entity"),
                        };
                        format!("built: {moves}, wake on add {}", b.wake_on_add)
                    }
                    PropUnit::Interim(r) => r.split_once(": ").map_or(r.clone(), |(head, c)| if head.starts_with("node ") { c.to_string() } else { r.clone() }),
                })
            });
            match outcome {
                Ok(o) => {
                    let e = prop_outcomes.entry(o.clone()).or_default();
                    e.0.insert(*model);
                    e.1 += 1;
                }
                Err(e) => prop_errors.push(format!("dynamic prop 0x{key:08X} of model 0x{model:08X}: {e}")),
            }
        }
        for (o, (m, n)) in &prop_outcomes {
            println!("[census-props] {} models, {n} placed instances: {o}", m.len());
        }
        assert!(prop_errors.is_empty(), "{} dynamic props stop the streamer:\n{}", prop_errors.len(), prop_errors.join("\n"));
        // Every kind a built prop body holds is one the props' interim check tests against.
        let moving = world_moving_sides();
        for ((what, t, l), models) in &moving_kinds {
            println!("[moving-kinds] {what} type {t} layer {l}: {} models", models.len());
            let covered = match *what {
                "root" => moving.iter().any(|s| (s.ty, s.info) == (*t, *l)),
                _ => moving.iter().any(|s| s.children.contains(&(*t, *l))),
            };
            assert!(covered, "built prop bodies hold the kind {what} type {t} layer {l}, which world_moving_sides does not test");
        }
        assert!(prop_outcomes.iter().any(|(o, _)| o.starts_with("built: one")), "no dynamic prop of the archive is built with a body that moves");
        // Every c3 block's entries, and which of its models a placed entity names. Retail requests a block
        // for an asset's rung (`FUN_00875760`) and installs each entry as a named resource
        // (`FUN_00875D80`); a block is no entity, so its models are drawn and collided only as the
        // models of the entities that name them, which the loop above builds.
        let n_blocks = crate::wad::block_paths(&w).len() as u16;
        for b in 0..n_blocks {
            if crate::worldutil::c3_cell_id_from_path(&crate::wad::block_paths(&w)[b as usize]).is_none() {
                continue;
            }
            let dec = crate::wad::decompress_block_index(&mut w, b).unwrap_or_else(|e| panic!("block {b}: {e}"));
            for e in mercs2_formats::ucfx::parse_block_entry_table(&dec).1 {
                *c3_entry_types.entry(e.type_hash).or_default() += 1;
                if e.type_hash == crate::wad::MODEL_TYPE_HASH {
                    c3_models.insert(e.name_hash);
                }
            }
        }
        for (t, n) in &c3_entry_types {
            println!("[census-c3] {n} entries of type 0x{t:08X} in the c3 blocks");
        }
        let named: std::collections::BTreeSet<u32> = catalog.iter().filter_map(|o| o.model.filter(|m| c3_models.contains(m))).collect();
        let naming = catalog.iter().filter(|o| o.model.is_some_and(|m| c3_models.contains(&m))).count();
        println!("[census-c3] {} models in the c3 blocks; {naming} placed entities name {} of them as their model", c3_models.len(), named.len());
        // The c3 models a placed Prop names went through the loop above with that entity's owner.
        let as_props: std::collections::BTreeSet<u32> = catalog.iter().filter(|o| o.archetype == crate::spawn::Archetype::Prop).filter_map(|o| o.model.filter(|m| c3_models.contains(m))).collect();
        let by_template: std::collections::BTreeSet<u32> = templates.models.values().copied().filter(|m| c3_models.contains(m) && !named.contains(m)).collect();
        let unnamed: Vec<u32> = c3_models.iter().copied().filter(|m| !named.contains(m) && !by_template.contains(m)).collect();
        println!("[census-c3] {} of them the model of a placed Prop; {} named only by a worldentity template; {} named by neither: {unnamed:08X?}", as_props.len(), by_template.len(), unnamed.len());
        // A c3 block holds assets only: no entry is a layer or worldentity container.
        assert_eq!(c3_entry_types.iter().map(|(&t, &n)| (t, n)).collect::<Vec<_>>(), C3_CELL_ENTRY_TYPES, "the c3 blocks' entries by type");
        assert_eq!((c3_models.len(), named.len(), naming), (2693, 2458, 76401), "c3 models; those placed entities name; the entities naming them");
        assert_eq!((as_props.len(), by_template.len()), (2346, 213), "c3 models a placed Prop names; those named only by a template");
        assert_eq!(unnamed, C3_UNNAMED_MODELS, "c3 models no placed entity and no template names");
        let mut errors = Vec::new();
        let mut outcomes: std::collections::BTreeMap<String, (usize, usize)> = Default::default();
        let mut kinds: std::collections::BTreeMap<(&str, u8, u32), std::collections::BTreeSet<u32>> = Default::default();
        for ((hash, kind), m) in &models {
            if *kind == "dynamic prop" || *kind == "prop of an owner class that is not built" {
                if let Err(e) = m {
                    errors.push(format!("{kind} 0x{hash:08X}: {e}"));
                }
                continue;
            }
            let owner = if *kind == "terrain tile" { TERRAIN_OWNER } else { STATIC_OWNER };
            let outcome = match m {
                Err(e) => {
                    errors.push(format!("{kind} 0x{hash:08X}: {e}"));
                    continue;
                }
                Ok(None) => format!("{kind}: no PHY2"),
                Ok(Some(u)) => {
                    let mut counter = 0;
                    match fixed_unit(u, class_record(owner).unwrap_or_else(|e| panic!("{e}")), IDENTITY_MATRIX, u.enable_bits(&u.intact), groups(None, &mut counter), &[]) {
                        Err(e) => {
                            errors.push(format!("{kind} 0x{hash:08X}: {e}"));
                            continue;
                        }
                        Ok(FixedUnit::Bodies { bodies, .. }) => {
                            let (n, moved) = links_reordered(u, class_record(owner).unwrap_or_else(|e| panic!("{e}"))).unwrap_or_else(|e| panic!("{kind} 0x{hash:08X}: {e}"));
                            if n > 1 {
                                multi_link.insert((*hash, *kind));
                            }
                            if moved {
                                links_moved.insert((*hash, *kind));
                            }
                            for b in &bodies {
                                kinds.entry(("root", b.shape.shape_type(), b.collision_filter_info & 31)).or_default().insert(*hash);
                                if let RootShape::List(l) = &b.shape {
                                    for c in &l.children {
                                        kinds.entry(("child", c.shape.shape_type(), c.collision_filter_info & 31)).or_default().insert(*hash);
                                    }
                                }
                            }
                            format!("{kind}: built ({} with bodies)", if bodies.is_empty() { "none" } else { "some" })
                        }
                        Ok(FixedUnit::Interim(r)) => format!("{kind}: {}", r.split_once(": ").map_or(r.clone(), |(_, c)| c.to_string())),
                    }
                }
            };
            let e = outcomes.entry(outcome).or_default();
            e.0 += 1;
            e.1 += placed[&(*hash, *kind)];
        }
        for (o, (n, i)) in &outcomes {
            println!("[census-all] {n} models, {i} placed instances: {o}");
        }
        let moved_instances: usize = links_moved.iter().map(|k| placed[k]).sum();
        let multi_instances: usize = multi_link.iter().map(|k| placed[k]).sum();
        println!("[census-links] {} built models ({multi_instances} placed instances) build two or more bodies; the front rule (0x41AAD8) puts the links of {} of them ({moved_instances} placed instances) in another order than their roots': {links_moved:?}", multi_link.len(), links_moved.len());
        // The five captures agree: each multi-link owner's list is its roots in order (463 owners).
        // 315 models: four of them (0x69D31E85, 0x7ACB426D, 0xD08BF094, 0xD54893D3; 121 placed
        // instances) build since the static record's slot +0x0C (6, 0x417A9D) is read; nine static
        // models with a body that moves (0x0077334E, 0x1A74D3EE, 0x1F746ABF, 0x274DBD01, 0x4594D8DA,
        // 0x6B3A45A6, 0x78C1A4E0, 0xC6E266D0, 0xFA821B70; 28) since the static build slot 0x435E30
        // is read; five dynamic props with two to four bodies that move (117) since the first link's
        // body places the entity (0x42FE80).
        assert_eq!((multi_link.len(), multi_instances, links_moved.len()), (315, 5923, 0), "built models with several bodies, their placed instances, those the front rule reorders");
        assert!(errors.is_empty(), "{} models stop the streamer:\n{}", errors.len(), errors.join("\n"));
        // Every kind a built fixed body holds is one the boats' interim check tests against.
        let sides = world_fixed_sides();
        let mut missing = Vec::new();
        for ((what, t, l), models) in &kinds {
            println!("[fixed-kinds] {what} type {t} layer {l}: {} models", models.len());
            let covered = match *what {
                "root" => sides.iter().any(|s| (s.ty, s.info) == (*t, *l)),
                _ => sides.iter().any(|s| s.children.contains(&(*t, *l))),
            };
            if !covered {
                missing.push(format!("{what} type {t} layer {l}"));
            }
        }
        assert!(missing.is_empty(), "built fixed bodies hold kinds world_fixed_sides does not test: {missing:?}");
    }

    /// The highest point of `model`'s terrain at `tile`, 10 m or more inside the tile's edges, whose
    /// ground is level within 18° over a disc of the boat's length (every triangle whose centroid is
    /// within 7 m) and whose water, if any, is more than 2 m under it.
    fn dry_flat_spot(model: &UnitModel, tile: &mercs2_formats::placement::TerrainTile, water: &crate::water_sim::WaterWorld) -> Option<Vec3> {
        const REACH: f32 = 7.0;
        let mopp = model.physics.shapes.iter().find_map(|s| if let BodyShape::Mopp(m) = s { Some(m) } else { None })?;
        let at = Vec3::from(tile.pos);
        let tris: Vec<(Vec3, f32)> = mopp
            .mesh
            .triangles()
            .map(|(_, t)| {
                let v: Vec<Vec3> = t.iter().map(|p| Vec3::from(*p) + at).collect();
                ((v[0] + v[1] + v[2]) / 3.0, (v[1] - v[0]).cross(v[2] - v[0]).normalize_or_zero().y.abs())
            })
            .collect();
        let mut best: Option<Vec3> = None;
        for &(c, _) in &tris {
            // The whole hull (12.4 m long) over this tile: 10 m clear of its 200 m half extent.
            let inside = (c.x - at.x).abs() < 190.0 && (c.z - at.z).abs() < 190.0;
            if !inside || water.water_surface_height(c.x, c.z).is_some_and(|h| h > c.y - 2.0) || best.is_some_and(|b| b.y >= c.y) {
                continue;
            }
            let near: Vec<&(Vec3, f32)> = tris.iter().filter(|(d, _)| Vec2::new(d.x - c.x, d.z - c.z).length() < REACH).collect();
            if near.len() >= 4 && near.iter().all(|(_, ny)| *ny > 0.95) {
                best = Some(c);
            }
        }
        best
    }

    /// The boat set down over dry terrain (the nearest placed terrain tile to the opening boat that has
    /// a [`dry_flat_spot`]; the captured cell's own highest dry ground is a slope of about 55°, n.y ≈
    /// 0.5, on which the hull would slide back into the water): it comes to rest on the terrain, held by contact points of hull child 11
    /// only (the whole hull, layer 28; the detail hulls and the MOPP child are filtered out against
    /// layer 1), and the actor's contact count is above zero. No retail gate: no capture holds a
    /// beached boat.
    #[test]
    fn the_opening_boat_set_on_dry_terrain_rests_on_hull_11() {
        let mut w = open_vz_wad();
        let mut water = level_water();
        let start = captured_at().0;
        let mut placed = tiles();
        placed.sort_by(|a, b| Vec3::from(a.pos).distance(start).total_cmp(&Vec3::from(b.pos).distance(start)));
        let (tile, model, spot) = placed
            .into_iter()
            .take(16)
            .find_map(|t| {
                let m = tile_model(&mut w, t.terrainmesh_hash);
                dry_flat_spot(&m, &t, &water).map(|s| (t, m, s))
            })
            .expect("a dry flat spot among the 16 tiles nearest the opening boat");
        println!("terrainmesh 0x{:08X} at {:?}: spot {spot:?}", tile.terrainmesh_hash, tile.pos);
        let mut counter = 4;
        let (bodies, _) = tile_bodies(&model, &tile, &mut counter);
        let mut r = Rig::default();
        r.terrain(1, bodies, (Vec3::from(tile.pos), Quat::from_array(tile.quat)));
        let (e, body, _) = r.boat(speed_boat(&mut w), (spot + Vec3::new(0.0, 2.0, 0.0), Quat::IDENTITY));
        for _ in 0..600 {
            r.frame(&mut water);
        }
        let (at, b) = (r.at(e), r.actor(e));
        let entries = r.entries(body);
        assert_eq!(entries.len(), 1);
        let (boat, fixed) = entries[0];
        assert_eq!(boat, body);
        let agents: Vec<(u32, u32, u8)> = r.world.child_entries(boat, fixed).into_iter().filter(|e| e.2 != 0).collect();
        assert_eq!(agents, [(11, 0, 2)], "only hull child 11 gets a convex-vs-MOPP agent");
        assert!(r.contact_points(e) > 0 && b.drive.contacts > 0, "{} points", r.contact_points(e));
        let m = r.world.entry_manager(boat, fixed);
        assert_eq!(r.world.entities.managers[m].atom.num_contact_points() as i32, r.contact_points(e));
        let v = r.world.motion(body).linear_velocity();
        assert!(v.length() < 0.3, "at rest: {v:?}");
        assert!(at.0.y > spot.y && at.0.y < spot.y + 1.5, "on the terrain at {} over the triangle at {}", at.0.y, spot.y);
    }

    /// The small fishing boat (model `0x4D72B2BC`, the four templates of [`SMALL_FISHING_BOATS`]): built
    /// with the boat slot's two-pass flag (`0x4355E9`), its body's root is a list on layer 8 of its three
    /// pass-1 hulls, each on layer 8, and its pass-0 MOPP over a `WpMeshShape16` is the link's second
    /// shape, in no body ([`BuiltBody::link_shape`]). Against a terrain cell's MOPP on layer 1 its pair
    /// is #9 with a convex-vs-MOPP child entry per hull the filter admits. Built by CreatePhysics and
    /// the hull setup ([`boat`]) and set down 2 m over the dry flat spot of
    /// `the_opening_boat_set_on_dry_terrain_rests_on_hull_11`, each template's boat steps ten seconds
    /// without a hard error and comes to rest on the terrain, every one of its contact points on the
    /// pair's manager. Prints where it rests and the entry and point counts.
    ///
    /// No retail gate: no capture holds this boat, so the printed numbers are this port's, not the game's.
    #[test]
    fn the_small_fishing_boat_set_on_dry_terrain_rests_on_its_hulls() {
        let mut w = open_vz_wad();
        let mut water = level_water();
        let start = captured_at().0;
        let mut placed = tiles();
        placed.sort_by(|a, b| Vec3::from(a.pos).distance(start).total_cmp(&Vec3::from(b.pos).distance(start)));
        let (tile, model, spot) = placed
            .into_iter()
            .take(16)
            .find_map(|t| {
                let m = tile_model(&mut w, t.terrainmesh_hash);
                dry_flat_spot(&m, &t, &water).map(|s| (t, m, s))
            })
            .expect("a dry flat spot among the 16 tiles nearest the opening boat");
        println!("terrainmesh 0x{:08X} at {:?}: spot {spot:?}", tile.terrainmesh_hash, tile.pos);
        let templates = crate::worldutil::TemplateRecords::load(&mut crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap()).unwrap_or_else(|e| panic!("{e}"));
        for (template, hash) in SMALL_FISHING_BOATS {
            let mut counter = 4;
            let (bodies, _) = tile_bodies(&model, &tile, &mut counter);
            let cell_radius: Vec<f32> = bodies.iter().map(|b| b.body.motion.object_radius).collect();
            let mut r = Rig::default();
            r.terrain(1, bodies, (Vec3::from(tile.pos), Quat::from_array(tile.quat)));
            let m = unit(&mut w, hash);
            let start = (spot + Vec3::new(0.0, 2.0, 0.0), Quat::IDENTITY);
            let mut counter = 182;
            let (two_pass, _) = create_physics(&m.physics, &build_args(class_record(BOAT_OWNER).unwrap_or_else(|e| panic!("{e}")), IDENTITY_MATRIX, m.enable_bits(&m.intact)).unwrap_or_else(|e| panic!("{e}")), groups(None, &mut counter), templates.boats[&template].mass).unwrap_or_else(|e| panic!("{e}"));
            let link: Vec<(u8, u32)> = match two_pass.first().and_then(|b| b.link_shape.as_ref()) {
                Some(BodyShape::List(l)) => l.children.iter().map(|k| (k.shape.shape_type(), k.collision_filter_info & 31)).collect(),
                other => panic!("template 0x{template:08X}: the link's second shape {other:?}"),
            };
            assert_eq!(link, [(SHAPE_MOPP, 8)], "template 0x{template:08X}: the link's second shape");
            let mut counter = 182;
            let built = boat(templates.boats[&template], &m, entity_matrix(start.0.to_array(), start.1.to_array()), m.enable_bits(&m.intact), groups(None, &mut counter), &mut None, &[]).unwrap_or_else(|e| panic!("template 0x{template:08X}: {e}"));
            let (e, body, _) = r.boat(built, start);
            let c = r.world.narrowphase.body(body);
            let RootShape::List(list) = &c.shape else { panic!("template 0x{template:08X}: the root is not a list") };
            assert_eq!(c.collision_filter_info & 31, 8, "template 0x{template:08X}: the root's layer");
            assert_eq!(list.children.iter().map(|k| (k.shape.shape_type(), k.collision_filter_info & 31)).collect::<Vec<_>>(), [(SHAPE_CONVEX_VERTICES, 8); 3], "template 0x{template:08X}");
            let boat_radius = r.world.motion(body).object_radius;
            for n in 0..600 {
                r.frame(&mut water);
                let at = r.at(e);
                assert!(at.0.y > spot.y - 1.0, "template 0x{template:08X} step {n}: at {} through the terrain at {}", at.0.y, spot.y);
            }
            let (at, b) = (r.at(e), r.actor(e));
            let entries = r.entries(body);
            assert_eq!(entries.len(), 1, "template 0x{template:08X}");
            let (boat_body, fixed) = entries[0];
            assert_eq!(boat_body, body);
            assert_eq!(r.world.entry_kind(boat_body, fixed), (2, AGENT_LIST_LIST));
            let agents: Vec<(u32, u32, u8)> = r.world.child_entries(boat_body, fixed).into_iter().filter(|e| e.2 != 0).collect();
            assert_eq!(agents, [(0, 0, 2), (1, 0, 2), (2, 0, 2)], "template 0x{template:08X}: a hull-vs-MOPP agent for each hull");
            let points = r.contact_points(e);
            let v = r.world.motion(body).linear_velocity();
            println!(
                "template 0x{template:08X} model 0x{hash:08X}: objectRadius {boat_radius} against the cell's {cell_radius:?}; rests at {:?} over the spot at {}, speed {}; child agents {agents:?}, {points} points",
                at.0,
                spot.y,
                v.length(),
            );
            assert_eq!(points, 8, "template 0x{template:08X}: this port's contact points at rest");
            assert!(b.drive.contacts > 0, "template 0x{template:08X}: the actor counts its contacts");
            let manager = r.world.entry_manager(boat_body, fixed);
            assert_eq!(r.world.entities.managers[manager].atom.num_contact_points() as i32, r.contact_points(e));
            assert!(v.length() < 0.3, "template 0x{template:08X} at rest: {v:?}");
            assert!(at.0.y > spot.y && at.0.y < spot.y + 1.5, "template 0x{template:08X}: on the terrain at {} over the triangle at {}", at.0.y, spot.y);
        }
    }

    /// The opening boat through its owner's physics on and off ([`HavokGame::sync_boats`]): added by
    /// the flush after the cell, it takes the next uid, its link adds its action and wakes it, and the
    /// same step's stepBegin makes its island active; dormant, it leaves the world with its action
    /// (`FUN_008D75D0`) and its entity stays where it was; woken again it comes back with the next
    /// uid; and when its entity is gone its body, action and link are released. No retail gate: no
    /// capture holds a boat leaving the world.
    #[test]
    fn a_dormant_boat_leaves_the_world_and_comes_back_with_the_next_uid() {
        use mercs2_vehicle::components::Dormant;
        let mut w = open_vz_wad();
        let (mut r, boat, mut water) = scene(&mut w);
        let (e, body, action) = r.boat(boat, captured_at());
        assert_eq!(r.game.queued().last(), Some(&body));
        // The boat owner of the capture: kind 10, key the boat entity's guid.
        assert_eq!(r.game.links.get(body).map(|l| l.owner), Some(LinkOwner { guid: super::rig::OPENING_BOAT_GUID, type_id: 10, flag_15: false, uncrushable: Some(false) }));
        r.frame(&mut water);
        let present = |r: &Rig| (r.world.entities.bodies[body].in_world(), r.world.broadphase().contains(mercs2_physics::hkp::broadphase::BroadphaseHandle::Entity(body)), r.world.action(action).in_world(), r.game.links.get(body).is_some_and(|l| l.physics_on));
        assert_eq!(present(&r), (true, true, true, true));
        assert_eq!(r.world.entities.bodies[body].uid, 1, "the cell's body took uid 0");
        assert_eq!(r.world.active_islands(), [r.island_of(body)]);

        r.ecs.insert_one(e, Dormant).unwrap();
        r.frame(&mut water);
        assert_eq!(present(&r), (false, false, false, false));
        assert!(r.world.active_islands().is_empty() && r.world.inactive_islands().is_empty());
        let stood = r.at(e);
        r.frame(&mut water);
        assert_eq!(r.at(e), stood);

        r.ecs.remove_one::<Dormant>(e).unwrap();
        r.frame(&mut water);
        assert_eq!(present(&r), (true, true, true, true));
        assert_eq!(r.world.entities.bodies[body].uid, 2);
        assert_eq!(r.world.active_islands(), [r.island_of(body)]);

        r.ecs.despawn(e).unwrap();
        r.frame(&mut water);
        assert!(r.world.entities.bodies.get(body).is_none() && r.game.boat(e).is_none() && r.game.links.get(body).is_none());
        assert!(r.world.active_islands().is_empty());
    }

    /// The opening boat driven at a sleeping body: a block of 500 kg stands asleep on a fixed slab
    /// 3 m under the water, across the hull's path (on layer 13, which the filter admits against the
    /// whole-hull child's layer 28 only, as it does the terrain's layer 1). Until the boat reaches it
    /// the block is not stepped. The step whose broadphase update overlaps the two defers their pair
    /// (`0x8F70C9`), and its finish merges the block's island with the boat's, which wakes the block
    /// (`0x8F7D2F`, `0x6B1D80`); the boat then pushes it. Reversed away, the boat's entry with the
    /// block ends, the island splits, and the block goes to sleep on the slab by its own counters
    /// while the floating boat stays awake; the block's unit follows its body. No retail gate: no
    /// capture holds a boat against a moving body.
    #[test]
    fn the_opening_boat_wakes_the_sleeping_body_it_rams() {
        use super::rig::{block, fixed_block};
        let mut w = open_vz_wad();
        let (mut r, boat, mut water) = scene(&mut w);
        let (start, turn) = captured_at();
        let surface = water.water_surface_height(start.x, start.z).expect("water at the captured place");
        let heading = (turn * Vec3::Z).with_y(0.0).normalize();
        let (centre, top) = (start + heading * 25.0, surface - 3.0);
        r.unit(2, vec![fixed_block(Vec3::new(centre.x - 40.0, top - 1.0, centre.z - 40.0), Vec3::new(centre.x + 40.0, top, centre.z + 40.0))], (Vec3::ZERO, Quat::IDENTITY));
        let stands = Vec3::new(centre.x, top + 1.52, centre.z);
        let mut sleeper = block(stands, Quat::IDENTITY, Vec3::new(1.0, 1.5, 1.0), 500.0, Vec3::ZERO, Vec3::ZERO);
        sleeper.collision_filter_info = 13;
        let filter = opening_level_filter();
        assert!(filter.is_collision_enabled(13, 0x00B7_001C) && !filter.is_collision_enabled(13, 0x00B7_001D) && filter.is_collision_enabled(13, 0));
        let block_body = r.unit(3, vec![sleeper], (stands, Quat::IDENTITY))[0];
        let (e, body, _) = r.boat(boat, (start, turn));
        r.drive(e, BoatInput { throttle: 1.0, ..BoatInput::default() });
        let (mut merged_at, mut parted_at, mut slept_at, mut pushed) = (None, None, None, 0.0f32);
        for n in 0..(90.0 / STEP) as usize {
            r.frame(&mut water);
            let together = r.island_of(block_body) == r.island_of(body);
            let moved = (Vec3::from_slice(&r.world.motion(block_body).translation[..3]) - stands).dot(heading);
            match (merged_at, parted_at) {
                (None, _) if together => {
                    merged_at = Some(n);
                    assert!(r.world.island(r.island_of(body)).is_active());
                    assert_eq!(moved, 0.0, "the block has not moved before the merge");
                    r.drive(e, BoatInput { brake: 1.0, ..BoatInput::default() });
                }
                (None, _) => {
                    assert_eq!(moved, 0.0, "step {n}: a sleeping body is not stepped");
                    assert!(!r.world.island(r.island_of(block_body)).is_active(), "step {n}");
                }
                (Some(_), None) if !together => {
                    parted_at = Some(n);
                    r.drive(e, BoatInput::default());
                }
                _ => {}
            }
            pushed = pushed.max(moved);
            if parted_at.is_some() && !together && !r.world.island(r.island_of(block_body)).is_active() {
                slept_at = Some(n);
                break;
            }
        }
        println!("merged at step {merged_at:?}, parted at {parted_at:?}, the block asleep at {slept_at:?}, pushed {pushed} m; the boat at {:?}", r.at(e).0);
        assert!(merged_at.is_some(), "the boat never reached the block");
        assert!(pushed > 0.05, "the block was pushed {pushed} m");
        assert!(slept_at.is_some(), "the block never went back to sleep");
        let m = r.world.motion(block_body);
        assert_eq!((m.linear_velocity, m.angular_velocity), ([0.0; 4], [0.0; 4]));
        assert!(r.world.island(r.island_of(body)).is_active(), "the floating boat vetoes its sleep");
        let (bp, bq) = m.transform();
        let placed = r.game.unit_transforms(&r.world);
        assert!(matches!(placed[..], [(3, p, q)] if (p - bp).length() < 1e-3 && q.dot(bq).abs() > 1.0 - 1e-5), "{placed:?} against the block at {bp:?} {bq:?}");
    }

    /// The opening boat set down on dry terrain, the tile a terrain owner's (its ground the query through
    /// the tile's cell, [`HavokGame::ground`]): once something
    /// has touched its hull for a second and its water is not above its ground, its action lets it
    /// sleep (`0x447300`), and its island goes to the inactive array with its contact points kept. A
    /// command with a 0.0 payload leaves it asleep; one with a payload wakes it through the owner's
    /// handler (`0x4357DA`), and the next step's stepBegin makes its island active. No retail gate:
    /// no capture holds a beached boat.
    #[test]
    fn a_beached_boat_sleeps_and_a_command_wakes_it() {
        use mercs2_vehicle::components::{VehicleClass, VehicleControls};
        use mercs2_vehicle::{cmd, handle_command, CommandRecord};
        let mut w = open_vz_wad();
        let mut water = level_water();
        let start = captured_at().0;
        let mut placed = tiles();
        placed.sort_by(|a, b| Vec3::from(a.pos).distance(start).total_cmp(&Vec3::from(b.pos).distance(start)));
        let (tile, model, spot) = placed
            .into_iter()
            .take(16)
            .find_map(|t| {
                let m = tile_model(&mut w, t.terrainmesh_hash);
                dry_flat_spot(&m, &t, &water).map(|s| (t, m, s))
            })
            .expect("a dry flat spot among the 16 tiles nearest the opening boat");
        let mut counter = 4;
        let (bodies, _) = tile_bodies(&model, &tile, &mut counter);
        let mut r = Rig::default();
        r.terrain(1, bodies, (Vec3::from(tile.pos), Quat::from_array(tile.quat)));
        let shore = |r: &mut Rig, water: &mut crate::water_sim::WaterWorld| r.frame(water);
        let (e, body, _) = r.boat(speed_boat(&mut w), (spot + Vec3::new(0.0, 2.0, 0.0), Quat::IDENTITY));
        shore(&mut r, &mut water);
        assert_eq!((r.game.links.walker(), r.game.links.owners()), (&[body][..], &[super::rig::OPENING_BOAT_GUID][..]), "the woken boat's link and owner listed (0x41C3A0)");
        let slept_at = (1..(60.0 / STEP) as usize).find(|_| {
            shore(&mut r, &mut water);
            !r.world.island(r.island_of(body)).is_active()
        });
        println!("the beached boat slept at step {slept_at:?}, {} contact points, in contact for {} s", r.contact_points(e), r.actor(e).in_contact);
        assert!(slept_at.is_some_and(|n| n > 60), "asleep at step {slept_at:?}");
        assert!(r.actor(e).may_sleep() && r.contact_points(e) > 0);
        assert_eq!((r.game.links.walker(), r.game.links.owners()), (&[][..], &[][..]), "the sleeping boat's link and owner off the lists (0x41C270): its pre-step no longer runs");
        let m = r.world.motion(body);
        assert_eq!((m.linear_velocity, m.angular_velocity), ([0.0; 4], [0.0; 4]));
        let command = |r: &mut Rig, payload: f32| {
            let mut c = r.ecs.get::<&mut VehicleControls>(e).expect("the boat has controls");
            assert!(handle_command(VehicleClass::Boat, &mut c, false, &CommandRecord::new(0, cmd::ACCELERATE, payload)));
        };
        command(&mut r, 0.0);
        shore(&mut r, &mut water);
        assert!(!r.world.island(r.island_of(body)).is_active(), "a 0.0 payload does not wake");
        command(&mut r, 1.0);
        shore(&mut r, &mut water);
        assert!(r.world.island(r.island_of(body)).is_active(), "the handler's wake");
        assert_eq!((r.game.links.walker(), r.game.links.owners()), (&[body][..], &[super::rig::OPENING_BOAT_GUID][..]), "listed again on its wake");
    }

    /// The mid-mission player's car (`0x40049FBC`, template `0x800063D8`) built by [`car`] from
    /// `TemplateRecords.cars` and put in the world by [`HavokGame::insert_car`] 1 m over the dry flat spot of
    /// `the_opening_boat_set_on_dry_terrain_rests_on_hull_11`'s tile, with an AI rider in its driver seat
    /// (the seat-map stand-in) and no player in the table, driven through [`step`] by commands to its owner's
    /// slot `0x437300` ([`HavokGame::car_command`]) alone: two seconds idle, then three after the throttle
    /// command `0x7D3B632C` at 1, then three after the release `0x6C5F1491` and the brake `0x0490757F` at 1 (a
    /// forward gear). Its motion is printed every half second. Asserted: no step errs; after the idle
    /// seconds it stands on the ground upright and still, asleep, its link off the walker list and its owner
    /// off the owner list, and the owner update took the AI arm (`+0x15C` set) and moved the phantom over the
    /// car; with the actor taken out, the throttle command returns Ok and wakes nothing (the slot's no-actor
    /// return `0x437316`, before its head); with the actor back, the throttle command writes `+0x2C`, zeroes the age and wakes the sleeping body (the slot's head),
    /// and carries it more than 5 m along its third column (the drive's axis) across the ground plane and less
    /// than a quarter of that sideways, on its wheels, its link and owner listed again; the release and the
    /// brake leave only `+0x30` at 1, and the brake slows it below half its top speed; the link event slot
    /// `0x433430` ([`HavokGame::link_event`]) leaves `+0x40` for the AI rider and sets it once that rider is
    /// taken as the player's character (a guid that is no car errs); the upright command
    /// `0x262E1E47` and a guid that is no car are errors; the teardown leaves no list entry and no phantom.
    ///
    /// The owner's `+0x40` stays clear (the AI's drive): with it set the wheel casts stop at the unported
    /// `0x44CE10`.
    ///
    /// No retail gate for the motion: no capture holds a car driven for seconds; the numbers are the
    /// port's. The order the step runs the car's parts in (the walker's wheel casts before the world's
    /// step, applyAction in it, the owner update after the substeps) is the exe's by the addresses cited
    /// at [`step`].
    #[test]
    fn a_car_driven_by_commands_moves_through_the_havok_step() {
        const GUID: u32 = 0x4004_9FBC;
        const TEMPLATE: u32 = 0x8000_63D8;
        const DRIVER: u32 = 0x4000_1234;
        let mut w = open_vz_wad();
        let mut water = level_water();
        let templates = crate::worldutil::TemplateRecords::load(&mut crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap()).unwrap_or_else(|e| panic!("{e}"));
        let start = captured_at().0;
        let mut placed = tiles();
        placed.sort_by(|a, b| Vec3::from(a.pos).distance(start).total_cmp(&Vec3::from(b.pos).distance(start)));
        let (tile, model, spot) = placed
            .into_iter()
            .take(16)
            .find_map(|t| {
                let m = tile_model(&mut w, t.terrainmesh_hash);
                dry_flat_spot(&m, &t, &water).map(|s| (t, m, s))
            })
            .expect("a dry flat spot among the 16 tiles nearest the opening boat");
        let mut counter = 4;
        let (bodies, _) = tile_bodies(&model, &tile, &mut counter);
        let mut r = Rig::default();
        r.terrain(1, bodies, (Vec3::from(tile.pos), Quat::from_array(tile.quat)));
        let template = &templates.cars[&TEMPLATE];
        let m = unit(&mut w, templates.models[&TEMPLATE]);
        let physics = templates.physics.get(&TEMPLATE).copied().unwrap_or_default();
        let at = spot + Vec3::new(0.0, 1.0, 0.0);
        let b = car(template.records(), &m, GUID, &physics, entity_matrix(at.to_array(), [0.0, 0.0, 0.0, 1.0]), m.enable_bits(&m.intact), groups(None, &mut counter)).unwrap_or_else(|e| panic!("{e}"));
        r.game.insert_car(&mut r.world, b, template.physics).unwrap_or_else(|e| panic!("{e}"));
        // The car's driver seat (the mid-mission capture's `0x40049FC6`), `SeatParameters` word 1.
        let seats = ScriptSeats::of_rows(&[(GUID, 0x4004_9FC6, Some(1), vec![(DRIVER, 0)])], &[]);
        r.game.car_inputs = CarFrameInputs { clock: Some(0.0), players: Some([None; CAR_PLAYER_SLOTS]), seats: Some(seats) };
        let body = r.game.car(GUID).expect("the car is in the world").bodies[0];
        let forward = |r: &Rig| Vec3::from_slice(&r.world.motion(body).rotation[2][..3]);
        let place = |r: &Rig| Vec3::from_slice(&r.world.motion(body).translation[..3]);
        let up_y = |r: &Rig| r.world.motion(body).rotation[1][1];
        let mut clock = 0.0f32;
        let mut run = |r: &mut Rig, water: &mut crate::water_sim::WaterWorld, frames: usize, label: &str| {
            for k in 0..frames {
                clock += STEP;
                r.game.car_inputs.clock = Some(clock);
                r.frame(water);
                if k % 30 == 29 {
                    let a = r.game.car(GUID).expect("the car").actor.as_ref().expect("the actor");
                    println!(
                        "[car-drive] {label} {:>3}: at {:?} v {:?} up.y {:.3} km/h {:.2} gear {} contacts {} rpm {:.1}",
                        k + 1,
                        place(r),
                        r.world.motion(body).linear_velocity(),
                        up_y(r),
                        a.speed_kmh,
                        a.gearbox.gear,
                        car_contacts(&a.wheels),
                        a.gearbox.rpm
                    );
                }
            }
        };
        run(&mut r, &mut water, 120, "idle");
        let rest = place(&r);
        assert!(r.world.motion(body).linear_velocity().length() < 0.5, "nearly still after two idle seconds: {:?}", r.world.motion(body).linear_velocity());
        assert!(up_y(&r) > 0.95 && rest.y > spot.y - 0.5 && rest.y < spot.y + 1.5, "upright on the ground at {rest:?} over the triangle at {}", spot.y);
        // What its engine's model reads: the ground's material under the wheels, one of the cell's own.
        let surface = r.game.car_surface(&r.world, GUID);
        let cell = r.game.links.owner_links(r.game.car(GUID).expect("the car").actor.as_ref().expect("the actor").wheels[0].hit_guid).first().copied();
        let Some(BroadphaseHandle::Entity(cell)) = cell else { panic!("the wheels stand on the cell: {cell:?}") };
        let RootShape::List(list) = &r.world.narrowphase.body(cell).shape else { panic!("the cell's root is a list") };
        assert!(surface != 0 && list.materials.iter().flatten().any(|&m| m == surface), "0x{surface:08X} of {:08X?}", list.materials);
        let car_state = r.game.car(GUID).expect("the car");
        assert!(car_state.ai_record, "the owner update's AI arm (+0x15C) for a rider who is no player");
        let ph = r.world.aabb_phantom(car_state.owner.phantom.expect("the wheel casts made the phantom"));
        assert!((0..3).all(|k| ph.aabb.min[k] <= rest[k] && rest[k] <= ph.aabb.max[k]), "the phantom's box {:?} holds the car at {rest:?}", ph.aabb);
        assert!(!r.world.island(r.island_of(body)).is_active(), "the idle car slept");
        assert!(!r.game.links.walker().contains(&body) && !r.game.links.owners().contains(&GUID), "the sleeping car's link and owner are off the lists: no wheel cast, no owner update");
        let dir = forward(&r);
        // The slot's first test (`0x437316`): an owner without an actor (`+0x158` null) returns before the head,
        // so the throttle neither wakes the sleeping body nor errs, and the owner's `+0x40` stays as it was.
        let actor = r.game.car_mut(GUID).expect("the car").actor.take().expect("the actor");
        r.game.car_command(&mut r.world, GUID, CAR_COMMAND_THROTTLE, 1.0).unwrap_or_else(|e| panic!("no actor: {e}"));
        let island = r.world.island(r.island_of(body));
        assert!(!island.is_active() && !island.is_marked_active(), "no actor: the command did not wake the car");
        assert_eq!(r.game.links.owner_flag_40(GUID), Some(false), "no actor: nothing written");
        let c = r.game.car_mut(GUID).expect("the car");
        assert!(c.actor.is_none(), "no actor: nothing written");
        c.actor = Some(actor);
        // The throttle by the command slot `0x437300`: its head wakes the sleeping body and zeroes the age.
        r.game.car_command(&mut r.world, GUID, CAR_COMMAND_THROTTLE, 1.0).unwrap_or_else(|e| panic!("{e}"));
        {
            let a = r.game.car(GUID).expect("the car").actor.as_ref().expect("the actor");
            assert_eq!((a.gearbox.gear, a.throttle, a.brake, a.age), (1, 1.0, 0.0, 0.0), "first gear: the command is the throttle, the age reset");
        }
        assert!(r.world.island(r.island_of(body)).is_marked_active(), "the command's head woke the sleeping car's island");
        run(&mut r, &mut water, 180, "throttle");
        assert_eq!((r.game.links.walker(), r.game.links.owners().contains(&GUID)), (&[body][..], true), "the moving car's link and owner listed");
        // Across the ground plane: the terrain past the flat spot falls away.
        let flat = |v: Vec3| Vec3::new(v.x, 0.0, v.z);
        let (moved, dir) = (flat(place(&r) - rest), flat(dir).normalize());
        let along = moved.dot(dir);
        let side = (moved - dir * along).length();
        let top = r.world.motion(body).linear_velocity().length();
        println!("[car-drive] throttle: moved {moved:?} across the ground plane, {along:.2} m along its third column, {side:.2} m off it, {top:.2} m/s");
        assert!(along > 5.0 && side < 0.25 * along, "{along} m along, {side} m off");
        let wheels_down = |r: &Rig| {
            let a = r.game.car(GUID).expect("the car").actor.as_ref().expect("the actor");
            car_contacts(&a.wheels) as usize == a.wheels.len()
        };
        assert!(up_y(&r) > 0.5 && wheels_down(&r), "on its wheels: up.y {}", up_y(&r));
        // Release every input, then the brake (a forward gear: `0x0490757F` is the brake).
        r.game.car_command(&mut r.world, GUID, CAR_COMMAND_RELEASE, 0.0).unwrap_or_else(|e| panic!("{e}"));
        r.game.car_command(&mut r.world, GUID, CAR_COMMAND_BRAKE, 1.0).unwrap_or_else(|e| panic!("{e}"));
        {
            let a = r.game.car(GUID).expect("the car").actor.as_ref().expect("the actor");
            assert!(a.gearbox.gear != 0, "a forward gear");
            assert_eq!((a.throttle, a.brake, a.steer_input, a.handbrake), (0.0, 1.0, 0.0, 0.0), "released, then the brake");
        }
        run(&mut r, &mut water, 180, "brake");
        let slow = r.world.motion(body).linear_velocity().length();
        assert!(slow < 0.5 * top, "the brake slows the car: {slow} m/s from {top}");
        // The link event slot `0x433430` on the driver seat: the AI rider is no player's character, so `+0x40`
        // stays; taken as the player's character, the event sets it.
        r.game.link_event(GUID, 3, DRIVER, 0x4004_9FC6).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(r.game.links.owner_flag_40(GUID), Some(false), "an AI rider's event leaves +0x40");
        r.game.car_inputs.seats = Some(ScriptSeats::of_rows(&[(GUID, 0x4004_9FC6, Some(1), vec![(DRIVER, 0)])], &[DRIVER]));
        r.game.link_event(GUID, 3, DRIVER, 0x4004_9FC6).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(r.game.links.owner_flag_40(GUID), Some(true), "the player's character in the driver seat sets +0x40");
        assert!(r.game.link_event(GUID ^ 1, 3, DRIVER, 0).expect_err("no such owner").contains("0x433430"));
        let e = r.game.car_command(&mut r.world, GUID, CAR_COMMAND_UPRIGHT, 1.0).expect_err("the upright command is not ported");
        assert!(e.contains("0x4373A0"), "{e}");
        let e = r.game.car_command(&mut r.world, GUID ^ 1, CAR_COMMAND_THROTTLE, 1.0).expect_err("no such car");
        assert!(e.contains("0x437300"), "{e}");
        r.game.remove_car(&mut r.world, GUID).unwrap_or_else(|e| panic!("{e}"));
        assert!(!r.game.links.walker().contains(&body) && !r.game.links.owners().contains(&GUID), "the teardown takes the car off both lists");
        assert!(r.world.world_phantoms().is_empty(), "the teardown's phantom off");
    }

    /// A placed car that could not be built ([`CarUnbuilt`] on its entity): [`HavokGame::sync_cars`] records it, and a
    /// ring command to it ([`HavokGame::car_command`]) is an error naming the build's reason, not the generic "not in
    /// the world"; once its entity is gone the record goes with it and the command is the generic error. Two
    /// entities of one guid are an error at the sync.
    #[test]
    fn a_command_to_a_car_that_could_not_be_built_names_the_reason() {
        const UNBUILT: u32 = 0x4000_7001;
        let why = "model 0x225EE70A: no model ASET for 0x225EE70A".to_string();
        let mut r = Rig::default();
        let mut ecs = World::new();
        let e = ecs.spawn((CarUnbuilt { guid: UNBUILT, why: why.clone() },));
        r.game.sync_cars(&mut ecs, &mut r.world).unwrap_or_else(|e| panic!("{e}"));
        let err = r.game.car_command(&mut r.world, UNBUILT, CAR_COMMAND_THROTTLE, 1.0).expect_err("an unbuilt car");
        assert!(err.contains("0x437300") && err.contains("could not be built") && err.contains(&why), "{err}");
        ecs.despawn(e).expect("spawned above");
        r.game.sync_cars(&mut ecs, &mut r.world).unwrap_or_else(|e| panic!("{e}"));
        let err = r.game.car_command(&mut r.world, UNBUILT, CAR_COMMAND_THROTTLE, 1.0).expect_err("no such car");
        assert!(err.contains("not in the world"), "{err}");
        ecs.spawn((CarUnbuilt { guid: UNBUILT, why: why.clone() },));
        ecs.spawn((CarUnbuilt { guid: UNBUILT, why },));
        let err = r.game.sync_cars(&mut ecs, &mut r.world).expect_err("two of one guid");
        assert!(err.contains("0x40007001"), "{err}");
    }

    /// The step's sync-before-pump order holds because no pit record waits at a step's start: a step with nothing
    /// queued runs, and leaves the queue empty; a record left in the queue `0x12359B0` before a step (which only the
    /// substeps' listeners push, and the step's second pump drains) stops the step at its start, before any sync,
    /// naming the owner; so does an owner message of the queue `0x1235E80` (the substeps' forward casts post them).
    #[test]
    fn no_pit_record_waits_at_the_steps_start() {
        struct Dry;
        impl BuoyancyWater for Dry {
            fn full(&self, _: [f32; 3]) -> Option<f32> {
                None
            }
            fn first(&self, _: [f32; 3]) -> Option<f32> {
                None
            }
        }
        let mut r = Rig::default();
        let mut ecs = World::new();
        step(&mut r.world, &mut r.game, &mut ecs, &Dry, 1.0 / 30.0, &mut |_, _, _| Ok(())).unwrap_or_else(|e| panic!("{e}"));
        assert!(r.game.pit_records().is_empty(), "the step's pumps leave no pit record");
        CarContactShared::lock(&r.game.car_contacts).pits.push(CarPitRecord { guid: 0x4000_7002, hash: CAR_PIT_MESSAGE, offset: [0.0; 3] });
        let err = step(&mut r.world, &mut r.game, &mut ecs, &Dry, 1.0 / 30.0, &mut |_, _, _| Ok(())).expect_err("a record waits at the start");
        assert!(err.contains("0x12359B0") && err.contains("0x40007002"), "{err}");
        assert_eq!(r.game.pit_records().len(), 1, "the step stopped before its pump");
        // The same for an owner message of the queue 0x1235E80 (the substeps' forward casts post them).
        CarContactShared::lock(&r.game.car_contacts).pits.records.clear();
        r.game.post_owner_message(OwnerMessage { kind: 0, guid: 0x0007_0001, serial: 1, key: PROPERTY_CRASH_ENERGY });
        let err = step(&mut r.world, &mut r.game, &mut ecs, &Dry, 1.0 / 30.0, &mut |_, _, _| Ok(())).expect_err("a message waits at the start");
        assert!(err.contains("0x1235E80") && err.contains("0x00070001"), "{err}");
        assert_eq!(r.game.owner_messages().len(), 1, "the step stopped before its pump");
    }

    /// A runtime ([`crate::runtime::GameRuntime`]) with the terrain cell of the dry flat spot
    /// `a_car_driven_by_commands_moves_through_the_havok_step` drives on, the level's water, the mid-mission
    /// player's car (`0x40049FBC`, template `0x800063D8`) as the streamer spawns a car (the default vehicle set,
    /// its build as a [`CarBuilt`] built by [`car`] with its crash properties) 1 m over the spot, and the hero
    /// `0x40005398` the roster's one player's character. Its world, the car's entity and link 0's body once the
    /// step put the car in.
    fn driven_car_runtime() -> (crate::runtime::GameRuntime, World, mercs2_player::PlayerWorld, Entity, Vec3) {
        driven_car_runtime_of(0x4004_9FBC, 0x4000_5398)
    }

    /// [`driven_car_runtime`] with the car's owner guid `guid` and the roster's character `hero`.
    fn driven_car_runtime_of(guid: u32, hero: u32) -> (crate::runtime::GameRuntime, World, mercs2_player::PlayerWorld, Entity, Vec3) {
        const TEMPLATE: u32 = 0x8000_63D8;
        let mut w = open_vz_wad();
        let water = level_water();
        let templates = crate::worldutil::TemplateRecords::load(&mut crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap()).unwrap_or_else(|e| panic!("{e}"));
        let start = captured_at().0;
        let mut placed = tiles();
        placed.sort_by(|a, b| Vec3::from(a.pos).distance(start).total_cmp(&Vec3::from(b.pos).distance(start)));
        let (tile, model, spot) = placed
            .into_iter()
            .take(16)
            .find_map(|t| {
                let m = tile_model(&mut w, t.terrainmesh_hash);
                dry_flat_spot(&m, &t, &water).map(|s| (t, m, s))
            })
            .expect("a dry flat spot among the 16 tiles nearest the opening boat");
        let mut counter = 4;
        let (bodies, _) = tile_bodies(&model, &tile, &mut counter);
        let mut r = Rig::default();
        r.terrain(1, bodies, (Vec3::from(tile.pos), Quat::from_array(tile.quat)));
        let audio = Rc::new(RefCell::new(crate::audio::AudioEngine::default()));
        let mut rt = crate::runtime::GameRuntime::new(audio, Rc::new(RefCell::new(crate::ai::AiWorld::new())), Rc::new(RefCell::new(crate::population::PopulationWorld::new())), Rc::new(RefCell::new(mercs2_core::GuidMap::new())));
        rt.havok = std::mem::take(&mut r.world);
        rt.havok_game = std::mem::take(&mut r.game);
        rt.water = water;
        let template = &templates.cars[&TEMPLATE];
        let m = unit(&mut w, templates.models[&TEMPLATE]);
        let physics = templates.physics.get(&TEMPLATE).copied().unwrap_or_default();
        let at = spot + Vec3::new(0.0, 1.0, 0.0);
        let mut build = car(template.records(), &m, guid, &physics, entity_matrix(at.to_array(), [0.0, 0.0, 0.0, 1.0]), m.enable_bits(&m.intact), groups(None, &mut counter)).unwrap_or_else(|e| panic!("{e}"));
        built_crash_properties(&m.physics, &mut build.bodies, &[]).unwrap_or_else(|e| panic!("{e}"));
        let mut ecs = World::new();
        let e = crate::spawn::spawn_default_vehicle(&mut ecs, mercs2_vehicle::components::VehicleClass::Car, guid, mercs2_core::Transform::from_translation(at));
        ecs.insert_one(e, CarBuilt { build, template: template.physics }).expect("the car entity");
        let mut player = mercs2_player::PlayerWorld::single_player(0x4000_0001);
        player.roster.get_mut(0).expect("the one player").character = u64::from(hero);
        (rt, ecs, player, e, spot)
    }

    /// One runtime frame ([`crate::runtime::GameRuntime::tick`]) with no hibernation viewer and no physical link.
    fn runtime_frame(rt: &mut crate::runtime::GameRuntime, ecs: &mut World, player: &mut mercs2_player::PlayerWorld) {
        let links = mercs2_core::RuntimePhysicalLinks::new();
        let frame = rt.frame([None; mercs2_core::hibernation::MAX_VIEWERS], &links);
        rt.tick(ecs, player, &frame, STEP);
    }

    /// The car through the game's own frame ([`crate::runtime::GameRuntime::tick`]): the step puts the spawned car's
    /// build in the world ([`HavokGame::sync_cars`]), the frame's inputs come from [`crate::runtime::GameRuntime::car_frame`]
    /// (the hero `"d"` in the car, the camera following the car) and the roster, and the throttle and the brake go
    /// through the car control ring ([`crate::gameplay::GameplaySystems::post_controls`], the pump, the runtime's
    /// hand-over to the owner's slot `0x437300` after the step). The motion is printed every half second.
    ///
    /// Asserted: the clock is the published session clock (0, then `f32(f32(1/60 · 60) / 60)`); the owner update took
    /// the player's arm (`+0x15C` clear: the hero drives and the table's entry 0 is the car); a second and a half of
    /// throttle carries the car more than 5 m along its third column, on its wheels, and the car entity follows link
    /// 0's body; the stand-in drive left the car alone (its `ChassisBody` still at rest). The owner's `+0x40` stays
    /// clear: no seat change posted an event, so the car takes the AI drive. Then a fresh car, idle two seconds, gets
    /// `+0x40` from the event `Vehicle.Enter`'s seat change posts (the seat complete's kind 3 on the driver seat,
    /// [`crate::game_world::StreamingWorld::immediate_seat`]), which the next frame's pump hands the owner's slot `0x433430`, before any
    /// throttle, and the player's drive takes it, logged every ten frames and every frame above 8 m/s across the up
    /// axis, past 10 m/s, where the forward cast `0x44CE10` casts through the game's world shape cast
    /// ([`WorldForwardCast`]): a second above 10 m/s on its wheels, and the cast on open ground answers a miss.
    /// `Vehicle.Exit`'s seat change (the leave's kind 7) then clears `+0x40` through the pump, and a second enter sets
    /// it again.
    /// Then a crashable fixed block put on the car's path is struck by the forward cast: its owner's `+0xB0` /
    /// `+0xB4` post their messages, the pump's owner-message arm takes `0x2003` off the block, the strikes stop and
    /// the car drives on. Controls: a frame without
    /// [`crate::runtime::GameRuntime::car_frame`] stops at the owner update's seats; with the camera following nothing
    /// the owner update takes the AI's arm (`+0x15C` set).
    #[test]
    fn a_spawned_car_drives_through_the_runtime_frame() {
        const GUID: u32 = 0x4004_9FBC;
        const HERO: u32 = 0x4000_5398;
        // The car's driver seat (the mid-mission capture's `0x40049FC6`), `SeatParameters` word 1.
        const SEAT: u32 = 0x4004_9FC6;
        let (mut rt, mut ecs, mut player, e, spot) = driven_car_runtime();
        let sit = |rt: &mut crate::runtime::GameRuntime| rt.car_frame(ScriptSeats::of_rows(&[(GUID, SEAT, Some(1), vec![(HERO, 0)])], &[]), Some(u64::from(GUID)));
        sit(&mut rt);
        runtime_frame(&mut rt, &mut ecs, &mut player);
        assert_eq!(rt.havok_game.car_inputs.clock, Some(0.0), "the first frame publishes the session clock at its start");
        let body = rt.havok_game.car(GUID).expect("the step put the car in the world").bodies[0];
        sit(&mut rt);
        runtime_frame(&mut rt, &mut ecs, &mut player);
        assert_eq!(rt.havok_game.car_inputs.clock, Some((STEP * 60.0) / 60.0), "the clock one frame on");
        let place = |rt: &crate::runtime::GameRuntime| Vec3::from_slice(&rt.havok.motion(body).translation[..3]);
        let entity_at = |ecs: &World| ecs.get::<&mercs2_core::Transform>(e).expect("the car entity").translation;
        let run = |rt: &mut crate::runtime::GameRuntime, ecs: &mut World, player: &mut mercs2_player::PlayerWorld, frames: usize, label: &str, control: Option<(u32, f32)>| {
            for k in 0..frames {
                if let Some((id, payload)) = control {
                    rt.gameplay.post_controls(mercs2_vehicle::components::VehicleClass::Car, &[mercs2_vehicle::CommandRecord::new(GUID, id, payload)]).unwrap_or_else(|e| panic!("{e}"));
                }
                sit(rt);
                runtime_frame(rt, ecs, player);
                if k % 30 == 29 {
                    let a = rt.havok_game.car(GUID).expect("the car").actor.as_ref().expect("the actor");
                    let v = rt.havok.motion(body).linear_velocity();
                    println!(
                        "[car-runtime] {label} {:>3}: at {:?} entity {:?} v {:?} |v| {:.2} km/h {:.2} gear {} +0x40 {:?}",
                        k + 1,
                        place(rt),
                        entity_at(ecs),
                        v,
                        v.length(),
                        a.speed_kmh,
                        a.gearbox.gear,
                        rt.havok_game.links.owner_flag_40(GUID)
                    );
                }
            }
        };
        run(&mut rt, &mut ecs, &mut player, 118, "idle", None);
        assert!(!rt.havok_game.car(GUID).expect("the car").ai_record, "the owner update's player arm: the hero drives and the camera follows the car");
        let rest = place(&rt);
        assert!(rest.y > spot.y - 0.5 && rest.y < spot.y + 1.5, "on the ground at {rest:?} over {}", spot.y);
        let entity_rest = entity_at(&ecs);
        let dir = Vec3::from_slice(&rt.havok.motion(body).rotation[2][..3]);
        run(&mut rt, &mut ecs, &mut player, 90, "throttle", Some((CAR_COMMAND_THROTTLE, 1.0)));
        let flat = |v: Vec3| Vec3::new(v.x, 0.0, v.z);
        let moved = flat(place(&rt) - rest);
        let along = moved.dot(flat(dir).normalize());
        println!("[car-runtime] throttle: {along:.2} m along its third column; entity moved {:?}", entity_at(&ecs) - entity_rest);
        assert!(along > 5.0, "{along} m along");
        assert!(((entity_at(&ecs) - entity_rest) - (place(&rt) - rest)).length() < 1e-3, "the entity follows link 0's body");
        let on_wheels = |rt: &crate::runtime::GameRuntime| {
            let a = rt.havok_game.car(GUID).expect("the car").actor.as_ref().expect("the actor");
            (car_contacts(&a.wheels) as usize == a.wheels.len(), rt.havok.motion(body).rotation[1][1])
        };
        let (down, up_y) = on_wheels(&rt);
        assert!(down && up_y > 0.5, "on its wheels after the AI's throttle: all down {down}, up.y {up_y}");
        assert_eq!(ecs.get::<&mercs2_vehicle::components::ChassisBody>(e).expect("the default set").linvel, Vec3::ZERO, "the stand-in drive left the car alone");
        assert_eq!(rt.havok_game.links.owner_flag_40(GUID), Some(false), "no link event: the AI drive");
        // The player's drive, on a fresh car: idle, then the event the seat complete `0x53A703` posts for the hero,
        // handed to the slot directly (the pump is not ported), then the throttle through the ring.
        let (mut rt, mut ecs, mut player, _, _) = driven_car_runtime();
        for _ in 0..120 {
            sit(&mut rt);
            runtime_frame(&mut rt, &mut ecs, &mut player);
        }
        let body = rt.havok_game.car(GUID).expect("the car").bodies[0];
        // `Vehicle.Enter`'s seat change as the seat drain hands it on: the seat complete posts kind 3, which the
        // next frame's pump hands the car owner's slot `0x433430`.
        let enter = LinkEvent { kind: 3, object: HERO, seat: SEAT, ..LinkEvent::default() };
        assert!(rt.havok_game.post_link_event(&enter));
        assert_eq!(rt.havok_game.links.owner_flag_40(GUID), Some(false), "posted, not yet pumped");
        sit(&mut rt);
        runtime_frame(&mut rt, &mut ecs, &mut player);
        assert_eq!(rt.havok_game.links.owner_flag_40(GUID), Some(true), "the pump hands the hero's event to the car owner");
        // The speed across the up axis (the forward cast's `s`, `0x44CE10`), and whether the car is on its wheels.
        let across = |rt: &crate::runtime::GameRuntime| {
            let m = rt.havok.motion(body);
            let u = Vec3::from_slice(&m.rotation[1][..3]);
            let v = m.linear_velocity();
            (v - u * v.dot(u)).length()
        };
        // The player's throttle for `frames` frames through the ring; each frame's speed across the up axis, whether
        // all wheels are down and the up column's y, logged every ten frames and every frame above 8 m/s.
        let drive = |rt: &mut crate::runtime::GameRuntime, ecs: &mut World, player: &mut mercs2_player::PlayerWorld, frames: usize, label: &str| {
            let mut rows = Vec::with_capacity(frames);
            for k in 0..frames {
                rt.gameplay.post_controls(mercs2_vehicle::components::VehicleClass::Car, &[mercs2_vehicle::CommandRecord::new(GUID, CAR_COMMAND_THROTTLE, 1.0)]).unwrap_or_else(|e| panic!("{e}"));
                sit(rt);
                runtime_frame(rt, ecs, player);
                let s = across(rt);
                let a = rt.havok_game.car(GUID).expect("the car").actor.as_ref().expect("the actor");
                let (down, up_y) = (car_contacts(&a.wheels) as usize == a.wheels.len(), rt.havok.motion(body).rotation[1][1]);
                if k % 10 == 9 || s > 8.0 {
                    println!(
                        "[car-runtime] {label} {:>4}: at {:?} speed across up {:.3} m/s km/h {:.2} gear {} wheels down {down} up.y {up_y:.3}",
                        k + 1,
                        Vec3::from_slice(&rt.havok.motion(body).translation[..3]),
                        s,
                        a.speed_kmh,
                        a.gearbox.gear
                    );
                }
                rows.push((s, down, up_y));
            }
            rows
        };
        // Up to 10 m/s, then a second more: from the frame after the first to end at 10 m/s the forward cast
        // `0x44CE10` casts through the game's world shape cast every substep (it reads the velocity the previous
        // frame's step left), over the terrain cell (layer 1, outside the mask `0x364D8`: never struck) and open
        // ground, and returns without a call.
        let rows = drive(&mut rt, &mut ecs, &mut player, 1200, "player");
        let first = rows.iter().position(|r| r.0 >= 10.0).expect("the player's drive reaches 10 m/s across the up axis within 20 s");
        let fast = drive(&mut rt, &mut ecs, &mut player, 60, "player>10");
        assert!(fast.iter().all(|r| r.0 >= 10.0 && r.1 && r.2 > 0.5), "a second above 10 m/s on its wheels after frame {}: {fast:?}", first + 1);
        let shape = rt.havok.narrowphase.body(body).shape.clone();
        let exit = CarActor::forward_cast(&rt.havok.entities.bodies[body], &shape, STEP, &mut WorldForwardCast { world: &rt.havok, links: &rt.havok_game.links }).unwrap_or_else(|e| panic!("{e}"));
        println!("[car-runtime] above 10 m/s from frame {}; the forward cast now: {exit:?}", first + 1);
        assert_eq!(exit, CarForwardExit::Miss, "open ground: the sphere strikes nothing the mask passes");
        // `Vehicle.Exit`'s seat change: the leave posts kind 7, the seat stays with no RiderLink row, and the pump
        // clears `+0x40` (the camera now follows the hero on foot); then the hero is seated again.
        let leave = LinkEvent { kind: 7, object: HERO, seat: SEAT, word_1c: SEAT, ..LinkEvent::default() };
        assert!(rt.havok_game.post_link_event(&leave));
        rt.car_frame(ScriptSeats::of_rows(&[(GUID, SEAT, Some(1), vec![])], &[]), Some(u64::from(HERO)));
        runtime_frame(&mut rt, &mut ecs, &mut player);
        assert_eq!(rt.havok_game.links.owner_flag_40(GUID), Some(false), "the pump hands the hero's exit to the car owner");
        assert!(rt.havok_game.post_link_event(&enter));
        sit(&mut rt);
        runtime_frame(&mut rt, &mut ecs, &mut player);
        assert_eq!(rt.havok_game.links.owner_flag_40(GUID), Some(true), "seated again");
        // A fixed block on the car's path 1 m past its front, owned by a static owner and carrying the crash energy
        // 1000.0 (`0x2003`) and no crash mass (`0x2007`): the sphere strikes it before the car does, ½·m·s² is far
        // above 1000 and the mass above 0, so the cast calls the owner's `+0xB0` / `+0xB4`.
        use super::rig::{fixed_block, rig_owner};
        const BLOCK: u32 = 0x0007_0001;
        let m = rt.havok.motion(body);
        let p = Vec3::from_slice(&m.translation[..3]);
        let ahead = flat(m.linear_velocity()).normalize();
        let half_length = {
            let b = shape.get_aabb(&mercs2_physics::hkp::body::IDENTITY_TRANSFORM, 0.0);
            (b.max[2] - b.min[2]) * 0.5
        };
        let c = p + ahead * (half_length + 1.0 + 0.5);
        // A fixed body on layer 0 whose shape is a hull with plane equations (createConvexGeometry `0x906AD0` and
        // the ctor `0x8BBAF0`, as the game builds its hulls), so the wheel casts' rays can cross it.
        let (lo, hi) = (c - Vec3::new(0.5, 1.5, 0.5), c + Vec3::new(0.5, 1.5, 0.5));
        let corners: Vec<[f32; 4]> = (0..8).map(|i| [if i & 1 == 0 { lo.x } else { hi.x }, if i & 2 == 0 { lo.y } else { hi.y }, if i & 4 == 0 { lo.z } else { hi.z }, 0.0]).collect();
        let mut block = fixed_block(lo, hi);
        block.shape = RootShape::Convex(mercs2_physics::hkp::shape::Convex::Vertices(mercs2_physics::hkp::geometry::convex_vertices_shape(&corners, 0.0).unwrap_or_else(|e| panic!("{e}"))));
        rt.havok_game.insert_unit(&mut rt.havok, u64::from(BLOCK), rig_owner(u64::from(BLOCK), STATIC_OWNER), vec![block], (Vec3::ZERO, Quat::IDENTITY)).unwrap_or_else(|e| panic!("{e}"));
        let b = rt.havok_game.unit_bodies(u64::from(BLOCK)).expect("the block")[0];
        rt.havok.entities.bodies[b].add_property(PROPERTY_CRASH_ENERGY, u64::from(1000.0f32.to_bits()));
        // The ram: the substeps' forward casts strike the block and call its owner's +0xB0 (one 0x2003 message each)
        // and +0xB4 (one damage message each); the step's pump hands the messages to the owner's +0xE4, which takes
        // 0x2003 off the block; from the next step the cast reads 0x2003 as 0 and returns at 0x44D16D. The car
        // drives on for the rest of the frames.
        // Each frame's posts went into the slots 0.. of the emptied queue, which keep their bytes once drained: the
        // frame's new messages are the slots 0..(its increase of the subscribers' takings).
        let link = rt.havok_game.links.link_index(BroadphaseHandle::Entity(b)).unwrap_or_else(|e| panic!("{e}"));
        let mut strikes = Vec::new();
        for k in 0..30 {
            let before = rt.havok_game.damage_queue.taken[0];
            drive(&mut rt, &mut ecs, &mut player, 1, "ram");
            let q = &rt.havok_game.damage_queue;
            strikes.push(q.taken[0]);
            assert!(rt.havok_game.owner_messages().is_empty(), "frame {k}: the step's pump took every owner message");
            // The damage applier (bit 3) reads in the weapon pass, before the step: this frame's messages wait for the next
            // frame's, the last frame's are gone.
            let new = q.taken[0] - before;
            assert_eq!((q.queue.count as usize, q.queue.pending.clone()), (new, vec![0, 0, 0, new as i32, 0, 0, 0, 0]), "frame {k}: only the applier has still to read");
            assert_eq!(q.taken, [q.taken[0], q.taken[0], q.taken[0], before, q.taken[0]], "frame {k}: each subscriber took each message once");
            for slot in &q.queue.slots[..new] {
                let d = DamageMessage::from_slot(slot);
                assert_eq!((d.guid, d.link_index, d.amount, d.record_24, d.record_28, d.bits), (BLOCK, link, 1_000_000.0, 0xEEEE_FFFF, 0, 1), "frame {k}: the damage message 0x433820 posts");
            }
        }
        println!("[car-runtime] the ram: damage messages after each frame {strikes:?}");
        let first = strikes.iter().position(|&n| n > 0).expect("the forward cast strikes the crashable block");
        assert!(strikes[first..].iter().all(|&n| n == strikes[first]), "the strikes stop once the pump took 0x2003 off: {strikes:?}");
        assert!(!rt.havok.entities.bodies[b].has_property(PROPERTY_CRASH_ENERGY), "the owner's +0xE4 took 0x2003 off the block");
        // Control: no seats or player table for the frame.
        let (mut rt, mut ecs, mut player, _, _) = driven_car_runtime();
        let missing = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            for _ in 0..2 {
                runtime_frame(&mut rt, &mut ecs, &mut player);
            }
        }));
        let msg = missing.expect_err("a car's owner update without the frame's seats").downcast::<String>().map(|s| *s).unwrap_or_default();
        assert!(msg.contains("0x5362E0") && msg.contains("has not supplied"), "{msg}");
        // Control: the hero drives but the camera follows nothing, so the table holds no player and the owner
        // update takes the AI's arm.
        let (mut rt, mut ecs, mut player, _, _) = driven_car_runtime();
        for _ in 0..30 {
            rt.car_frame(ScriptSeats::of_rows(&[(GUID, SEAT, Some(1), vec![(HERO, 0)])], &[]), None);
            runtime_frame(&mut rt, &mut ecs, &mut player);
        }
        assert!(rt.havok_game.car(GUID).expect("the car").ai_record, "no player in the table: the AI's arm");
    }

    /// The headless drive: `Vehicle.Enter(car, hero, "d", true)` run by Lua in a
    /// [`crate::script_host::GameScriptHost`] attached to a streaming world (the car spawned from the mid-mission
    /// player's car template `0x800063D8`, the hero from `"Chris"`, by `Pg.Spawn`), the seat changes drained as the
    /// game loop drains them ([`crate::riding::drain_seat_changes`], `Mercs2Game::apply_seat_changes`) into a runtime
    /// whose Havok world holds that car (its [`CarBuilt`] inserted as [`driven_car_runtime`] does: harness setup, as
    /// the game builds it only in the presented step), each frame's seats from the streaming world as the loop takes
    /// them (`car_frame(ScriptSeats::of_stream(..), the hero's vehicle or the hero)`), the throttle through the car ring, then
    /// `Vehicle.Exit(hero)` drained the same way.
    ///
    /// Asserted: a frame between the binding and its drain leaves the owner's `+0x40` clear (nothing posted); after
    /// the drain the next frame's pump hands the seat complete's kind 3 to `0x433430`, which sets it; the player's
    /// drive reaches 10 m/s across the up axis within the 1200 frames it drives (the run of
    /// `a_spawned_car_drives_through_the_runtime_frame`: down the slope from the spot, where some wheels leave the
    /// ground for a few frames, onto open ground), then holds it a second on its wheels; after the exit's drain the
    /// leave's kind 7 clears it.
    #[test]
    fn a_hero_seated_by_vehicle_enter_drives_and_gets_out() {
        use crate::script::{Guid, ScriptHost};
        const TEMPLATE: u32 = 0x8000_63D8;
        let path = vz_wad_path();
        let templates = crate::worldutil::TemplateRecords::load(&mut crate::asset::AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"))).unwrap_or_else(|e| panic!("{e}"));
        let data = crate::game_world::load_streaming_world_data(&path, templates, &crate::render::LoadProgress::new(8)).unwrap_or_else(|e| panic!("{e}"));
        let host = Rc::new(RefCell::new(crate::script_host::GameScriptHost::new("vz")));
        let guids = host.borrow().guids();
        let world = Rc::new(RefCell::new(World::new()));
        let sw = Rc::new(RefCell::new(data.into_streaming_world(guids.clone(), Some(world.clone()), Rc::new(RefCell::new(0)), crate::scene::WorldScope::new()).1));
        host.borrow_mut().attach_stream(sw.clone());
        let at = [100.0f32, 0.0, 100.0];
        sw.borrow_mut().step_headless(at, &|_| false).unwrap_or_else(|e| panic!("{e}"));
        let sh = ScriptHost::bare().unwrap_or_else(|e| panic!("{e}"));
        sh.register_engine(host.clone()).unwrap_or_else(|e| panic!("{e}"));
        sh.lua().globals().set("uTemplate", Guid(u64::from(TEMPLATE))).unwrap_or_else(|e| panic!("{e}"));
        let spawn = |what: &str, x: f32| -> u32 {
            let g: Guid = sh.eval(&format!("return Pg.Spawn({what}, {x}, {}, {})", at[1], at[2])).unwrap_or_else(|e| panic!("{what}: {e}"));
            u32::try_from(g.raw()).unwrap_or_else(|_| panic!("{what}: no entity key"))
        };
        let car_key = spawn("uTemplate", at[0]);
        let hero = spawn("\"Chris\"", at[0] + 10.0);
        assert_eq!(guids.borrow().scene(car_key).map(|r| r.template), Some(TEMPLATE));
        sh.lua().globals().set("uCar", Guid(u64::from(car_key))).unwrap_or_else(|e| panic!("{e}"));
        sh.lua().globals().set("uHero", Guid(u64::from(hero))).unwrap_or_else(|e| panic!("{e}"));
        let (mut rt, mut ecs, mut player, _, _) = driven_car_runtime_of(car_key, hero);
        // One frame as the loop runs it: the seats from the host, the followed object the hero's vehicle or the hero.
        let frame = |rt: &mut crate::runtime::GameRuntime, ecs: &mut World, player: &mut mercs2_player::PlayerWorld| {
            let followed = host.borrow().seat_of(u64::from(hero)).map(|(v, _)| v).or(Some(u64::from(hero)));
            rt.car_frame(ScriptSeats::of_stream(&sw.borrow()), followed);
            runtime_frame(rt, ecs, player);
        };
        let drain = |rt: &mut crate::runtime::GameRuntime| crate::riding::drain_seat_changes(&host, &world, &guids, &mut rt.havok_game, &mut rt.havok).unwrap_or_else(|e| panic!("{e}"));
        for _ in 0..120 {
            frame(&mut rt, &mut ecs, &mut player);
        }
        assert_eq!(rt.havok_game.links.owner_flag_40(car_key), Some(false), "idle, nobody seated");
        sh.exec("assert(Vehicle.Enter(uCar, uHero, \"d\", true))", "@enter").unwrap_or_else(|e| panic!("{e}"));
        frame(&mut rt, &mut ecs, &mut player);
        assert_eq!(rt.havok_game.links.owner_flag_40(car_key), Some(false), "the binding alone posts nothing");
        assert_eq!(drain(&mut rt), 1, "the enter's seat change");
        frame(&mut rt, &mut ecs, &mut player);
        assert_eq!(rt.havok_game.links.owner_flag_40(car_key), Some(true), "the pump hands the seat complete's kind 3 to 0x433430");
        let body = rt.havok_game.car(car_key).expect("the car").bodies[0];
        let across = |rt: &crate::runtime::GameRuntime| {
            let m = rt.havok.motion(body);
            let u = Vec3::from_slice(&m.rotation[1][..3]);
            let v = m.linear_velocity();
            (v - u * v.dot(u)).length()
        };
        let throttle = |rt: &mut crate::runtime::GameRuntime, ecs: &mut World, player: &mut mercs2_player::PlayerWorld| {
            rt.gameplay.post_controls(mercs2_vehicle::components::VehicleClass::Car, &[mercs2_vehicle::CommandRecord::new(car_key, CAR_COMMAND_THROTTLE, 1.0)]).unwrap_or_else(|e| panic!("{e}"));
            frame(rt, ecs, player);
            let a = rt.havok_game.car(car_key).expect("the car").actor.as_ref().expect("the actor");
            (across(rt), car_contacts(&a.wheels) as usize == a.wheels.len(), rt.havok.motion(body).rotation[1][1])
        };
        let mut reached = None;
        for k in 0..1200 {
            let (s, _, _) = throttle(&mut rt, &mut ecs, &mut player);
            if s >= 10.0 && reached.is_none() {
                reached = Some(k + 1);
            }
        }
        let reached = reached.expect("the player's drive reaches 10 m/s across the up axis within 20 s");
        let fast: Vec<(f32, bool, f32)> = (0..60).map(|_| throttle(&mut rt, &mut ecs, &mut player)).collect();
        println!("[drive] 10 m/s at frame {reached}; then {:?}", fast.iter().step_by(10).collect::<Vec<_>>());
        assert!(fast.iter().all(|r| r.0 >= 10.0 && r.1 && r.2 > 0.5), "a second above 10 m/s on its wheels: {fast:?}");
        assert_eq!(rt.havok_game.links.owner_flag_40(car_key), Some(true), "still the player's drive");
        sh.exec("assert(Vehicle.Exit(uHero))", "@exit").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(drain(&mut rt), 1, "the exit's seat change");
        // `0x53AE71`: the exit puts the hero where one of the car's entrances is.
        let at = |k: u32| guids.borrow().scene(k).map(|r| r.pos);
        let doors: Vec<_> = sw.borrow().entrance_links().attached_under(car_key).into_iter().map(at).collect();
        assert!(!doors.is_empty() && at(hero).is_some() && doors.contains(&at(hero)), "the hero {:?}, the entrances {doors:?}", at(hero));
        frame(&mut rt, &mut ecs, &mut player);
        assert_eq!(rt.havok_game.links.owner_flag_40(car_key), Some(false), "the pump hands the leave's kind 7 to 0x433430");
    }

    /// The car's wheels as the pose shows them ([`HavokGame::car_wheels`], [`crate::pose::pose_wheels`] on the car
    /// model's own rig), parked and then driven with the steering held over.
    /// - Parked, two seconds: nothing turns or steers, and each wheel stands on the ground, its middle its radius
    ///   over its hit point.
    /// - Driven, a second and a half: each wheel turns by its ground speed over its radius each frame (forward, so
    ///   the top goes toward the nose), the front ones' nodes point along the actor's steered forward axis, well
    ///   off the nose, and the rear ones' along the nose.
    #[test]
    fn a_driven_cars_wheels_turn_and_steer_and_a_parked_cars_stay() {
        const GUID: u32 = 0x4004_9FBC;
        const HERO: u32 = 0x4000_5398;
        const SEAT: u32 = 0x4004_9FC6;
        let (mut rt, mut ecs, mut player, e, _) = driven_car_runtime();
        let templates = crate::worldutil::TemplateRecords::load(&mut crate::asset::AssetSource::discover(&vz_wad_path(), &[]).unwrap()).unwrap_or_else(|e| panic!("{e}"));
        let (_, _, _, stats) = crate::model::Model::load(&mut open_vz_wad(), templates.models[&0x8000_63D8]).unwrap_or_else(|e| panic!("{e}")).flatten();
        let rig = stats.skin_data().rig;
        let frame = |rt: &mut crate::runtime::GameRuntime, ecs: &mut World, player: &mut mercs2_player::PlayerWorld, controls: &[(u32, f32)]| {
            for &(id, payload) in controls {
                rt.gameplay.post_controls(mercs2_vehicle::components::VehicleClass::Car, &[mercs2_vehicle::CommandRecord::new(GUID, id, payload)]).unwrap_or_else(|e| panic!("{e}"));
            }
            rt.car_frame(ScriptSeats::of_rows(&[(GUID, SEAT, Some(1), vec![(HERO, 0)])], &[]), Some(u64::from(GUID)));
            runtime_frame(rt, ecs, player);
        };
        let spins = |rt: &crate::runtime::GameRuntime| rt.havok_game.car(GUID).expect("the car").actor.as_ref().expect("the actor").wheels.iter().map(|w| w.spin).collect::<Vec<_>>();
        // A node's axis `k` in the world, and its place.
        let node = |ecs: &World, hash: u32, k: usize| -> (Vec3, Vec3) {
            let wheels = ecs.get::<&ShownWheels>(e).expect("the car shows its wheels");
            let posed = crate::pose::pose_wheels(&rig, &crate::pose::bind_qs(&rig), &wheels.0);
            let m = posed.nodes[rig.iter().position(|b| b.name_hash == hash).expect("the wheel's node")];
            let t = *ecs.get::<&mercs2_core::Transform>(e).expect("the car entity");
            ((t.rotation * Vec3::from_slice(&m[k][..3])).normalize(), t.translation + t.rotation * Vec3::from_slice(&m[3][..3]))
        };
        let bones = |ecs: &World| ecs.get::<&ShownWheels>(e).expect("the car shows its wheels").0.clone();
        for _ in 0..120 {
            frame(&mut rt, &mut ecs, &mut player, &[]);
        }
        let rest = spins(&rt);
        for _ in 0..60 {
            frame(&mut rt, &mut ecs, &mut player, &[]);
        }
        for (k, (a, b)) in rest.iter().zip(spins(&rt)).enumerate() {
            assert!((a - b).abs() < 0.02, "parked, wheel {k} turned {} rad in a second", b - a);
        }
        let shown = bones(&ecs);
        assert_eq!(shown.len(), 4);
        for (k, w) in rt.havok_game.car(GUID).expect("the car").actor.as_ref().expect("the actor").wheels.iter().enumerate() {
            let (_, at) = node(&ecs, shown[k].position_bone, 0);
            let over = at.y - w.hit_point[1];
            println!("[wheels] parked {k}: middle {at:?}, {over:.3} over its hit point, radius {:.3}, yaw {:?}", w.radius, shown[k].yaw);
            assert!((over - w.radius).abs() < 0.12, "wheel {k} is {over} over the ground, radius {}", w.radius);
            assert!(shown[k].yaw.is_none_or(|y| y.abs() < 0.01));
        }
        let mut turned = [0.0f32; 4];
        for _ in 0..90 {
            let before = spins(&rt);
            frame(&mut rt, &mut ecs, &mut player, &[(CAR_COMMAND_THROTTLE, 1.0), (CAR_COMMAND_STEER, 0.5)]);
            for (k, (a, b)) in before.iter().zip(spins(&rt)).enumerate() {
                let d = b - a;
                turned[k] += if d < -std::f32::consts::PI { d + std::f32::consts::TAU } else if d > std::f32::consts::PI { d - std::f32::consts::TAU } else { d };
            }
        }
        let shown = bones(&ecs);
        let body = rt.havok_game.car(GUID).expect("the car").bodies[0];
        let nose = Vec3::from_slice(&rt.havok.motion(body).rotation[2][..3]);
        for (k, w) in rt.havok_game.car(GUID).expect("the car").actor.as_ref().expect("the actor").wheels.iter().enumerate() {
            // The axle (the node's X) neither spins nor leans; the forward axis is square to it.
            let (axle, _) = node(&ecs, shown[k].spin_bone, 0);
            let forward = Vec3::from(w.forward);
            println!("[wheels] driven {k}: steers {} turned {:.1} rad, axle·forward {:.3}, axle·nose {:.3}, yaw {:?}", w.steers, turned[k], axle.dot(forward), axle.dot(nose), shown[k].yaw);
            assert!(turned[k] > 10.0, "wheel {k} turned {} rad", turned[k]);
            assert!(axle.dot(forward).abs() < 0.12, "wheel {k}'s axle is not square to its forward axis");
            assert_eq!(axle.dot(nose).abs() > 0.1, w.steers, "only a steering wheel's axle leaves the car's");
        }
    }

    /// The flat ground at `0` under a walking human, with no walls: what the character's step reads of the fixed
    /// world in the tests below.
    struct FlatGround(f32);

    impl mercs2_core::PhysicsQuery for FlatGround {
        fn raycast(&self, _: Vec3, _: Vec3, _: f32) -> Option<mercs2_core::RayHit> {
            None
        }
        fn closest_point(&self, _: Vec3, _: f32) -> Option<mercs2_core::physics_query::ClosestPoint> {
            None
        }
        fn move_character(&self, pos: Vec3, delta: Vec3, _: f32, _: f32, _: f32) -> Vec3 {
            pos + delta
        }
    }

    impl mercs2_core::LocomotionQuery for FlatGround {
        fn ground_height(&self, _: Vec3, _: f32, _: f32) -> Option<f32> {
            Some(self.0)
        }
        fn water_column(&self, _: f32, _: f32) -> Option<mercs2_core::WaterColumn> {
            None
        }
    }

    /// [`driven_car_runtime`]'s car settled on its wheels, with a hero on foot `offset` from it on flat ground at
    /// the car's wheels' height.
    struct Walk {
        rt: crate::runtime::GameRuntime,
        ecs: World,
        player: mercs2_player::PlayerWorld,
        hero: mercs2_player::PlayerController,
        car: usize,
        ground: FlatGround,
    }

    impl Walk {
        fn beside_the_car(offset: Vec3) -> Walk {
            const HERO: u32 = 0x4000_5398;
            let (mut rt, mut ecs, mut player, _, spot) = driven_car_runtime();
            for _ in 0..120 {
                rt.car_frame(ScriptSeats::of_rows(&[], &[]), None);
                runtime_frame(&mut rt, &mut ecs, &mut player);
            }
            let car = rt.havok_game.car(0x4004_9FBC).expect("the car").bodies[0];
            let at = Vec3::from_slice(&rt.havok.motion(car).translation[..3]);
            let start = Vec3::new(at.x + offset.x, spot.y + offset.y, at.z + offset.z);
            let e = ecs.spawn((mercs2_core::Transform::from_translation(start), mercs2_core::AnimState::default()));
            crate::locomotion::activate_human(&mut ecs, &mut rt.havok_game, &mut rt.havok, e, HERO, &super::tests::mattias(), start, crate::locomotion::Riding::OnFoot).unwrap_or_else(|e| panic!("{e}"));
            let mut hero = mercs2_player::PlayerController::new(start);
            hero.entity = Some(e);
            hero.clips = Some(mercs2_player::LocomotionClips { idle: 1, walk: 2, run: 3 });
            hero.activate(super::tests::mattias());
            Walk { rt, ecs, player, hero, car, ground: FlatGround(spot.y) }
        }

        fn car_at(&self) -> Vec3 {
            Vec3::from_slice(&self.rt.havok.motion(self.car).translation[..3])
        }

        /// One frame as the game loop runs it: the hero's step, the character pass, the physics step.
        fn frame(&mut self, walk: Vec3, pass: bool) {
            let input = mercs2_player::LocomotionInput { move_dir: walk, ..Default::default() };
            self.hero.update(&mut self.ecs, input, &self.ground, STEP);
            if pass {
                crate::locomotion::character_pass(&mut self.ecs, &mut self.rt.havok_game, &mut self.rt.havok, crate::locomotion::Walkers::Hero(&mut self.hero), STEP);
            } else {
                crate::locomotion::follow_humans(&self.ecs, &mut self.rt.havok_game, &mut self.rt.havok);
            }
            self.rt.car_frame(ScriptSeats::of_rows(&[], &[]), None);
            runtime_frame(&mut self.rt, &mut self.ecs, &mut self.player);
        }
    }

    /// The hero runs at the side of a parked car for two seconds: the character pass stops it at the car's side,
    /// half a car's width and its own radius from the car's middle. Controls: without the pass (the step the game
    /// ran before it) the same run goes through the car and out the far side; and the run past the car's end, with
    /// the pass, covers the whole way.
    #[test]
    fn the_hero_stops_at_a_parked_cars_side() {
        let run = |offset: Vec3, pass: bool| {
            let mut w = Walk::beside_the_car(offset);
            let car = w.car_at();
            for _ in 0..120 {
                w.frame(-Vec3::X, pass);
            }
            let end = (w.hero.pos - car, w.car_at() - car);
            let clock = std::time::Instant::now();
            for _ in 0..1000 {
                crate::locomotion::character_pass(&mut w.ecs, &mut w.rt.havok_game, &mut w.rt.havok, crate::locomotion::Walkers::Hero(&mut w.hero), STEP);
            }
            println!("[walk] from {offset:?} pass {pass}: the hero {:?} from the car's start, the car moved {:?}; a pass takes {:?}", end.0, end.1, clock.elapsed() / 1000);
            end
        };
        let (through, _) = run(Vec3::new(4.0, 0.0, 0.0), false);
        assert!(through.x < -3.0, "without the pass the hero runs through the car: {through:?}");
        let (stopped, moved) = run(Vec3::new(4.0, 0.0, 0.0), true);
        assert!(stopped.x > 0.8 && stopped.x < 2.0, "at the car's side: {stopped:?}");
        assert!(stopped.y.abs() < 2.0 && moved.length() < 0.5, "on the ground, and the car stands: {stopped:?} {moved:?}");
        let (past, _) = run(Vec3::new(4.0, 0.0, 8.0), true);
        assert!(past.x < -3.0, "nothing in the way: {past:?}");
    }

    /// The hero dropped on a parked car lands on it, stands there at rest as on the ground, walks off its side and
    /// is on the ground again.
    #[test]
    fn the_hero_stands_on_a_parked_car_and_walks_off() {
        let mut w = Walk::beside_the_car(Vec3::new(0.0, 4.0, 0.0));
        for k in 0..150 {
            w.frame(Vec3::ZERO, true);
            if k % 25 == 24 {
                println!("[roof] {k}: {:?} over the ground {:.3}, {:?}", w.hero.pos, w.hero.pos.y - w.ground.0, w.hero.state);
            }
        }
        let up = w.hero.pos.y - w.ground.0;
        assert!(up > 0.8 && up < 2.5, "on the car, {up} m over the ground");
        let held = w.hero.pos;
        for _ in 0..60 {
            w.frame(Vec3::ZERO, true);
            assert_eq!(w.hero.state, mercs2_player::CharacterState::OnGround);
        }
        assert!((w.hero.pos - held).length() < 0.05, "at rest: {:?}", w.hero.pos - held);
        for _ in 0..120 {
            w.frame(Vec3::X, true);
        }
        assert!((w.hero.pos.y - w.ground.0).abs() < 1e-3 && w.hero.pos.x - w.car_at().x > 2.0, "off the side: {:?}", w.hero.pos - w.car_at());
    }

    /// A hero whose proxy is in the car (as after a seat) and whose entity an exit puts beside it is beside it, at
    /// once and after, and walks away; the cast from the old place does not hold it in the car.
    #[test]
    fn a_hero_put_beside_its_car_is_not_held_in_it() {
        let mut w = Walk::beside_the_car(Vec3::new(0.0, 0.3, 0.0));
        let door = Vec3::new(w.car_at().x + 1.7, w.ground.0, w.car_at().z);
        w.hero.place(&mut w.ecs, door);
        w.frame(Vec3::ZERO, true);
        assert!((w.hero.pos - door).length() < 0.1, "beside the car: {:?}", w.hero.pos - door);
        for _ in 0..60 {
            w.frame(Vec3::X, true);
        }
        assert!(w.hero.pos.x - door.x > 3.0, "walked off: {:?}", w.hero.pos - door);
    }

    /// Two humans on foot are solid to each other: the hero running at a standing one never comes closer than their
    /// two radii. Control: without the pass it runs through it.
    #[test]
    fn the_hero_does_not_run_through_another_human() {
        let run = |pass: bool| {
            let mut w = Walk::beside_the_car(Vec3::new(4.0, 0.0, 9.0));
            let at = w.hero.pos - Vec3::X * 2.5;
            let other = w.ecs.spawn((mercs2_core::Transform::from_translation(at),));
            crate::locomotion::activate_human(&mut w.ecs, &mut w.rt.havok_game, &mut w.rt.havok, other, 0x4000_6000, &super::tests::mattias(), at, crate::locomotion::Riding::OnFoot).unwrap_or_else(|e| panic!("{e}"));
            let mut nearest = f32::MAX;
            for _ in 0..90 {
                w.frame(-Vec3::X, pass);
                let d = w.hero.pos - w.ecs.get::<&mercs2_core::Transform>(other).expect("the other human").translation;
                nearest = nearest.min(Vec3::new(d.x, 0.0, d.z).length());
            }
            println!("[humans] pass {pass}: nearest {nearest:.3} m, radius {}", super::tests::mattias().proxy_capsule_radius);
            nearest
        };
        let radii = 2.0 * super::tests::mattias().proxy_capsule_radius;
        assert!(run(false) < 0.2, "without the pass the hero runs through");
        assert!(run(true) > radii - 0.02, "the two capsules never overlap");
    }

    /// A car set rolling at a standing hero shoves it along ahead of its nose instead of running through it.
    /// Control: the same without the pass ends with the hero behind the nose, inside or past the car.
    #[test]
    fn a_rolling_car_shoves_the_hero_ahead() {
        let run = |pass: bool| {
            let mut w = Walk::beside_the_car(Vec3::ZERO);
            let nose = Vec3::from_slice(&w.rt.havok.motion(w.car).rotation[2][..3]);
            let start = w.car_at() + nose * 5.0;
            w.hero.place(&mut w.ecs, Vec3::new(start.x, w.ground.0, start.z));
            let mut ahead = Vec::new();
            for _ in 0..60 {
                w.rt.havok.motion_mut(w.car).set_linear_velocity([nose.x * 6.0, 0.0, nose.z * 6.0, 0.0]);
                w.rt.havok.activate(w.car);
                w.frame(Vec3::ZERO, pass);
                ahead.push((w.hero.pos - w.car_at()).dot(nose));
            }
            println!("[shove] pass {pass}: ahead of the car's middle {:?}", ahead.iter().step_by(10).collect::<Vec<_>>());
            *ahead.last().expect("60 frames")
        };
        assert!(run(false) < 0.5, "without the pass the car runs through");
        let ahead = run(true);
        assert!(ahead > 1.8 && ahead < 4.0, "kept ahead of the nose: {ahead}");
    }

    /// [`HavokGame::sync_cars`] tears down a car whose entity went before it puts in the car built for an entity of
    /// the same guid, so a car hibernated and woken again between two steps (a new entity, the same owner guid) goes
    /// back in: the frame runs, the new entity's build is taken and its car is in the world.
    #[test]
    fn a_car_respawned_between_steps_goes_back_in() {
        const GUID: u32 = 0x4004_9FBC;
        const HERO: u32 = 0x4000_5398;
        let (mut rt, mut ecs, mut player, e, _) = driven_car_runtime();
        let (_, mut other, _, e2, _) = driven_car_runtime();
        let rebuilt = other.remove_one::<CarBuilt>(e2).expect("the second runtime's build");
        let sit = |rt: &mut crate::runtime::GameRuntime| rt.car_frame(ScriptSeats::of_rows(&[(GUID, 0x4004_9FC6, Some(1), vec![(HERO, 0)])], &[]), Some(u64::from(GUID)));
        for _ in 0..2 {
            sit(&mut rt);
            runtime_frame(&mut rt, &mut ecs, &mut player);
        }
        assert!(rt.havok_game.car(GUID).is_some(), "the first entity's car");
        let t = *ecs.get::<&mercs2_core::Transform>(e).expect("the car entity");
        ecs.despawn(e).expect("the car entity");
        let e3 = crate::spawn::spawn_default_vehicle(&mut ecs, mercs2_vehicle::components::VehicleClass::Car, GUID, t);
        ecs.insert_one(e3, rebuilt).expect("the new car entity");
        sit(&mut rt);
        runtime_frame(&mut rt, &mut ecs, &mut player);
        assert!(ecs.get::<&CarBuilt>(e3).is_err(), "the new entity's build went in");
        assert!(rt.havok_game.car(GUID).is_some(), "the new entity's car");
        assert_eq!(rt.havok_game.car_entities.len(), 1, "one car entity: the old one's car was torn down");
    }

    // ---- N11: the ground query and the shape ray cast through the port's own terrain cells ----------
    //
    // The tables (`gate_data/n11_raycast/`) hold numbers the exe's bytes gave on the captures' terrain
    // cells, no geometry; the cells here are the port's, built from vz.wad by `fixed_unit` as a terrain
    // owner's and registered in the cell table by `HavokGame::insert_terrain_unit`. Generators (notes repo):
    // `cells_*.bin` <https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n11/gate/cell_table.py>,
    // `ground_*.bin` <https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n11/gate/ground_table.py>,
    // `shape_*.bin` <https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n11/gate/shape_ray_table.py>
    // (from the full output of `n11/gates/gate_shape_ray.py`, every row of which matched its
    // transcription).

    /// A table reader.
    struct N11<'a>(&'a [u8]);

    impl N11<'_> {
        fn bytes(&mut self, n: usize) -> &[u8] {
            let (a, b) = self.0.split_at(n);
            self.0 = b;
            a
        }
        fn u8(&mut self) -> u8 {
            self.bytes(1)[0]
        }
        fn u16(&mut self) -> u16 {
            u16::from_le_bytes(self.bytes(2).try_into().expect("two bytes"))
        }
        fn u32(&mut self) -> u32 {
            u32::from_le_bytes(self.bytes(4).try_into().expect("four bytes"))
        }
        fn u64(&mut self) -> u64 {
            u64::from_le_bytes(self.bytes(8).try_into().expect("eight bytes"))
        }
        fn u32s<const N: usize>(&mut self) -> [u32; N] {
            std::array::from_fn(|_| self.u32())
        }
        fn header(&mut self, magic: &[u8; 4]) -> usize {
            assert_eq!(self.bytes(4), magic);
            assert_eq!(self.u32(), 1, "table version");
            self.u32() as usize
        }
        fn names(&mut self) -> Vec<String> {
            (0..self.u32()).map(|_| {
                let n = self.u8() as usize;
                String::from_utf8(self.bytes(n).to_vec()).expect("an ASCII name")
            }).collect()
        }
    }

    /// FNV-1a 64, the generators' hash.
    fn fnv(bytes: &[u8]) -> u64 {
        bytes.iter().fold(0xCBF2_9CE4_8422_2325, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01B3))
    }

    fn fnv_u32s(v: &[u32]) -> u64 {
        fnv(&v.iter().flat_map(|k| k.to_le_bytes()).collect::<Vec<u8>>())
    }

    /// The capture `20261103_new-game-first-mission-start` (NG) and `20261021_chris-jacobs-flying-winch` (WI).
    const N11_CAPTURES: [(&str, &[u8], &[u8], &[u8]); 2] = [
        ("NG", include_bytes!("../gate_data/n11_raycast/cells_NG.bin"), include_bytes!("../gate_data/n11_raycast/ground_NG.bin"), include_bytes!("../gate_data/n11_raycast/shape_NG.bin")),
        ("WI", include_bytes!("../gate_data/n11_raycast/cells_WI.bin"), include_bytes!("../gate_data/n11_raycast/ground_WI.bin"), include_bytes!("../gate_data/n11_raycast/shape_WI.bin")),
    ];

    /// What a capture's cell holds (`cell_table.py`), as the words the port's cell is compared with, in
    /// the table's order; and its slot.
    fn captured_cells(table: &[u8]) -> Vec<(usize, Vec<(String, u64)>)> {
        let mut r = N11(table);
        let n = r.header(b"N11C");
        let cells = (0..n)
            .map(|_| {
                let slot = r.u16() as usize;
                let mut f: Vec<(String, u64)> = Vec::new();
                let mut put = |name: &str, v: u64| f.push((name.to_string(), v));
                for (k, v) in r.u32s::<3>().into_iter().enumerate() {
                    put(&format!("translation[{k}]"), v.into());
                }
                for (k, v) in r.u32s::<12>().into_iter().enumerate() {
                    put(&format!("rotation[{k}]"), v.into());
                }
                for (k, v) in r.u32s::<6>().into_iter().enumerate() {
                    put(&format!("box[{k}]"), v.into());
                }
                let children = r.u32();
                put("children", children.into());
                for (k, v) in r.u32s::<8>().into_iter().enumerate() {
                    put(&format!("enabled[{k}]"), v.into());
                }
                for k in 0..children {
                    put(&format!("child {k} filter info"), r.u32().into());
                }
                put("code length", r.u32().into());
                put("code FNV", r.u64());
                for (k, v) in r.u32s::<4>().into_iter().enumerate() {
                    put(&format!("codeInfoCopy[{k}]"), v.into());
                }
                for (k, v) in r.u32s::<4>().into_iter().enumerate() {
                    put(&format!("hkpMoppCode codeInfo[{k}]"), v.into());
                }
                put("disableWelding", r.u8().into());
                put("radius", r.u32().into());
                let subparts = r.u32();
                put("subparts", subparts.into());
                for s in 0..subparts {
                    for (k, v) in r.u32s::<8>().into_iter().enumerate() {
                        put(&format!("subpart {s} frame[{k}]"), v.into());
                    }
                    put(&format!("subpart {s} triangles"), r.u32().into());
                    put(&format!("subpart {s} triangles FNV"), r.u64());
                    put(&format!("subpart {s} extremal vertices"), r.u32().into());
                    put(&format!("subpart {s} extremal FNV"), r.u64());
                }
                put("pool vertices used", r.u32().into());
                put("pool FNV", r.u64());
                (slot, f)
            })
            .collect();
        assert!(r.0.is_empty());
        cells
    }

    /// The same words of the port's cell body `e`.
    fn port_cell(rig: &Rig, e: usize) -> Vec<(String, u64)> {
        use mercs2_physics::hkp::shape::ChildShape;
        let mut f: Vec<(String, u64)> = Vec::new();
        let mut put = |name: &str, v: u64| f.push((name.to_string(), v));
        let m = rig.world.motion(e);
        for k in 0..3 {
            put(&format!("translation[{k}]"), m.translation[k].to_bits().into());
        }
        for (k, v) in m.rotation.iter().flatten().enumerate() {
            put(&format!("rotation[{k}]"), v.to_bits().into());
        }
        let b = cell_box(&rig.world, e);
        for (k, v) in [b.min[0], b.min[1], b.min[2], b.max[0], b.max[1], b.max[2]].into_iter().enumerate() {
            put(&format!("box[{k}]"), v.to_bits().into());
        }
        let RootShape::List(list) = &rig.world.narrowphase.body(e).shape else { panic!("entity {e}: a terrain cell's root is a list") };
        put("children", list.children.len() as u64);
        for (k, v) in list.enabled_children.iter().enumerate() {
            put(&format!("enabled[{k}]"), (*v).into());
        }
        for (k, c) in list.children.iter().enumerate() {
            put(&format!("child {k} filter info"), c.collision_filter_info.into());
        }
        let ChildShape::Mopp(mopp) = &list.children[0].shape else { panic!("entity {e}: the cell's child 0 is a MOPP") };
        put("code length", mopp.code.len() as u64);
        put("code FNV", fnv(&mopp.code));
        let info = [mopp.info.offset[0], mopp.info.offset[1], mopp.info.offset[2], mopp.info.ints_per_unit];
        for prefix in ["codeInfoCopy", "hkpMoppCode codeInfo"] {
            for (k, v) in info.iter().enumerate() {
                put(&format!("{prefix}[{k}]"), v.to_bits().into());
            }
        }
        let mesh = &mopp.mesh;
        put("disableWelding", mesh.disable_welding.into());
        put("radius", mesh.radius.to_bits().into());
        put("subparts", mesh.subparts.len() as u64);
        let mut top = None;
        for (s, sp) in mesh.subparts.iter().enumerate() {
            for (k, v) in sp.origin.iter().chain(&sp.scale).enumerate() {
                put(&format!("subpart {s} frame[{k}]"), v.to_bits().into());
            }
            put(&format!("subpart {s} triangles"), sp.triangles.len() as u64);
            let records: Vec<u8> = sp.triangles.iter().flat_map(|t| t.indices.iter().chain([&t.extrusion]).flat_map(|v| v.to_le_bytes())).collect();
            put(&format!("subpart {s} triangles FNV"), fnv(&records));
            put(&format!("subpart {s} extremal vertices"), sp.aabb_vertices.len() as u64);
            put(&format!("subpart {s} extremal FNV"), fnv(&sp.aabb_vertices.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>()));
            top = sp.triangles.iter().flat_map(|t| t.indices).max().map(usize::from).max(top);
        }
        let used = top.map_or(0, |t| t + 1);
        put("pool vertices used", used as u64);
        let pool: Vec<u8> = mesh.pool.get(..used).unwrap_or_else(|| panic!("entity {e}: a pool of {} vertices under triangles that use {used}", mesh.pool.len())).iter().flatten().flat_map(|v| v.to_le_bytes()).collect();
        put("pool FNV", fnv(&pool));
        f
    }

    /// A capture's live slots in the order its cells' owners took their system groups (the high half of
    /// child 0's filter info, which the build's counter hands out two by two, `FUN_0041AF50`), and the
    /// counter before the first of them.
    fn build_order(captured: &[(usize, Vec<(String, u64)>)]) -> (Vec<usize>, u16) {
        let group = |f: &[(String, u64)]| (f.iter().find(|(n, _)| n == "child 0 filter info").expect("a cell's list has a child").1 >> 16) as u16;
        let mut by: Vec<(u16, usize)> = captured.iter().map(|(s, f)| (group(f), *s)).collect();
        by.sort_unstable();
        (by.iter().map(|&(_, s)| s).collect(), by[0].0 - 1)
    }

    /// The port's terrain of a capture: every placed hi-res tile whose position's cell is a live slot of
    /// the capture, built in the order `slots` gives by `fixed_unit` as a terrain owner's at the tile's
    /// transform, the system-group counter starting at `counter`, and woken as a terrain unit (unit = its
    /// slot), so that its bodies enter the cell table. A slot no tile, or two tiles, are placed in is an
    /// error.
    fn capture_terrain(w: &mut crate::wad::Wad, slots: &[usize], mut counter: u16) -> Rig {
        let cell = |v: f32| ((v * f32::from_bits(0x3B23_D70A)).floor() as i32 + 10) as usize;
        let mut by_slot: std::collections::BTreeMap<usize, Vec<mercs2_formats::placement::TerrainTile>> = Default::default();
        for t in tiles() {
            let s = cell(t.pos[2]) * 20 + cell(t.pos[0]);
            if slots.contains(&s) {
                by_slot.entry(s).or_default().push(t);
            }
        }
        let mut r = Rig::default();
        for &s in slots {
            let placed = by_slot.get(&s).map_or(&[][..], |v| v.as_slice());
            let [tile] = placed else { panic!("slot {s}: {} placed hi-res tiles: {:?}", placed.len(), placed.iter().map(|t| (t.terrainmesh_hash, t.pos)).collect::<Vec<_>>()) };
            let model = tile_model(w, tile.terrainmesh_hash);
            let (bodies, _) = tile_bodies(&model, tile, &mut counter);
            r.terrain(s as u64, bodies, (Vec3::from(tile.pos), Quat::from_array(tile.quat)));
        }
        r.game.flush(&mut r.world);
        r
    }

    /// The slot each body of the port's cell table is in.
    fn port_slots(r: &Rig) -> std::collections::BTreeMap<usize, usize> {
        r.game.cells.entries().map(|(s, e)| (e, s)).collect()
    }

    /// The port's terrain cells are the captures' cells: for each capture, the slots the cell table holds
    /// are the capture's, and each cell's body transform, root-shape box (against the exe's
    /// `FUN_0041E6A0` on the capture), list (its children's filter infos, whose system groups the cells
    /// get when they are built in the order the captured groups give, from the counter before the first),
    /// MOPP code and codeInfo and `WpMeshShape16` (frames, triangle records, extremal lists, the pool the
    /// triangles use) are the captured cell's, word for word.
    #[test]
    fn the_ports_terrain_cells_are_the_captures() {
        let mut w = open_vz_wad();
        let mut differ = Vec::new();
        for (capture, cells, _, _) in N11_CAPTURES {
            let captured = captured_cells(cells);
            let slots: Vec<usize> = captured.iter().map(|c| c.0).collect();
            let (order, counter) = build_order(&captured);
            let r = capture_terrain(&mut w, &order, counter);
            let held: Vec<usize> = r.game.cells.entries().map(|(s, _)| s).collect();
            assert_eq!(held, slots, "{capture}: the cell table's slots");
            for ((slot, want), (_, e)) in captured.iter().zip(r.game.cells.entries()) {
                let got = port_cell(&r, e);
                assert_eq!(got.iter().map(|g| &g.0).collect::<Vec<_>>(), want.iter().map(|g| &g.0).collect::<Vec<_>>(), "{capture} slot {slot}: the fields");
                for ((name, g), (_, c)) in got.iter().zip(want) {
                    if g != c {
                        differ.push(format!("{capture} slot {slot}: {name} port 0x{g:X} capture 0x{c:X}"));
                    }
                }
            }
            println!("[n11-cells] {capture}: {} cells compared", captured.len());
        }
        assert!(differ.is_empty(), "the port's cells differ from the captures':\n{}", differ.join("\n"));
    }

    /// `FUN_004423A0` through the port's cells against the exe on each capture's cells: 3,478 (NG) and
    /// 3,273 (WI) points (interior, cell borders and their float neighbours, dead cells a neighbour
    /// answers, off-table and huge values, centres and |dx| = |dz| ties, steep triangles, vertices, edge
    /// midpoints, the boats' captured places, a 50 m grid over every cell). Per point AL, h, the normal,
    /// the cells cast at in order, the triangle calls, the opcodes (count and hash) and the keys fetched
    /// (count and hash) equal.
    #[test]
    fn the_ground_query_through_the_ports_cells_equals_the_executable() {
        let mut w = open_vz_wad();
        for (capture, cells, ground, _) in N11_CAPTURES {
            let (order, counter) = build_order(&captured_cells(cells));
            let r = capture_terrain(&mut w, &order, counter);
            let slot_of = port_slots(&r);
            let mut t = N11(ground);
            let n = t.header(b"N11G");
            let cats = t.names();
            let (mut hits, mut neighbours) = (0, 0);
            for i in 0..n {
                let cat = &cats[t.u8() as usize];
                let (x, z) = (f32::from_bits(t.u32()), f32::from_bits(t.u32()));
                let want_answer = (t.u8() != 0, t.u32(), t.u32s::<3>());
                let want_cells: Vec<usize> = (0..t.u8()).map(|_| t.u16() as usize).collect();
                let want_trace = (t.u32() as usize, (t.u32() as usize, t.u64()), (t.u32() as usize, t.u64()));
                let mut trace = GroundTrace::default();
                let g = r.game.ground_traced(&r.world, x, z, Some(&mut trace)).unwrap_or_else(|e| panic!("{capture} row {i}: {e}"));
                let got_cells: Vec<usize> = trace.cells.iter().map(|e| slot_of[e]).collect();
                let ray = &trace.ray;
                let got_trace = (ray.triangles, (ray.ops.len(), fnv(&ray.ops)), (ray.keys.len(), fnv_u32s(&ray.keys)));
                let ctx = format!("{capture} row {i} ({cat}) at ({x}, {z}), cells {want_cells:?}");
                assert_eq!((g.al, g.h.to_bits(), g.normal.map(f32::to_bits)), want_answer, "{ctx}: AL, h, n");
                assert_eq!(got_cells, want_cells, "{ctx}: the cells cast at");
                assert_eq!(got_trace, want_trace, "{ctx}: triangles, opcodes, keys");
                hits += usize::from(g.al);
                neighbours += usize::from(g.al && got_cells.len() > 1);
            }
            assert!(t.0.is_empty());
            println!("[n11-ground] {capture}: {n} points equal, {hits} hits, {neighbours} answered by a neighbour");
        }
    }

    /// 3-D rays in shape space through the port's cells' root lists (and their MOPP children directly)
    /// against the exe on the captures' cells: 6,440 (NG) and 5,520 (WI) rays — random, down, short,
    /// up (back faces), horizontal, along the axes, aimed at vertices and edges, across the whole cell,
    /// zero length, non-zero w lanes, incoming fractions equal / one ulp above / half / zero, index 2.
    /// Per ray the answer, the triangle calls, the opcode count and the ordered keys fetched equal.
    #[test]
    fn the_shape_rays_through_the_ports_cells_equal_the_executable() {
        use mercs2_physics::hkp::raycast::{CastRay, RayInput, RayOutput, RayTrace, NO_KEY};
        use mercs2_physics::hkp::shape::ChildShape;
        let mut w = open_vz_wad();
        let mut ops_seen = std::collections::BTreeSet::new();
        let mut ops_present = std::collections::BTreeSet::new();
        for (capture, cells, _, shape) in N11_CAPTURES {
            let (order, counter) = build_order(&captured_cells(cells));
            let r = capture_terrain(&mut w, &order, counter);
            let body_of: std::collections::BTreeMap<usize, usize> = r.game.cells.entries().collect();
            for &e in body_of.values() {
                let RootShape::List(l) = &r.world.narrowphase.body(e).shape else { panic!("a terrain cell's root is a list") };
                let ChildShape::Mopp(m) = &l.children[0].shape else { panic!("a terrain cell's child 0 is a MOPP") };
                ops_present.extend(code_opcodes(&m.code));
            }
            let mut t = N11(shape);
            let n = t.header(b"N11R");
            let cats = t.names();
            for i in 0..n {
                let cat = &cats[t.u8() as usize];
                let (slot, kind) = (t.u16() as usize, t.u8());
                let (from, to): ([u32; 4], [u32; 4]) = (t.u32s(), t.u32s());
                let hf = f32::from_bits(t.u32());
                let want = (t.u8() != 0, t.u32(), t.u32s::<4>(), t.u32s::<8>(), t.u8());
                let (tri, ops) = (t.u32() as usize, t.u32() as usize);
                let keys: Vec<u32> = (0..t.u32()).map(|_| t.u32()).collect();
                let idx2 = cat == "idx2";
                let shape_keys = if idx2 { [0x1111_1111, 0x2222_2222, 0x3333_3333, 0x4444_4444, 0x5555_5555, 0x6666_6666, 0x7777_7777, 0x8888_8888] } else { [NO_KEY, 0, 0, 0, 0, 0, 0, 0] };
                let mut out = RayOutput { normal: [0x7FA0_0010u32, 0x7FA0_0011, 0x7FA0_0012, 0x7FA0_0013].map(f32::from_bits), hit_fraction: hf, extra_info: NO_KEY, shape_keys, shape_key_index: if idx2 { 2 } else { 0 } };
                let input = RayInput { from: from.map(f32::from_bits), to: to.map(f32::from_bits), filter_info: 0, filter: None };
                let root = &r.world.narrowphase.body(body_of[&slot]).shape;
                let mut trace = RayTrace::default();
                let hit = match (kind, root) {
                    (0, _) => root.cast_ray_traced(&input, &mut out, Some(&mut trace)),
                    (1, RootShape::List(l)) => match &l.children[0].shape {
                        ChildShape::Mopp(m) => m.cast_ray_traced(&input, &mut out, Some(&mut trace)),
                        ChildShape::Convex(_) => panic!("slot {slot}: child 0 is a MOPP"),
                    },
                    _ => panic!("slot {slot}: a terrain cell's root is a list"),
                }
                .unwrap_or_else(|e| panic!("{capture} row {i}: {e}"));
                let got = (hit, out.hit_fraction.to_bits(), out.normal.map(f32::to_bits), out.shape_keys, out.shape_key_index as u8);
                let ctx = format!("{capture} row {i} ({cat}, slot {slot})");
                assert_eq!(got, want, "{ctx}: the answer");
                assert_eq!(trace.keys, keys, "{ctx}: the keys fetched in order");
                assert_eq!((trace.triangles, trace.ops.len()), (tri, ops), "{ctx}: triangle calls, opcodes");
                ops_seen.extend(trace.ops.iter().copied());
            }
            assert!(t.0.is_empty());
            println!("[n11-shape] {capture}: {n} rays equal");
        }
        println!("[n11-shape] opcodes dispatched: {ops_seen:02X?}");
        assert_eq!(ops_seen, ops_present, "the rays dispatch every opcode the captured cells' codes hold");
    }

    /// Every opcode a MOPP code's tree holds: a walk of every child from pc 0 through
    /// `mercs2_formats::mopp::instruction`.
    fn code_opcodes(code: &[u8]) -> std::collections::BTreeSet<u8> {
        use mercs2_formats::mopp::{instruction, Instruction};
        let (mut ops, mut seen, mut stack) = (std::collections::BTreeSet::new(), std::collections::HashSet::new(), vec![0usize]);
        while let Some(mut pc) = stack.pop() {
            while seen.insert(pc) {
                let (ins, next) = instruction(code, pc).unwrap_or_else(|e| panic!("{e}"));
                ops.insert(code[pc]);
                pc = match ins {
                    Instruction::Return | Instruction::Terminal(_) => break,
                    Instruction::Invalid(op) => panic!("opcode 0x{op:02X} at {pc}"),
                    Instruction::Jump { target } => target,
                    Instruction::JumpChunk { chunk } => (chunk as usize) << 9,
                    Instruction::Split { inline, offset, .. } | Instruction::Diagonal { inline, offset, .. } | Instruction::SplitOne { inline, offset, .. } => {
                        stack.push(offset);
                        inline
                    }
                    _ => next,
                };
            }
        }
        ops
    }

    /// A terrain owner's unit removed (its destructor's clear, `0x602E00`) leaves its slot empty, so the
    /// query there falls to a neighbour or misses; woken again, its cell answers as before. On the NG
    /// capture's cells, at the opening boat's place (slot 305).
    #[test]
    fn a_removed_terrain_unit_leaves_the_cell_table() {
        let mut w = open_vz_wad();
        let captured = captured_cells(N11_CAPTURES[0].1);
        let (order, counter) = build_order(&captured);
        let mut r = capture_terrain(&mut w, &order, counter);
        let (x, z) = (f32::from_bits(0xC4D7_DEED), f32::from_bits(0x4501_4CA7));
        let before = r.game.ground(&r.world, x, z).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((before.al, before.h.to_bits()), (true, 0xC2C6_AB70));
        r.game.remove_unit(&mut r.world, 305).unwrap_or_else(|e| panic!("{e}"));
        assert!(r.game.cells.entries().all(|(s, _)| s != 305), "slot 305 cleared");
        assert_eq!(r.game.cells.entries().count(), captured.len() - 1, "only its slot");
        let mut trace = GroundTrace::default();
        let gone = r.game.ground_traced(&r.world, x, z, Some(&mut trace)).unwrap_or_else(|e| panic!("{e}"));
        let slot_of = port_slots(&r);
        println!("[n11-remove] without slot 305: AL {} h {} from the cells {:?}", gone.al, gone.h, trace.cells.iter().map(|e| slot_of[e]).collect::<Vec<_>>());
        assert!(!trace.cells.iter().any(|e| slot_of[e] == 305));
        assert_ne!((gone.al, gone.h.to_bits()), (true, 0xC2C6_AB70));
        let tile = tiles().into_iter().find(|t| t.terrainmesh_hash == CELL_MODEL).expect("the cell is placed");
        let model = tile_model(&mut w, CELL_MODEL);
        let mut counter = 4;
        let (bodies, _) = tile_bodies(&model, &tile, &mut counter);
        r.terrain(305, bodies, (Vec3::from(tile.pos), Quat::from_array(tile.quat)));
        let again = r.game.ground(&r.world, x, z).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(again, before);
    }

    /// Every placed hi-res terrain tile of `layers_static` builds (as a terrain owner's) bodies whose
    /// root is a list of MOPP children only, the shapes whose castRay is ported; a tile whose cell held
    /// another child would make the ground query a hard error wherever it is cast at. Prints the census.
    #[test]
    fn every_placed_terrain_tiles_cell_is_a_list_of_mopps() {
        use mercs2_physics::hkp::shape::ChildShape;
        let mut w = open_vz_wad();
        let mut models: HashMap<u32, UnitModel> = HashMap::new();
        let (mut tiles_built, mut bodies_seen, mut other) = (0, 0, Vec::new());
        for t in tiles() {
            let m = models.entry(t.terrainmesh_hash).or_insert_with(|| tile_model(&mut w, t.terrainmesh_hash));
            let mut counter = 4;
            let (bodies, _) = tile_bodies(m, &t, &mut counter);
            tiles_built += 1;
            for b in &bodies {
                bodies_seen += 1;
                match &b.shape {
                    RootShape::List(l) if l.children.iter().all(|c| matches!(c.shape, ChildShape::Mopp(_))) => {}
                    s => other.push(format!("terrainmesh 0x{:08X} at {:?}: root type {}", t.terrainmesh_hash, t.pos, s.shape_type())),
                }
            }
        }
        println!("[n11-census] {tiles_built} placed terrain tiles ({} models), {bodies_seen} bodies", models.len());
        assert!(other.is_empty(), "{}", other.join("\n"));
    }

    /// The opening boat's ground: the NG capture's Speed Boat actor `0x1F232400` holds `+0x15C` =
    /// `0xC2C6AB70`; the boat's pre-step at its captured body place, with the ground query through the
    /// port's cells, stores the same bits, and the query itself answers AL 1 with them.
    #[test]
    fn the_opening_boats_ground_is_the_captures() {
        let mut w = open_vz_wad();
        let (order, counter) = build_order(&captured_cells(N11_CAPTURES[0].1));
        let r = capture_terrain(&mut w, &order, counter);
        let (mut boat, body) = speed_boat(&mut w);
        let p = body.body.motion.translation;
        let g = r.game.ground(&r.world, p[0], p[2]).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((g.al, g.h.to_bits()), (true, 0xC2C6_AB70));
        let water = level_water();
        let around = crate::riding::BoatAround { water: &crate::riding::Waters { water: &water }, terrain: &r.game, world: &r.world };
        boat.pre_step(&body.body.motion, &BoatInput { throttle: 0.0, brake: 0.0, turn: 0.0, handbrake: 0.0 }, &around, STEP, true).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(boat.ground.to_bits(), 0xC2C6_AB70, "actor +0x15C");
    }
}
