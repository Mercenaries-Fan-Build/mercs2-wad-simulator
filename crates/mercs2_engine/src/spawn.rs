//! The ECS entity shapes a template becomes: a plain rendered **prop**, a drivable **vehicle** or an
//! AI **character**. A template's [`Archetype`] is the physics component it carries
//! (`game_world::unit_archetype`); the streaming executor's runtime-spawn activation (every
//! population and `Pg.Spawn` unit) builds the entity with [`spawn_default_vehicle`] /
//! [`spawn_character`].

use mercs2_core::glam::Vec3;
use mercs2_core::{Entity, Transform, World};
use crate::vehicle::components::{
    ChassisBody, Vehicle, VehicleClass, VehicleControls, VehicleRuntime, VehicleTuning, Wheel, WheelSet,
};
use crate::vehicle::lua_surface::{default_car_seating, spawn_vehicle};

/// The ECS entity shape a template resolves to. Extends as more fleet archetypes land (Weapon, …);
/// today: a rendered prop, a drivable vehicle, or a full AI character.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Archetype {
    /// A static/rendered prop — the render loop attaches Transform + ModelRef.
    Prop,
    /// A drivable vehicle of the given class — a full fleet bundle the drive system moves.
    Vehicle(VehicleClass),
    /// A human: a template carrying `_HumanPhysics` (listener idx16). Its activation builds what the
    /// human listeners build ([`spawn_character`]).
    Character,
}

/// Spawn a default drivable vehicle of `class` — the faithful component set `drive_step_system`
/// queries (a standard 4-wheel car layout; tank mass for `Tank`). Tuning defaults (MaxSpeed/suspension)
/// are confirm-live placeholders (the retail field names are stripped, per the vehicle code map).
pub fn spawn_default_vehicle(
    world: &mut World,
    class: VehicleClass,
    handle: u32,
    transform: Transform,
) -> Entity {
    let mass = if class == VehicleClass::Tank { 30_000.0 } else { 1200.0 };
    spawn_vehicle(
        world,
        transform,
        Vehicle::new(class, handle),
        ChassisBody::new(mass),
        VehicleControls::default(),
        car_wheels(),
        VehicleTuning::default(),
        VehicleRuntime::new(),
        default_car_seating(),
    )
}

/// What a human template gives the human its activation builds, read once from the template catalog
/// ([`crate::worldutil::TemplateRecords`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HumanTemplate {
    pub template: u32,
    /// `Health` word 0: RuntimeHealth's max (and cur) at the ModelName listener's complete.
    pub health: f32,
    /// `HumanAnimationSet` `{Gender, CharacterName}`; `{0, 0}` without a record — the AnimationLookup
    /// key builder skips the record when absent, as it skips zero fields (`0x743C06..0x743C2C`).
    pub identity: mercs2_formats::anim_select::AnimIdentity,
    /// `Association`, the faction template key, raw (its id space is `ws-ai`'s relation part's); `None`
    /// without a record.
    pub association: Option<u32>,
}

impl HumanTemplate {
    /// The records of `template`. An error for a template without a `Health` record.
    pub fn of(templates: &crate::worldutil::TemplateRecords, template: u32) -> Result<HumanTemplate, String> {
        let health = *templates
            .health
            .get(&template)
            .ok_or_else(|| format!("human template 0x{template:08X}: no Health record"))?;
        Ok(HumanTemplate {
            template,
            health,
            identity: templates
                .animation_sets
                .get(&template)
                .copied()
                .unwrap_or(mercs2_formats::anim_select::AnimIdentity { gender: 0, character: 0 }),
            association: templates.factions.get(&template).copied(),
        })
    }
}

/// The `(Stance, Action)` a human's HumanStateMachine is created in when no record exists
/// (`FUN_00667CB0`): `Upright` (`mov [esp+0x14], 0x12C07B18` at `0x667E26`) and `Idle`
/// (`mov edi, 0xB4DA003B` at `0x667E18`).
pub const DEFAULT_STANCE: u32 = 0x12C0_7B18;
/// See [`DEFAULT_STANCE`].
pub const DEFAULT_ACTION: u32 = 0xB4DA_003B;
/// `OnLadder`: `0x5E2CD838 + 0xC467B4F2` (`0x667E97..0x667E9C`), a rider whose RiderLink entrance is a ladder.
pub const STANCE_ON_LADDER: u32 = 0x2294_8D2A;
/// `Subdued` (`0x67EAAA1B`, `0x667EB6` / `0x667EC4`): the stance, or with InVehicle the action, of a carried human.
pub const SUBDUED: u32 = 0x67EA_AA1B;
/// `DEAD` (`0x5B50C577`, `0x667EDE`): the action of a human whose SceneObject `+0x1A` bit 0 is set.
pub const ACTION_DEAD: u32 = 0x5B50_C577;
/// `pandemic_hash_m2("Knockdown")` = `"KnockDown"`: the action `Human.Knockdown` (`0x5BD94D`) sets under Upright; its ragdoll word is `FULL`.
pub const ACTION_KNOCKDOWN: u32 = 0x9C9F_3F13;
/// Upright / Knockdown has no clip (its wildcard row's handle `0x74A3B540` is in no AnimationLookup row); the original's `Complete` came
/// 0.280 s after the state was entered (RECORDED, `ai/people_events` 1.2355 to 1.5155 s, `ws-script2c/ev1_orig_changes.txt`; what ends
/// the action node in the exe is not read, INFERRED).
pub const KNOCKDOWN_COMPLETE_SECONDS: f32 = 0.28;

/// What the Carryable lookup `FUN_00667CB0` makes (`0x667D83`, own-else-template) finds for a human the port builds:
/// nothing. No worldentity template carries the class (`mercs2_probe we-template --class Carryable`: "no component
/// class"), and its one creator is the HumanAnimationSystem deactivate saving a carried object (`0x668206`), which runs
/// on a human that already existed.
pub const CARRIED: bool = false;

/// The `(Stance, Action)` idx42 creates a human's HumanStateMachine in when the human has none (`FUN_00667CB0`,
/// `0x667E18..0x667EE5`):
/// - Upright, Idle ([`DEFAULT_STANCE`], [`DEFAULT_ACTION`]);
/// - with a RiderLink row for the human (`0x648D80` on the riders' index `0xDF8458`, `0x667E32`; `rider` its record's three
///   words): InVehicle, or OnLadder when the record's `+8` entrance is non-zero, its `+4` is not 3 and `ladder(entrance)`,
///   the entrance's EntranceParameters `+0x18` bit 2 (`bLadder`, `0x667E6C..0x667E8B`);
/// - `carried` (the `0x17BE758` row with a non-zero `+0`, `0x667D8A..0x667DA2`): an InVehicle human's action becomes
///   [`SUBDUED`], any other's stance does (`0x667EA5..0x667ECB`);
/// - `dead` (SceneObject `+0x1A` bit 0, `0x667ED8`): the action becomes [`ACTION_DEAD`].
pub fn hsm_creation(rider: Option<[u32; 3]>, ladder: &dyn Fn(u32) -> bool, carried: bool, dead: bool) -> (u32, u32) {
    use mercs2_formats::anim_select::STANCE_IN_VEHICLE;
    let mut stance = DEFAULT_STANCE;
    let mut action = DEFAULT_ACTION;
    if let Some(w) = rider {
        stance = if w[2] != 0 && w[1] != 3 && ladder(w[2]) { STANCE_ON_LADDER } else { STANCE_IN_VEHICLE };
    }
    if carried {
        if stance == STANCE_IN_VEHICLE {
            action = SUBDUED;
        } else {
            stance = SUBDUED;
        }
    }
    if dead {
        action = ACTION_DEAD;
    }
    (stance, action)
}

/// Build the human an activation completes, the human listeners' completes in listener-index order
/// ([`docs/reverse_engineer/npc_actors/activation.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/npc_actors/activation.md) §1.4):
/// - idx4 ModelName `0x6696A0`: the model (`ModelRef`), and RuntimeHealth with max = cur = the
///   template's `Health` word 0;
/// - idx42 HumanAnimationSystem `0x6686C0` → `FUN_00667CB0`: the RTHuman record
///   ([`mercs2_core::RtHuman::at_creation`] from the spawn rotation) and the animation controller
///   (`HumanAnimationSet` with the template's `{Gender, CharacterName}`, `AnimController`).
///
/// Not built here: idx16 `_HumanPhysics` (the body, `ws-ground`'s actor), idx21 Ai / idx29 Stimulus
/// (the template's AI records, `ws-ai`'s decode), idx81 EquipmentLink / idx85 SoundEffect / idx89
/// ObjectScript, and the HumanStateMachine: idx42 creates it when the human has none, in the state its RiderLink
/// row and its SceneObject row give ([`hsm_creation`], [`human_animation_complete`]), so it is not made before.
/// The `Association` goes on raw as `AiFaction`. Deliberately **not** `PlayerControlled`: retail possession is
/// applied on *attach* (`FUN_006A4060` writes the character GUID to `player+0x20` at `0x006A422E`), never here.
pub fn spawn_character(world: &mut World, human: &HumanTemplate, model: u32, transform: Transform) -> Entity {
    use crate::anim::{AnimController, HumanAnimationSet};
    use mercs2_core::{Health, Human, RtHuman};

    let e = world.spawn((
        transform,
        mercs2_core::ModelRef { model },
        Health::new(human.health),
        Human,
        RtHuman::at_creation(Some(transform.rotation), CARRIED),
        HumanAnimationSet::new(human.identity.gender, human.identity.character),
        AnimController::default(),
    ));
    if let Some(a) = human.association {
        let _ = world.insert_one(e, crate::ai::AiFaction(a));
    }
    e
}

/// `pandemic_hash_m2("Civ")`: the label `0x689790` looks for over the entity's and its template's `Label` records (the
/// inherit walk `0x6499F0(0xDF8108, 1, 1)`, compare at `0x689803`); found, the controller's `+0xC2` is set.
pub const LABEL_CIV: u32 = 0xDCC8_B14D;

/// The four AnimationLookup handles the stance dispatcher hands the civilian node's Init (`push 0x00CFFECC` at `0x689C9D`):
/// S0 run, S1 jog, S2 walk, S3 idle.
pub const CIV_HANDLES: [u32; 4] = [0xF71C_4238, 0xB99A_D3B3, 0x695F_945A, 0x5AAC_9B8D];

/// `[0xB9854C]`: the fade-in time of the top track that carries an Upright stance node (`0x689BED`), seconds.
const UPRIGHT_TRACK_FADE: f32 = f32::from_bits(0x3E4C_CCCD);

/// The stances `0x689B90` builds a `0x1610`-byte node for that are not ported: `(stance, branch, vtable)`. The crouched
/// stance (`0xC8886020`, branch `0x689D47`, vtable `0xBD30A0`) is built as [`mercs2_anim::soldier::SoldierClass::Crouched`].
const STANCES_1610: [(u32, u32, u32); 3] = [(0x4BE8_214B, 0x0068_9C2E, 0x00BD_3160), (0x614D_B965, 0x0068_9CE5, 0x00BD_3100), (0xE7B6_4876, 0x0068_9D1D, 0x00BD_3040)];

/// The stance the dispatcher builds the crouched class for (`0x689D0F`).
pub const CROUCHED_STANCE: u32 = crate::combat::reload::STANCE_CROUCHED;

/// A model's skeleton as a civilian's pose reads it: the bone name hashes in skeleton order (the sampler's reference
/// hashes), the parent indices and the reference pose ([`crate::game_world::model_skeleton_reference`]), the rig the palette
/// is built from ([`crate::mesh::BoneRig`], `ModelAnim.rig`) and each rig bone's skeleton index. The instance records the pose
/// job writes are the model instance's own ([`instance_pose_records`]).
#[derive(Clone, Debug)]
pub struct CivSkeleton {
    pub bone_hashes: Vec<u32>,
    pub parents: Vec<i16>,
    pub reference: Vec<mercs2_anim::graph::BonePose>,
    pub rig: Vec<crate::mesh::BoneRig>,
    /// Per rig bone, its skeleton bone index (the bone table's value for the rig bone's name hash), `None` for a rig bone the
    /// skeleton does not carry: the skin's bones beyond the skeleton-flag prefix, which no clip track drives and which keep
    /// their bind local ([`crate::pose::layered_locals`]).
    pub rig_bones: Vec<Option<usize>>,
}

impl CivSkeleton {
    /// The skeleton of one model. Errors when the bone hashes, parents and reference records differ in length.
    pub fn new(
        bone_hashes: Vec<u32>,
        parents: Vec<i16>,
        reference: Vec<mercs2_anim::graph::BonePose>,
        rig: Vec<crate::mesh::BoneRig>,
        bones: &mercs2_anim::graph::BoneTable,
    ) -> Result<CivSkeleton, String> {
        let n = bone_hashes.len();
        if parents.len() != n || reference.len() != n {
            return Err(format!("civ skeleton: {n} bone hashes, {} parents, {} reference records", parents.len(), reference.len()));
        }
        let rig_bones = rig
            .iter()
            .map(|r| {
                let index = bones.lookup(r.name_hash);
                (index != mercs2_anim::graph::BoneTable::SKELETON_MISSING).then_some(index as usize)
            })
            .collect();
        Ok(CivSkeleton { bone_hashes, parents, reference, rig, rig_bones })
    }
}

/// What the civilian node's Init (`0x738E00`) reads of the world, read when the human is spawned: its skeleton's bone
/// table and skeleton, the AnimationLookup row each handle's query keeps, and the clip assets those rows can bind.
#[derive(Clone, Debug)]
pub struct CivInputs {
    /// The skeleton argument `[[0x649F00(guid)]]` (`0x689BCD`): the bone table of the model's skeleton
    /// ([`mercs2_formats::render_node::skeleton_bones`], [`mercs2_anim::graph::BoneTable::of_skeleton`]).
    pub bones: std::sync::Arc<mercs2_anim::graph::BoneTable>,
    /// The model's skeleton and rig ([`CivSkeleton`]) the civilian's pose is evaluated and skinned on.
    pub skeleton: std::sync::Arc<CivSkeleton>,
    /// The handles Init binds S0..S3 to ([`CIV_HANDLES`]).
    pub handles: [u32; 4],
    /// Per handle, the row `0x743CD0`'s query keeps ([`mercs2_formats::anim_select::AnimSelector::query`]), `None` when
    /// none survives.
    pub rows: [Option<mercs2_formats::anim_select::LookupRow>; 4],
    /// Every clip those rows list and the "no clip" placeholder (`0x9D886544`, which `0x743D80` finds for a handle without a
    /// row), as the resource find `0x874150` answers them: the clip assets
    /// [`crate::game_world::load_clip`] builds.
    pub assets: std::collections::HashMap<u32, mercs2_anim::graph::AnimAsset>,
    /// The decoded animation of each clip in [`Self::assets`], which the sampler's `sampleTracks` reads.
    pub anims: std::collections::HashMap<u32, std::sync::Arc<mercs2_formats::anim::AnimClip>>,
}

impl CivInputs {
    /// The reads for a human keyed `key` (`0x743B20`'s key) whose skeleton table is `bones`: each handle's query, and
    /// `load` of every clip the surviving rows list and of the placeholder.
    pub fn read(
        selector: &mercs2_formats::anim_select::AnimSelector,
        key: &mercs2_formats::anim_select::LookupKey,
        handles: [u32; 4],
        bones: std::sync::Arc<mercs2_anim::graph::BoneTable>,
        skeleton: std::sync::Arc<CivSkeleton>,
        mut load: impl FnMut(u32) -> Result<(mercs2_anim::graph::AnimAsset, std::sync::Arc<mercs2_formats::anim::AnimClip>), String>,
    ) -> Result<CivInputs, String> {
        let rows = handles.map(|h| selector.query(h, key));
        let mut assets = std::collections::HashMap::new();
        let mut anims = std::collections::HashMap::new();
        let clips = rows.iter().flatten().flat_map(|r| r.clips.iter().copied()).chain([mercs2_anim::graph::NO_CLIP]);
        for clip in clips {
            if let std::collections::hash_map::Entry::Vacant(v) = assets.entry(clip) {
                let (asset, anim) = load(clip)?;
                v.insert(asset);
                anims.insert(clip, anim);
            }
        }
        Ok(CivInputs { bones, skeleton, handles, rows, assets, anims })
    }
}

/// The stance locomotion node a controller holds at `+0x94`.
#[derive(Clone, Debug)]
pub enum StanceNode {
    /// `CivLandMovement` (`0x738A60`, vtable `0xBD2ED0`): an Upright human with the Civ label.
    Civ(Box<mercs2_anim::civ::CivLandMovement>),
    /// The soldier node `LandMovement` (vtable `0xBD2FE0`, `0x1610` bytes; also held at `+0x98`): an Upright human without
    /// the Civ label, the hero on foot among them. `0x68BFB0` jumps through `[0x245A0D8]` = `0x248B8C0` (every capture):
    /// the soldier pool `[[0x1176114]+0x48]` hands out a node ([`mercs2_anim::soldier::SoldierPool::fetch`]), and Init
    /// `0x73B550` runs on it with the handle table `0xCFFE58` (`0x689CB3..0x689CDC`, [`build_soldier_node`]).
    Soldier(mercs2_anim::soldier::PooledNode),
}

/// `HumanAnimationControllerNEW` (`0xD0` bytes, vtable `0xBCDA90`, ctor `0x689620`), the controller the HumanAnimationSystem
/// listener's complete builds for every human (`0x667CB0`, `0x668149`): the guid (`+0xB8`), the Civ flag (`+0xC2`), the top
/// Blend (`+0x84`) with the track that carries the stance node (`+0x88`), and the stance node (`+0x94`). Spawned with what
/// its build reads of the world ([`CivInputs`] for a Civ human); built by [`Self::activate`].
#[derive(Clone, Debug)]
pub struct HumanAnimationControllerNEW {
    /// `+0xB8`.
    pub guid: u32,
    /// `+0xC2`: the entity or its template carries the label [`LABEL_CIV`].
    pub civ: bool,
    /// `+0x84`: the top Blend (`0x738420`, at most 10 tracks, owner 0: `push ebx` at `0x689888`).
    pub top: mercs2_anim::graph::Blend,
    /// `+0x88`: the top Blend's track that carries the stance node.
    pub track: Option<usize>,
    /// `+0x94`.
    pub node: Option<StanceNode>,
    /// The top-track source number of [`Self::node`] (the port names each stance node the controller builds by a number,
    /// from 0; [`SNAPSHOT_SOURCE`] is the pose snapshot).
    pub node_source: u32,
    /// The number the next stance node takes.
    next_source: u32,
    /// `+0x74` (count `+0x80`): the pooled soldier nodes a stance change let go (linked through their `+0x15F4`,
    /// `0x689DFD..0x689E27`), each with its top-track source number, waiting for the release walk `0x6320B0`.
    pub released: Vec<(u32, mercs2_anim::soldier::PooledNode)>,
    /// Civilian nodes a stance change let go whose top track has not let go of them yet (the exe deletes such a node when
    /// its count reaches 0, `0x7369C5`).
    old_civ: Vec<(u32, Box<mercs2_anim::civ::CivLandMovement>)>,
    /// `+0x9C`: the pose snapshot ([`PoseSnapshot`]).
    pub snapshot: Option<PoseSnapshot>,
    /// The pose in the snapshot's buffer (`+0x28`), which its Evaluate `0x736830` copies out.
    snapshot_pose: SnapshotPose,
    /// `+0xB0`: the stance a stance-change record asked for (`0x689FF0`), dispatched at the next Update.
    pub pending_stance: u32,
    /// `+0xB4`: the RuntimeInventory primary item the last item rebuild saw (`0x6899E5`); 0 from the constructor.
    pub primary_item: Option<Entity>,
    /// `+0x34` non-zero: the build `0x689790` ran (`0x689852`).
    pub built: bool,
    /// The civilian node's reads; `None` for a human without the Civ label.
    pub civ_inputs: Option<CivInputs>,
    /// `+0xA4`: the ActionTable row the last switch took ([`Self::action_update`]).
    pub action_row: Option<mercs2_formats::anim_select::ActionRow>,
    /// `+0xA0`, `+0xA8`, `+0x8C`: the action's clip with its GlobalSRT Fixup, and the top track it feeds.
    pub action: Option<(ActionNode, usize)>,
    /// Action nodes whose top track has not let go of them yet.
    old_actions: Vec<ActionNode>,
    /// What this frame's Update reads for [`Self::action_update`]; taken by it.
    action_input: Option<ActionInput>,
    /// `+0xC4`, `+0xC8`: seconds since the last stagger (or since the controller was built).
    stagger_age: f32,
    /// `+0xBC`: the heading the next stagger's transition turns the body to (`0x68A11C`).
    stagger_heading: Option<f32>,
    /// Physics actor `+0x1E0..+0x21C`: the root motion a driven action moves the body by.
    pub root_motion: Option<RootMotion>,
    /// The local pose the Result root last answered, the body's transform then and the frame's time, and the one before: what his
    /// ragdoll starts from (`0x43E350` keeps the bones' places of the last two frames) and takes the bones without a body from.
    pub shown: [Option<ShownPose>; 2],
    /// This Update's, until its transform is put beside it.
    fresh_pose: Option<std::sync::Arc<[mercs2_anim::graph::BonePose]>>,
    /// The seconds the placeholder clip `0x9D886544` of a vehicle action has run: that clip has no tracks, so the action has
    /// no track either ([`ActionInput::placeholder`]).
    placeholder_time: Option<f32>,
    /// The seconds a clipless Knockdown has run ([`KNOCKDOWN_COMPLETE_SECONDS`]).
    knock_time: Option<f32>,
    /// The action whose clip could not play, said once ([`ActionInput::failed`]).
    failed_action: Option<u32>,
    /// The rider's transform was set from the enter / exit clip's `Bone_Attach_Root` ([`rider_attach`]), so it goes back to the
    /// seat's hard point when the clip ends.
    pub attached: bool,
}

/// `RuntimeAnimationParams` (`0x017BF428`, `0x28` bytes), the fields the port's writers set. `+0x04` (the normalised time of the
/// action `0xC915BF18`, `0x535590`) and the rest have no ported writer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnimationParams {
    /// `+0x00`: ActionDirection; 0 = unset.
    pub action_direction: u32,
    /// `+0x0C`: the fade time of the next switch, when not negative; the switch puts it back to -1 (`0x68AB90..0x68ABAC`).
    pub fade: f32,
    /// `+0x10`: DamageDirection; 0 = unset.
    pub damage_direction: u32,
    /// `+0x1C`: the name hash of the clip or asset a composite of handle `EMOTE_HANDLE` plays ([`crate::emote`]).
    pub handle: u32,
    /// `+0x20`: that node loops.
    pub looping: bool,
    /// `+0x22`: `handle` is drawn from the AnimationLookup; else the asset of that name is bound.
    pub by_lookup: bool,
    /// `+0x23`: switch even to the same row, once.
    pub restart: bool,
    /// `+0x24`: the action of the next switch is driven whatever its row says, once: the switch sets the controller's
    /// `+0xC1`, which `0x417660` answers true for, and clears this (`0x68ABB1..0x68ABBE`).
    pub driven: bool,
}

impl Default for AnimationParams {
    fn default() -> Self {
        AnimationParams { action_direction: 0, fade: -1.0, damage_direction: 0, handle: 0, looping: false, by_lookup: false, restart: false, driven: false }
    }
}

/// One action on the controller's top Blend: its source (`+0xA0`: the one-clip sampler or the composite, with the clip's
/// decoded animation) and the GlobalSRT Fixup over it (`+0xA8`).
#[derive(Clone, Debug)]
pub struct ActionNode {
    source: u32,
    pub clip: crate::emote::ActionSource,
    srt: mercs2_anim::graph::GlobalSrt,
    /// `+0xC0`: the action's HumanStateTable record asks for the ragdoll near the clip's end (`ON_END`, `0x68AF0B`).
    ragdoll_at_end: bool,
    /// The two-track split of a row that plays on a part of the body (`0x68AF63`), `None` for a full-body row.
    split: Option<Split>,
}

/// The source numbers of the split blend's two tracks.
const SPLIT_A: u32 = 0;
const SPLIT_B: u32 = 1;

/// The split of a partial-body action (`0x68AEBB..`, Xbox `0x82420A00` after the ActionMask test): a 2-track blend `P` (`0x738420(2)`)
/// whose track A (ActionMask table) carries the action's clip under its GlobalSRT Fixup and whose track B (LocomotionMask table, and
/// the GlobalSRT bone unless the row is driven) carries the controller's stance node; `P` is the action's top track's source.
#[derive(Clone, Debug)]
struct Split {
    p: mercs2_anim::graph::Blend,
    /// The top-track source number of the stance node track B reads, which holds one reference on it.
    b_source: u32,
    /// The bones track B alone carries (B's weight above 0, A's 0): what the diagnostic compares against the stance node.
    lower: Vec<usize>,
    /// Diagnostic: the frames the top blend passed the action's pose through alone, and how many of them held a `lower` bone
    /// that differs bit for bit from the stance node's own pose.
    frames: u32,
    differing_frames: u32,
    /// The largest per-lane difference of the rotation lanes, and of the translation and scale lanes, over those frames.
    max_delta: [f32; 2],
    /// The largest distance of a lower-body rotation's length from 1, in the stance node's pose and in the blend's.
    max_stance_norm_error: f32,
    max_blend_norm_error: f32,
}

/// What the ActionTable driver reads of the world for one frame.
#[derive(Clone, Debug)]
pub struct ActionInput {
    stance: u32,
    action: u32,
    /// The query's row (`0x67CF20`).
    row: mercs2_formats::anim_select::ActionRow,
    /// `AnimationParams` `+0x0C` and `+0x23`.
    fade: Option<f32>,
    restart: bool,
    /// The HumanStateTable record's ragdoll word (`[HSM+0x1C]+0x24`).
    ragdoll: u32,
    /// The action's source for the row's handle, built for this human, with the bone table of its model; `None` when the row
    /// has none to play ([`ActionInput::held`]).
    clip: Option<(crate::emote::ActionSource, std::sync::Arc<mercs2_anim::graph::BoneTable>)>,
    /// `AnimationParams` `+0x24`, taken at a switch.
    driven: bool,
    /// Code the row needs that the port does not run: the controller then keeps what it plays.
    held: Option<u32>,
    /// The physics actor's transform (vtable `+0x134`), the start of a driven action's root motion.
    start: mercs2_core::Transform,
    /// He is dead and his action's ragdoll word is `FULL`: his ragdoll poses him, the controller keeps what it plays.
    ragdoll_now: bool,
    /// The human's skeleton, whose bone table the masks are looked up in.
    skeleton: std::sync::Arc<CivSkeleton>,
    /// The row's vehicle clip is the placeholder `0x9D886544` ([`RiderClip::Placeholder`]): no track, `Complete` after
    /// [`PLACEHOLDER_CLIP_SECONDS`].
    placeholder: bool,
    /// An enter or exit action whose clip cannot play (said once by the reason): `Abort` ends it in the immediate route.
    failed: Option<String>,
}

/// The time the placeholder clip `0x9D886544` runs: its asset reference's clip info holds `0.3` at `+0xC` (`0x1F976320` in the
/// mid-mission dump, HANDOVER_ENTRANCE_14L item 2); the node's advance `0x745680` ends a non-looping clip at that time and the
/// per-frame update `0x68A8C0` then posts `Complete` (`0x68B226`). INFERRED: that a motorcycle's node holds that reference (the
/// node that holds it was not found).
pub const PLACEHOLDER_CLIP_SECONDS: f32 = 0.3;

/// The six actions of the `InVehicle` stance that move a rider between the door and the seat: their rows play a clip of the
/// vehicle's VehicleAnimationLookup ([`ControllerWorld::rider_action_clip`]).
pub fn transit_actions() -> [u32; 6] {
    let h = mercs2_formats::hash::pandemic_hash_m2;
    ["EnterVehicleOpenDoor", "EnterVehicle", "EnterVehicleCloseDoor", "ExitVehicleOpenDoor", "ExitVehicle", "ExitVehicleCloseDoor"].map(h)
}

/// What the vehicle's lookup gives a rider's handle ([`ControllerWorld::rider_action_clip`]).
pub enum RiderClip {
    /// The clip, bound to a sampler.
    Clip(ActionClip),
    /// No VehicleAnimationLookup row survives: the exe plays `0x9D886544` (time scales `-1`), which no animgroup holds.
    Placeholder,
}


/// The root motion of a driven action: the actor's transform at the switch (`+0x1E4`, `0x427A50`) and the clip's root since
/// (`+0x204`, `0x427B20`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RootMotion {
    pub start: mercs2_core::Transform,
    pub translation: [f32; 3],
    pub rotation: [f32; 4],
}

impl RootMotion {
    /// `0x824FF0(&root, &start)`: where the root puts the body.
    pub fn target(&self) -> (glam::Vec3, glam::Quat) {
        let (s, t) = (self.start, glam::Vec3::from_array(self.translation));
        (s.translation + s.rotation * t, (s.rotation * glam::Quat::from_array(self.rotation)).normalize())
    }
}

/// `pandemic_hash_m2("Complete")`: what the driver posts when the action's clip has ended (`0x68B226`).
pub const EVENT_COMPLETE: u32 = 0xB674_1F78;
/// `pandemic_hash_m2("FullBody")`, the ActionMask (row `+0x30`) whose action replaces the whole pose (`0x68AEBB`).
const FULL_BODY: u32 = 0x8D34_33B6;
/// `pandemic_hash_m2("ON_END")` and `("FULL")`: the ragdoll words of a HumanStateTable action.
const RAGDOLL_ON_END: u32 = 0x7AC5_01F8;
pub(crate) const RAGDOLL_FULL: u32 = 0x4294_EBA2;
/// `pandemic_hash_m2` of `StaggerInPlace`, `StaggerShort`, `StaggerLong` and `DieAnimatedRagdoll`.
pub const STAGGER_IN_PLACE: u32 = 0x03CA_A640;
pub const STAGGER_SHORT: u32 = 0x3EB6_2604;
pub const STAGGER_LONG: u32 = 0x9DFC_6A70;
pub const DIE_ANIMATED_RAGDOLL: u32 = 0xD873_91B3;

/// `0x689F20(action, old)`: the seconds a switch to `action` fades over, `old` the action of the row it leaves (0: none).
pub fn action_fade(action: u32, old: u32) -> f32 {
    const QUICK: f32 = f32::from_bits(0x3D88_8A48); // [0xBEAAB4]
    const USUAL: f32 = 0.2; // [0xB9854C]
    let fade = match action {
        STAGGER_IN_PLACE | STAGGER_SHORT | STAGGER_LONG | DIE_ANIMATED_RAGDOLL => QUICK,
        0x6FBE_1165 | 0x253F_F6BB | 0x10DC_CD7E | 0x57B2_5A1F | 0xADCE_D6B8 | 0x8F2B_12CE | 0x779C_968F | 0x8484_7ED7 | 0xA433_86B8 | 0xC959_2BE4
        | 0xAE7E_0D1E | 0xC79E_9B70 | 0xED9F_8EE8 => 0.0,
        _ => USUAL,
    };
    match old {
        0 => 0.0,
        0xADCE_D6B8 | 0xC959_2BE4 if action == mercs2_formats::anim_select::ACTION_IDLE => QUICK,
        _ => fade,
    }
}

/// `0x68BF70(new, old)`: whether the query's row asks for a switch.
fn row_changed(new: &mercs2_formats::anim_select::ActionRow, old: Option<&mercs2_formats::anim_select::ActionRow>) -> bool {
    let words = |r: &mercs2_formats::anim_select::ActionRow| (r.stance, r.action, r.action_direction, r.damage_direction);
    old.is_none_or(|o| words(o) != words(new))
}

impl HumanAnimationControllerNEW {
    /// Whether this frame's query switches the action (`0x68AAC1..0x68AAE3`): no action clip plays, the row differs, or the
    /// params ask for it.
    fn switches(&self, row: &mercs2_formats::anim_select::ActionRow, restart: bool) -> bool {
        (self.action.is_none() && self.placeholder_time.is_none()) || row_changed(row, self.action_row.as_ref()) || restart
    }

    /// The end of an enter or exit action: the stance is `InVehicle` and the action is none of the six (`Idle` once seated).
    /// The action's track is cut as a switch cuts it and the clip is let go.
    fn end_transit_action(&mut self) {
        self.placeholder_time = None;
        self.failed_action = None;
        self.action_row = None;
        self.root_motion = None;
        if let Some((node, slot)) = self.action.take() {
            let t = &mut self.top.slots_mut()[slot];
            t.fade_out(0.0);
            t.flags |= mercs2_anim::graph::TRACK_RELEASE;
            self.old_actions.push(node);
        }
    }

    /// The ActionTable driver `0x68A8C0` on the row `input` carries:
    ///
    /// 1. a switch ([`Self::switches`]): `+0xA4` = the row; the fade time of [`action_fade`], the params' when set; a playing
    ///    action's track is cut and the pose snapshot fades out in its place (`0x68ABD0..0x68AC57`);
    /// 2. a row whose handle is `NONE` fades the stance track in (`0x68AC6F`) and ends a root motion (`0x68B0F5`);
    /// 3. any other handle: a track of weight 1 (`0x738500`) fed by the clip's sampler under a GlobalSRT Fixup whose height is
    ///    -0.06 in the stances of `0x68AE70`; it fades in, the stance track is cut, the snapshot fades out over it, and a
    ///    driven row starts the root motion from the body's transform (`0x427A50`);
    /// 4. the clip advances (looping when the row loops), and once it has ended `Complete` is posted every frame
    ///    (`0x68B121..0x68B236`).
    ///
    /// The composite of handle `EMOTE_HANDLE` ([`crate::emote::emote_source`]) takes the sampler's place; it advances in
    /// the graph's Update ([`Self::update`]), not here.
    ///
    /// Not run, each logged once by address: the other composite handles and the partial body masks over a civilian node
    /// (`0x68AF63`), for which the controller keeps what it plays. A `FULL` action's ragdoll starts at its transition ([`crate::ragdoll::transition`],
    /// `0x691CE0`), and the action plays nothing; an `ON_END` one starts here when two frames of its clip are left
    /// ([`crate::ragdoll::Start`]). The snapshot's capture
    /// flag of `0x68B7C7` and the stance node's event `0x238009A9` (`0x68ACA7`) are not modelled.
    fn action_update(&mut self, dt: f32, input: ActionInput, out: &mut ControllerUpdate) -> Result<(), String> {
        use mercs2_anim::graph::{GlobalSrt, TRACK_RELEASE};
        use mercs2_formats::anim_select::HANDLE_NONE;
        if input.ragdoll_now {
            if input.action == ACTION_KNOCKDOWN {
                let t = self.knock_time.get_or_insert(0.0);
                *t += dt;
                if *t >= KNOCKDOWN_COMPLETE_SECONDS {
                    out.posts.push([self.guid, EVENT_COMPLETE, 0]);
                }
            }
            return Ok(());
        }
        self.knock_time = None;
        if let Some(reason) = input.failed.as_ref().filter(|_| self.failed_action != Some(input.action)) {
            self.failed_action = Some(input.action);
            // The switch happened in the exe; the port cannot play its clip. `Abort` (`0x5354A0`) ends the enter's seat or the exit's
            // seat at once, and an enter's action goes on by `Complete`, as the immediate route does.
            println!("[riding] LOG: human 0x{:08X}'s action 0x{:08X} in a vehicle cannot play and the immediate enter / exit takes over: {reason}", self.guid, input.action);
            self.action_row = Some(input.row);
            out.posts.push([self.guid, crate::riding::EVENT_ABORT, 0]);
            let h = mercs2_formats::hash::pandemic_hash_m2;
            if [h("EnterVehicleOpenDoor"), h("EnterVehicle"), h("EnterVehicleCloseDoor")].contains(&input.action) {
                out.posts.push([self.guid, EVENT_COMPLETE, 0]);
            }
            return Ok(());
        }
        if input.failed.is_some() {
            return Ok(());
        }
        self.failed_action = None;
        if input.placeholder {
            if self.switches(&input.row, input.restart) {
                self.end_transit_action();
                self.action_row = Some(input.row);
                self.placeholder_time = Some(0.0);
                println!("[anim] human 0x{:08X}: action 0x{:08X} plays the placeholder clip 0x9D886544 ({PLACEHOLDER_CLIP_SECONDS:.1} s, no pose)", self.guid, input.action);
            }
            if let Some(t) = self.placeholder_time.as_mut() {
                *t += dt;
                if *t >= PLACEHOLDER_CLIP_SECONDS {
                    out.posts.push([self.guid, EVENT_COMPLETE, 0]);
                }
            }
            return Ok(());
        }
        self.placeholder_time = None;
        if let Some(a) = input.held {
            out.unported.push(a);
        } else if self.switches(&input.row, input.restart) {
            let old = self.action_row.replace(input.row);
            let fade = input.fade.unwrap_or_else(|| action_fade(input.action, old.map_or(0, |r| r.action)));
            // `0x68B720`'s mask: both rows' ActionMask is `upperBody` (`0x68B8A1`), the snapshot takes the 48 upper bones; else none.
            let upper = old.is_some_and(|o| o.action_mask == mercs2_anim::action_masks::UPPER_BODY) && input.row.action_mask == mercs2_anim::action_masks::UPPER_BODY;
            let snap_mask = if upper { Some(&input.skeleton) } else { None };
            if let Some((node, slot)) = self.action.take() {
                let t = &mut self.top.slots_mut()[slot];
                t.fade_out(0.0);
                t.flags |= TRACK_RELEASE;
                self.old_actions.push(node);
                out.captures += self.snapshot_track(fade, snap_mask.map(|s| &**s))?;
            }
            self.root_motion = None;
            if input.row.handle == HANDLE_NONE {
                if let Some(slot) = self.track {
                    self.top.slots_mut()[slot].fade_in(fade);
                }
            } else {
                let (clip, bones) = input.clip.ok_or_else(|| format!("0x743F20: human 0x{:08X}'s switch to action 0x{:08X} brought no clip", self.guid, input.action))?;
                println!(
                    "[anim] human 0x{:08X}: action 0x{:08X} direction 0x{:08X} plays clip 0x{:08X} ({:.2} s, fade {fade:.3} s, driven {})",
                    self.guid,
                    input.action,
                    input.row.damage_direction,
                    clip.clip().map_or(0, |c| c.hash),
                    clip.clip().map_or(0.0, |c| c.duration),
                    input.row.is_driven() || input.driven
                );
                let mut srt = GlobalSrt::new(0);
                srt.init(&bones);
                if matches!(input.stance, 0x12C0_7B18 | 0xC888_6020 | 0x1E5B_33F7 | 0x67EA_AA1B | 0xE7B6_4876 | 0xE2FC_8CB1 | 0xB983_2CE2 | 0x42C9_6259) {
                    srt.y_offset = f32::from_bits(0xBD75_C28F); // [0xBEAAB8] = -0.06
                }
                let slot = self.top.add_track(1.0)?;
                let source = self.next_source;
                self.next_source += 1;
                let t = &mut self.top.slots_mut()[slot];
                t.source = Some(source);
                t.fade_out(0.0);
                t.fade_in(fade);
                if let (STAGGER_IN_PLACE | STAGGER_SHORT | STAGGER_LONG | 0x9424_7D15 | 0x0C69_7AF4, Some(StanceNode::Soldier(p))) = (input.action, &mut self.node) {
                    p.node.b[4] = 1; // +0x15F0
                }
                if let Some(slot) = self.track {
                    self.top.slots_mut()[slot].fade_out(0.0);
                }
                out.captures += self.snapshot_track(fade, snap_mask.map(|s| &**s))?;
                // `0x417660` (`0x68B0A7`): the row's driven word, or `+0xC1`
                if input.row.is_driven() || input.driven {
                    self.root_motion = Some(RootMotion { start: input.start, translation: [0.0; 3], rotation: [0.0, 0.0, 0.0, 1.0] });
                }
                let split = if input.row.action_mask == mercs2_anim::action_masks::FULL_BODY { None } else { Some(self.split_blend(&input.row, input.row.is_driven() || input.driven, &input.skeleton)?) };
                self.action = Some((ActionNode { source, clip, srt, ragdoll_at_end: input.ragdoll == RAGDOLL_ON_END, split }, slot));
            }
        }
        let Some((node, _)) = &mut self.action else { return Ok(()) };
        use mercs2_anim::graph::{ADVANCE_EVENTS, ADVANCE_LOOP};
        let flags = ADVANCE_EVENTS | if self.action_row.is_some_and(|r| r.loops()) { ADVANCE_LOOP } else { 0 };
        let mut queue = mercs2_anim::graph::ClipEventQueue::new();
        node.clip.advance(dt, flags, self.guid, &mut queue)?;
        out.clip_events.extend_from_slice(queue.entries());
        // 0x68B8D0 -> vtable +0x2C
        if node.ragdoll_at_end && node.clip.ends_within(dt * 2.0)? {
            node.ragdoll_at_end = false;
            out.ragdoll = Some(crate::ragdoll::Start::AtEnd);
        }
        if node.clip.finished() {
            out.posts.push([self.guid, EVENT_COMPLETE, 0]);
        }
        Ok(())
    }
}

/// The damage messages `slots` ([`crate::subscriber_queue::DamageQueueGame::take_controllers`]) on the controllers of the humans
/// they name, the vtable `+0x38` slot `0x68A450`: nothing for a man at 0.01 health or under, else the stagger `0x68BA10`, whole:
///
/// - nothing within max(0.25 s, the HumanPhysics row's `StaggerCooldown` (`+0x74` of container `0x17BC228`'s record,
///   [`mercs2_formats::human_physics::HumanPhysics::stagger_cooldown`])) of the last one (`0x68BA2D..0x68BA71`);
/// - a player's character: nothing when invulnerable (`RtDamageFlags` `+2`), nothing crouched unless the damage is class 3
///   (`0x68BADA..0x68BB23`);
/// - a direct hit (bit 0): a player's character only for class 3; `StaggerShort` within `StaggerResetSeconds` (`+0x78`) of the
///   last one unless RTHuman `+0x3C` has one of `0x1C`, else `StaggerInPlace` (`0x68BB34..0x68BB98`);
/// - any other hit: the message's `+0x1C` (the blast's template) is looked up in the DamageKey container `0x17BDF38`
///   (`0x68BB9A..0x68BBA2`); a missing row, or a key other than `Explosion` / `ExplosionLarge`, ends it; those two give
///   `StaggerLong` (`0x68BBC3`);
/// - the DamageDirection by the angle between the man's heading and the hit's (`0x68BC68..0x68BD8C`): `Front` over 135 degrees,
///   `Back` under 45, else `Left` or `Right`; the body turns to the matching heading when the transition is read (`+0xBC`,
///   `0x68A11C`).
///
/// Answers the state machine's messages, for the ring `0x423D10`. `damage_key` answers the DamageKey row of a template.
/// Not run, logged once: `0x68A450`'s two other callees for an amount of 2.0 or more (`[0xDFD67C]`), the car's blow `0x68BE90`
/// (KnockDown and the lie time) and `0x6ABD60`.
pub fn controllers_struck(
    ecs: &World,
    slots: &[crate::subscriber_queue::Slot],
    world: &mut dyn ControllerWorld,
    damage_key: &dyn Fn(u32) -> Option<u32>,
) -> Result<(Vec<crate::subscriber_queue::AiMessage>, Vec<(u32, AnimationParams)>), String> {
    use crate::combat::damage::{DamageMessage, Invulnerable};
    static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let (mut posts, mut params) = (Vec::new(), Vec::new());
    let hash = mercs2_formats::hash::pandemic_hash_m2;
    let (explosion, explosion_large) = (hash("Explosion"), hash("ExplosionLarge"));
    for m in slots.iter().map(DamageMessage::from_slot) {
        let Some(entity) = ecs.query::<(Entity, &HumanAnimationControllerNEW)>().iter().find(|(_, c)| c.guid == m.guid).map(|(e, _)| e) else { continue };
        // `0x68A450`: the RuntimeHealth row's `+4` above 0.01 (`[0xB97EEC]`).
        let health = ecs.get::<&mercs2_core::Health>(entity).ok().map(|h| h.cur).or_else(|| world.health(m.guid));
        if !health.is_some_and(|cur| cur > REBUILD_HEALTH) {
            continue;
        }
        if m.amount >= CAR_BLOW_AMOUNT && !SAID.swap(true, std::sync::atomic::Ordering::Relaxed) {
            println!("[unported] 0x0068A450 human 0x{:08X} took {} (2.0 or more): the car's blow 0x68BE90 (KnockDown, RTHuman +0x38 from 0x68CE80) and 0x6ABD60 are not run; the stagger 0x68BA10 runs", m.guid, m.amount);
        }
        let mut c = ecs.get::<&mut HumanAnimationControllerNEW>(entity).map_err(|e| format!("0x68A450: {entity:?}: {e}"))?;
        let physics = world.physics(m.guid)?;
        if physics.stagger_cooldown.max(0.25) > c.stagger_age {
            continue;
        }
        let player = world.is_player(m.guid);
        if player {
            if ecs.get::<&Invulnerable>(entity).is_ok() {
                continue;
            }
            let crouched = ecs.get::<&mercs2_core::HumanState>(entity).is_ok_and(|s| s.stance == 0xC888_6020);
            if crouched && m.class() != 3 {
                continue;
            }
        }
        let action = if m.bits & 1 != 0 {
            if player && m.class() != 3 {
                continue;
            }
            let held = ecs.get::<&mercs2_core::RtHuman>(entity).is_ok_and(|r| r.flags_3c & 0x1C != 0);
            if !held && physics.stagger_reset_seconds > c.stagger_age { STAGGER_SHORT } else { STAGGER_IN_PLACE }
        } else {
            match damage_key(m.words_18[1]) {
                Some(k) if k == explosion || k == explosion_large => STAGGER_LONG,
                _ => continue,
            }
        };
        let Ok(body) = ecs.get::<&mercs2_core::Transform>(entity).map(|t| *t) else { continue };
        let facing = body.rotation * glam::Vec3::Z;
        let (direction, heading) = stagger_direction(crate::combat::human_hit::heading(facing.x, facing.z), m.vector_24);
        let mut p = ecs.get::<&AnimationParams>(entity).map_or_else(|_| AnimationParams::default(), |p| *p);
        p.damage_direction = direction;
        params.push((m.guid, p));
        c.stagger_age = 0.0;
        c.stagger_heading = Some(heading);
        posts.push([m.guid, action, 0]);
    }
    Ok((posts, params))
}

/// `[0xDFD67C]` = 2.0: the amount from which `0x68A450` asks the car's blow `0x68BE90` first.
const CAR_BLOW_AMOUNT: f32 = 2.0;

/// `0x68BC68..0x68BE82`: the DamageDirection of a hit along `dir` on a man heading `yaw`, and the heading his body takes for it
/// (`+0xBC`).
pub fn stagger_direction(yaw: f32, dir: [f32; 3]) -> (u32, f32) {
    use std::f32::consts::{FRAC_PI_2, PI, TAU};
    let wrap = |a: f32| a - ((a + PI) / TAU).floor() * TAU;
    let shot = crate::combat::human_hit::heading(dir[0], dir[2]);
    let off = wrap(yaw - shot);
    let (direction, base) = if off.abs() > 135.0f32.to_radians() {
        (0xE4D5_3DF6, PI) // Front
    } else if off.abs() < 45.0f32.to_radians() {
        (0xE490_C918, 0.0) // Back
    } else if off >= 0.0 {
        (0x25F2_11AE, FRAC_PI_2) // Left
    } else {
        (0x1CA1_1CDD, -FRAC_PI_2) // Right
    };
    (direction, wrap(base + shot))
}

/// The human death `0x521810(guid, 1)`: the message its state machine gets, and the DamageDirection of its fall. `Die`
/// ([`crate::gameplay::HUMAN_DIE`]) when the damage that killed him was a blast's (`RuntimeLastDamageApplied` `+0x18` = 1) or no
/// shot met him within the last 0.25 s; else `DieAnimatedRagdoll` with the picker's word ([`crate::combat::human_hit`]),
/// whose two bone heights are `head` and `root`.
pub fn human_death(ecs: &mut World, entity: Entity, head: Option<f32>, root: Option<f32>) -> u32 {
    use crate::combat::{damage::LastDamageApplied, human_hit::HumanHit};
    let blast = ecs.get::<&LastDamageApplied>(entity).is_ok_and(|l| l.class == 1);
    let hit = ecs.get::<&HumanHit>(entity).ok().map(|h| *h).filter(|_| !blast && ecs.get::<&HumanAnimationControllerNEW>(entity).is_ok());
    let Some(direction) = hit.and_then(|h| h.death_direction(true, head, root)) else { return crate::gameplay::HUMAN_DIE };
    let mut p = ecs.get::<&AnimationParams>(entity).map_or_else(|_| AnimationParams::default(), |p| *p);
    p.damage_direction = direction;
    let _ = ecs.insert_one(entity, p);
    DIE_ANIMATED_RAGDOLL
}

/// The pose snapshot a stance change builds at controller `+0x9C` (`0x68B720`: `0x30` bytes, vtable `0xBD2CD8`, kind `0x12`):
/// the pose the controller showed when its stance node changed (`0x735DC0`), faded out on a top track of its own. It has no
/// inputs (vtable `+0x0C` = `0x6D5640`) and its Update (vtable `+0x40` = `0x848E30`, `ret 4`) does nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PoseSnapshot {
    /// The word `+0x08`: `0x000B` from the build (`0x68B75A`), a count of 1 with bit 2 clear, so it is deleted at count 0.
    pub word_08: u16,
    /// `+0x1C` bits 0–2: the top tracks it feeds (`0x7369E0` adds one, `0x736950` takes one; at 4, `0x68B788` adds none).
    pub outputs: u8,
}

impl PoseSnapshot {
    /// Its reference count, word `+0x08` bits 3–15.
    pub fn refs(&self) -> u16 {
        self.word_08 >> 3
    }
}

/// What the pose snapshot's buffer holds. The exe captures the model instance's records inside the stance dispatch; nothing
/// writes them between it and the pose job of the same frame, so the port takes them at the head of the pose step
/// ([`controller_pose`]).
#[derive(Clone, Debug, Default)]
enum SnapshotPose {
    #[default]
    Empty,
    /// The dispatch asked for a capture (`0x735DC0` at `0x68B811`).
    Due,
    Held(Vec<mercs2_anim::graph::BonePose>),
}

/// The top-track source number of the pose snapshot ([`PoseSnapshot`]).
pub const SNAPSHOT_SOURCE: u32 = u32::MAX;

/// `[0xB97EEC]` = 0.01: a human whose RuntimeHealth cur is not above it keeps its stance node when its primary item changes
/// (`comiss` / `jbe` at `0x6899CD`, so a NaN keeps it too).
const REBUILD_HEALTH: f32 = f32::from_bits(0x3C23_D70A);
/// `[0xDFD6AC]` = 0.1, the RTHuman `+0x30` spring's time (the exe file's `.data` and every capture read; `0x689A4F` is its
/// one reference in the image).
const SPRING_TIME: f32 = f32::from_bits(0x3DCC_CCCD);
/// `[0xBEAB08]` = 0.235 and `[0xBEAB04]` = 0.48: the spring's decay polynomial.
const SPRING_C3: f32 = f32::from_bits(0x3E70_A3D7);
const SPRING_C2: f32 = f32::from_bits(0x3EF5_C28F);
/// `[0x1179778]` = pi (`0x40490FDB`): the RTHuman `+0x18` aim pitch turns at most this many radians a second
/// (`FUN_00426BD0`, `0x426CAC`: `movss xmm1,[0x1179778]`, `mulss xmm1,[esp+0x2C]`, the step's dt).
const AIM_PITCH_RATE: f32 = f32::from_bits(0x4049_0FDB);

/// `FUN_00426BD0`'s last step (`0x426CDD..0x426D06`) on one human's RTHuman record: `+0x18` (`words_18[0]`) moves towards
/// `+0x1C` (`words_18[1]`, the fire tick's aim angle, `firing.rs`) by at most `pi * dt`, without overshoot. The exe's tests
/// are `comiss` with `ja`/`jbe`, so a NaN in either word leaves `+0x18` where it was (the last arm).
pub fn step_aim_pitch(rt: &mut mercs2_core::RtHuman, dt: f32) {
    let step = AIM_PITCH_RATE * dt;
    let x = rt.words_18[0];
    let target = rt.words_18[1];
    rt.words_18[0] = if target > x {
        let up = x + step;
        if up > target {
            target
        } else {
            up
        }
    } else if x > target {
        let down = x - step;
        if target > down {
            target
        } else {
            down
        }
    } else {
        x
    };
}

/// `FUN_00426BD0`'s first two writes (`0x426C92..0x426CDA`) for every human that has an RTHuman record: `+0x00` takes the
/// forward of the body's rotation (the actor's vtable `+0x134`; here the entity's [`mercs2_core::Transform`]) and `+0x0C`
/// the actor's facing target `+0x14C`. The soldier node turns the drawn body by `+0x00` against the body's own heading
/// (GlobalSRT `+0x2C`, `0x73CC40`), so a record left at its creation draws everyone facing the way they first stood.
/// `player` is the hero with his controller's target. Nobody else's actor is given one by the port (its writer, the
/// message `0x426E3E`, is the AI's), so theirs is the facing, as it is for a man who is not told to turn (INFERRED).
pub fn facing_pass(world: &mut World, player: Option<(Entity, Vec3)>) {
    for (e, t, rt) in world.query_mut::<(Entity, &mercs2_core::Transform, &mut mercs2_core::RtHuman)>() {
        rt.facing = mercs2_core::RtHuman::facing_of(t.rotation);
        rt.facing_0c = match player {
            Some((hero, target)) if hero == e => target,
            _ => rt.facing,
        };
    }
}

/// [`step_aim_pitch`] for every human that has an RTHuman record, the player's and the NPCs' alike: the exe's
/// `FUN_00426BD0` runs from each human actor's step (`FUN_00426800`, the human vtable's slot 1), and it returns at once
/// for a human with no row.
pub fn aim_pitch_pass(world: &mut World, dt: f32) {
    for rt in world.query_mut::<&mut mercs2_core::RtHuman>() {
        step_aim_pitch(rt, dt);
    }
}

/// The soldier node's Update `0x73CC40` (its vtable `+0x40`) as the controller's graph update reaches it, on the human's
/// RTHuman record with the game LCG ([`update_human_controllers`] runs
/// [`mercs2_anim::soldier::LandMovement::update`] with the world's reads).
pub type NodeUpdate<'a> = dyn FnMut(&mut mercs2_anim::soldier::LandMovement, &mut mercs2_core::RtHuman, &mut mercs2_core::random::Lcg) -> Result<(), String> + 'a;

/// What the stance dispatch `0x689B90` reads of the world when it builds a node.
pub struct DispatchReads<'a> {
    /// The `_HumanPhysics` upright walk, jog and run speeds (`+0x20`, `+0x24`, `+0x28`), which only the civilian Init
    /// `0x738E00` reads (`None` for a human without the Civ label: nothing reads them).
    pub speeds: Option<[f32; 3]>,
    /// The orientation of `0x665AF0`'s answer, which the civilian Init reads (the soldier builder carries its own); `None`
    /// when it answers no transform, an error at a civilian build.
    pub orientation: Option<[f32; 4]>,
    /// The game LCG.
    pub rng: &'a mut mercs2_core::random::Lcg,
    /// The soldier node of a class: Upright's `0x68BFB0` and Init `0x73B550`, the crouched class's `0x84AC20`, constructor
    /// `0x73A130` and Init through its thunk `0x741180`, on the RTHuman `+0x3C` word ([`SoldierBuilder`]).
    pub soldier: &'a mut dyn FnMut(mercs2_anim::soldier::SoldierClass, &mut mercs2_core::random::Lcg, &mut u16) -> Result<mercs2_anim::soldier::PooledNode, String>,
}

/// What the controller Update `0x689980` reads of the world for one human, read when it runs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ControllerFrame {
    /// The RuntimeInventory (`0x17BF3D8`) primary item `+0x00`; `None` without a record or with the slot empty.
    pub primary: Option<Entity>,
    /// The primary item has a WeaponThrown record (`0x17BC9A8`). That container's flag word `+8` has bit 3 clear, so
    /// `0x5857E0` takes its slow path `0x649C00`, which answers the key's own record else its template's (object entity
    /// core code map §4.5; population spawner notes, `0x649C00` read).
    pub thrown: bool,
    /// RuntimeHealth (`0x17BEF78`) cur `+0x04`; `None` without a record.
    pub health: Option<f32>,
    /// The HumanStateMachine's stance `[[+0x3C]+4]`.
    pub stance: u32,
}

/// What one controller Update did.
#[derive(Debug, Default)]
pub struct ControllerUpdate {
    /// The stance of each dispatch it ran (`0x6899DE`, `0x6899FB`).
    pub dispatched: Vec<u32>,
    /// The soldier nodes the release walk `0x6320B0` handed to the pool's release `0x68C070`, in walk order.
    pub released: Vec<mercs2_anim::soldier::PooledNode>,
    /// The pose snapshot's captures (`0x735DC0`) its dispatches asked for.
    pub captures: usize,
    /// Code the Update reached that is not run here, by address ([`UNPORTED_IN_UPDATE`] names each).
    pub unported: Vec<u32>,
    /// The current stance node is a civilian node: its Update and pose run in [`update_human_controllers`], which reads
    /// the [`mercs2_anim::civ::CivFrame`] inputs the Update takes.
    pub civ_update: bool,
    /// The state machine messages the action posted (`0x423D10`).
    pub posts: Vec<crate::subscriber_queue::AiMessage>,
    /// The clip events the action's sampler queued.
    pub clip_events: Vec<mercs2_anim::graph::QueuedClipEvent>,
    /// His action asks for his ragdoll.
    pub ragdoll: Option<crate::ragdoll::Start>,
}

/// The code the controller Update reaches that the port does not run, with what it is and the stream that owns it.
pub const UNPORTED_IN_UPDATE: [(u32, &str, &str); 21] = [
    (0x0074_3CE5, "an action whose handle has no AnimationLookup row (retail samples the \"no clip\" pose): the controller keeps what it plays", "anim"),
    (0x0068_AF63, "an ActionTable row that plays on a part of the body (its ActionMask and LocomotionMask, 0x7381D0) over a civilian stance node: not run, the controller keeps what it plays (a soldier node runs the split)", "anim"),
    (0x0068_ACF2, "an ActionTable row with one of the composite handles of 0x741250, 0x741950 or 0x742D10: not run, the controller keeps what it plays", "anim"),
    (0x0068_A057, "the transition record's old action 0x502CD7E4: the event post 0x4F2280 of 0x689FF0 (its consumer is not read)", "unassigned"),
    (0x0068_A1DE, "the transition record's new action's event post 0x4F2280 (0x689FF0's action switch; its consumer is not read)", "unassigned"),
    (
        0x0067_7B00,
        "0x696D00's walk of the BoneControllerRuntime +0x14 list past the controller and the RagdollController: a hero's vtable 0xBCD280 objects' +0x34 0x677B00 (InVehicle in: +0xA4 &= ~3, +0xA8 = 0; out: +0xA4 |= 2) are not built (listener 48's 0x6682F0)",
        "anim",
    ),
    (0x0068_A8C0, "the ActionTable update (the action node +0xA0, its top track +0x8C, the action row +0xA4)", "anim"),
    (0x0073_9630, "CivLandMovement Update of a civilian node a stance change let go: not run (only the current civilian node's Update runs, with its CivFrame reads)", "anim"),
    (0x0074_6206, "Hand Fixup flag byte 0x40 block 0x746206..0x74651F (0x879560 and the 0x40 tail): not ported; the palette keeps its previous value", "anim"),
    (0x0074_652D, "Hand Fixup flag byte 0x01 block 0x74652D..0x7469A3 (two-joint solve 0x886240): not ported; the palette keeps its previous value", "anim"),
    (0x0074_69B1, "Hand Fixup flag byte 0x02 block 0x7469B1..0x746D91: not ported; the palette keeps its previous value", "anim"),
    (0x0074_6D9F, "Hand Fixup flag byte 0x08 block 0x746D9F..0x747184 (touches +0x1B0): not ported; the palette keeps its previous value", "anim"),
    (0x0074_7192, "Hand Fixup flag byte 0x10 block 0x747192..0x74757C (touches +0x1B1): not ported; the palette keeps its previous value", "anim"),
    (0x0074_45B5, "Foot Placement's enabled path, the leg solver 0x9EFD00 (0x7445B5): not ported; the palette keeps its previous value", "anim"),
    (0x0042_3D10, "the human state machine's event post: the soldier node's posts (0xAADA50DB) reach no state machine", "anim (HSM part)"),
    (0x0074_3E60, "the fidget sampler's new clip draw (0x7440C0 -> 0x743E60, 0x745860, SetRate): the sampler keeps its clip", "anim"),
    (0x0069_4320, "the foot-placement selection over BoneControllerRuntime records: the soldier node's Foot Placement sees the bit clear", "anim"),
    (
        0x0042_7DD0,
        "a human's start-ramp state +0x184 (0x427DD0, in the move 0x428C70), ported for the player only (mercs2_player's PlayerController): this human's soldier node reads 0, the activation's value (0x42567C)",
        "player / physics",
    ),
    (
        0x0042_44A0,
        "a human's proxy velocity (vtable +0x4C), which the move 0x428C70 sets, ported for the player only (mercs2_player's PlayerController): this human's proxy keeps the activation's zero velocity, so its soldier node stays stationary",
        "player / physics",
    ),
    (
        0x0042_A2F0,
        "a human's heading +0x160 (0x42A2F0, called by the move 0x428C70 at 0x428D8A), ported for the player only (mercs2_player's PlayerController): this human's soldier node reads the activation's zeros and keeps its own move direction +0x1574 / +0x157C",
        "ground",
    ),
    (
        0x0042_8380,
        "the actor's surface velocity +0x3EC (the checkSupport wrapper 0x428380) is not ported: the soldier node reads the activation's zeros",
        "ground",
    ),
];

impl HumanAnimationControllerNEW {
    /// The controller of the human `guid` as spawned: nothing built yet.
    pub fn spawned(guid: u32, civ: bool, civ_inputs: Option<CivInputs>) -> HumanAnimationControllerNEW {
        HumanAnimationControllerNEW {
            guid,
            civ,
            top: mercs2_anim::graph::Blend::new(10, 0),
            track: None,
            node: None,
            node_source: 0,
            next_source: 0,
            released: Vec::new(),
            old_civ: Vec::new(),
            snapshot: None,
            snapshot_pose: SnapshotPose::Empty,
            pending_stance: 0,
            primary_item: None,
            built: false,
            civ_inputs,
            action_row: None,
            action: None,
            old_actions: Vec::new(),
            action_input: None,
            stagger_age: 0.0,
            stagger_heading: None,
            root_motion: None,
            shown: [None, None],
            fresh_pose: None,
            placeholder_time: None,
            knock_time: None,
            failed_action: None,
            attached: false,
        }
    }

    /// `0x689790`'s build from the top Blend on (`0x68986F..0x689969`) for a human in `stance`: the top Blend and the Result it
    /// feeds, no track (`+0x88` = 0, `0x6898A5`), `+0x34` set, then the stance dispatch ([`Self::dispatch`]) over `reads`, on
    /// the RTHuman `+0x3C` word `rt_flags`.
    ///
    /// Not done here: the label walk (read at spawn into [`Self::civ`]); the BoneControllerRuntime record's `+0x49` write
    /// (`0x689E6E`), whose record `0x6682F0` creates later in the same activation (`0x6686DF`), so none exists yet. STAND-IN,
    /// unported: the event `0x416C2F99` that `0x689964` posts (`0x4F2280`, `{guid, 0x416C2F99, 1.0, -1.0, 1}`; its consumer is
    /// not read).
    pub fn activate(&mut self, stance: u32, reads: &mut DispatchReads<'_>, rt_flags: &mut u16) -> Result<(), String> {
        self.top = mercs2_anim::graph::Blend::new(10, 0);
        self.track = None;
        self.node = None;
        self.built = true;
        // A controller being built holds no `+0x88` track, so this dispatch captures no snapshot.
        self.dispatch(stance, reads, rt_flags, &mut 0)
    }

    /// The stance dispatch `0x689B90(ctrl, stance)` on the RTHuman `+0x3C` word `rt_flags`:
    ///
    /// - `rt_flags` loses bits 8 and 15 (`and word [eax+0x3C], 0x7EFF` at `0x689BAF`);
    /// - the new node: Upright (`0x12C07B18`) with the Civ flag builds `CivLandMovement` (ctor `0x738A60`, Init `0x738E00`
    ///   through the vtable `+0x50` with [`CIV_HANDLES`], `0x689C67..0x689CA6`); Upright without it the soldier node `reads`'
    ///   builder hands out ([`StanceNode::Soldier`], `0x689CB3..0x689CDC`); InVehicle (`0x5E2CD838`) builds nothing and makes
    ///   the fade time 0 (`0x689C20`); any stance the dispatcher does not list builds nothing (`0x689C1A`) and keeps the fade
    ///   time [`UPRIGHT_TRACK_FADE`] (`0x689BED`); Crouched (`0xC8886020`, `0x689D47..0x689D73`) builds the crouched class
    ///   ([`mercs2_anim::soldier::SoldierClass::Crouched`]) the same way; the other three `0x1610`-byte classes (scuba,
    ///   Swim, carrying) are an error naming their branch;
    /// - with a track at `+0x88` (`0x689D8B..0x689E35`): that track is cut (release flag on, fading-in off, rate 0, progress
    ///   1, eased 0) and `+0x88` cleared; the pose snapshot takes a top track ([`Self::snapshot_track`], `0x68B720`); the old
    ///   node drops a reference (`0x6895D0`); a pooled soldier node (`+0x1600`) goes on the `+0x74` list ([`Self::released`]);
    ///   `+0x94` and `+0x98` are cleared;
    /// - with a new node (`0x689E3D..0x689F0B`): a track of weight 1.0 on the top Blend (`0x738500`) fed by it (`0x7369E0`: a
    ///   soldier node holds one more reference), reset (flag 8 clear, rate 0, progress 1, eased 0) and faded in over the fade
    ///   time; `+0x94` = `+0x98` = the node.
    pub fn dispatch(&mut self, stance: u32, reads: &mut DispatchReads<'_>, rt_flags: &mut u16, captures: &mut usize) -> Result<(), String> {
        use mercs2_anim::graph::{TRACK_FADING_IN, TRACK_RELEASE};
        use mercs2_anim::soldier::SoldierClass;
        use mercs2_formats::anim_select::STANCE_IN_VEHICLE;
        *rt_flags &= 0x7EFF;
        if let Some(&(_, branch, vtable)) = STANCES_1610.iter().find(|(s, ..)| *s == stance) {
            return Err(format!(
                "0x{branch:08X}: human 0x{:08X} in stance 0x{stance:08X} gets the 0x1610-byte node of vtable 0x{vtable:08X}, which is not ported",
                self.guid
            ));
        }
        let mut fade = UPRIGHT_TRACK_FADE;
        let node = match stance {
            DEFAULT_STANCE if self.civ => {
                let guid = self.guid;
                let speeds = reads.speeds.ok_or_else(|| format!("0x738E00: civilian 0x{guid:08X}'s build read no _HumanPhysics speeds"))?;
                let orientation = reads.orientation.ok_or_else(|| format!("0x738E00: civilian 0x{guid:08X}: 0x665AF0 answers no transform"))?;
                Some(StanceNode::Civ(self.civ_node(speeds, orientation, reads.rng)?))
            }
            DEFAULT_STANCE => Some(StanceNode::Soldier((reads.soldier)(SoldierClass::Upright, reads.rng, rt_flags)?)),
            CROUCHED_STANCE => Some(StanceNode::Soldier((reads.soldier)(SoldierClass::Crouched, reads.rng, rt_flags)?)),
            STANCE_IN_VEHICLE => {
                fade = 0.0;
                None
            }
            _ => None,
        };
        if let Some(slot) = self.track.take() {
            let t = &mut self.top.slots_mut()[slot];
            t.flags |= TRACK_RELEASE;
            t.flags &= !TRACK_FADING_IN;
            t.rate = 0.0;
            t.progress = 1.0;
            t.eased = 0.0;
            *captures += self.snapshot_track(fade, None)?;
            let source = self.node_source;
            match self.node.take() {
                Some(StanceNode::Soldier(mut p)) => {
                    p.node.drop_ref()?;
                    // `0x689DFD`: only a pooled node (`+0x1600`) goes on the `+0x74` list. A crouched node is let go of by its
                    // track alone and deleted when its count reaches 0; it is kept here, updated by its source, until then.
                    self.released.push((source, p));
                }
                Some(StanceNode::Civ(n)) => self.old_civ.push((source, n)),
                None => return Err(format!("0x689DE6: human 0x{:08X}'s controller holds a stance track (+0x88) and no node (+0x94)", self.guid)),
            }
        }
        if let Some(node) = node {
            let source = self.next_source;
            self.next_source += 1;
            let slot = self.top.add_track(1.0)?;
            let node = match node {
                StanceNode::Soldier(mut p) => {
                    p.node.hold();
                    StanceNode::Soldier(p)
                }
                civ => civ,
            };
            let t = &mut self.top.slots_mut()[slot];
            t.source = Some(source);
            t.flags &= !TRACK_FADING_IN;
            t.rate = 0.0;
            t.progress = 1.0;
            t.eased = 0.0;
            t.fade_in(fade);
            self.track = Some(slot);
            self.node = Some(node);
            self.node_source = source;
        }
        Ok(())
    }

    /// The split of a row that plays on a part of the body (Xbox `0x82420A00`, the non-fullBody branch; PC `0x68AF63`): `P` = a
    /// 2-track blend; track A takes the ActionMask's table (`0x4E54A0`, `0x7381D0`), track B the LocomotionMask's with the
    /// GlobalSRT bone at 1.0, or 0.0 when the row is driven (`FUN_827FA588`); B reads the stance node (`ctl+0x94`), A the
    /// clip's GlobalSRT. B holds a reference on the node. Errors when the stance node is not a soldier node or a mask has no table.
    fn split_blend(&mut self, row: &mercs2_formats::anim_select::ActionRow, driven: bool, sk: &CivSkeleton) -> Result<Split, String> {
        use mercs2_anim::action_masks::mask_table;
        use mercs2_anim::graph::{Blend, BoneTable, GlobalSrt};
        let guid = self.guid;
        let b_source = self.node_source;
        let Some(StanceNode::Soldier(node)) = &mut self.node else {
            return Err(format!("0x68AF63: human 0x{guid:08X}: action 0x{:08X} plays on a part of the body and the stance node is not a soldier node", row.action));
        };
        let table = |hash: u32, what: &str| {
            mask_table(hash)?.ok_or_else(|| format!("0x68AF63: human 0x{guid:08X}: action 0x{:08X}'s {what} 0x{hash:08X} names no bone table", row.action))
        };
        let (a_table, b_table) = (table(row.action_mask, "ActionMask")?, table(row.locomotion_mask, "LocomotionMask")?);
        let bones = BoneTable::of_skeleton(&sk.bone_hashes)?;
        let n = sk.bone_hashes.len();
        let mut p = Blend::new(2, 0);
        let a = p.add_track(1.0)?;
        let b = p.add_track(1.0)?;
        p.slots_mut()[a].source = Some(SPLIT_A);
        p.slots_mut()[a].set_bone_mask(n, a_table, &bones)?;
        p.slots_mut()[b].source = Some(SPLIT_B);
        p.slots_mut()[b].set_bone_mask(n, b_table, &bones)?;
        let global = bones.lookup(GlobalSrt::BONE_HASH);
        if (global as i32) >= 0 {
            let mask = p.slots_mut()[b].mask.as_mut().ok_or_else(|| format!("0x827FA588: human 0x{guid:08X}: track B has no mask"))?;
            *mask.get_mut(global as usize).ok_or_else(|| format!("0x827FA588: GlobalSRT bone {global} past a mask of {n} bones"))? = if driven { 0.0 } else { 1.0 }; // 0x417660 at 0x68AFED
        }
        p.update(0.0);
        node.node.hold();
        let weight = |t: usize, j: usize| p.slots()[t].mask.as_ref().map_or(0.0, |m| m[j]);
        let lower = (0..n).filter(|&j| weight(b, j) > 0.0 && weight(a, j) == 0.0).collect();
        Ok(Split { p, b_source, lower, frames: 0, differing_frames: 0, max_delta: [0.0; 2], max_stance_norm_error: 0.0, max_blend_norm_error: 0.0 })
    }

    /// `0x68B720(ctrl, top, skeleton, fade, 0, 0)`: the pose snapshot `+0x9C`, built when there is none (word `+0x08` =
    /// `0x000B`, no outputs); with fewer than 4 outputs, its capture of the human's pose (`0x735DC0`, taken by the pose step
    /// that follows: [`SnapshotPose::Due`]) and a top track of weight 1.0 fed by it (`0x738500`, `0x7369E0`) that fades out over `fade` (flag 8 off,
    /// release on; under [`mercs2_anim::graph::WEIGHT_EPSILON`] at once: progress 1, rate 0, eased 0; else progress
    /// `1 - (1 - p)` of the new track's 1 and rate `1 / fade`, `0x68B831..0x68B89E`). The `0x6895B0` test and the mask of
    /// `0x68B8A1..` need the call's fourth and fifth arguments, which the dispatch passes as 0. Answers the captures asked for.
    fn snapshot_track(&mut self, fade: f32, upper_of: Option<&CivSkeleton>) -> Result<usize, String> {
        use mercs2_anim::graph::{TRACK_FADING_IN, TRACK_RELEASE, WEIGHT_EPSILON};
        let snap = self.snapshot.get_or_insert(PoseSnapshot { word_08: 0x000B, outputs: 0 });
        if snap.outputs >= 4 {
            return Ok(0);
        }
        self.snapshot_pose = SnapshotPose::Due;
        snap.word_08 = (snap.word_08 & 0xFFF8).wrapping_add(8) | (snap.word_08 & 7);
        snap.outputs += 1;
        let slot = self.top.add_track(1.0)?;
        let t = &mut self.top.slots_mut()[slot];
        t.source = Some(SNAPSHOT_SOURCE);
        if let Some(sk) = upper_of {
            // `0x68B8A1..`: the 48 upper bones (`0x7381D0` over the upperBody table)
            let bones = mercs2_anim::graph::BoneTable::of_skeleton(&sk.bone_hashes)?;
            t.set_bone_mask(sk.bone_hashes.len(), &mercs2_anim::action_masks::MASK_D09478, &bones)?;
        }
        let mut flags = t.flags;
        if flags & TRACK_FADING_IN == 0 {
            t.progress = 1.0 - t.progress;
        }
        flags |= TRACK_FADING_IN;
        t.flags = flags;
        t.rate = 1.0;
        if WEIGHT_EPSILON > fade {
            t.rate = 0.0;
            t.progress = 1.0;
            t.eased = 0.0;
        } else {
            t.progress = 1.0 - t.progress;
            t.rate = 1.0 / fade;
        }
        t.flags = (flags & !TRACK_FADING_IN) | TRACK_RELEASE;
        Ok(1)
    }

    /// The stance-change record's part of the controller's vtable slot 13 `0x689FF0(record)` (`0x689FFB..0x68A018`): with the
    /// record's new stance `+0x04` other than its old `+0x0C`, or equal to it while the `+0x98` node is a soldier node that
    /// did not bind every clip (`+0x15F2` = 0), `+0xB0` = the new stance. The rest of the slot (the event `0x4F2280` for the
    /// new action `0x502CD7E4`, the action switch from `0x68A05C`) is [`Self::transition`]'s. The record comes from the
    /// HumanStateMachine setter `0x68CC00` ([`hsm_set_state`]) through the queue `0x122ECE8` and the drain `0x696D00`
    /// ([`drain_transitions`]).
    pub fn stance_record(&mut self, new_stance: u32, old_stance: u32) {
        let unbound = match &self.node {
            Some(StanceNode::Soldier(p)) => p.node.b[6] == 0,
            _ => false,
        };
        if new_stance != old_stance || unbound {
            self.pending_stance = new_stance;
        }
    }

    /// The controller's vtable slot 13 `0x689FF0(record)` (`ret 4`; vtable `0xBCDA90` `+0x34`), as `0x696D00` calls it
    /// for a transition record: the stance part ([`Self::stance_record`]), then the action arms, which are not ported and
    /// answer their addresses ([`UNPORTED_IN_UPDATE`]):
    /// - old action (`+0x10`) `0x502CD7E4`: the event post `0x4F2280({guid, 0xF3F00055, 0.0, [0xDFDB5C], 1})` at `0x68A057`;
    /// - new action (`+0x08`), the switch `0x68A05C..0x68A1A8`: `0x502CD7E4`, `0x29EFE0B5`, `0x10FB87AF`, `0x47BC7419`,
    ///   `0x56482A61`, `0x9C9F3F13` (Knockdown), `0x9E1B18F4`, `0xE0436D42` post through `0x4F2280` at `0x68A1DE`;
    ///   the staggers `0x03CAA640`, `0x3EB62604`, `0x9DFC6A70` first take `0x68A11C` (with `+0xBC` other than `[0xBEA9AC]`: the
    ///   physics actor's vtable `+0x8C` call and `+0xBC` reset; [`drain_transitions`] does it), then post at `0x68A1DE`; every
    ///   other action (Idle among them) returns at `0x68A087` / `0x68A112` / `0x68A1E3` with nothing done.
    pub fn transition(&mut self, r: &crate::subscriber_queue::StateTransition) -> Vec<u32> {
        self.stance_record(r.stance, r.old_stance);
        let mut unported = Vec::new();
        if r.old_action == 0x502C_D7E4 {
            unported.push(0x0068_A057);
        }
        match r.action {
            0x502C_D7E4 | 0x29EF_E0B5 | 0x10FB_87AF | 0x47BC_7419 | 0x5648_2A61 | 0x9C9F_3F13 | 0x9E1B_18F4 | 0xE043_6D42 => unported.push(0x0068_A1DE),
            STAGGER_IN_PLACE | STAGGER_SHORT | STAGGER_LONG => unported.push(0x0068_A1DE),
            _ => {}
        }
        unported
    }

    /// The controller Update `0x689980(dt, guid)` (vtable `+0x08`), on the human's RTHuman record `rt`:
    ///
    /// 1. the primary item rebuild (`0x6899A0..0x6899E5`): when `frame`'s primary item differs from `+0xB4`, the item has no
    ///    WeaponThrown record, and the human has no RuntimeHealth record or its cur is above 0.01, the dispatch for the
    ///    HumanStateMachine's stance ([`Self::dispatch`]) and `+0xB4` = the item;
    /// 2. the stance record (`0x6899EB..0x689A00`): with `+0xB0` set, its dispatch unless step 1 ran, then `+0xB0` = 0;
    /// 3. with `+0x34` clear the Update ends (`0x689A16`); the HumanAnimationSystem record (`0x17BCCC8`) is the listener's own,
    ///    present on every human whose controller was built (INFERRED);
    /// 4. the ActionTable update `0x68A8C0` (not run: listed in `unported`);
    /// 5. the RTHuman `+0x30` / `+0x34` spring (`0x689A47..0x689AC8`, SSE single precision): `w = 2 / 0.1`, `k = w·dt`,
    ///    `d = ((k·0.235 + 0.48)·k + 1)·k + 1`, `t = (x·w + v)·dt`, `v = (v − t·w) / d`, `x = (t + x) / d`;
    /// 6. the graph update (`0x736B30`, `0x736A80` on the Result `+0x90`): each top-track source in active order (a soldier
    ///    node's Update `0x73CC40` through `node_update`, the current node and the ones a stance change let go alike; the current
    ///    civilian node's Update is handed to the caller ([`ControllerUpdate::civ_update`]), a civilian node a stance change let go
    ///    is listed in `unported`; the snapshot's does nothing), then the top Blend's Update `0x7386A0`, whose
    ///    released tracks let go of their sources ([`Self::detach`]); the Result's Update `0x848E30` does nothing;
    /// 7. with a track at `+0x88` whose `w·e` is below 1.0, RTHuman `+0x3C` loses bit `0x20` (`0x689AEB..0x689B0C`);
    /// 8. `0x68B250` = `[0x245F160]` = `0x417660` (every capture read): true when the action row `+0xA4`'s `+0x2C` is
    ///    `[0x245FFA8]` or `0x14BD1BBD`, or `+0xC1` is set. Only the ActionTable update writes either, so it answers false here
    ///    and `+0xAC` is not written;
    /// 9. a snapshot whose count is 1 (no track feeds from it) drops it, which deletes it (its bit 2 is clear), and `+0x9C` = 0
    ///    (`0x689B4A..0x689B68`);
    /// 10. the release walk `0x68B6B0` = `[0x2458F7C]` = `0x6320B0` (every capture read) with 0: each `+0x74` node whose count
    ///     is 0, in list order, unlinked (`+0x80` − 1) and handed to the pool's release `0x68C070` (returned in
    ///     [`ControllerUpdate::released`] for the caller's pool).
    pub fn update(
        &mut self,
        dt: f32,
        frame: &ControllerFrame,
        rt: &mut mercs2_core::RtHuman,
        reads: &mut DispatchReads<'_>,
        node_update: &mut NodeUpdate<'_>,
    ) -> Result<ControllerUpdate, String> {
        let mut out = ControllerUpdate::default();
        let mut fired = false;
        if frame.primary != self.primary_item && !frame.thrown && frame.health.is_none_or(|cur| cur > REBUILD_HEALTH) {
            self.dispatch(frame.stance, reads, &mut rt.flags_3c, &mut out.captures)?;
            out.dispatched.push(frame.stance);
            fired = true;
            self.primary_item = frame.primary;
        }
        if self.pending_stance != 0 {
            if !fired {
                let stance = self.pending_stance;
                self.dispatch(stance, reads, &mut rt.flags_3c, &mut out.captures)?;
                out.dispatched.push(stance);
            }
            self.pending_stance = 0;
        }
        if !self.built {
            return Ok(out);
        }
        self.stagger_age += dt;
        match self.action_input.take() {
            Some(input) => self.action_update(dt, input, &mut out)?,
            None => out.unported.push(0x0068_A8C0),
        }

        let w = 2.0 / SPRING_TIME;
        let k = w * dt;
        let d = ((k * SPRING_C3 + SPRING_C2) * k + 1.0) * k + 1.0;
        let inv = 1.0 / d;
        let (x, v) = (rt.words_18[6], rt.words_18[7]);
        let t = (x * w + v) * dt;
        rt.words_18[7] = (v - t * w) * inv;
        rt.words_18[6] = (t + x) * inv;

        let mut sources = Vec::with_capacity(self.top.active().len());
        for &slot in self.top.active() {
            sources.push(self.top.slots()[slot].source.ok_or_else(|| format!("0x736A80: human 0x{:08X}'s top track {slot} has no source", self.guid))?);
        }
        let civ_node = matches!(self.node, Some(StanceNode::Civ(_)));
        for source in sources {
            if source == SNAPSHOT_SOURCE {
                continue;
            }
            // the action's fixup and a sampler have a no-op Update (0x848E30); a composite's advances it, a faded one's too
            if let Some(a) = self.action.as_mut().map(|(a, _)| a).into_iter().chain(self.old_actions.iter_mut()).find(|a| a.source == source) {
                let mut queue = mercs2_anim::graph::ClipEventQueue::new();
                a.clip.update(dt, &mut queue)?;
                out.clip_events.extend_from_slice(queue.entries());
                continue;
            }
            if civ_node && source == self.node_source {
                out.civ_update = true;
                continue;
            }
            let node = match &mut self.node {
                Some(StanceNode::Soldier(p)) if source == self.node_source => Some(&mut p.node),
                Some(_) if source == self.node_source => None,
                _ => self.released.iter_mut().find(|(s, _)| *s == source).map(|(_, p)| &mut p.node),
            };
            match node {
                Some(n) => node_update(n, rt, reads.rng).map_err(|e| format!("0x73CC40 (human 0x{:08X}): {e}", self.guid))?,
                None => out.unported.push(0x0073_9630),
            }
        }
        for source in self.top.update(dt) {
            self.detach(source)?;
        }

        if let Some(slot) = self.track {
            let t = &self.top.slots()[slot];
            if 1.0 > t.weight * t.eased {
                rt.flags_3c &= 0xFFDF;
            }
        }

        if self.snapshot.is_some_and(|s| s.word_08 & 0xFFF8 == 8) {
            self.snapshot = None;
        }

        let mut i = 0;
        while i < self.released.len() {
            if self.released[i].1.node.refs() != 0 {
                i += 1;
                continue;
            }
            let gone = self.released.remove(i).1;
            // A pooled node goes to the pool's release walk; a crouched node's count at 0 deletes it (`0x736950`, word bit 2 clear).
            if gone.node.pooled {
                out.released.push(gone);
            }
        }
        Ok(out)
    }

    /// A top track released its source `source` (`0x7387A0` → `0x736950`): the node drops a reference (a soldier node on
    /// the `+0x74` list stays there for the release walk; a civilian node at 0 is deleted; the snapshot loses the output).
    fn detach(&mut self, source: u32) -> Result<(), String> {
        if source == SNAPSHOT_SOURCE {
            let snap = self.snapshot.as_mut().ok_or_else(|| format!("0x736950: human 0x{:08X}'s top track let go of a pose snapshot it does not hold", self.guid))?;
            if snap.refs() == 0 || snap.outputs == 0 {
                return Err(format!("0x736950: human 0x{:08X}'s pose snapshot drops a reference at word 0x{:04X}, {} outputs", self.guid, snap.word_08, snap.outputs));
            }
            snap.word_08 = ((snap.word_08 & 0xFFF8) - 8) | (snap.word_08 & 7);
            snap.outputs -= 1;
            if snap.refs() == 0 && snap.word_08 & 4 == 0 {
                self.snapshot = None;
            }
            return Ok(());
        }
        if let Some((_, p)) = self.released.iter_mut().find(|(s, _)| *s == source) {
            p.node.drop_ref()?;
            return Ok(());
        }
        if let Some(i) = self.old_civ.iter().position(|(s, _)| *s == source) {
            self.old_civ.remove(i);
            return Ok(());
        }
        if let Some(i) = self.old_actions.iter().position(|a| a.source == source) {
            let gone = self.old_actions.remove(i);
            if let Some(split) = gone.split {
                println!(
                    "[anim] human 0x{:08X}: split action ended: {} frames with the action's track alone on the top blend, {} with a lower-body bone (of {}) unequal to the stance node's pose (largest lane difference: rotation {:e}, translation and scale {:e}; rotation length error: stance node {:e}, blend {:e})",
                    self.guid, split.frames, split.differing_frames, split.lower.len(), split.max_delta[0], split.max_delta[1], split.max_stance_norm_error, split.max_blend_norm_error
                );
                // the action's track B lets go of the stance node it read
                match &mut self.node {
                    Some(StanceNode::Soldier(p)) if split.b_source == self.node_source => {
                        p.node.drop_ref()?;
                    }
                    _ => match self.released.iter_mut().find(|(s, _)| *s == split.b_source) {
                        Some((_, p)) => {
                            p.node.drop_ref()?;
                        }
                        None => return Err(format!("0x736950: human 0x{:08X}'s action let go of stance node source {}, which the controller does not hold", self.guid, split.b_source)),
                    },
                }
            }
            return Ok(());
        }
        Err(format!("0x7387A0: human 0x{:08X}'s top Blend released a track fed by source {source}, which the controller does not hold", self.guid))
    }

    /// The civilian node: the constructor `0x738A60` and Init `0x738E00`, its four lookups `0x743CD0` drawing from `rng` in
    /// handle order. The constructor's owner argument is the controller's `+0x20` address (`0x689C7E`), which nothing in the
    /// port reads; it is passed as 0. Init reads only the orientation of `0x665AF0`'s answer (`0x738FD0..`), so the position
    /// and stamp are passed as 0.
    fn civ_node(&self, speeds: [f32; 3], orientation: [f32; 4], rng: &mut mercs2_core::random::Lcg) -> Result<Box<mercs2_anim::civ::CivLandMovement>, String> {
        use mercs2_anim::civ::{CivInit, CivLandMovement};
        let inputs = self.civ_inputs.as_ref().ok_or_else(|| format!("human 0x{:08X} carries the Civ label and was spawned without its civ node's reads", self.guid))?;
        let mut lookups = [mercs2_anim::graph::ClipLookup::NONE; 4];
        for (l, row) in lookups.iter_mut().zip(&inputs.rows) {
            *l = mercs2_anim::graph::row_lookup(row.as_ref(), rng)?;
        }
        let mut node = CivLandMovement::new(0)?;
        let input = CivInit {
            guid: self.guid,
            bones: &inputs.bones,
            handles: inputs.handles,
            lookups,
            speeds,
            transform: mercs2_anim::foot_placement::EntityTransform { position: [0.0; 3], stamp: 0, orientation },
        };
        node.init(&input, |clip| inputs.assets.get(&clip).cloned());
        Ok(Box::new(node))
    }
}

/// The human a soldier node is built for: its entity, its guid and the orientation of `0x665AF0`'s answer when its
/// complete ran.
#[derive(Clone, Copy, Debug)]
pub struct SoldierAt {
    pub entity: Entity,
    pub guid: u32,
    pub orientation: [f32; 4],
    /// The class of the node the dispatch builds.
    pub class: mercs2_anim::soldier::SoldierClass,
}

/// The soldier node's builder the human-op drain hands idx42 ([`crate::locomotion::AgentWorld::soldier`]): for the human
/// [`SoldierAt`], a node from the soldier pool with Init `0x73B550` run on it ([`build_soldier_node`] over the world's
/// reads), drawing from the game LCG, the RTHuman `+0x3C` word passed in and out (Init clears its bit `0x20`, `0x7405C2`).
pub type SoldierBuilder<'a> = dyn FnMut(&World, SoldierAt, &mut mercs2_core::random::Lcg, &mut u16) -> Result<mercs2_anim::soldier::PooledNode, String> + 'a;

/// What the soldier node's Init `0x73B550` reads of the world for one human, read when its HumanAnimationSystem complete
/// runs ([`Self::read`]).
#[derive(Clone, Debug)]
pub struct SoldierInputs {
    /// The entity guid (node `+0x2C`).
    pub guid: u32,
    /// The skeleton argument `[[0x649F00(guid)]]` (`0x689CC2`): the bone table of the model's skeleton.
    pub bones: std::sync::Arc<mercs2_anim::graph::BoneTable>,
    /// The skeleton's bone count `[[skeleton+4]+0x10]` (`0x7381E3`).
    pub bone_count: usize,
    /// The skeleton's reference pose rotations, bone by bone (Hand Fixup's Init `0x748750`; the build `0x470F90`,
    /// [`crate::game_world::model_skeleton_reference`]).
    pub reference_rotations: Vec<[f32; 4]>,
    /// The AnimationLookup key cells the key builder `0x743B20` writes ([`mercs2_formats::anim_select::AnimSelector::key_cells`]).
    pub key: [u32; 7],
    /// The guid holds a Players record (`0x648D80` on `0xDF9BE0`, `0x73B5FE`).
    pub is_player: bool,
    /// The class `0x73BBC3..0x73BBED` reads: the `Equipment` `+4` of the RuntimeInventory's primary item; the default
    /// [`mercs2_formats::anim_select::EQUIPMENT_BARE`] without a record (`0x73BBD7`), with `+0` = 0 (`0x73BBDD`), or for an
    /// item without an `Equipment` record (`0x73BBEB`).
    pub primary_class: u32,
    /// The orientation of `0x665AF0`'s answer (Init reads only it).
    pub orientation: [f32; 4],
    /// The `_HumanPhysics` record words `+0x20`, `+0x24`, `+0x28`, `+0x2C`, `+0x40`, `+0x44`, `+0x54` (upright walk,
    /// jog, run, sprint; carry walk, jog; max rotation speed).
    pub physics: [f32; 7],
    /// The HumanAnimationSystem record `+0x28`, `+0x2C`, `+0x30`.
    pub animation_system: [f32; 3],
}

/// A human template's records the soldier node's Init reads: its `HumanAnimationSet` (`None` without one), its
/// `_HumanPhysics` record and its HumanAnimationSystem record's `+0x28`, `+0x2C`, `+0x30`
/// ([`crate::worldutil::TemplateRecords::animation_systems`]).
#[derive(Clone, Copy, Debug)]
pub struct SoldierTemplate<'a> {
    pub identity: Option<mercs2_formats::anim_select::AnimIdentity>,
    pub physics: &'a mercs2_formats::human_physics::HumanPhysics,
    pub animation_system: [f32; 3],
}

/// A model's skeleton as the soldier node's Init reads it: its bone table and its reference pose.
#[derive(Clone, Copy, Debug)]
pub struct SoldierSkeleton<'a> {
    pub bones: &'a std::sync::Arc<mercs2_anim::graph::BoneTable>,
    pub reference: &'a [mercs2_anim::graph::BonePose],
}

/// What the key builder `0x743B20` and the soldier node's Init read of a human's RuntimeInventory (`0x17BF3D8`)
/// ([`inventory_reads`]): `held` is `None` without a record, else its primary item (`+0x00`) and its item in use (`+0x20`);
/// both read only whether an item is held and its `Equipment` words, so the two items stand as the ids 1 and 2 (0 for an
/// empty slot), whose words `words` holds (`None` for an item without the component).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InventoryReads {
    pub held: Option<mercs2_formats::anim_select::HeldItems>,
    pub words: [Option<mercs2_formats::anim_select::EquipmentWords>; 2],
}

impl InventoryReads {
    /// The `Equipment` words of the item id `item` (1 the primary, 2 the item in use).
    pub fn equipment(&self, item: u32) -> Option<mercs2_formats::anim_select::EquipmentWords> {
        match item {
            1 => self.words[0],
            2 => self.words[1],
            _ => None,
        }
    }
}

impl SoldierInputs {
    /// The reads for the human `guid` (orientation `orientation`) whose skeleton is `skeleton`, whose template records are
    /// `template`, whose RuntimeInventory reads are `inventory` and which `is_player`, under `selector`'s defaults row.
    pub fn read(
        selector: &mercs2_formats::anim_select::AnimSelector,
        guid: u32,
        orientation: [f32; 4],
        skeleton: SoldierSkeleton<'_>,
        template: SoldierTemplate<'_>,
        inventory: InventoryReads,
        is_player: bool,
    ) -> SoldierInputs {
        use mercs2_formats::anim_select::{LookupKey, EQUIPMENT_BARE};
        let primary_class = inventory.held.filter(|h| h.primary != 0).and_then(|h| inventory.equipment(h.primary)).map_or(EQUIPMENT_BARE, |e| e.class);
        let key = selector.key_cells(&LookupKey::of_human(template.identity, inventory.held, |item| inventory.equipment(item)));
        let p = template.physics;
        SoldierInputs {
            guid,
            bones: std::sync::Arc::clone(skeleton.bones),
            bone_count: skeleton.reference.len(),
            reference_rotations: skeleton.reference.iter().map(|b| b.rotation).collect(),
            key,
            is_player,
            primary_class,
            orientation,
            physics: [
                p.upright_walk_speed,
                p.upright_jog_speed,
                p.upright_run_speed,
                p.upright_sprint_speed,
                p.carry_walk_speed,
                p.carry_jog_speed,
                p.max_rotation_speed,
            ],
            animation_system: template.animation_system,
        }
    }
}

/// `entity`'s RuntimeInventory reads ([`InventoryReads`]) as the ECS holds them when the complete runs.
pub fn inventory_reads(ecs: &World, entity: Entity) -> InventoryReads {
    use mercs2_formats::anim_select::{EquipmentWords, HeldItems};
    let Ok(inv) = ecs.get::<&crate::combat::components::RuntimeInventory>(entity) else {
        return InventoryReads::default();
    };
    let words = |item: Option<Entity>| {
        item.and_then(|e| ecs.get::<&crate::combat::components::Equipment>(e).ok().map(|q| EquipmentWords { class: q.equipment_class, name: q.equipment_name }))
    };
    InventoryReads {
        held: Some(HeldItems { primary: u32::from(inv.equipped_primary.is_some()), in_use: 2 * u32::from(inv.weapon_in_use.is_some()) }),
        words: [words(inv.equipped_primary), words(inv.weapon_in_use)],
    }
}

/// The soldier pool `[[0x1176114]+0x48]` and the soldier-class lookup cache behind `0x740880`, one each per world
/// ([`crate::game_world::StreamingWorld`] holds them, built at its first soldier node). The pool's warm-up `0x693A20` (the
/// system object `0x14B7E20`'s vtable `0xBCDBE4` slot 5; the object built by the static initialiser `0xA77460` →
/// `0x693740`) runs once per world here: who calls that slot, and when, is not read (INFERRED); nothing reads the pool
/// before the first soldier node, so building it then leaves what that fetch finds as the warm-up leaves it. The cache is
/// built at the first soldier Init (`0x740960` behind the flag `0x117619B`, at the first `0x740C10`).
#[derive(Debug)]
pub struct SoldierNodes {
    pub pool: mercs2_anim::soldier::SoldierPool,
    pub cache: Option<mercs2_anim::soldier::LookupCache>,
}

impl SoldierNodes {
    /// The pool after its warm-up ([`mercs2_anim::soldier::SoldierPool::new`]), no cache yet.
    pub fn new() -> Result<SoldierNodes, String> {
        Ok(SoldierNodes { pool: mercs2_anim::soldier::SoldierPool::new()?, cache: None })
    }
}

/// `0x68BFB0` and Init for one human: a node from the pool ([`mercs2_anim::soldier::SoldierPool::fetch`]), Init
/// `0x73B550` on it over `inputs` with the handle table `0xCFFE58` ([`mercs2_anim::soldier::HANDLES`]), the lookup cache
/// (built here at the first Init, [`mercs2_anim::soldier::LookupCache::of_lookup`]), the AnimationLookup query of
/// `selector` on the rewritten cells ([`mercs2_formats::anim_select::AnimSelector::query_cells`]) and the clip assets `find`
/// answers (the resource find `0x874150`), drawing from `rng`, on the RTHuman `+0x3C` word `rt_flags`. Init reads only the
/// orientation of `0x665AF0`'s answer, so the position and stamp are passed as 0.
///
/// The crouched class (`class`) is not the pool's: `0x689D47` allocates `0x1610` bytes (`0x84AC20`), runs the constructor and
/// sets the vtable `0xBD30A0` ([`mercs2_anim::soldier::LandMovement::crouched`]), and Init (the vtable's `+0x50`, the thunk
/// `0x741180`) gets the table `0xCFFD68`. Its wrapper name is `u32::MAX`: it has none.
pub fn build_soldier_node(
    nodes: &mut SoldierNodes,
    selector: &mercs2_formats::anim_select::AnimSelector,
    inputs: &SoldierInputs,
    class: mercs2_anim::soldier::SoldierClass,
    find: impl FnMut(u32) -> Option<mercs2_anim::graph::AnimAsset>,
    rng: &mut mercs2_core::random::Lcg,
    rt_flags: &mut u16,
) -> Result<mercs2_anim::soldier::PooledNode, String> {
    use mercs2_anim::soldier::{LandMovement, LookupCache, PooledNode, SoldierClass, SoldierInit};
    let guid = inputs.guid;
    if nodes.cache.is_none() {
        nodes.cache = Some(LookupCache::of_lookup(selector)?);
    }
    let cache = nodes.cache.as_mut().expect("built above");
    let mut p = match class {
        SoldierClass::Upright => nodes.pool.fetch()?,
        SoldierClass::Crouched => PooledNode { wrapper: u32::MAX, node: Box::new(LandMovement::crouched(0)?) },
    };
    let (handles, table) = class.handles();
    let init = SoldierInit {
        guid,
        bones: &inputs.bones,
        bone_count: inputs.bone_count,
        reference_rotations: &inputs.reference_rotations,
        handles,
        table,
        key: inputs.key,
        is_player: inputs.is_player,
        primary_class: inputs.primary_class,
        transform: mercs2_anim::foot_placement::EntityTransform { position: [0.0; 3], stamp: 0, orientation: inputs.orientation },
        physics: inputs.physics,
        animation_system: inputs.animation_system,
    };
    p.node
        .init(&init, cache, |handle, cells| selector.query_cells(handle, cells), find, rng, rt_flags)
        .map_err(|e| format!("0x73B550 (human 0x{guid:08X}): {e}"))?;
    Ok(p)
}

/// What the HumanAnimationSystem complete ([`human_animation_complete`]) reads of the human it completes.
#[derive(Clone)]
pub struct Idx42Human<'a> {
    /// The human's `_HumanPhysics` record.
    pub physics: &'a mercs2_formats::human_physics::HumanPhysics,
    /// Its transform's rotation when the complete ran (`0x665AF0`).
    pub orientation: [f32; 4],
    /// The HumanStateTable the complete acquired (`0x667D12`), `None` when the acquire answered 0: the
    /// HumanStateMachine's `+0x0C`.
    pub table: Option<std::sync::Arc<mercs2_player::state_table::HumanStateTable>>,
}

/// The HumanAnimationSystem listener's complete (idx42, `0x6686C0` → `0x667CB0`), its RTHuman and controller parts, for the
/// human `entity` whose `_HumanPhysics` record and transform's rotation when its complete ran (`0x665AF0`) are `human`'s:
///
/// - the RTHuman record (`0x6680AC`, the upsert `0x64A600`: written whether or not one exists) at its creation values
///   ([`mercs2_core::RtHuman::at_creation`]); the Carryable lookup (`0x667D83`) finds nothing for a human here
///   ([`CARRIED`]);
/// - the HumanStateMachine: a human that has one (`0x6496B0` on `0xDF9990`, `0x667DAD`) keeps its `(Stance, Action)`; a
///   human without one gets one in `created` (`0x667E18..0x667F25`, [`hsm_creation`]: Upright / Idle, InVehicle or
///   OnLadder for a rider); its `+0x0C` is the acquired table (`human.table`; an existing one's at `0x667DF7`, a new one's at `0x667F10`, both
///   before the setter: [`mercs2_player::state_table::HsmRecords`]); the setter `0x68CC00` ([`hsm_set_state`], posting to
///   `queue`) then runs with the machine's own pair: always for a new HumanStateMachine (`0x667F25`), and for an
///   existing one only with a table (`0x667E03`): with none its `+0x18` / `+0x1C` are nulled (`0x667E0D`) and nothing
///   is posted; the stance dispatched is the machine's; the stance
///   dispatch first clears the RTHuman `+0x3C` bits 8 and 15 (`and word [eax+0x3C],
///   0x7EFF` at `0x689BAF`); `controller` (the `0x689620` object, spawned with what its build reads of the world) is built
///   ([`HumanAnimationControllerNEW::activate`]), an Upright soldier's node by `agents`' soldier builder
///   ([`crate::locomotion::AgentWorld::soldier`]; Init clears the `+0x3C` bit `0x20`), drawing from `agents`' LCG, and
///   goes on the entity.
///
/// Run in the human's listener order by the human-op drain ([`crate::locomotion::apply_human_ops`]), after
/// `_HumanPhysics`' and Ai's and before EquipmentLink's. An entity not in `ecs` is an error naming idx42, and so is an
/// Upright soldier with no soldier builder attached.
pub fn human_animation_complete(
    ecs: &mut World,
    queue: &mut crate::subscriber_queue::TransitionQueueGame,
    entity: Entity,
    mut controller: HumanAnimationControllerNEW,
    human: Idx42Human<'_>,
    created: (u32, u32),
    agents: &mut crate::locomotion::AgentWorld<'_>,
) -> Result<(), String> {
    let Idx42Human { physics, orientation, table } = human;
    let guid = controller.guid;
    // A new controller has a new face component (`0x684E4B`): the one of an earlier controller goes.
    crate::faces::with(ecs, |f| f.destroy(guid));
    let q = mercs2_core::glam::Quat::from_array(orientation);
    ecs.insert_one(entity, mercs2_core::RtHuman::at_creation(Some(q), CARRIED))
        .map_err(|e| format!("idx42 (0x6680AC): human 0x{guid:08X}'s entity {entity:?}: {e}"))?;
    let speeds = [physics.upright_walk_speed, physics.upright_jog_speed, physics.upright_run_speed];
    // The HumanStateMachine a human has keeps its (Stance, Action) (`0x667DAD`); one without gets one in `created`
    // (`0x667E18..0x667F25`, [`hsm_creation`]). The stance dispatched is the machine's.
    let held = ecs.get::<&mercs2_core::HumanState>(entity).ok().map(|h| h.stance);
    let existing = held.is_some();
    let stance = match held {
        Some(stance) => stance,
        None => {
            let (stance, action) = created;
            ecs.insert_one(entity, mercs2_core::HumanState { stance, action, ..mercs2_core::HumanState::default() })
                .map_err(|e| format!("idx42 (0x667CB0): human 0x{guid:08X}'s HumanStateMachine: {e}"))?;
            stance
        }
    };
    // +0x0C the acquired table, before the setter (0x667DF7 / 0x667F10); an existing HumanStateMachine keeps its +0x18 /
    // +0x1C until the setter or 0x667E0D writes them, a new one has none written yet.
    let no_table = table.is_none();
    let installed = ecs.get::<&mut mercs2_player::state_table::HsmRecords>(entity).map(|mut r| r.table = table.clone()).is_ok();
    if !installed {
        ecs.insert_one(entity, mercs2_player::state_table::HsmRecords { table, current: None })
            .map_err(|e| format!("idx42 (0x667DF7): human 0x{guid:08X}'s entity {entity:?}: {e}"))?;
    }
    if existing && no_table {
        // 0x667DF9 -> 0x667E0D: +0x18 / +0x1C = 0, no setter call.
        ecs.get::<&mut mercs2_player::state_table::HsmRecords>(entity).map_err(|e| format!("idx42 (0x667E0D): human 0x{guid:08X}: {e}"))?.current = None;
    } else {
        // The setter with the HumanStateMachine's own pair: a new one after writing it (0x667F25), an existing one with its
        // table (0x667E03). The record {guid, s, a, s, a, 0} reaches the controller at the next pass.
        let (s, a) = {
            let h = ecs.get::<&mercs2_core::HumanState>(entity).map_err(|e| format!("idx42: human 0x{guid:08X}'s HumanStateMachine: {e}"))?;
            (h.stance, h.action)
        };
        hsm_set_state(ecs, queue, entity, guid, s, a).map_err(|e| format!("idx42 (0x667F25): {e}"))?;
    }
    let mut flags = ecs.get::<&mercs2_core::RtHuman>(entity).map_err(|e| format!("idx42: human 0x{guid:08X}'s RTHuman: {e}"))?.flags_3c;
    {
        let world: &World = ecs;
        let soldier = &mut agents.soldier;
        let mut build = |class: mercs2_anim::soldier::SoldierClass, rng: &mut mercs2_core::random::Lcg, flags: &mut u16| match soldier.as_deref_mut() {
            Some(s) => s(world, SoldierAt { entity, guid, orientation, class }, rng, flags),
            None => Err(format!("idx42 (0x689CB3): Upright soldier 0x{guid:08X} and no soldier-node builder attached to the drain")),
        };
        let mut reads = DispatchReads { speeds: Some(speeds), orientation: Some(orientation), rng: agents.rng, soldier: &mut build };
        controller.activate(stance, &mut reads, &mut flags)?;
    }
    let lcg = agents.rng.state;
    match &controller.node {
        Some(StanceNode::Civ(n)) => {
            let clips: Vec<String> = n.samplers.iter().map(|s| s.clip.as_ref().map_or("none".to_string(), |k| format!("0x{:08X}", k.hash))).collect();
            println!("[npc] idx42 0x{guid:08X}: CivLandMovement built, S0..S3 {}, bound {}, lcg 0x{lcg:08X}", clips.join(" "), n.bound);
        }
        Some(StanceNode::Soldier(p)) => {
            let bound = p.node.samplers.iter().filter(|s| s.clip.is_some()).count();
            println!(
                "[npc] idx42 0x{guid:08X}: LandMovement built (pool wrapper {}), {bound} of {} samplers hold a clip, all bound {}, lcg 0x{lcg:08X}",
                p.wrapper,
                p.node.samplers.len(),
                p.node.b[6] != 0
            );
        }
        None => {}
    }
    ecs.insert_one(entity, controller)
        .map_err(|e| format!("idx42 (0x667CB0): human 0x{guid:08X}'s entity {entity:?}: {e}"))?;
    ecs.get::<&mut mercs2_core::RtHuman>(entity).map_err(|e| format!("idx42: human 0x{guid:08X}'s RTHuman: {e}"))?.flags_3c = flags;
    Ok(())
}

/// The setter's unported parts, each announced once a process ([`hsm_set_state`]).
static SETTER_ANNOUNCED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The HumanStateMachine setter `0x68CC00` (`jmp [0x245E1D8]` → `0x31C0000`, read from the mid-mission and new-game
/// captures' bytes; `edi` the HumanStateMachine, `ret 8`; code map §2.2) on the human `entity` keyed `guid` (the
/// HumanStateMachine's `+0x00`), with `stance` and `action`: first the records, `+0x0C` the table and its two-level Find
/// `0x68D270` (`0x31C001B`, `0x31C006E`; [`mercs2_player::state_table::HsmRecords::set_records`]): a null table or a miss
/// at either level answers false with nothing posted or written (`0x31C000B` / `0x31C004F` / `0x31C005C` / `0x31C007E` /
/// `0x31C008B` → `0x31C010A`). Found: the record `{guid, stance, action, old stance, old action, 0}` staged from the
/// HumanStateMachine's `+0x04` / `+0x08` (`0x31C008D..0x31C00B1`) and posted to the transition queue `queue`
/// ([`crate::subscriber_queue::TransitionQueueGame::post`], `0x68CF20` at `0x31C00B9`; the game's is
/// [`crate::havok::HavokGame::transition_queue`]), then `+0x18` / `+0x1C` the found records (`0x31C00D3`, `0x31C00D6`)
/// and `+0x04` / `+0x08` = `stance` / `action` (`0x31C00D9`, `0x31C00DC`). Answers true (`0x31C00FF`).
///
/// Not modelled: the SecuROM VM call at `0x31C00E2` (`0x6BE45B87 ^ [0x245FC80]`, unread) and the stamp `+0x10` ←
/// `[0xDCBAD4]` (`0x31C00F7`), whose readers are not ported. The first call of a process that reaches them LOGs one line
/// naming them. An entity with no HumanStateMachine, or with no `+0x0C` / `+0x18` / `+0x1C` component, is an error (the
/// exe's callers hold one in `edi`).
pub fn hsm_set_state(
    ecs: &World,
    queue: &mut crate::subscriber_queue::TransitionQueueGame,
    entity: Entity,
    guid: u32,
    stance: u32,
    action: u32,
) -> Result<bool, String> {
    let (old_stance, old_action) = {
        let h = ecs.get::<&mercs2_core::HumanState>(entity).map_err(|e| format!("0x68CC00: human 0x{guid:08X} has no HumanStateMachine ({e})"))?;
        (h.stance, h.action)
    };
    let found = ecs
        .get::<&mut mercs2_player::state_table::HsmRecords>(entity)
        .map_err(|e| format!("0x31C0000: human 0x{guid:08X}'s HumanStateMachine has no +0x0C / +0x18 / +0x1C ({e})"))?
        .set_records(stance, action);
    if !found {
        return Ok(false);
    }
    if !SETTER_ANNOUNCED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        eprintln!("[unported] 0x0068CC00 the SecuROM VM call at 0x31C00E2 and the stamp +0x10 <- [0xDCBAD4] (0x31C00F7) are not modelled (stream anim: no ported reader); the setter goes on");
    }
    let record = crate::subscriber_queue::StateTransition { guid, stance, action, old_stance, old_action, word_14: 0 };
    queue.post(&record);
    let mut h = ecs.get::<&mut mercs2_core::HumanState>(entity).map_err(|e| format!("0x31C00D9: human 0x{guid:08X}: {e}"))?;
    h.stance = stance;
    h.action = action;
    Ok(true)
}

/// The event `[0x24603A8]` the HumanStateMachine's event handler hands to `0x4B2DE0` (`0x24751C0`; `0x65D4B5AE` in the
/// mid-mission and new-game captures).
pub const HSM_EVENT_4B2DE0: u32 = 0x65D4_B5AE;
/// The message the HumanAnimationSystem deactivate posts for a human whose HumanStateMachine it removes (`0x6682D9`).
pub const HSM_REMOVED_MESSAGE: u32 = 0xD6F0_4A29;

/// The handler's unported parts, each announced once a process ([`hsm_event`]).
static HANDLER_ANNOUNCED: [std::sync::atomic::AtomicBool; 2] = [std::sync::atomic::AtomicBool::new(false), std::sync::atomic::AtomicBool::new(false)];

fn announce_once(k: usize, line: &str) {
    if !HANDLER_ANNOUNCED[k].swap(true, std::sync::atomic::Ordering::Relaxed) {
        eprintln!("{line}");
    }
}

/// The HumanStateMachine's event reader, moved code `0x2474FD0` (`0x4F90C0` → `jmp [0x2458CE0]`, the same word in the
/// mid-mission and new-game captures; the master tick calls it at `0x4C9916`, after the seat pump at `0x4C990C`): its
/// messages from the AI message ring `ring` (pop `0x4CEBA0` of at most 0x10 at `0x2475001` / `0x2475151`, handle
/// `[0xD6CC04]`, [`crate::subscriber_queue::AI_RING_HSM`]) until a pop answers 0 (`0x2475160`), each in order to its
/// guid's HumanStateMachine (container `0xDF9990`, the inline hash probe `0x2475019..0x2475081`; `entity_of` the guid's
/// entity, holding [`mercs2_core::HumanState`]): found, the handler `0x68CD10` (`jmp [0x2458D04]` = `0x2475180`,
/// [`hsm_event`]) posting to `queue`. A guid without one is passed over: the reader's fallback through the guid's
/// template (`0x6654B0`, then `0x6496B0`) runs only when bit 3 of `[0xDF9998]` is clear (`0x247508D..0x2475093`), and it
/// is set (`8`) in both captures. The SecuROM counter at the entry (`dec [0x24F3363 + 0x15DC]`, its zero arm
/// `0x6021F2`) touches no game state. Answers the messages it took.
///
/// DEPARTURE: a human `spawn_character` built holds a HumanStateMachine before its activation; retail's is made at
/// idx42 ([`human_animation_complete`]). Its messages reach the handler, which returns on its null `+0x0C`.
pub fn hsm_ring_reader(
    ecs: &World,
    ring: &mut crate::subscriber_queue::AiRingGame,
    queue: &mut crate::subscriber_queue::TransitionQueueGame,
    entity_of: &dyn Fn(u32) -> Option<Entity>,
) -> Result<usize, String> {
    use crate::subscriber_queue::{AI_RING_HSM, AI_RING_SUBSCRIBERS};
    let mut taken = 0;
    loop {
        let messages = ring.pop(AI_RING_HSM, AI_RING_SUBSCRIBERS[AI_RING_HSM].per_pop)?;
        if messages.is_empty() {
            return Ok(taken);
        }
        for m in &messages {
            let Some(entity) = entity_of(m[0]).filter(|&e| ecs.get::<&mercs2_core::HumanState>(e).is_ok()) else { continue };
            hsm_event(ecs, queue, entity, *m)?;
        }
        taken += messages.len();
    }
}

/// The HumanStateMachine's event handler `0x2475180` (`ret 4`; `eax` the HumanStateMachine, the argument the message
/// `{guid, event, arg}`) on the human `entity`:
/// - a null `+0x0C` (no table, or no [`mercs2_player::state_table::HsmRecords`] yet): nothing (`0x247518D`);
/// - the event `message[1]` looked up in the current action record `+0x1C` (`0x68D1E0`,
///   [`mercs2_player::state_table::ActionRecord::transition`]); the event [`HSM_EVENT_4B2DE0`] also calls
///   `0x4B2DE0([0xE90AFC], guid)` (`0x24751C0..0x24751DB`; **LOG**, unassigned stream); no TRNS record: nothing
///   (`0x24751FC`);
/// - a TRNS stance other than the current stance record's name (`0x2475208`): `+0x18` the table's Find of it
///   (`0x2475211..0x247523C`) and `+0x04` = the stance; when the TRNS action differs from the old `+0x1C`'s name
///   (`0x2475245`) the SecuROM VM call `0x1A53F50` and the stamp `+0x10` (`0x2475264`); then `+0x1C` the Find of the
///   action in the new stance record and `+0x08` = the action (`0x247526C..0x24752AD`), and the post;
/// - the same stance: the same action posts nothing (`0x24752D2`); another: `+0x1C` the Find of it in the stance record
///   (`0x24752D8..0x24752FF`), the SecuROM VM call `0x1A551C0` and the stamp (`0x2475306..0x247531A`), `+0x08` = the
///   action, and the post;
/// - the post (`0x2475348`, `0x68CF20`): `{guid, +0x04, action, old +0x04, old +0x08, event}` to `queue`.
///
/// The VM calls and the stamp are not modelled (no ported reader; **LOG** once). Errors: `+0x0C` set with `+0x1C` null
/// (retail dereferences it, `0x247519A`), and a Find miss, which writes a null record and goes on (`0x2475230`,
/// `0x2475290`, `0x24752F3`): every TRNS record of the shipped table names a stance and an action the table holds
/// (gate G32), so no shipped event reaches them.
pub fn hsm_event(ecs: &World, queue: &mut crate::subscriber_queue::TransitionQueueGame, entity: Entity, message: crate::subscriber_queue::AiMessage) -> Result<(), String> {
    let [guid, event, _] = message;
    let Ok(mut records) = ecs.get::<&mut mercs2_player::state_table::HsmRecords>(entity) else { return Ok(()) };
    let Some(table) = records.table.clone() else { return Ok(()) };
    let at = records.current.ok_or_else(|| format!("0x247519A: human 0x{guid:08X}'s HumanStateMachine holds a table and a null +0x1C, which the event lookup 0x68D1E0 dereferences"))?;
    if event == HSM_EVENT_4B2DE0 {
        eprintln!("[unported] 0x024751DB human 0x{guid:08X}'s event 0x{event:08X} calls 0x4B2DE0([0xE90AFC], 0x{guid:08X}) (unassigned stream); the handler goes on");
    }
    let current = table.action(at).ok_or_else(|| format!("0x24751A5: human 0x{guid:08X}'s +0x1C is not a record of its table"))?;
    let Some(t) = current.transition(event).copied() else { return Ok(()) };
    let (old_stance, old_action) = {
        let h = ecs.get::<&mercs2_core::HumanState>(entity).map_err(|e| format!("0x24751EE: human 0x{guid:08X}: {e}"))?;
        (h.stance, h.action)
    };
    let stance_name = table.stances[at.stance].name;
    let miss = |what: &str, addr: u32| format!("0x{addr:08X}: human 0x{guid:08X}'s event 0x{event:08X} goes to {what}, which its table does not hold (the Find's miss writes a null record)");
    let new_at = if t.stance != stance_name {
        let s = table.stances.iter().position(|r| r.name == t.stance).ok_or_else(|| miss(&format!("stance 0x{:08X}", t.stance), 0x0247_5230))?;
        if t.action != current.name {
            announce_once(0, "[unported] 0x02475264 the SecuROM VM call 0x1A53F50 and the stamp +0x10 <- [0xDCBAD4] of the HumanStateMachine's event handler are not modelled (stream anim: no ported reader); the handler goes on");
        }
        let a = table.stances[s].actions.iter().position(|r| r.name == t.action).ok_or_else(|| miss(&format!("action 0x{:08X}", t.action), 0x0247_5290))?;
        mercs2_player::state_table::RecordAt { stance: s, action: a }
    } else {
        if t.action == current.name {
            return Ok(());
        }
        let a = table.stances[at.stance].actions.iter().position(|r| r.name == t.action).ok_or_else(|| miss(&format!("action 0x{:08X}", t.action), 0x0247_52F3))?;
        announce_once(1, "[unported] 0x02475306 the SecuROM VM call 0x1A551C0 and the stamp +0x10 <- [0xDCBAD4] of the HumanStateMachine's event handler are not modelled (stream anim: no ported reader); the handler goes on");
        mercs2_player::state_table::RecordAt { stance: at.stance, action: a }
    };
    records.current = Some(new_at);
    drop(records);
    let stance = {
        let mut h = ecs.get::<&mut mercs2_core::HumanState>(entity).map_err(|e| format!("0x247523F: human 0x{guid:08X}: {e}"))?;
        // +0x04 is written on the stance arm only (0x247523F); the post reads +0x04 either way (0x24752A2 / 0x247531D).
        if new_at.stance != at.stance {
            h.stance = t.stance;
        }
        h.action = t.action;
        h.stance
    };
    queue.post(&crate::subscriber_queue::StateTransition { guid, stance, action: t.action, old_stance, old_action, word_14: event });
    Ok(())
}

/// The HumanAnimationSystem deactivate `0x6686F0`'s HumanStateMachine part, `0x6681C0` (called at `0x6687FC`, `edi` the
/// guid): the human's row in `0xDF9990` found, its `+0x0C` / `+0x18` / `+0x1C` nulled (`0x6682B2..0x6682B8`), the object
/// freed (`0x6682BB`), the row removed (`[0xDF9990]` vtable `+0x64`, `0x6682CF`), and the message `{guid,`
/// [`HSM_REMOVED_MESSAGE`]`, 0}` posted to the AI message ring `ring` (`0x6682E5`); no row: nothing
/// (`0x66827A` / `0x6682AC`). The port's HumanStateMachine is the entity's [`mercs2_core::HumanState`] with its
/// [`mercs2_player::state_table::HsmRecords`]: both are taken off. Answers whether a row was removed. `0x6681C0`'s
/// other rows (RTHuman `0x17BF9C8` with its `0x532DE0` arm, the `0xDF9A10` row) are not this part.
pub fn hsm_deactivate(ecs: &mut World, ring: &mut crate::subscriber_queue::AiRingGame, entity: Entity, guid: u32) -> Result<bool, String> {
    if ecs.get::<&mercs2_core::HumanState>(entity).is_err() {
        return Ok(false);
    }
    ecs.remove_one::<mercs2_core::HumanState>(entity).map_err(|e| format!("0x6682CF: human 0x{guid:08X}: {e}"))?;
    // A HumanStateMachine made before idx42's install (spawn_character's) holds no +0x0C record component.
    if ecs.get::<&mercs2_player::state_table::HsmRecords>(entity).is_ok() {
        ecs.remove_one::<mercs2_player::state_table::HsmRecords>(entity).map_err(|e| format!("0x6682B2: human 0x{guid:08X}: {e}"))?;
    }
    ring.post([guid, HSM_REMOVED_MESSAGE, 0]);
    Ok(true)
}

/// The animation system's transition reader, moved code `0x24636F2..0x2463768` reached through `0x694070`, which the
/// animation pass `0x694D80` calls first (`0x694DC3`, before the foot selection `0x694DEA` and the update jobs): one record
/// a pop `0x406780` (handle `[0x14B7E44]`, bit 5, [`crate::subscriber_queue::TRANSITION_ANIM`]) until a pop answers 0, each
/// to `0x696D00(edi = &record)`: the guid's BoneControllerRuntime record (`0x64A090` on `0x17C0110`; none → nothing,
/// `0x696D0F` / `0x696D1B` / `0x696D44`), then vtable `+0x34` (`[record]+0x34` = `0x689FF0` for the controller) on each
/// object of its `+0x14` list until a node's `+0x08` is 0 (`0x696D4B..0x696D61`). Then the seven logging readers
/// ([`crate::subscriber_queue::TransitionQueueGame::drain_logging_readers`]). Answers, per guid, the unported code each
/// record reached ([`UNPORTED_IN_UPDATE`]).
///
/// **STAND-IN** (inventory row 20): the port has no BoneControllerRuntime records for humans (listener 48's `0x6682F0`),
/// so the record is the human whose controller's guid is the record's, and its list is the controller
/// ([`HumanAnimationControllerNEW::transition`]) followed by his RagdollController (vtable `0xBCDB98`, on every human's
/// list in the captures), whose `+0x34` `0x691CE0` the caller runs for each guid of [`Transitions::ragdolls`] in record
/// order ([`crate::ragdoll::transition`]); the heroes' vtable `0xBCD280` objects' `+0x34` `0x677B00` is answered as
/// unported. DEPARTURE: the logging readers drain here, not at their own places in the frame (they only log).
pub fn drain_transitions(ecs: &World, q: &mut crate::subscriber_queue::TransitionQueueGame) -> Result<Transitions, String> {
    use crate::subscriber_queue::{TRANSITION_ANIM, TRANSITION_SUBSCRIBERS};
    let mut out = Transitions::default();
    loop {
        let records = q.pop(TRANSITION_ANIM, TRANSITION_SUBSCRIBERS[TRANSITION_ANIM].per_pop)?;
        let Some(r) = records.first() else { break };
        q.taken[TRANSITION_ANIM] += 1;
        let human = ecs.query::<(Entity, &HumanAnimationControllerNEW)>().iter().find(|(_, c)| c.guid == r.guid).map(|(e, _)| e);
        if let Some(e) = human {
            let mut c = ecs.get::<&mut HumanAnimationControllerNEW>(e).map_err(|err| format!("0x696D00: human 0x{:08X}: {err}", r.guid))?;
            let unported = out.unported.entry(r.guid).or_default();
            // 0x68A11C: a stagger hands the heading its direction was picked for to his human actor (the PhysicsActor map's
            // owner, `+0xE0` = 1, its `+0x8C`), and `+0xBC` goes back to FLT_MAX
            if let (STAGGER_IN_PLACE | STAGGER_SHORT | STAGGER_LONG, Some(yaw)) = (r.action, c.stagger_heading.take()) {
                if ecs.get::<&crate::physics::hkp::character::HumanPhysicsActor>(e).is_ok() {
                    out.turns.push((r.guid, yaw));
                }
            }
            for a in c.transition(r).into_iter().chain([0x0067_7B00]) {
                if !unported.contains(&a) {
                    unported.push(a);
                }
            }
            out.ragdolls.push(r.guid);
        }
    }
    q.drain_logging_readers()?;
    Ok(out)
}

/// What [`drain_transitions`] did.
#[derive(Debug, Default)]
pub struct Transitions {
    /// Per guid, the unported code its records reached ([`UNPORTED_IN_UPDATE`]).
    pub unported: std::collections::HashMap<u32, Vec<u32>>,
    /// The guid of each record whose human was found, in record order: his RagdollController's `+0x34` `0x691CE0` runs after
    /// his controller's.
    pub ragdolls: Vec<u32>,
    /// The staggers' headings for the human actors (`0x68A11C` → `0x42AB80`, [`crate::havok::HavokGame::turn_human`]).
    pub turns: Vec<(u32, f32)>,
}

/// What the per-frame controller pass ([`update_human_controllers`]) reads of the world beyond the ECS, and the soldier pool
/// it builds from and releases to.
pub trait ControllerWorld {
    /// GetTransform `0x665AF0`'s orientation for `guid`; `None` when it answers no transform.
    fn orientation(&self, guid: u32) -> Option<[f32; 4]>;
    /// The `_HumanPhysics` upright walk, jog and run speeds of `guid`'s template.
    fn speeds(&self, guid: u32) -> Result<[f32; 3], String>;
    /// `item` has a WeaponThrown record, its own else its template's ([`ControllerFrame::thrown`]).
    fn thrown(&self, ecs: &World, item: Entity) -> Result<bool, String>;
    /// The soldier node builder ([`SoldierBuilder`]).
    fn soldier(&mut self, ecs: &World, at: SoldierAt, rng: &mut mercs2_core::random::Lcg, rt_flags: &mut u16) -> Result<mercs2_anim::soldier::PooledNode, String>;
    /// The soldier pool's release `0x68C070`.
    fn release(&mut self, node: mercs2_anim::soldier::PooledNode) -> Result<(), String>;
    /// What the on-foot move `0x428C70` last wrote of `guid`'s physics actor when `guid` is the human the port's on-foot
    /// locomotion drives (the player, mercs2_player's `PlayerController`); `None` for every other human.
    fn player_motion(&self, guid: u32) -> Option<PlayerMotion>;
    /// The skeleton of `guid`'s model ([`CivSkeleton`]): the soldier node's pose is evaluated and skinned on it.
    fn skeleton(&mut self, guid: u32) -> Result<std::sync::Arc<CivSkeleton>, String>;
    /// The pose records of `guid`'s model instance, written in place by the pose job's slot-5 sequence (`0x695D10`): the same
    /// records the hardpoint lookups read ([`instance_pose_records`]).
    fn pose_records(&self, guid: u32) -> Result<std::cell::RefMut<'_, Vec<mercs2_core::PoseRecord>>, String>;
    /// The decoded animation of clip `clip`, which the soldier node's samplers bind at Init (`None` for a clip the archive
    /// does not hold).
    fn clip_anim(&self, clip: u32) -> Option<std::sync::Arc<mercs2_formats::anim::AnimClip>>;
    /// The ActionTable's row for `key` (`0x67CF20`); `None` when no row is a candidate.
    fn action_row(&self, key: &mercs2_formats::anim_select::ActionKey) -> Option<mercs2_formats::anim_select::ActionRow>;
    /// `0x743F20` for the human `entity` keyed `guid`: the AnimationLookup's clip for `handle` under what he holds, drawn from
    /// `rng`, bound to a sampler, with the bone table of his model; `None` when the lookup gives him none.
    fn action_clip(&mut self, ecs: &World, entity: Entity, guid: u32, handle: u32, rng: &mut mercs2_core::random::Lcg) -> Result<Option<ActionClip>, String>;
    /// `0x43D200(clip)` for the human keyed `guid`: the animation asset of that name hash bound to a sampler at rate 1.0,
    /// with the bone table of its model; `None` when there is no such asset.
    fn asset_clip(&mut self, guid: u32, clip: u32) -> Result<Option<ActionClip>, String>;
    /// The `_HumanPhysics` record of `guid`'s template.
    fn physics(&self, guid: u32) -> Result<mercs2_formats::human_physics::HumanPhysics, String>;
    /// `guid` is a joined player's character (the Players relation `0xDF9BE0`).
    fn is_player(&self, guid: u32) -> bool;
    /// The health `0x68A450` reads of `guid` where the ECS holds no `Health` for him (the hero's is the script host's, the
    /// value `Object.GetHealth` answers: STAND-IN for his RuntimeHealth row `0x17BEF80`); `None` when it holds none either.
    fn health(&self, guid: u32) -> Option<f32>;
    /// The name of the seat `guid` sits in (the ActionTable's `Seat` cell of an `InVehicle` row); `None` when he is in none.
    fn rider_seat_name(&self, _guid: u32) -> Option<u32> {
        None
    }
    /// The clip the vehicle's lookup gives `handle` for the rider `guid` (`0x743F20` over the VehicleAnimationLookup, keyed by
    /// the vehicle's `VehicleAnimationSet` and his seat); `None` when it cannot be had (a model or clip the archive lacks).
    fn rider_action_clip(&mut self, _ecs: &World, _entity: Entity, _guid: u32, _handle: u32, _rng: &mut mercs2_core::random::Lcg) -> Result<Option<RiderClip>, String> {
        Ok(None)
    }
    /// The SceneObject row (position, rotation) of `guid`: where the link solve put a rider, the seat's hard point.
    fn rider_base(&self, _guid: u32) -> Option<([f32; 3], [f32; 4])> {
        None
    }
}

/// A pose a human's controller showed: its locals, the body's transform and the frame's time.
pub type ShownPose = (std::sync::Arc<[mercs2_anim::graph::BonePose]>, mercs2_core::Transform, f32);

/// What [`ControllerWorld::action_clip`] answers.
pub type ActionClip = (mercs2_anim::graph::Sampler, std::sync::Arc<mercs2_formats::anim::AnimClip>, std::sync::Arc<mercs2_anim::graph::BoneTable>);

/// What [`HumanAnimationControllerNEW::action_update`] reads this frame (`0x68A8C0..0x68AA7D`): the ActionTable row of the human's
/// state, his aim (RTHuman `+0x3C` bits 0-1 = 2), tandem bits (`0x200`, `0x400`) and params, and, when the row switches his action,
/// its clip. `None` for a rider, whose pose is the port's riding system's ([`crate::riding`]), and when no row matches.
fn action_input(
    ecs: &World,
    entity: Entity,
    c: &HumanAnimationControllerNEW,
    flags_3c: u16,
    rng: &mut mercs2_core::random::Lcg,
    world: &mut dyn ControllerWorld,
) -> Result<Option<ActionInput>, String> {
    use mercs2_formats::anim_select::{ActionKey, COMPOSITE_HANDLES, FLAG_TRUE, HANDLE_NONE, STANCE_IN_VEHICLE};
    let guid = c.guid;
    let hsm = *ecs.get::<&mercs2_core::HumanState>(entity).map_err(|e| format!("0x68A91F: human 0x{guid:08X}: {e}"))?;
    let Ok(start) = ecs.get::<&mercs2_core::Transform>(entity).map(|t| *t) else { return Ok(None) };
    let transit = hsm.stance == STANCE_IN_VEHICLE && transit_actions().contains(&hsm.action);
    if (hsm.stance == STANCE_IN_VEHICLE && !transit) || !c.built {
        return Ok(None);
    }
    let seat = if transit { world.rider_seat_name(guid).unwrap_or(0) } else { 0 };
    let mut params = ecs.get::<&mut AnimationParams>(entity).ok();
    let key = ActionKey {
        stance: hsm.stance,
        action: hsm.action,
        seat,
        aim_state: if flags_3c & 3 == 2 { FLAG_TRUE } else { 0 },
        tandem: if flags_3c & 0x200 == 0 { 0 } else if flags_3c & 0x400 != 0 { 0xF623_D45B } else { 0x2877_CDDE },
        action_direction: params.as_ref().map_or(0, |p| p.action_direction),
        damage_direction: params.as_ref().map_or(0, |p| p.damage_direction),
        ..Default::default()
    };
    let restart = params.as_mut().is_some_and(|p| std::mem::take(&mut p.restart));
    let Some(row) = world.action_row(&key) else { return Ok(None) };
    let ragdoll = ecs.get::<&mercs2_player::state_table::HsmRecords>(entity).ok().and_then(|r| r.current_action().map(|a| a.ragdoll)).unwrap_or(0);
    let ragdoll_now = ragdoll == RAGDOLL_FULL && matches!(hsm.action, crate::gameplay::HUMAN_DIE | ACTION_DEAD | ACTION_KNOCKDOWN);
    let (mut clip, mut held, mut fade) = (None, None, None);
    let (mut placeholder, mut failed) = (false, None);
    let mut driven = false;
    let one_clip = |k: ActionClip| {
        let (sampler, anim, bones) = k;
        (crate::emote::ActionSource::Clip { sampler, anim }, bones)
    };
    if transit && row.handle != HANDLE_NONE && !COMPOSITE_HANDLES.contains(&row.handle) {
        // A vehicle's action plays a clip of the vehicle's lookup, keyed by its `VehicleAnimationSet` and the rider's seat.
        if c.failed_action == Some(hsm.action) {
            failed = Some(String::new());
        } else if c.switches(&row, restart) {
            match world.rider_action_clip(ecs, entity, guid, row.handle, rng) {
                Ok(Some(RiderClip::Clip(k))) => clip = Some(one_clip(k)),
                Ok(Some(RiderClip::Placeholder)) => placeholder = true,
                Ok(None) => failed = Some(format!("the clip of handle 0x{:08X} is not in the archive", row.handle)),
                Err(e) => failed = Some(e),
            }
        } else if c.placeholder_time.is_some() {
            placeholder = true;
        }
        if let Some(p) = params.as_mut().filter(|p| p.fade >= 0.0) {
            fade = Some(std::mem::replace(&mut p.fade, -1.0));
        }
    } else if transit {
        failed = Some(format!("the row of action 0x{:08X} has no one-clip handle", hsm.action));
    } else if !ragdoll_now && c.switches(&row, restart) {
        if row.handle != HANDLE_NONE {
            let emote = row.handle == mercs2_anim::graph::EMOTE_HANDLE;
            if !emote && COMPOSITE_HANDLES.contains(&row.handle) {
                held = Some(0x0068_ACF2);
            } else if row.action_mask != FULL_BODY && !matches!(c.node, Some(StanceNode::Soldier(_))) {
                held = Some(0x0068_AF63);
            } else {
                clip = if emote {
                    let skeleton = world.skeleton(guid)?;
                    crate::emote::emote_source(world, ecs, entity, guid, params.as_deref().copied(), &skeleton, rng)?
                } else {
                    world.action_clip(ecs, entity, guid, row.handle, rng)?.map(one_clip)
                };
                if clip.is_none() {
                    held = Some(0x0074_3CE5);
                }
            }
        }
        if let Some(p) = params.as_mut().filter(|p| p.fade >= 0.0 && held.is_none()) {
            fade = Some(std::mem::replace(&mut p.fade, -1.0));
        }
        if let Some(p) = params.as_mut().filter(|_| held.is_none()) {
            driven = std::mem::take(&mut p.driven);
        }
    }
    let skeleton = world.skeleton(guid)?;
    Ok(Some(ActionInput { stance: hsm.stance, action: hsm.action, row, fade, restart, ragdoll, clip, driven, held, start, ragdoll_now, skeleton, placeholder, failed }))
}

/// The player's physics-actor fields the move `0x428C70` writes and the soldier node reads (`0x73CC40`), as the port's
/// on-foot locomotion holds them ([`ControllerWorld::player_motion`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlayerMotion {
    /// The character proxy's velocity (proxy `+0x10`, read by the actor's vtable `+0x4C` `0x4244A0`): the velocity the
    /// character state machine (`hkpCharacterContext::update` `0x94D420`) left this frame.
    pub velocity: [f32; 3],
    /// The start ramp's state `+0x184` (`0x427DD0`: 0 idle, 1 starting, 2 moving, 3 stopping).
    pub start_state: u32,
    /// The heading vector `+0x160` (`0x42A2F0`): the direction the node turns the running body to (`0x73CF47`).
    pub heading: [f32; 3],
}

/// The transition records waiting in `queue` for the animation system first ([`drain_transitions`], as `0x694D80` runs
/// `0x694070` before its jobs), then one run of the controller Update `0x689980` ([`HumanAnimationControllerNEW::update`]) for every
/// human holding a controller, in entity order, with `dt`, drawing from the game LCG `rng`: each human's [`ControllerFrame`] read from `ecs`
/// when its Update runs (RuntimeInventory `+0x00`, RuntimeHealth cur as [`mercs2_core::Health`], the HumanStateMachine's
/// stance as [`mercs2_core::HumanState`]); the RTHuman record, which the Update reads unconditionally (`0x689A65`), an
/// error when missing; each released soldier node handed to `world`'s pool release. The soldier node's physics actor is
/// the human's [`crate::physics::hkp::character::HumanPhysicsActor`] (heading `+0x160`, surface velocity `+0x3EC`), with
/// the player's proxy velocity and `+0x184` from `world`'s [`ControllerWorld::player_motion`]. Answers what each human's
/// Update did ([`ControllerPass`]).
///
/// DEPARTURE: retail runs the Update from the animation update job `0x695B00` (through `0x685AA0`) for the
/// BoneControllerRuntime records the cadence pass selects (`mercs2_anim::foot_select::frame`), with each record's `+0x6C`
/// time; the port has no BoneControllerRuntime records (listener 48's `0x6682F0` is not ported), so every controller runs
/// every frame with the frame's `dt`.
pub fn update_human_controllers(
    ecs: &World,
    queue: &mut crate::subscriber_queue::TransitionQueueGame,
    dt: f32,
    rng: &mut mercs2_core::random::Lcg,
    world: &mut dyn ControllerWorld,
) -> Result<Vec<ControllerPass>, String> {
    let Transitions { unported: mut delivered, ragdolls: ragdoll_transitions, turns } = drain_transitions(ecs, queue)?;
    let entities: Vec<Entity> = ecs.query::<(Entity, &HumanAnimationControllerNEW)>().iter().map(|(e, _)| e).collect();
    // A face component goes with its human's controller (`0x686C20`).
    crate::faces::with(ecs, |f| f.retain(&ecs.query::<&HumanAnimationControllerNEW>().iter().map(|c| c.guid).collect()));
    let mut out = Vec::with_capacity(entities.len());
    for entity in entities {
        let mut c = ecs.get::<&mut HumanAnimationControllerNEW>(entity).map_err(|e| format!("0x689980: {entity:?}: {e}"))?;
        let guid = c.guid;
        // The face component's update (`0x686C60`), then its face held for this human's pose (`0x686CE0`). The model
        // word is only compared with 0: whether the human has a model instance (`0x649F00`).
        if crate::faces::with(ecs, |f| f.has_face(guid)) == Some(true) {
            let model = u32::from(world.pose_records(guid).is_ok());
            crate::faces::with(ecs, |f| f.tick(guid, dt, model));
        }
        let _face = crate::faces::posing(ecs, guid);
        let primary = ecs.get::<&crate::combat::components::RuntimeInventory>(entity).ok().and_then(|inv| inv.equipped_primary);
        let thrown = match primary {
            Some(item) => world.thrown(ecs, item)?,
            None => false,
        };
        let hsm = *ecs.get::<&mercs2_core::HumanState>(entity).map_err(|e| format!("0x6899D6: human 0x{guid:08X}'s HumanStateMachine: {e}"))?;
        let frame = ControllerFrame { primary, thrown, health: ecs.get::<&mercs2_core::Health>(entity).ok().map(|h| h.cur), stance: hsm.stance };
        let mut rt = ecs.get::<&mut mercs2_core::RtHuman>(entity).map_err(|e| format!("0x689A65: human 0x{guid:08X} has no RTHuman record ({e}); the exe reads [0x30] of a null record"))?;
        let orientation = world.orientation(guid);
        let speeds = if c.civ { Some(world.speeds(guid)?) } else { None };
        // The soldier node's reads (0x73CC40): the relation 0xDF9A44's row is the human's controller, whose +0x3C is the
        // HumanStateMachine and [+8] its action (both captures: row object = the controller, vtable 0xBCDA90); the physics
        // actor (0x17BF888 record, vtable +0xE0 = 0x63EF20 answers 1 for the human actor class 0xBA8D90).
        let action = hsm.action;
        // The player's proxy velocity and +0x184 are the port's on-foot move's (0x428C70, mercs2_player); another human's
        // move is not ported, so its proxy holds the activation's zero velocity and its +0x184 the activation's 0.
        let motion = world.player_motion(guid);
        let actor = ecs.get::<&crate::physics::hkp::character::HumanPhysicsActor>(entity).ok().map(|a| {
            let (v, s, h) = (a.linear_velocity(), a.surface_velocity(), a.heading());
            let (velocity, w184, heading) = match motion {
                Some(m) => (m.velocity, m.start_state, m.heading),
                None => ([v.x, v.y, v.z], 0, [h.x, h.y, h.z]),
            };
            mercs2_anim::soldier_update::SoldierActor { velocity, surface: [s.x, s.y, s.z], heading, w184 }
        });
        if let Ok(mut h) = ecs.get::<&mut crate::combat::human_hit::HumanHit>(entity) {
            h.age += dt;
        }
        // DEPARTURE: the clip's draws come before this Update's stance dispatch; in retail the driver runs after it.
        c.action_input = action_input(ecs, entity, &c, rt.flags_3c, rng, world).map_err(|e| format!("0x68A8C0 (human 0x{guid:08X}): {e}"))?;
        let mut node_unported = Vec::new();
        let mut clip_events = Vec::new();
        let update = {
            let mut build = |class: mercs2_anim::soldier::SoldierClass, rng: &mut mercs2_core::random::Lcg, flags: &mut u16| {
                let orientation = orientation.ok_or_else(|| format!("0x73B550: soldier 0x{guid:08X}: 0x665AF0 answers no transform"))?;
                world.soldier(ecs, SoldierAt { entity, guid, orientation, class }, rng, flags)
            };
            let mut node_update = |node: &mut mercs2_anim::soldier::LandMovement, rt: &mut mercs2_core::RtHuman, rng: &mut mercs2_core::random::Lcg| {
                let orientation = orientation.ok_or_else(|| format!("0x73D840: soldier 0x{guid:08X}: 0x665AF0 answers no transform"))?;
                let frame = mercs2_anim::soldier_update::SoldierFrame {
                    relation_hash: action,
                    actor,
                    transform: mercs2_anim::foot_placement::EntityTransform { position: [0.0; 3], stamp: 0, orientation },
                    foot_selected: false,
                };
                let mut queue = mercs2_anim::graph::ClipEventQueue::new();
                let r = node.update(dt, &frame, rt, rng, &mut queue)?;
                node_unported.extend([0x0069_4320, 0x0042_8380]);
                if motion.is_none() {
                    node_unported.extend([0x0042_A2F0, 0x0042_7DD0, 0x0042_44A0]);
                }
                if !r.events.is_empty() {
                    node_unported.push(0x0042_3D10);
                }
                if !r.redraws.is_empty() {
                    node_unported.push(0x0074_3E60);
                }
                if !queue.entries().is_empty() {
                    clip_events.extend_from_slice(queue.entries());
                }
                Ok(())
            };
            let mut reads = DispatchReads { speeds, orientation, rng: &mut *rng, soldier: &mut build };
            c.update(dt, &frame, &mut rt, &mut reads, &mut node_update).map_err(|e| format!("0x689980 (human 0x{guid:08X}): {e}"))?
        };
        let ControllerUpdate { dispatched, released, captures: _, mut unported, civ_update, posts, clip_events: action_events, ragdoll } = update;
        clip_events.extend(action_events);
        // `0x736E60`, the graph's walk before this frame's pose pass: each composite samples once in it.
        {
            let c = &mut *c;
            for a in c.action.as_mut().map(|(a, _)| a).into_iter().chain(c.old_actions.iter_mut()) {
                a.clip.reset_evaluated();
            }
        }
        let mut stance_unported = Vec::new();
        // A stance on foot without a node (behind cover, lying): his action alone poses and moves him.
        let action_alone = c.node.is_none() && c.action.is_some() && hsm.stance != mercs2_formats::anim_select::STANCE_IN_VEHICLE;
        if action_alone || matches!(c.node, Some(StanceNode::Soldier(_))) {
            let sk = world.skeleton(guid).map_err(|e| format!("0x6899D6 (human 0x{guid:08X}): {e}"))?;
            let mut soldier_unported = Vec::new();
            let palette = {
                let mut records = world.pose_records(guid).map_err(|e| format!("0x68A4B0 (human 0x{guid:08X}): {e}"))?;
                soldier_step(&mut c, &sk, &mut records, &|clip| world.clip_anim(clip), &mut soldier_unported)
                    .map_err(|e| format!("0x68A4B0 (human 0x{guid:08X}): {e}"))?
            };
            write_palette(ecs, entity, palette);
            stance_unported.extend(soldier_unported);
        }
        if hsm.stance == mercs2_formats::anim_select::STANCE_IN_VEHICLE && c.node.is_none() {
            // A rider: no stance node, so his enter and exit actions are posed here, and the body is placed by the clip.
            if transit_actions().contains(&hsm.action) {
                if c.action.is_some() {
                    let sk = world.skeleton(guid).map_err(|e| format!("0x68A4B0 (rider 0x{guid:08X}): {e}"))?;
                    let mut rider_unported = Vec::new();
                    let base = world.rider_base(guid);
                    let pin = match c.action.as_ref() {
                        Some((node, _)) => transit_pin(node, &sk, hsm.action).map_err(|e| format!("0x68A4B0 (rider 0x{guid:08X}): {e}"))?,
                        None => None,
                    };
                    let (palette, placed) = {
                        let mut records = world.pose_records(guid).map_err(|e| format!("0x68A4B0 (rider 0x{guid:08X}): {e}"))?;
                        let palette = rider_step(&mut c, &sk, &mut records, &|clip| world.clip_anim(clip), &mut rider_unported).map_err(|e| format!("0x68A4B0 (rider 0x{guid:08X}): {e}"))?;
                        let placed = base.and_then(|base| rider_attach(&sk, &records, base, pin));
                        (palette, placed)
                    };
                    write_palette(ecs, entity, palette);
                    stance_unported.extend(rider_unported);
                    if let (Some(t), Ok(mut tf)) = (placed, ecs.get::<&mut mercs2_core::Transform>(entity)) {
                        tf.translation = t.translation;
                        tf.rotation = t.rotation;
                        c.attached = true;
                    }
                }
            } else {
                if c.action.is_some() || c.placeholder_time.is_some() {
                    c.end_transit_action();
                }
                if std::mem::take(&mut c.attached) {
                    if let (Some((p, q)), Ok(mut tf)) = (world.rider_base(guid), ecs.get::<&mut mercs2_core::Transform>(entity)) {
                        tf.translation = glam::Vec3::from(p);
                        tf.rotation = glam::Quat::from_array(q);
                    }
                }
            }
        }
        if civ_update {
            let physics = ecs
                .get::<&crate::physics::hkp::character::HumanPhysicsActor>(entity)
                .map_err(|e| format!("0x739630: civilian 0x{guid:08X} has no HumanPhysicsActor ({e})"))?;
            let orientation = orientation.ok_or_else(|| format!("0x739630: civilian 0x{guid:08X}: 0x665AF0 answers no transform"))?;
            let (v, s, h) = (physics.linear_velocity(), physics.surface_velocity(), physics.heading());
            let actor = CivActorReads { velocity: [v.x, v.y, v.z], surface: [s.x, s.y, s.z], heading: [h.x, h.y, h.z] };
            let palette = {
                let mut records = world.pose_records(guid).map_err(|e| format!("0x739630 (human 0x{guid:08X}): {e}"))?;
                civ_step(&mut c, &mut records, dt, [rt.facing.x, rt.facing.z], &actor, orientation, &mut stance_unported, &mut clip_events)
                    .map_err(|e| format!("0x739630 (human 0x{guid:08X}): {e}"))?
            };
            write_palette(ecs, entity, palette);
        }
        if let (Some(p), Ok(t)) = (c.fresh_pose.take(), ecs.get::<&mercs2_core::Transform>(entity)) {
            c.shown = [Some((p, *t, dt)), c.shown[0].take()];
        }
        for a in delivered.remove(&guid).unwrap_or_default().into_iter().chain(node_unported).chain(stance_unported) {
            if !unported.contains(&a) {
                unported.push(a);
            }
        }
        let mut released_wrappers = Vec::with_capacity(released.len());
        for p in released {
            released_wrappers.push(p.wrapper);
            world.release(p).map_err(|e| format!("0x6320B0 (human 0x{guid:08X}): {e}"))?;
        }
        let ragdoll_transitions = ragdoll_transitions.iter().filter(|&&g| g == guid).count();
        let turns = turns.iter().filter(|t| t.0 == guid).map(|t| t.1).collect();
        out.push(ControllerPass { guid, dispatched, released_wrappers, unported, clip_events, posts, ragdoll, ragdoll_transitions, turns });
    }
    Ok(out)
}

/// `palette` on what draws the human. A human whose model is still being built has no [`mercs2_core::SkinPalette`] yet: its
/// instance records hold the pose, nothing draws it, and the build gives it a palette (`GameWorld::spawn_visual`).
fn write_palette(ecs: &World, entity: Entity, palette: Option<Vec<[[f32; 4]; 4]>>) {
    if let (Some(mats), Ok(mut skin)) = (palette, ecs.get::<&mut mercs2_core::SkinPalette>(entity)) {
        skin.mats = mats;
    }
}

/// The civilian's share of one controller Update: its node's Update `0x739630` on the [`mercs2_anim::civ::CivFrame`] reads
/// (`facing` is the RTHuman record's `+0` and `+8`, the physics actor and `orientation` the caller's), then the pose the
/// Result root hands on, then the slot-5 sequence of `0x68A4B0` (`ws-anim13`): the pose's records copied into the local
/// records with every flag 2 ([`mercs2_anim::pose::HkaPose::from_local`]), the model-space sync `0x878AE0`, the instance
/// records' update `0x68FC30` ([`mercs2_anim::pose::pose_record_update`]) on `records`, the model instance's own records (the
/// ones `0x695D10` writes, which the hardpoint lookups read), and the skin palette `InvBind · model` on the rig.
///
/// The pose is the Result root's ([`controller_pose`]). `None` when it reached a block the port does not run: listed in
/// `unported`, and the records and the palette keep their previous values.
pub fn civ_step(
    c: &mut HumanAnimationControllerNEW,
    records: &mut [mercs2_core::PoseRecord],
    dt: f32,
    facing: [f32; 2],
    actor: &CivActorReads,
    orientation: [f32; 4],
    unported: &mut Vec<u32>,
    clip_events: &mut Vec<mercs2_anim::graph::QueuedClipEvent>,
) -> Result<Option<Vec<[[f32; 4]; 4]>>, String> {
    let guid = c.guid;
    let Some(StanceNode::Civ(civ)) = c.node.as_mut() else {
        return Err(format!("civilian 0x{guid:08X}: its stance node is not a civilian node"));
    };
    let frame = mercs2_anim::civ::CivFrame {
        facing,
        actor_velocity: actor.velocity,
        surface_velocity: actor.surface,
        heading: actor.heading,
        foot_selected: false,
        transform: mercs2_anim::foot_placement::EntityTransform { position: [0.0; 3], stamp: 0, orientation },
    };
    let mut queue = mercs2_anim::graph::ClipEventQueue::new();
    let mut events = Vec::new();
    civ.update(dt, &frame, &mut queue, &mut events)?;
    if !events.is_empty() {
        unported.push(0x0042_3D10);
    }
    if !queue.entries().is_empty() {
        clip_events.extend_from_slice(queue.entries());
    }

    let inputs = c.civ_inputs.clone().ok_or_else(|| format!("civilian 0x{guid:08X} was spawned without its civilian reads"))?;
    let sk = &inputs.skeleton;
    let Some(pose) = controller_pose(c, sk, records, &|clip| inputs.anims.get(&clip).cloned(), unported)? else { return Ok(None) };
    c.fresh_pose = Some(pose.as_slice().into());
    Ok(Some(civ_palette_of(sk, records, pose.as_slice())?))
}

/// The Result root's pose of the human `c` (`0x68A4C6..0x68A4F1`): `0x738980` hands on the top Blend's Evaluate `0x736EC0`
/// ([`mercs2_anim::graph::Blend::evaluate`]) over the top tracks' sources, each evaluated only when its track carries weight:
/// the stance node, a node a stance change let go, and the pose snapshot (`0x736830`, the captured pose). `records` are the
/// model instance's, which a capture that is due reads first.
///
/// `clips` is the decoded animation of a clip. A block of a stance node's graph the port does not run is listed in `unported`
/// (its entry address) and answers `None` (the user's rule: log and continue). Any other failure is an error.
fn controller_pose(
    c: &mut HumanAnimationControllerNEW,
    sk: &CivSkeleton,
    records: &[mercs2_core::PoseRecord],
    clips: &dyn Fn(u32) -> Option<std::sync::Arc<mercs2_formats::anim::AnimClip>>,
    unported: &mut Vec<u32>,
) -> Result<Option<mercs2_anim::graph::PoseRef>, String> {
    use mercs2_anim::soldier::SoldierEvalError;
    if matches!(c.snapshot_pose, SnapshotPose::Due) {
        c.snapshot_pose = SnapshotPose::Held(mercs2_anim::graph::captured_pose(&sk.parents, records)?);
    }
    let HumanAnimationControllerNEW { guid, node, node_source, released, old_civ, snapshot_pose, top, action, old_actions, root_motion, .. } = c;
    let guid = *guid;
    let reference = mercs2_anim::graph::SamplerReference { bone_hashes: &sk.bone_hashes, pose: &sk.reference };
    let sample = |hash: Option<u32>, i: usize, t: f32| -> Result<Vec<mercs2_anim::graph::BonePose>, String> {
        let hash = hash.ok_or_else(|| format!("human 0x{guid:08X}: sampler {i} has no clip to sample"))?;
        let anim = clips(hash).ok_or_else(|| format!("human 0x{guid:08X}: clip 0x{hash:08X} has no decoded animation"))?;
        Ok(anim.sample_local(t).iter().map(bone_pose_of_qs).collect())
    };
    let hashes = |samplers: &[mercs2_anim::graph::Sampler]| -> Vec<Option<u32>> { samplers.iter().map(|s| s.clip.as_ref().map(|k| k.hash)).collect() };
    let mut block = None;
    let mut soldier = |n: &mut mercs2_anim::soldier::LandMovement| {
        let clip_of = hashes(&n.samplers);
        n.evaluate(&reference, &sk.parents, |i, t| sample(clip_of.get(i).copied().flatten(), i, t)).map(|p| p.pose).map_err(|e| match e {
            SoldierEvalError::Unported(addr) => {
                block = Some(addr);
                format!("0x{addr:08X} is not ported")
            }
            SoldierEvalError::Fatal(e) => e,
        })
    };
    let civilian = |n: &mut mercs2_anim::civ::CivLandMovement| {
        let clip_of = hashes(&n.samplers);
        n.evaluate(&reference, |i, t| sample(clip_of.get(i).copied().flatten(), i, t))
    };
    // A stance node's output is evaluated once a frame: the top track and a split action's track B read the same node.
    let mut stance_cache: Option<mercs2_anim::graph::PoseRef> = None;
    let mut stance_pose = |source: u32| -> Result<mercs2_anim::graph::PoseRef, String> {
        if source == *node_source {
            if let Some(p) = &stance_cache {
                return Ok(std::rc::Rc::clone(p));
            }
            let p = match node {
                Some(StanceNode::Soldier(p)) => Some(soldier(&mut p.node)?),
                Some(StanceNode::Civ(n)) => Some(civilian(n)?),
                None => None,
            };
            if let Some(p) = p {
                stance_cache = Some(std::rc::Rc::clone(&p));
                return Ok(p);
            }
        }
        if let Some((_, p)) = released.iter_mut().find(|(s, _)| *s == source) {
            return soldier(&mut p.node);
        }
        if let Some((_, n)) = old_civ.iter_mut().find(|(s, _)| *s == source) {
            return civilian(n);
        }
        Err(format!("0x736EC0: human 0x{guid:08X}'s top track is fed by source {source}, which the controller does not hold"))
    };
    let pose = top.evaluate(&sk.reference, |source| {
        if source == SNAPSHOT_SOURCE {
            return match snapshot_pose {
                SnapshotPose::Held(p) => Ok(std::rc::Rc::new(p.clone())),
                _ => Err(format!("0x736830: human 0x{guid:08X}'s pose snapshot holds no pose")),
            };
        }
        if let Some(a) = action.as_mut().map(|(a, _)| a).into_iter().chain(old_actions.iter_mut()).find(|a| a.source == source) {
            let pose = a.clip.evaluate(&reference, |anim, t| anim.sample_local(t).iter().map(bone_pose_of_qs).collect())?;
            let fixed = a.srt.apply(&pose)?;
            if let Some(r) = root_motion {
                (r.translation, r.rotation) = (a.srt.saved_translation, a.srt.saved_rotation); // 0x68A632 -> 0x427B20
            }
            let Some(split) = a.split.as_ref() else { return Ok(fixed) };
            let b_source = split.b_source;
            return split.p.evaluate(&sk.reference, |s| if s == SPLIT_A { Ok(std::rc::Rc::clone(&fixed)) } else { stance_pose(b_source) });
        }
        stance_pose(source)
    });
    // Diagnostic: with the split action's track the only one the top blend carries, the bones track B alone carries must be the
    // stance node's own pose.
    if let (Ok(p), Some((a, slot)), Some(stance)) = (&pose, action.as_mut(), &stance_cache) {
        if let Some(split) = a.split.as_mut().filter(|_| top.single().is_some_and(|i| top.active()[i] == *slot)) {
            split.frames += 1;
            if split.lower.iter().any(|&j| p[j] != stance[j]) {
                split.differing_frames += 1;
            }
            for &j in &split.lower {
                let (a, b) = (&p[j], &stance[j]);
                let rot = a.rotation.iter().zip(&b.rotation).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
                let lin = a.translation.iter().zip(&b.translation).chain(a.scale.iter().zip(&b.scale)).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
                split.max_delta = [split.max_delta[0].max(rot), split.max_delta[1].max(lin)];
                let unit = |q: &[f32; 4]| (q.iter().map(|v| v * v).sum::<f32>().sqrt() - 1.0).abs();
                split.max_stance_norm_error = split.max_stance_norm_error.max(unit(&b.rotation));
                split.max_blend_norm_error = split.max_blend_norm_error.max(unit(&a.rotation));
            }
        }
    }
    match (pose, block) {
        (Ok(p), _) => Ok(Some(p)),
        (Err(_), Some(addr)) => {
            unported.push(addr);
            Ok(None)
        }
        (Err(e), None) => Err(e),
    }
}

/// The soldier node's share of one controller Update: the Result root's pose ([`controller_pose`], the samplers' clips read
/// through `clips`), then the same slot-5 sequence and palette as a civilian ([`civ_palette_of`]) on `records`, the model
/// instance's own records. The node's Update already ran in the controller's Update. Someone in a stance without a node is posed
/// by his action the same way. `None` as for [`civ_step`].
pub fn soldier_step(
    c: &mut HumanAnimationControllerNEW,
    sk: &CivSkeleton,
    records: &mut [mercs2_core::PoseRecord],
    clips: &dyn Fn(u32) -> Option<std::sync::Arc<mercs2_formats::anim::AnimClip>>,
    unported: &mut Vec<u32>,
) -> Result<Option<Vec<[[f32; 4]; 4]>>, String> {
    let guid = c.guid;
    if matches!(c.node, Some(StanceNode::Civ(_))) {
        return Err(format!("soldier 0x{guid:08X}: its stance node is not a soldier node"));
    }
    let Some(pose) = controller_pose(c, sk, records, clips, unported)? else { return Ok(None) };
    c.fresh_pose = Some(pose.as_slice().into());
    Ok(Some(civ_palette_of(sk, records, pose.as_slice())?))
}

/// The pose of a rider in an enter or exit action: no stance node feeds the top blend (`InVehicle` builds none), so the Result
/// root is the action's clip alone ([`controller_pose`]), then the same slot-5 sequence and palette as the others
/// ([`civ_palette_of`]). `None` as for [`civ_step`].
pub fn rider_step(
    c: &mut HumanAnimationControllerNEW,
    sk: &CivSkeleton,
    records: &mut [mercs2_core::PoseRecord],
    clips: &dyn Fn(u32) -> Option<std::sync::Arc<mercs2_formats::anim::AnimClip>>,
    unported: &mut Vec<u32>,
) -> Result<Option<Vec<[[f32; 4]; 4]>>, String> {
    let Some(pose) = controller_pose(c, sk, records, clips, unported)? else { return Ok(None) };
    Ok(Some(civ_palette_of(sk, records, pose.as_slice())?))
}

/// `Bone_Attach_Root`'s HIER name hash (`mercs2_probe trackmap`: bone 2 of the human skeleton). In the enter and exit clips the walk
/// between the door and the seat is on this bone, not on the root (HANDOVER_ENTRANCE_10: `mercs2_probe clip-pose`).
pub const ATTACH_ROOT_BONE: u32 = 0x31DB_4F50;

/// `Bone_Attach_Root`'s model-space transform at the seat-side end of a transit clip: the last frame of `EnterVehicle`'s clip, the
/// first of `ExitVehicle`'s (HANDOVER_GUNNER_7R section 1: in the original the roof gun's climb leaves the bone 1.0 m below and 1.98 m
/// behind the body at the clip's end, and the body ends the clip on the seat). `None` for every other action, and for a skeleton
/// without the bone.
pub fn transit_pin(node: &ActionNode, sk: &CivSkeleton, action: u32) -> Result<Option<([f32; 3], [f32; 4])>, String> {
    // a vehicle's action is always a one-clip source
    let crate::emote::ActionSource::Clip { sampler: playing, anim } = &node.clip else { return Ok(None) };
    let at = if action == crate::riding::EVENT_ENTER_VEHICLE {
        playing.clip.as_ref().map_or(0.0, |c| c.duration)
    } else if action == crate::riding::EVENT_EXIT_VEHICLE {
        0.0
    } else {
        return Ok(None);
    };
    let Some(bone) = sk.bone_hashes.iter().position(|&h| h == ATTACH_ROOT_BONE) else { return Ok(None) };
    let reference = mercs2_anim::graph::SamplerReference { bone_hashes: &sk.bone_hashes, pose: &sk.reference };
    let mut sampler = playing.clone();
    sampler.time = at;
    let pose = sampler.evaluate(&reference, |t| Ok(anim.sample_local(t).iter().map(bone_pose_of_qs).collect()))?;
    let fixed = node.srt.clone().apply(&pose)?;
    let mut skel = mercs2_anim::pose::HkaPose::from_local(sk.parents.clone(), &fixed)?;
    let b = skel.sync_model_space().get(bone).copied().ok_or_else(|| format!("Bone_Attach_Root is bone {bone} of a skeleton the pose does not cover"))?;
    Ok(Some(([b.translation[0], b.translation[1], b.translation[2]], b.rotation)))
}

/// Where the body stands so that its `Bone_Attach_Root` lies on `base`, the seat's hard point, moved by `pin` (the bone's place at
/// the clip's seat-side end, [`transit_pin`]; none: the bone itself lies on `base`): `base` times `pin` times the inverse of the
/// bone's model-space transform in `records`. INFERRED reading of the `Driven = TRUE` rows (`0x68A4B0` is not read,
/// HANDOVER_ENTRANCE_10). `None` for a skeleton without the bone.
pub fn rider_attach(sk: &CivSkeleton, records: &[mercs2_core::PoseRecord], base: ([f32; 3], [f32; 4]), pin: Option<([f32; 3], [f32; 4])>) -> Option<mercs2_core::Transform> {
    let bone = sk.bone_hashes.iter().position(|&h| h == ATTACH_ROOT_BONE)?;
    let r = records.get(bone)?;
    let attach = glam::Mat4::from_rotation_translation(glam::Quat::from_array(r.quat), glam::Vec3::from(r.pos));
    let pin = pin.map_or(glam::Mat4::IDENTITY, |(p, q)| glam::Mat4::from_rotation_translation(glam::Quat::from_array(q), glam::Vec3::from(p)));
    let at = glam::Mat4::from_rotation_translation(glam::Quat::from_array(base.1), glam::Vec3::from(base.0)) * pin * attach.inverse();
    let (_, rotation, translation) = at.to_scale_rotation_translation();
    let mut t = mercs2_core::Transform::IDENTITY;
    t.translation = translation;
    t.rotation = rotation;
    Some(t)
}

/// The model instance's pose records of human `guid` (`ModelInstance.pose`, the records the hardpoint lookups read), borrowed
/// from the GUID map: the RuntimeSceneObject's `+0x30` names the instance. Errors when the human has no instance, which the
/// visual build makes before its controller runs (`GameWorld::model_name_complete`).
pub fn instance_pose_records(guids: &std::cell::RefCell<mercs2_core::GuidMap>, guid: u32) -> Result<std::cell::RefMut<'_, Vec<mercs2_core::PoseRecord>>, String> {
    let handle = guids.borrow().runtime_scene(guid).map_or(0, |r| r.model_instance);
    if handle == 0 {
        return Err(format!("human 0x{guid:08X} has no model instance; its pose job has no records to write"));
    }
    std::cell::RefMut::filter_map(guids.borrow_mut(), |g| g.model_instance_mut(handle).map(|i| &mut i.pose))
        .map_err(|_| format!("human 0x{guid:08X}: its RuntimeSceneObject names the model instance {handle}, which the GUID map does not hold"))
}

/// The slot-5 sequence of `0x68A4B0` for one civilian pose (`ws-anim13`): the pose copied into the local records with every
/// flag 2 ([`mercs2_anim::pose::HkaPose::from_local`]), the model-space sync `0x878AE0`, and the instance records' update
/// `0x68FC30` on `records` (the model instance's own records, built from the init `0x690190`). The skin palette is
/// the controller's layer over the rig ([`crate::pose::layered_locals`] at [`crate::pose::CLIP_PRIORITY`], the civilian's
/// Result in place of a clip): each rig bone the skeleton carries takes its skeleton bone's local record, the others keep
/// their bind local, then `InvBind · model` ([`crate::pose::skin_palette`]).
pub fn civ_palette_of(sk: &CivSkeleton, records: &mut [mercs2_core::PoseRecord], local: &[mercs2_anim::graph::BonePose]) -> Result<Vec<[[f32; 4]; 4]>, String> {
    let mut skel = mercs2_anim::pose::HkaPose::from_local(sk.parents.clone(), local)?;
    // The face component (priority 100) writes its bones' locals after the clip's controller (priority 8).
    crate::faces::write_current(sk, &mut skel)?;
    let model = skel.sync_model_space();
    mercs2_anim::pose::pose_record_update(records, model)?;
    let layer = crate::pose::PoseLayer {
        priority: crate::pose::CLIP_PRIORITY,
        locals: sk.rig_bones.iter().enumerate().filter_map(|(b, s)| s.map(|s| (b, qs_of_bone(&skel.local[s])))).collect(),
    };
    let locals = crate::pose::layered_locals(&sk.rig, &[layer]);
    Ok(crate::pose::skin_palette(&sk.rig, &crate::pose::model_poses(&sk.rig, &locals)))
}

/// The physics actor's reads of a civilian's frame ([`mercs2_anim::civ::CivFrame`]): the linear velocity (`+0x4C`), the surface
/// velocity (`+0x3EC`) and the heading (`+0x160`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CivActorReads {
    pub velocity: [f32; 3],
    pub surface: [f32; 3],
    pub heading: [f32; 3],
}

/// A sampled clip track as the pose records hold it: translation, rotation and scale, the fourth lanes as the rest record has them.
pub(crate) fn bone_pose_of_qs(q: &mercs2_formats::anim::QsTransform) -> mercs2_anim::graph::BonePose {
    mercs2_anim::graph::BonePose {
        translation: [q.translation[0], q.translation[1], q.translation[2], 0.0],
        rotation: q.rotation,
        scale: [q.scale[0], q.scale[1], q.scale[2], 1.0],
    }
}

/// A pose record's transform as the palette's `hkQsTransform` (the first three lanes of each vector).
pub(crate) fn qs_of_bone(b: &mercs2_anim::graph::BonePose) -> mercs2_formats::anim::QsTransform {
    mercs2_formats::anim::QsTransform { translation: [b.translation[0], b.translation[1], b.translation[2]], rotation: b.rotation, scale: [b.scale[0], b.scale[1], b.scale[2]] }
}

/// What [`update_human_controllers`] did for one human: its guid, the stance of each dispatch, the pool wrappers its
/// release walk handed back (the nodes are the pool's again), and the unported code its Update reached.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ControllerPass {
    pub guid: u32,
    pub dispatched: Vec<u32>,
    pub released_wrappers: Vec<u32>,
    pub unported: Vec<u32>,
    /// The clip events its node's samplers queued (`0x67BE70`); the caller posts them to the sound translator.
    pub clip_events: Vec<mercs2_anim::graph::QueuedClipEvent>,
    /// The messages its action posted to the state machine's ring `0x423D10`; the caller posts them.
    pub posts: Vec<crate::subscriber_queue::AiMessage>,
    /// His action asks for his ragdoll ([`crate::ragdoll::update`]).
    pub ragdoll: Option<crate::ragdoll::Start>,
    /// How many of his transition records the pass's own drain took ([`drain_transitions`]: those posted after the
    /// frame's animation slot): each runs his RagdollController's `+0x34` ([`crate::ragdoll::transition`]).
    pub ragdoll_transitions: usize,
    /// His staggers' headings for his human actor (`0x68A11C`, [`crate::havok::HavokGame::turn_human`]), from the same drain.
    pub turns: Vec<f32>,
}

/// A standard 4-wheel car layout (front steered/unpowered, rear powered) — the hardpoints
/// `drive_step_system`'s per-axle raycasts use.
fn car_wheels() -> WheelSet {
    WheelSet(vec![
        Wheel::new(Vec3::new(-0.8, 0.0, 1.3), true, true, false),
        Wheel::new(Vec3::new(0.8, 0.0, 1.3), true, true, false),
        Wheel::new(Vec3::new(-0.8, 0.0, -1.3), false, false, true),
        Wheel::new(Vec3::new(0.8, 0.0, -1.3), false, false, true),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `0x68BC68..0x68BE82` for a man heading +Z: the four words, and the body turned so that the clip's side meets the shot.
    #[test]
    fn a_stagger_names_the_side_the_shot_came_from() {
        use std::f32::consts::{FRAC_PI_2, PI};
        let at = |x: f32, z: f32| stagger_direction(0.0, [x, 0.0, z]);
        assert_eq!(at(0.0, -1.0).0, 0xE4D5_3DF6, "Front");
        assert_eq!(at(0.0, 1.0), (0xE490_C918, 0.0), "Back keeps the shot's heading");
        assert_eq!(at(-1.0, 0.0).0, 0x25F2_11AE, "Left");
        assert_eq!(at(1.0, 0.0).0, 0x1CA1_1CDD, "Right");
        for (x, z) in [(0.0, -1.0), (-1.0, 0.0), (1.0, 0.0)] {
            assert!(at(x, z).1.abs() < 1e-5, "he already faces as the clip wants: {:?}", at(x, z));
        }
        // a shot 30 degrees off his face turns him by them
        let off = (PI - PI / 6.0).sin_cos();
        assert!((at(off.0, off.1).1 + PI / 6.0).abs() < 1e-5);
        assert_eq!(stagger_direction(FRAC_PI_2, [1.0, 0.0, 0.0]).0, 0xE490_C918, "+X into the back of a man looking along +X");
    }

    /// `0x689F20`: the reactions fade in a fifteenth of a second, a first action at once.
    #[test]
    fn the_fade_follows_the_action() {
        let idle = mercs2_formats::anim_select::ACTION_IDLE;
        assert_eq!(action_fade(DIE_ANIMATED_RAGDOLL, idle).to_bits(), 0x3D88_8A48);
        assert_eq!(action_fade(idle, STAGGER_IN_PLACE), 0.2);
        assert_eq!(action_fade(idle, 0), 0.0);
    }

    /// The death `0x521810`: a man shot just now falls with the picker's word; the controls (no hit on record, which is the
    /// code before the record was kept, an old hit, a blast) get the plain `Die` and no word.
    #[test]
    fn a_shot_man_falls_by_where_he_was_hit_and_any_other_just_dies() {
        use crate::combat::{damage::LastDamageApplied, human_hit::HumanHit};
        let died = |hit: Option<f32>, blast: bool| {
            let mut w = World::new();
            let e = w.spawn((HumanAnimationControllerNEW::spawned(7, false, None),));
            if let Some(age) = hit {
                w.insert_one(e, HumanHit { age, at: [0.0; 3], yaw: 0.0, pos: [0.1, 1.3, 0.2], dir: [0.0, 0.0, -1.0], head: false }).unwrap();
            }
            w.insert_one(e, LastDamageApplied { dir: [0.0, 0.0, -1.0], pos: [0.0; 3], class: u8::from(blast) }).unwrap();
            let event = human_death(&mut w, e, Some(1.7), Some(0.95));
            let word = w.get::<&AnimationParams>(e).ok().map(|p| p.damage_direction);
            (event, word)
        };
        assert_eq!(died(Some(0.0), false), (DIE_ANIMATED_RAGDOLL, Some(0x72FE_BA3B)));
        for control in [died(None, false), died(Some(0.3), false), died(Some(0.0), true)] {
            assert_eq!(control, (crate::gameplay::HUMAN_DIE, None));
        }
    }

    /// "OC Soldier" `0x800056E4`'s records as the template catalog reads them (`we-template`): Health
    /// 125, `HumanAnimationSet {0, 0}`, Association "OC" `0x800056C5`.
    fn oc_soldier() -> HumanTemplate {
        HumanTemplate {
            template: 0x8000_56E4,
            health: 125.0,
            identity: mercs2_formats::anim_select::AnimIdentity { gender: 0, character: 0 },
            association: Some(0x8000_56C5),
        }
    }

    /// `FUN_00426BD0` writes the facing words from the body each step: a man turned after his creation has his new facing,
    /// the player the target his controller holds, anybody else his own facing.
    #[test]
    fn the_facing_words_follow_the_body() {
        let turned = |yaw: f32| mercs2_core::Transform { translation: Vec3::ZERO, rotation: mercs2_core::glam::Quat::from_rotation_y(yaw), scale: Vec3::ONE };
        let mut world = World::new();
        let hero = world.spawn((turned(0.0), mercs2_core::RtHuman::at_creation(None, false)));
        let man = world.spawn((turned(0.0), mercs2_core::RtHuman::at_creation(None, false)));
        for e in [hero, man] {
            world.get::<&mut mercs2_core::Transform>(e).unwrap().rotation = mercs2_core::glam::Quat::from_rotation_y(-1.5);
        }
        let target = Vec3::new(-1.0, 0.0, 0.0);
        facing_pass(&mut world, Some((hero, target)));
        let want = Vec3::new((-1.5f32).sin(), 0.0, (-1.5f32).cos());
        let (h, m) = (*world.get::<&mercs2_core::RtHuman>(hero).unwrap(), *world.get::<&mercs2_core::RtHuman>(man).unwrap());
        assert!((h.facing - want).length() < 1e-6, "{:?}", h.facing);
        assert_eq!(h.facing_0c, target, "the controller's target");
        assert!((m.facing - want).length() < 1e-6, "{:?}", m.facing);
        assert_eq!(m.facing_0c, m.facing, "nobody tells him to turn");
    }

    /// `FUN_00426BD0`'s step: `+0x18` turns towards `+0x1C` by `pi * dt` at most (`[0x1179778]` = pi, `0x426CAC`).
    #[test]
    fn the_aim_pitch_turns_up_by_at_most_pi_times_dt() {
        let mut rt = mercs2_core::RtHuman::at_creation(None, false);
        rt.words_18[1] = 1.0;
        step_aim_pitch(&mut rt, 0.1);
        assert_eq!(rt.words_18[0].to_bits(), (f32::from_bits(0x4049_0FDB) * 0.1f32).to_bits(), "one step of pi * 0.1");
        assert_eq!(rt.words_18[1], 1.0, "the target is the fire tick's, not moved");
    }

    /// `FUN_00426BD0`'s step never overshoots: the last step lands on the target exactly, both ways (`0x426CF5`..`0x426D03`).
    #[test]
    fn the_aim_pitch_lands_on_its_target_without_overshoot() {
        let mut up = mercs2_core::RtHuman::at_creation(None, false);
        up.words_18[0] = 0.3;
        up.words_18[1] = 0.31;
        step_aim_pitch(&mut up, 0.1);
        assert_eq!(up.words_18[0], 0.31);
        let mut down = mercs2_core::RtHuman::at_creation(None, false);
        down.words_18[0] = 0.31;
        down.words_18[1] = 0.3;
        step_aim_pitch(&mut down, 0.1);
        assert_eq!(down.words_18[0], 0.3);
    }

    /// Down turns by the same step; `dt` 0 keeps the pitch; a NaN target keeps it (`comiss` + `jbe` at `0x426CE7`).
    #[test]
    fn the_aim_pitch_turns_down_and_holds_at_dt_zero_and_on_nan() {
        let mut rt = mercs2_core::RtHuman::at_creation(None, false);
        rt.words_18[0] = 0.5;
        rt.words_18[1] = -0.5;
        step_aim_pitch(&mut rt, 0.1);
        assert_eq!(rt.words_18[0].to_bits(), (0.5f32 - f32::from_bits(0x4049_0FDB) * 0.1f32).to_bits());
        step_aim_pitch(&mut rt, 0.0);
        let held = rt.words_18[0];
        assert_eq!(held.to_bits(), (0.5f32 - f32::from_bits(0x4049_0FDB) * 0.1f32).to_bits(), "dt 0 moves nothing");
        rt.words_18[1] = f32::NAN;
        step_aim_pitch(&mut rt, 0.1);
        assert_eq!(rt.words_18[0].to_bits(), held.to_bits(), "a NaN target keeps the pitch");
    }

    /// The per-frame pass reaches every record: the pitch of a human with an RTHuman record moves toward its `+0x1C`.
    /// Control: before the pass runs, `+0x18` is still 0 (the old code has no pass; the gun never tilts), so the
    /// assertion that it moved fails there.
    #[test]
    fn the_aim_pitch_pass_moves_every_humans_pitch() {
        let mut world = World::new();
        let mut rt = mercs2_core::RtHuman::at_creation(None, false);
        rt.words_18[1] = 0.5;
        let human = world.spawn((rt,));
        assert_eq!(world.get::<&mercs2_core::RtHuman>(human).unwrap().words_18[0], 0.0, "the control: no step before the pass");
        aim_pitch_pass(&mut world, 0.1);
        let after = world.get::<&mercs2_core::RtHuman>(human).unwrap().words_18[0];
        assert!(after > 0.0 && after <= 0.5, "moved toward the target: {after}");
        assert_eq!(after.to_bits(), (f32::from_bits(0x4049_0FDB) * 0.1f32).to_bits(), "one step of pi * 0.1");
    }

    /// A human template becomes what its activation's listeners build from its records: RuntimeHealth
    /// at the template's Health, the animation identity `{Gender, CharacterName}`, the model, and the raw
    /// `Association` as its faction — and nothing the records do not give (no AI component without its decode, no
    /// ragdoll at spawn, no HumanStateMachine before idx42 creates it at `0x667E18`).
    #[test]
    fn a_human_template_spawns_its_records() {
        use crate::ai::{AiFaction, Perception};
        use crate::anim::{AnimController, HumanAnimationSet};
        use mercs2_core::{Health, HumanState, ModelRef};

        let mut world = World::new();
        let npc = spawn_character(&mut world, &oc_soldier(), 0x0D0B_8CF5, Transform::from_translation(Vec3::new(3.0, 0.0, 4.0)));
        assert_eq!(*world.get::<&Health>(npc).unwrap(), Health { cur: 125.0, max: 125.0 });
        assert!(world.get::<&HumanState>(npc).is_err(), "idx42 creates the HumanStateMachine (0x667E18), not the spawn");
        let set = *world.get::<&HumanAnimationSet>(npc).unwrap();
        assert_eq!((set.gender, set.character), (0, 0));
        assert!(world.get::<&AnimController>(npc).is_ok());
        let rt = *world.get::<&mercs2_core::RtHuman>(npc).unwrap();
        assert_eq!(rt, mercs2_core::RtHuman::at_creation(Some(mercs2_core::glam::Quat::IDENTITY), false));
        assert_eq!(rt.facing, Vec3::Z, "an unrotated spawn faces +Z");
        assert_eq!(world.get::<&ModelRef>(npc).unwrap().model, 0x0D0B_8CF5);
        assert_eq!(world.get::<&AiFaction>(npc).unwrap().0, 0x8000_56C5, "the template's Association, raw");
        assert!(world.get::<&Perception>(npc).is_err(), "no AI component without the template's decoded records");
        assert!(world.get::<&crate::ragdoll::Ragdolled>(npc).is_err(), "no ragdoll at spawn");
    }

    /// The default state's two hashes are the names the exe's constants carry, and so are the creation's others.
    #[test]
    fn the_default_state_is_upright_idle() {
        use mercs2_formats::hash::pandemic_hash_m2;
        assert_eq!(DEFAULT_STANCE, pandemic_hash_m2("Upright"));
        assert_eq!(DEFAULT_ACTION, pandemic_hash_m2("Idle"));
        assert_eq!(STANCE_ON_LADDER, pandemic_hash_m2("OnLadder"));
        assert_eq!(STANCE_ON_LADDER, mercs2_formats::anim_select::STANCE_IN_VEHICLE.wrapping_add(0xC467_B4F2), "0x667E97..0x667E9C");
        assert_eq!(SUBDUED, pandemic_hash_m2("Subdued"));
        assert_eq!(ACTION_DEAD, pandemic_hash_m2("DEAD"));
    }

    /// idx42's creation state (`0x667E18..0x667EE5`) for each branch: no RiderLink row → Upright / Idle; a row → InVehicle,
    /// OnLadder only with a non-zero entrance, `+4` not 3 and the entrance's bLadder; carried → Subdued (the stance, or an
    /// InVehicle human's action); dead → DEAD. Negative controls: a ladder entrance with `+4` = 3, a zero entrance, an
    /// entrance without bLadder all stay InVehicle.
    #[test]
    fn the_hsm_creation_follows_the_rider_row() {
        use mercs2_formats::anim_select::STANCE_IN_VEHICLE;
        const LADDER: u32 = 0x4000_52A4;
        let ladder = |e: u32| e == LADDER;
        assert_eq!(hsm_creation(None, &ladder, false, false), (DEFAULT_STANCE, DEFAULT_ACTION));
        assert_eq!(hsm_creation(Some([0; 3]), &ladder, false, false), (STANCE_IN_VEHICLE, DEFAULT_ACTION), "the SeatLink Rider arm's zeros");
        assert_eq!(hsm_creation(Some([0, 0, LADDER]), &ladder, false, false), (STANCE_ON_LADDER, DEFAULT_ACTION));
        assert_eq!(hsm_creation(Some([0, 3, LADDER]), &ladder, false, false), (STANCE_IN_VEHICLE, DEFAULT_ACTION), "+4 = 3 skips the test");
        assert_eq!(hsm_creation(Some([0, 0, 0x4000_52A5]), &ladder, false, false), (STANCE_IN_VEHICLE, DEFAULT_ACTION), "no bLadder");
        assert_eq!(hsm_creation(None, &ladder, true, false), (SUBDUED, DEFAULT_ACTION));
        assert_eq!(hsm_creation(Some([0; 3]), &ladder, true, false), (STANCE_IN_VEHICLE, SUBDUED));
        assert_eq!(hsm_creation(Some([0, 0, LADDER]), &ladder, true, true), (SUBDUED, ACTION_DEAD), "carried OnLadder: the stance");
        assert_eq!(hsm_creation(None, &ladder, false, true), (DEFAULT_STANCE, ACTION_DEAD));
    }

    /// A spawned character is a **person** but not possessed: retail possession is applied on attach
    /// (`FUN_006A4060` writes the character GUID to `player+0x20`), never at spawn.
    #[test]
    fn character_spawns_as_a_human_but_unpossessed() {
        use mercs2_core::PlayerControlled;

        let mut world = World::new();
        let npc = spawn_character(&mut world, &oc_soldier(), 1, Transform::IDENTITY);

        assert!(world.get::<&mercs2_core::Human>(npc).is_ok(), "a spawned character is a person");
        assert!(
            world.get::<&PlayerControlled>(npc).is_err(),
            "possession is applied on attach, not at spawn"
        );
    }

    /// The stance dispatch `0x689B90` past the civilian node (gate A6, `tests/civ_build_retail.rs`, covers that one): an
    /// Upright human without the Civ label holds the node its soldier builder hands out on a top track faded in over 0.2 s
    /// (the builder called once); InVehicle builds nothing, draws nothing and calls no builder; the `0x1610`-byte stances are
    /// refused naming their branch; a Civ human spawned without its reads is refused.
    #[test]
    fn the_stance_dispatch_builds_what_the_exe_builds() {
        use mercs2_core::random::Lcg;
        use mercs2_formats::anim_select::STANCE_IN_VEHICLE;
        let speeds = [1.2, 2.5, 5.0];
        let q = [0.0, 0.0, 0.0, 1.0];
        let mut rng = Lcg::new(7);
        let mut pool = mercs2_anim::soldier::SoldierPool::new().unwrap();
        let mut built = 0;
        let mut build = |_: mercs2_anim::soldier::SoldierClass, _: &mut Lcg, _: &mut u16| {
            built += 1;
            pool.fetch()
        };
        let mut flags = 0xFFFF_u16;

        {
            let mut soldier = HumanAnimationControllerNEW::spawned(0x4004_08AA, false, None);
            let mut reads = DispatchReads { speeds: Some(speeds), orientation: Some(q), rng: &mut rng, soldier: &mut build };
            soldier.activate(DEFAULT_STANCE, &mut reads, &mut flags).unwrap();
            assert_eq!(flags, 0x7EFF, "0x689BAF clears bits 8 and 15");
            assert!(matches!(&soldier.node, Some(StanceNode::Soldier(p)) if p.wrapper == 0), "the pool's free-list head");
            let t = &soldier.top.slots()[soldier.track.unwrap()];
            assert_eq!((t.progress, t.rate, t.eased, t.weight, t.flags), (0.0, 5.0, 0.0, 1.0, 0x28));
            assert_eq!(reads.rng.state, 7, "the dispatch draws nothing itself");

            let mut rider = HumanAnimationControllerNEW::spawned(0x4004_B452, true, None);
            rider.activate(STANCE_IN_VEHICLE, &mut reads, &mut flags).unwrap();
            assert!(rider.node.is_none() && rider.track.is_none() && rider.top.active().is_empty());
            assert_eq!(reads.rng.state, 7);

            let e = soldier.activate(0x614D_B965, &mut reads, &mut flags).unwrap_err();
            assert!(e.starts_with("0x00689CE5:"), "{e}");
            let e = HumanAnimationControllerNEW::spawned(1, true, None).activate(DEFAULT_STANCE, &mut reads, &mut flags).unwrap_err();
            assert!(e.contains("without its civ node's reads"), "{e}");
        }
        assert_eq!(built, 1, "only the Upright soldier's dispatch builds a soldier node");
    }

    /// A soldier controller built Upright from a pool (Init not run: the builder hands the node as the pool does), on an
    /// RTHuman with bit 0x20 set, and the item entity its RuntimeInventory primary will hold.
    fn built_soldier() -> (HumanAnimationControllerNEW, mercs2_anim::soldier::SoldierPool, mercs2_core::RtHuman, Entity) {
        use mercs2_core::random::Lcg;
        let mut pool = mercs2_anim::soldier::SoldierPool::new().unwrap();
        let mut c = HumanAnimationControllerNEW::spawned(0x4000_0003, false, None);
        let mut rng = Lcg::new(7);
        let mut rt = mercs2_core::RtHuman::at_creation(None, false);
        let mut build = |_: mercs2_anim::soldier::SoldierClass, _: &mut Lcg, _: &mut u16| pool.fetch();
        let mut reads = DispatchReads { speeds: None, orientation: None, rng: &mut rng, soldier: &mut build };
        c.activate(DEFAULT_STANCE, &mut reads, &mut rt.flags_3c).unwrap();
        rt.flags_3c |= 0x20;
        let mut w = World::new();
        let item = w.spawn(());
        (c, pool, rt, item)
    }

    /// One controller Update over `pool`: the released nodes go back to it; answers what the Update did.
    fn step(c: &mut HumanAnimationControllerNEW, pool: &mut mercs2_anim::soldier::SoldierPool, rt: &mut mercs2_core::RtHuman, frame: &ControllerFrame, dt: f32) -> (Vec<u32>, Vec<u32>) {
        use mercs2_core::random::Lcg;
        let mut rng = Lcg::new(7);
        let fetch = std::cell::RefCell::new(&mut *pool);
        let out = {
            let mut build = |_: mercs2_anim::soldier::SoldierClass, _: &mut Lcg, _: &mut u16| fetch.borrow_mut().fetch();
            let mut reads = DispatchReads { speeds: None, orientation: None, rng: &mut rng, soldier: &mut build };
            // the pool's nodes here hold no clips: the node's Update 0x73CC40 is not run, as gate A11's emulator stubs it
            // (gate A12, mercs2_anim's soldier_update_gates, runs it)
            let mut node_update = |_: &mut mercs2_anim::soldier::LandMovement, _: &mut mercs2_core::RtHuman, _: &mut Lcg| Ok(());
            c.update(dt, frame, rt, &mut reads, &mut node_update).unwrap()
        };
        let released: Vec<u32> = out.released.iter().map(|p| p.wrapper).collect();
        for p in out.released {
            fetch.borrow_mut().release(p).unwrap();
        }
        (out.dispatched, released)
    }

    /// The controller Update `0x689980`'s item rebuild (`0x6899A0..0x6899E5`) and release walk (`0x6320B0`): a new primary
    /// item rebuilds Upright from the pool's head; the old node's track is cut and released by the top Blend in the same
    /// Update, so its count reaches 0 and the walk hands it to the pool's tail; the pose snapshot takes a track fading out
    /// over 0.2 s; the new track fading in clears RTHuman bit 0x20 (`0x689B0C`). Negative controls: RuntimeHealth cur of
    /// exactly 0.01, a NaN cur, and a WeaponThrown item rebuild nothing (and so keep `+0xB4`).
    #[test]
    fn a_new_primary_item_rebuilds_the_node_and_releases_the_old_one() {
        let (mut c, mut pool, mut rt, item) = built_soldier();
        let frame = ControllerFrame { primary: Some(item), thrown: false, health: Some(100.0), stance: DEFAULT_STANCE };
        for (health, thrown, what) in [(Some(0.01), false, "cur 0.01"), (Some(f32::NAN), false, "cur NaN"), (Some(100.0), true, "a thrown item")] {
            let mut c2 = c.clone();
            let mut pool2 = pool.clone();
            let mut rt2 = rt;
            let (dispatched, released) = step(&mut c2, &mut pool2, &mut rt2, &ControllerFrame { health, thrown, ..frame }, 1.0 / 30.0);
            assert!(dispatched.is_empty() && released.is_empty(), "{what}: no rebuild");
            assert_eq!(c2.primary_item, None, "{what}: +0xB4 kept");
        }
        let (dispatched, released) = step(&mut c, &mut pool, &mut rt, &frame, 1.0 / 30.0);
        assert_eq!(dispatched, vec![DEFAULT_STANCE]);
        assert_eq!(released, vec![0], "the old node (wrapper 0) released in the same Update");
        assert_eq!(c.primary_item, Some(item));
        assert!(matches!(&c.node, Some(StanceNode::Soldier(p)) if p.wrapper == 1 && p.node.refs() == 2), "the next head, held by Init and its track");
        assert!(c.released.is_empty());
        let free = pool.free_wrappers();
        assert_eq!((free.first(), free.last()), (Some(&2), Some(&0)), "fetch from the head, release to the tail");
        let snap = c.snapshot.expect("the pose snapshot");
        assert_eq!((snap.refs(), snap.outputs), (2, 1));
        let tracks: Vec<_> = c.top.active().iter().map(|&s| c.top.slots()[s].clone()).collect();
        assert_eq!(tracks.len(), 2, "the snapshot's and the new node's");
        assert_eq!(rt.flags_3c & 0x20, 0, "0x689B0C: the new track's w*e is below 1.0");
        // the snapshot fades out over 0.2 s, then the Update drops it
        let (dispatched, released) = step(&mut c, &mut pool, &mut rt, &frame, 0.25);
        assert!(dispatched.is_empty() && released.is_empty());
        assert_eq!(c.snapshot, None, "count back to 1: dropped and deleted, +0x9C = 0");
        assert_eq!(c.top.active().len(), 1);
    }

    /// The stance record (`0x689FF0` → `+0xB0`) of InVehicle: the next Update dispatches it (fade time 0): no node, the old
    /// node and the snapshot's track both cut at once, so the node goes back to the pool and the snapshot is dropped in that
    /// Update; `+0xB0` is cleared. A record with the same stance and a node that bound every clip sets nothing.
    #[test]
    fn an_in_vehicle_record_releases_the_node_at_the_next_update() {
        use mercs2_formats::anim_select::STANCE_IN_VEHICLE;
        let (mut c, mut pool, mut rt, _) = built_soldier();
        if let Some(StanceNode::Soldier(p)) = &mut c.node {
            p.node.b[6] = 1;
        }
        c.stance_record(DEFAULT_STANCE, DEFAULT_STANCE);
        assert_eq!(c.pending_stance, 0, "same stance, every clip bound");
        c.stance_record(STANCE_IN_VEHICLE, DEFAULT_STANCE);
        assert_eq!(c.pending_stance, STANCE_IN_VEHICLE);
        let frame = ControllerFrame { primary: None, thrown: false, health: Some(100.0), stance: STANCE_IN_VEHICLE };
        let (dispatched, released) = step(&mut c, &mut pool, &mut rt, &frame, 1.0 / 30.0);
        assert_eq!(dispatched, vec![STANCE_IN_VEHICLE]);
        assert_eq!(released, vec![0]);
        assert!(c.node.is_none() && c.track.is_none() && c.top.active().is_empty() && c.snapshot.is_none());
        assert_eq!(c.pending_stance, 0);
        assert_eq!(pool.free_wrappers().last(), Some(&0));
        assert_eq!(pool.free_nodes().last().map(|n| n.word_08), Some(0x0007), "count 0 in the free list, as the captures' free nodes");
    }

    /// The setter `0x68CC00` → the queue `0x122ECE8` → `0x696D00` → `0x689FF0`: setting InVehicle on a human holding an
    /// Upright soldier controller posts `{guid, InVehicle, Idle, Upright, Idle, 0}` and writes the pair; the drain hands it
    /// to the controller (`+0xB0` = InVehicle) and takes it out of the queue for every subscriber. Negative controls: before
    /// the drain `+0xB0` is 0 (the setter does not reach the controller itself); the same pair again on a node that bound
    /// every clip sets nothing; a record for a guid with no controller reaches nothing; Knockdown's action arm answers its
    /// post `0x68A1DE`, Idle's none.
    /// A two-stance HumanStateTable: Upright {Idle (EnterVehicleImmediate → InVehicle / Idle, Crouch → Upright /
    /// Knockdown, Complete → Upright / Idle), Knockdown}, InVehicle {Idle (Complete → InVehicle / Idle)}; names hashed.
    fn hsm_table() -> std::sync::Arc<mercs2_player::state_table::HumanStateTable> {
        use mercs2_player::state_table::{ActionRecord, HumanStateTable, StanceRecord, Transition};
        use mercs2_formats::anim_select::STANCE_IN_VEHICLE;
        let h = mercs2_formats::hash::pandemic_hash_m2;
        let action = |name: u32, trns: Vec<Transition>| ActionRecord { name, transitions: trns.len() as u16, trns, flags: [true; 5], flag_21: true, ragdoll: 0 };
        let t = |event: &str, stance: u32, action: u32| Transition { event: h(event), stance, action };
        std::sync::Arc::new(HumanStateTable {
            stances: vec![
                StanceRecord {
                    name: DEFAULT_STANCE,
                    actions: vec![
                        action(
                            DEFAULT_ACTION,
                            vec![
                                t("EnterVehicleImmediate", STANCE_IN_VEHICLE, DEFAULT_ACTION),
                                t("Crouch", DEFAULT_STANCE, 0x9C9F_3F13),
                                t("Complete", DEFAULT_STANCE, DEFAULT_ACTION),
                            ],
                        ),
                        action(0x9C9F_3F13, vec![]),
                    ],
                },
                StanceRecord { name: STANCE_IN_VEHICLE, actions: vec![action(DEFAULT_ACTION, vec![t("Complete", STANCE_IN_VEHICLE, DEFAULT_ACTION)])] },
            ],
        })
    }

    /// The HumanStateMachine records of `hsm_table` for `(stance, action)`, as idx42 installs them and its setter fills them.
    fn hsm_records(stance: u32, action: u32) -> mercs2_player::state_table::HsmRecords {
        mercs2_player::state_table::HsmRecords::install(Some(hsm_table()), stance, action)
    }

    #[test]
    fn the_setter_reaches_the_controller_through_the_queue() {
        use crate::subscriber_queue::{TransitionQueueGame, TRANSITION_ANIM};
        use mercs2_formats::anim_select::STANCE_IN_VEHICLE;
        let (mut c, _pool, _rt, _) = built_soldier();
        if let Some(StanceNode::Soldier(p)) = &mut c.node {
            p.node.b[6] = 1;
        }
        let guid = c.guid;
        let mut w = World::new();
        let mut q = TransitionQueueGame::default();
        let state = mercs2_core::HumanState { stance: DEFAULT_STANCE, action: DEFAULT_ACTION, ..mercs2_core::HumanState::default() };
        let e = w.spawn((state, hsm_records(DEFAULT_STANCE, DEFAULT_ACTION), c));
        assert!(hsm_set_state(&w, &mut q, e, guid, STANCE_IN_VEHICLE, DEFAULT_ACTION).unwrap());
        let st = *w.get::<&mercs2_core::HumanState>(e).unwrap();
        assert_eq!((st.stance, st.action), (STANCE_IN_VEHICLE, DEFAULT_ACTION));
        assert_eq!(w.get::<&HumanAnimationControllerNEW>(e).unwrap().pending_stance, 0, "not before the drain");
        assert_eq!(q.queue.count, 1, "one record waiting");
        assert_eq!(
            q.queue.slots[0],
            crate::subscriber_queue::StateTransition { guid, stance: STANCE_IN_VEHICLE, action: DEFAULT_ACTION, old_stance: DEFAULT_STANCE, old_action: DEFAULT_ACTION, word_14: 0 }
        );
        let delivered = drain_transitions(&w, &mut q).unwrap();
        assert_eq!(delivered.unported[&guid], vec![0x0067_7B00], "Idle: no action arm; a hero's objects logged");
        assert_eq!(delivered.ragdolls, vec![guid], "his RagdollController's +0x34 follows");
        assert_eq!(w.get::<&HumanAnimationControllerNEW>(e).unwrap().pending_stance, STANCE_IN_VEHICLE);
        assert_eq!((q.queue.count, q.taken[TRANSITION_ANIM], q.taken[0]), (0, 1, 1), "every subscriber took it");
        // The same pair on a node that bound every clip: nothing.
        w.get::<&mut HumanAnimationControllerNEW>(e).unwrap().pending_stance = 0;
        assert!(hsm_set_state(&w, &mut q, e, guid, STANCE_IN_VEHICLE, DEFAULT_ACTION).unwrap());
        drain_transitions(&w, &mut q).unwrap();
        assert_eq!(w.get::<&HumanAnimationControllerNEW>(e).unwrap().pending_stance, 0);
        // Knockdown's arm; a guid with no controller.
        assert!(hsm_set_state(&w, &mut q, e, guid, DEFAULT_STANCE, 0x9C9F_3F13).unwrap());
        let other = w.spawn((mercs2_core::HumanState::default(), hsm_records(DEFAULT_STANCE, DEFAULT_ACTION)));
        assert!(hsm_set_state(&w, &mut q, other, 0x4000_0099, DEFAULT_STANCE, DEFAULT_ACTION).unwrap());
        let delivered = drain_transitions(&w, &mut q).unwrap();
        assert_eq!(delivered.unported[&guid], vec![0x0068_A1DE, 0x0067_7B00]);
        assert!(!delivered.unported.contains_key(&0x4000_0099));
        assert_eq!(delivered.ragdolls, vec![guid], "a guid with no controller has no list");
        assert_eq!(w.get::<&HumanAnimationControllerNEW>(e).unwrap().pending_stance, DEFAULT_STANCE, "InVehicle -> Upright sets +0xB0");
        let bare = w.spawn(());
        assert!(hsm_set_state(&w, &mut q, bare, 1, DEFAULT_STANCE, DEFAULT_ACTION).expect_err("no HumanStateMachine").contains("0x68CC00"));
        assert_eq!(q.queue.count, 0, "the refused call posts nothing");
        assert_eq!(w.query::<&TransitionQueueGame>().iter().count(), 0, "no queue entity in the ECS");
        for (a, ..) in UNPORTED_IN_UPDATE {
            assert_eq!(UNPORTED_IN_UPDATE.iter().filter(|u| u.0 == a).count(), 1, "0x{a:08X} once");
        }
    }

    /// The setter's records part first (`0x31C0000..0x31C008B`): a pair the table lacks, or a null table, answers false
    /// and posts and writes nothing (`0x31C010A`); a found pair moves `+0x18` / `+0x1C` with `+0x04` / `+0x08`.
    #[test]
    fn the_setter_answers_false_where_the_table_has_no_records() {
        use crate::subscriber_queue::TransitionQueueGame;
        use mercs2_formats::anim_select::STANCE_IN_VEHICLE;
        use mercs2_player::state_table::{HsmRecords, RecordAt};
        let mut w = World::new();
        let mut q = TransitionQueueGame::default();
        let state = mercs2_core::HumanState { stance: DEFAULT_STANCE, action: DEFAULT_ACTION, ..mercs2_core::HumanState::default() };
        let e = w.spawn((state, hsm_records(DEFAULT_STANCE, DEFAULT_ACTION)));
        let swim = mercs2_formats::hash::pandemic_hash_m2("Swim");
        assert!(!hsm_set_state(&w, &mut q, e, 7, swim, DEFAULT_ACTION).unwrap(), "a stance the table lacks");
        assert!(!hsm_set_state(&w, &mut q, e, 7, STANCE_IN_VEHICLE, 0x9C9F_3F13).unwrap(), "an action its stance lacks");
        assert_eq!(q.queue.count, 0, "nothing posted");
        let st = *w.get::<&mercs2_core::HumanState>(e).unwrap();
        assert_eq!((st.stance, st.action), (DEFAULT_STANCE, DEFAULT_ACTION), "+0x04 / +0x08 kept");
        assert_eq!(w.get::<&HsmRecords>(e).unwrap().current, Some(RecordAt { stance: 0, action: 0 }), "+0x18 / +0x1C kept");
        assert!(hsm_set_state(&w, &mut q, e, 7, STANCE_IN_VEHICLE, DEFAULT_ACTION).unwrap());
        assert_eq!((w.get::<&HsmRecords>(e).unwrap().current, q.queue.count), (Some(RecordAt { stance: 1, action: 0 }), 1));
        let none = w.spawn((state, HsmRecords::default()));
        assert!(!hsm_set_state(&w, &mut q, none, 8, DEFAULT_STANCE, DEFAULT_ACTION).unwrap(), "a null +0x0C");
        assert_eq!(q.queue.count, 1);
        let bare = w.spawn((state,));
        assert!(hsm_set_state(&w, &mut q, bare, 9, DEFAULT_STANCE, DEFAULT_ACTION).unwrap_err().contains("0x31C0000"));
    }

    /// The instant seat's message through the AI message ring: the reader `0x2474FD0` takes it after the seat pump, the
    /// handler `0x2475180` finds EnterVehicleImmediate in Upright / Idle's TRNS, writes InVehicle / Idle and posts
    /// `{guid, InVehicle, Idle, Upright, Idle, event}`, which the controller pass hands the soldier controller
    /// (`+0xB0` = InVehicle). Negative controls: an event with no TRNS, Complete back to the same pair and a human with a
    /// null `+0x0C` post nothing; Crouch (same stance, another action) posts with the stance kept; a guid with no
    /// HumanStateMachine is passed over; the message stays for the five logging subscribers until they drain; a table
    /// with a null `+0x1C` is an error.
    #[test]
    fn the_instant_seat_message_takes_the_human_in_vehicle() {
        use crate::riding::EVENT_ENTER_VEHICLE_IMMEDIATE;
        use crate::subscriber_queue::{AiRingGame, StateTransition, TransitionQueueGame, AI_RING_HSM};
        use mercs2_formats::anim_select::STANCE_IN_VEHICLE;
        use mercs2_player::state_table::{HsmRecords, RecordAt};
        let h = mercs2_formats::hash::pandemic_hash_m2;
        let (mut c, _pool, _rt, _) = built_soldier();
        // A node that bound every clip: an Upright record sets nothing on the controller.
        if let Some(StanceNode::Soldier(p)) = &mut c.node {
            p.node.b[6] = 1;
        }
        let guid = c.guid;
        let mut w = World::new();
        let mut ring = AiRingGame::default();
        let mut q = TransitionQueueGame::default();
        let state = mercs2_core::HumanState { stance: DEFAULT_STANCE, action: DEFAULT_ACTION, ..mercs2_core::HumanState::default() };
        let e = w.spawn((state, hsm_records(DEFAULT_STANCE, DEFAULT_ACTION), c));
        let bare = w.spawn((state, HsmRecords::default()));
        let keys = [(guid, e), (0x4000_0077, bare)];
        let entity_of = |k: u32| keys.iter().find(|(g, _)| *g == k).map(|(_, e)| *e);
        // No TRNS for Jump; Complete from Upright / Idle goes back to Upright / Idle; a null +0x0C; an unknown guid.
        for m in [[guid, h("Jump"), 0], [guid, h("Complete"), 0], [0x4000_0077, EVENT_ENTER_VEHICLE_IMMEDIATE, 0], [0x4000_0055, EVENT_ENTER_VEHICLE_IMMEDIATE, 0]] {
            assert!(ring.post(m));
        }
        assert_eq!(hsm_ring_reader(&w, &mut ring, &mut q, &entity_of).unwrap(), 4);
        assert_eq!(q.queue.count, 0, "nothing posted");
        assert_eq!(*w.get::<&mercs2_core::HumanState>(bare).unwrap(), state);
        assert_eq!(ring.ring.len(), 4, "the five logging subscribers still hold them");
        ring.drain_logging_readers().unwrap();
        // the melee object's reader (bit 2) takes its own
        while !ring.pop(crate::subscriber_queue::AI_RING_MELEE, 1).unwrap().is_empty() {}
        assert!(ring.ring.is_empty());
        // Crouch: the same stance, another action.
        assert!(ring.post([guid, h("Crouch"), 0]));
        hsm_ring_reader(&w, &mut ring, &mut q, &entity_of).unwrap();
        assert_eq!(q.queue.slots[0], StateTransition { guid, stance: DEFAULT_STANCE, action: 0x9C9F_3F13, old_stance: DEFAULT_STANCE, old_action: DEFAULT_ACTION, word_14: h("Crouch") });
        assert_eq!(w.get::<&HsmRecords>(e).unwrap().current, Some(RecordAt { stance: 0, action: 1 }));
        // Back to Upright / Idle with the setter, then the instant seat's message.
        hsm_set_state(&w, &mut q, e, guid, DEFAULT_STANCE, DEFAULT_ACTION).unwrap();
        drain_transitions(&w, &mut q).unwrap();
        assert!(ring.post([guid, EVENT_ENTER_VEHICLE_IMMEDIATE, 0]));
        assert_eq!(w.get::<&HumanAnimationControllerNEW>(e).unwrap().pending_stance, 0, "not before the reader");
        assert_eq!(hsm_ring_reader(&w, &mut ring, &mut q, &entity_of).unwrap(), 1);
        assert_eq!(ring.taken[AI_RING_HSM], 0, "taken counts the logging readers only");
        let st = *w.get::<&mercs2_core::HumanState>(e).unwrap();
        assert_eq!((st.stance, st.action), (STANCE_IN_VEHICLE, DEFAULT_ACTION));
        assert_eq!(w.get::<&HsmRecords>(e).unwrap().current, Some(RecordAt { stance: 1, action: 0 }));
        assert_eq!(
            q.queue.slots[0],
            StateTransition { guid, stance: STANCE_IN_VEHICLE, action: DEFAULT_ACTION, old_stance: DEFAULT_STANCE, old_action: DEFAULT_ACTION, word_14: EVENT_ENTER_VEHICLE_IMMEDIATE }
        );
        drain_transitions(&w, &mut q).unwrap();
        assert_eq!(w.get::<&HumanAnimationControllerNEW>(e).unwrap().pending_stance, STANCE_IN_VEHICLE, "the controller pass delivers it");
        // A table with a null +0x1C.
        let broken = w.spawn((state, HsmRecords { table: Some(hsm_table()), current: None }));
        let err = hsm_event(&w, &mut q, broken, [9, EVENT_ENTER_VEHICLE_IMMEDIATE, 0]).unwrap_err();
        assert!(err.contains("0x247519A"), "{err}");
    }

    /// The HumanAnimationSystem deactivate's `0x6681C0`: the HumanStateMachine row goes (its `HumanState` and records)
    /// and `{guid, 0xD6F04A29, 0}` is posted; the reader then passes that guid over. Negative control: a human with no
    /// HumanStateMachine posts nothing.
    #[test]
    fn the_deactivate_removes_the_state_machine_and_posts() {
        use crate::subscriber_queue::{AiRingGame, TransitionQueueGame};
        use mercs2_player::state_table::HsmRecords;
        let mut w = World::new();
        let mut ring = AiRingGame::default();
        let state = mercs2_core::HumanState { stance: DEFAULT_STANCE, action: DEFAULT_ACTION, ..mercs2_core::HumanState::default() };
        let e = w.spawn((state, hsm_records(DEFAULT_STANCE, DEFAULT_ACTION)));
        assert!(hsm_deactivate(&mut w, &mut ring, e, 0x4000_0001).unwrap());
        assert!(w.get::<&mercs2_core::HumanState>(e).is_err() && w.get::<&HsmRecords>(e).is_err());
        assert_eq!(ring.ring.records().iter().map(|(m, _)| *m).collect::<Vec<_>>(), vec![[0x4000_0001, HSM_REMOVED_MESSAGE, 0]]);
        assert!(!hsm_deactivate(&mut w, &mut ring, e, 0x4000_0001).unwrap());
        assert_eq!(ring.ring.len(), 1, "no second post");
        let mut q = TransitionQueueGame::default();
        assert_eq!(hsm_ring_reader(&w, &mut ring, &mut q, &|_| Some(e)).unwrap(), 1);
        assert_eq!(q.queue.count, 0);
    }

    /// Cross-system: a vehicle is damageable. Bullets lower its pool and a big enough hit destroys it —
    /// the combat applier finds it because `spawn_vehicle` now bundles `Health`.
    #[test]
    fn vehicle_takes_damage_and_dies() {
        use crate::combat::damage::apply_hit;
        use crate::combat::DamageKey;
        use crate::vehicle::DEFAULT_VEHICLE_HEALTH;
        use mercs2_core::event::EventBus;
        use mercs2_core::Health;

        let mut world = World::new();
        let mut bus = EventBus::new();
        let car = spawn_default_vehicle(&mut world, VehicleClass::Car, 0x3000, Transform::IDENTITY);

        // A rifle burst wounds it.
        let applied = apply_hit(&mut world, &mut bus, car, None, 50.0, DamageKey::BulletLarge);
        assert_eq!(applied, 50.0, "the applier must see the vehicle's Health");
        let h = *world.get::<&Health>(car).unwrap();
        assert_eq!(h.cur, DEFAULT_VEHICLE_HEALTH - 50.0);
        assert!(!h.is_dead());

        // A rocket finishes it: the pool floors at zero and the vehicle reads as destroyed. What
        // happens next (wreck FSM / part shedding) is the deferred destruction subsystem's job.
        apply_hit(&mut world, &mut bus, car, None, 10_000.0, DamageKey::RocketLarge);
        let h = *world.get::<&Health>(car).unwrap();
        assert_eq!(h.cur, 0.0);
        assert!(h.is_dead(), "vehicle destroyed");
        // Dead is dead: a further hit applies nothing.
        assert_eq!(apply_hit(&mut world, &mut bus, car, None, 25.0, DamageKey::BulletLarge), 0.0);
    }

    /// Cross-system FX predicate: shooting a **vehicle** sparks a bullet hole, shooting a **character**
    /// sprays blood. Both are `Health`-bearing, so this can only be right if the predicate is `Human`.
    #[test]
    fn shooting_a_vehicle_sparks_but_shooting_a_character_bleeds() {
        use crate::combat::firing::weapon_firing_system_impacts;
        use crate::combat::stats::WeaponStats;
        use crate::combat::{components::WeaponStatsStandIn, ImpactKind};
        use mercs2_core::event::EventBus;
        use mercs2_core::physics_query::{ClosestPoint, RayHit};
        use mercs2_core::PhysicsQuery;

        /// Reports a single entity straight ahead of the muzzle.
        struct HitStub(Entity);
        impl PhysicsQuery for HitStub {
            fn raycast(&self, origin: Vec3, dir: Vec3, _max: f32) -> Option<RayHit> {
                Some(RayHit { point: origin + dir * 8.0, normal: -dir, distance: 8.0, entity: Some(self.0) })
            }
            fn closest_point(&self, _p: Vec3, _m: f32) -> Option<ClosestPoint> {
                None
            }
            fn move_character(&self, pos: Vec3, delta: Vec3, _r: f32, _h: f32, _s: f32) -> Vec3 {
                pos + delta
            }
        }

        /// Fire one shot at `target` and return the impact kind it produced.
        fn shoot_at(world: &mut World, target: Entity) -> ImpactKind {
            let shooter = world.spawn(());
            let mut w = WeaponStatsStandIn::new(shooter, WeaponStats::default());
            w.trigger_down = true;
            w.muzzle = Vec3::ZERO;
            w.aim_dir = Vec3::Z;
            world.spawn((w,));
            let mut bus = EventBus::new();
            let mut impacts = Vec::new();
            weapon_firing_system_impacts(world, 1.0 / 60.0, &mut bus, Some(&HitStub(target)), &mut impacts).unwrap();
            assert_eq!(impacts.len(), 1);
            impacts[0].kind
        }

        let mut world = World::new();
        let car = spawn_default_vehicle(&mut world, VehicleClass::Car, 0x4000, Transform::IDENTITY);
        assert_eq!(shoot_at(&mut world, car), ImpactKind::Bullet, "a vehicle does not bleed");

        let mut world = World::new();
        let npc = spawn_character(&mut world, &oc_soldier(), 1, Transform::IDENTITY);
        assert_eq!(shoot_at(&mut world, npc), ImpactKind::Blood, "a person bleeds");
    }

    /// A default vehicle carries the drive system's components — the entity a vehicle template's spawn
    /// activation builds — and a throttled default car is not moved by the wired `GameplaySystems::tick`:
    /// a car's drive is the Havok world's (`crate::havok::HavokGame::sync_cars`), not the stand-in's.
    #[test]
    fn default_car_is_not_driven_by_gameplay_tick() {
        use crate::gameplay::GameplaySystems;
        use std::cell::RefCell;
        use std::rc::Rc;

        let mut world = World::new();
        let car = spawn_default_vehicle(&mut world, VehicleClass::Car, 1, Transform::from_translation(Vec3::new(0.0, 0.85, 0.0)));
        assert!(world.get::<&Vehicle>(car).is_ok() && world.get::<&WheelSet>(car).is_ok(), "the drive system's components");
        world.get::<&mut VehicleControls>(car).unwrap().accel = 1.0; // throttle

        let audio = Rc::new(RefCell::new(crate::audio::AudioEngine::default()));
        let mut gp = GameplaySystems::new(audio, Rc::new(RefCell::new(mercs2_core::GuidMap::new())));
        let mut tris = Vec::new(); // tiled ground (small triangles, as real geometry streams)
        for xi in -15..15 {
            for zi in -15..15 {
                let (x0, x1) = (xi as f32, xi as f32 + 1.0);
                let (z0, z1) = (zi as f32, zi as f32 + 1.0);
                tris.push([Vec3::new(x0, 0.0, z0), Vec3::new(x1, 0.0, z0), Vec3::new(x1, 0.0, z1)]);
                tris.push([Vec3::new(x0, 0.0, z0), Vec3::new(x1, 0.0, z1), Vec3::new(x0, 0.0, z1)]);
            }
        }
        gp.set_collision(tris);

        let z0 = world.get::<&Transform>(car).unwrap().translation.z;
        for _ in 0..240 {
            gp.tick(&mut world, &mut mercs2_player::PlayerWorld::new(), &crate::gameplay::test_frame(), &crate::water_sim::WaterWorld::new().waterline(), &mut Default::default(), 1.0 / 60.0);
        }
        let z1 = world.get::<&Transform>(car).unwrap().translation.z;
        assert_eq!(z1, z0, "the stand-in drive does not move a car");
    }
}
