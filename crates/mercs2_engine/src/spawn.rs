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

/// Build the human an activation completes, the human listeners' completes in listener-index order
/// ([`docs/reverse_engineer/npc_actors/activation.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/npc_actors/activation.md) §1.4):
/// - idx4 ModelName `0x6696A0`: the model (`ModelRef`), and RuntimeHealth with max = cur = the
///   template's `Health` word 0;
/// - idx42 HumanAnimationSystem `0x6686C0` → `FUN_00667CB0`: the HumanStateMachine in
///   `(Upright, Idle)` ([`DEFAULT_STANCE`], [`DEFAULT_ACTION`]), the RTHuman record
///   ([`mercs2_core::RtHuman::at_creation`] from the spawn rotation) and the animation controller
///   (`HumanAnimationSet` with the template's `{Gender, CharacterName}`, `AnimController`).
///
/// Not built here: idx16 `_HumanPhysics` (the body, `ws-ground`'s actor), idx21 Ai / idx29 Stimulus
/// (the template's AI records, `ws-ai`'s decode), idx81 EquipmentLink / idx85 SoundEffect / idx89
/// ObjectScript; the HumanStateMachine's RiderLink / Carryable / dead-latch overrides (`0x667E03..`)
/// need the link children the spawn worker makes, which no spawn makes yet. The `Association` goes on
/// raw as `AiFaction`. Deliberately **not** `PlayerControlled`: retail possession is applied on
/// *attach* (`FUN_006A4060` writes the character GUID to `player+0x20` at `0x006A422E`), never here.
pub fn spawn_character(world: &mut World, human: &HumanTemplate, model: u32, transform: Transform) -> Entity {
    use crate::anim::{AnimController, HumanAnimationSet};
    use mercs2_core::{Health, Human, HumanState, RtHuman};

    // The Carryable lookup `FUN_00667CB0` makes (`0x667D83`, own-else-template) finds nothing for a
    // human built here: no worldentity template carries the class (`mercs2_probe we-template --class
    // Carryable`: "no component class"), and its one creator is the HumanAnimationSystem deactivate
    // saving a carried object (`0x668206`), which runs on a human that already existed.
    let carried = false;
    let e = world.spawn((
        transform,
        mercs2_core::ModelRef { model },
        Health::new(human.health),
        Human,
        HumanState { stance: DEFAULT_STANCE, action: DEFAULT_ACTION, ..HumanState::default() },
        RtHuman::at_creation(Some(transform.rotation), carried),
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

/// The stances `0x689B90` builds a `0x1610`-byte node for, none of them ported: `(stance, branch, vtable)`.
const STANCES_1610: [(u32, u32, u32); 4] = [
    (0x4BE8_214B, 0x0068_9C2E, 0x00BD_3160),
    (0x614D_B965, 0x0068_9CE5, 0x00BD_3100),
    (0xE7B6_4876, 0x0068_9D1D, 0x00BD_3040),
    (0xC888_6020, 0x0068_9D47, 0x00BD_30A0),
];

/// What the civilian node's Init (`0x738E00`) reads of the world, read when the human is spawned: its skeleton's bone
/// table, the AnimationLookup row each handle's query keeps, and the clip assets those rows can bind.
#[derive(Clone, Debug)]
pub struct CivInputs {
    /// The skeleton argument `[[0x649F00(guid)]]` (`0x689BCD`): the bone table of the model's skeleton
    /// ([`mercs2_formats::render_node::skeleton_bones`], [`mercs2_anim::graph::BoneTable::of_skeleton`]).
    pub bones: std::sync::Arc<mercs2_anim::graph::BoneTable>,
    /// The handles Init binds S0..S3 to ([`CIV_HANDLES`]).
    pub handles: [u32; 4],
    /// Per handle, the row `0x743CD0`'s query keeps ([`mercs2_formats::anim_select::AnimSelector::query`]), `None` when
    /// none survives.
    pub rows: [Option<mercs2_formats::anim_select::LookupRow>; 4],
    /// Every clip those rows list and the "no clip" placeholder (`0x9D886544`, which `0x743D80` finds for a handle without a
    /// row), as the resource find `0x874150` answers them: the clip assets
    /// [`crate::game_world::load_clip_asset`] builds.
    pub assets: std::collections::HashMap<u32, mercs2_anim::graph::AnimAsset>,
}

impl CivInputs {
    /// The reads for a human keyed `key` (`0x743B20`'s key) whose skeleton table is `bones`: each handle's query, and
    /// `load` of every clip the surviving rows list and of the placeholder.
    pub fn read(
        selector: &mercs2_formats::anim_select::AnimSelector,
        key: &mercs2_formats::anim_select::LookupKey,
        handles: [u32; 4],
        bones: std::sync::Arc<mercs2_anim::graph::BoneTable>,
        mut load: impl FnMut(u32) -> Result<mercs2_anim::graph::AnimAsset, String>,
    ) -> Result<CivInputs, String> {
        let rows = handles.map(|h| selector.query(h, key));
        let mut assets = std::collections::HashMap::new();
        let clips = rows.iter().flatten().flat_map(|r| r.clips.iter().copied()).chain([mercs2_anim::graph::NO_CLIP]);
        for clip in clips {
            if let std::collections::hash_map::Entry::Vacant(v) = assets.entry(clip) {
                v.insert(load(clip)?);
            }
        }
        Ok(CivInputs { bones, handles, rows, assets })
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
    /// The civilian node's reads; `None` for a human without the Civ label.
    pub civ_inputs: Option<CivInputs>,
}

impl HumanAnimationControllerNEW {
    /// The controller of the human `guid` as spawned: nothing built yet.
    pub fn spawned(guid: u32, civ: bool, civ_inputs: Option<CivInputs>) -> HumanAnimationControllerNEW {
        HumanAnimationControllerNEW { guid, civ, top: mercs2_anim::graph::Blend::new(10, 0), track: None, node: None, civ_inputs }
    }

    /// `0x689790`'s build from the top Blend on (`0x68986F..0x689969`) for a human in `stance`, whose `_HumanPhysics` upright
    /// walk, jog and run speeds (`+0x20`, `+0x24`, `+0x28`) are `speeds` and whose orientation (`0x665AF0`) is
    /// `orientation`, drawing from the game LCG `rng`:
    ///
    /// - the top Blend and the Result it feeds, no track (`+0x88` = 0, `0x6898A5`);
    /// - the stance dispatch `0x689B90`: Upright (`0x12C07B18`) with the Civ flag builds `CivLandMovement` (ctor
    ///   `0x738A60`, Init `0x738E00` through the vtable `+0x50` with [`CIV_HANDLES`], `0x689C67..0x689CA6`); Upright without
    ///   it the soldier node `soldier` builds from the pool ([`StanceNode::Soldier`], [`build_soldier_node`],
    ///   `0x689CB3..0x689CDC`); InVehicle (`0x5E2CD838`) and any stance the dispatcher does not list build nothing
    ///   (`0x689C20`, `0x689C1A`); the four `0x1610`-byte classes are an error naming their branch;
    /// - with a node, a track of weight 1.0 on the top Blend (`0x738500`) fed by it, reset (flag 8 clear, rate 0, progress
    ///   1, eased 0) and faded in over [`UPRIGHT_TRACK_FADE`] (`0x689E3D..0x689F05`).
    ///
    /// Not done here: the label walk (read at spawn into [`Self::civ`]); the BoneControllerRuntime record's `+0x49` write
    /// (`0x689E6E`), whose record `0x6682F0` creates later in the same activation (`0x6686DF`), so none exists yet; the
    /// RTHuman flag write `0x689BAF` ([`human_animation_complete`]). STAND-IN, unported: the event `0x416C2F99` that
    /// `0x689964` posts (`0x4F2280`, `{guid, 0x416C2F99, 1.0, -1.0, 1}`; its consumer is not read).
    pub fn activate(
        &mut self,
        stance: u32,
        speeds: [f32; 3],
        orientation: [f32; 4],
        rng: &mut mercs2_core::random::Lcg,
        soldier: &mut dyn FnMut(&mut mercs2_core::random::Lcg) -> Result<mercs2_anim::soldier::PooledNode, String>,
    ) -> Result<(), String> {
        use mercs2_formats::anim_select::STANCE_IN_VEHICLE;
        self.top = mercs2_anim::graph::Blend::new(10, 0);
        self.track = None;
        self.node = None;
        if let Some(&(_, branch, vtable)) = STANCES_1610.iter().find(|(s, ..)| *s == stance) {
            return Err(format!(
                "0x{branch:08X}: human 0x{:08X} in stance 0x{stance:08X} gets the 0x1610-byte node of vtable 0x{vtable:08X}, which is not ported",
                self.guid
            ));
        }
        let node = match stance {
            DEFAULT_STANCE if self.civ => Some(StanceNode::Civ(self.civ_node(speeds, orientation, rng)?)),
            DEFAULT_STANCE => Some(StanceNode::Soldier(soldier(rng)?)),
            STANCE_IN_VEHICLE => None,
            _ => None,
        };
        if node.is_some() {
            let slot = self.top.add_track(1.0)?;
            let t = &mut self.top.slots_mut()[slot];
            // fed by the stance node (`0x7369E0` at `0x689E78`), the top Blend's one input: source 0
            t.source = Some(0);
            t.flags &= !mercs2_anim::graph::TRACK_FADING_IN;
            t.rate = 0.0;
            t.progress = 1.0;
            t.eased = 0.0;
            t.fade_in(UPRIGHT_TRACK_FADE);
            self.track = Some(slot);
        }
        self.node = node;
        Ok(())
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
pub fn build_soldier_node(
    nodes: &mut SoldierNodes,
    selector: &mercs2_formats::anim_select::AnimSelector,
    inputs: &SoldierInputs,
    find: impl FnMut(u32) -> Option<mercs2_anim::graph::AnimAsset>,
    rng: &mut mercs2_core::random::Lcg,
    rt_flags: &mut u16,
) -> Result<mercs2_anim::soldier::PooledNode, String> {
    use mercs2_anim::soldier::{LookupCache, SoldierInit, HANDLES, HANDLE_TABLE};
    let guid = inputs.guid;
    if nodes.cache.is_none() {
        nodes.cache = Some(LookupCache::of_lookup(selector)?);
    }
    let cache = nodes.cache.as_mut().expect("built above");
    let mut p = nodes.pool.fetch()?;
    let init = SoldierInit {
        guid,
        bones: &inputs.bones,
        bone_count: inputs.bone_count,
        reference_rotations: &inputs.reference_rotations,
        handles: &HANDLES,
        table: HANDLE_TABLE,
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

/// The HumanAnimationSystem listener's complete (idx42, `0x6686C0` → `0x667CB0`), its RTHuman and controller parts, for the
/// human `entity` whose `_HumanPhysics` record is `physics`, riding as `riding`, whose transform's rotation when its
/// complete ran (`0x665AF0`) is `orientation`:
///
/// - the RTHuman record (`0x6680AC`, the upsert `0x64A600`: written whether or not one exists) at its creation values
///   ([`mercs2_core::RtHuman::at_creation`]); the Carryable lookup (`0x667D83`) finds nothing for a human here (no template
///   carries the class, [`spawn_character`]), so it is not carried;
/// - the stance is the one the HumanStateMachine is created in (`0x667E26`: Upright; a rider's own RiderLink makes it
///   InVehicle, `0x667E03..`); the stance dispatch first clears the RTHuman `+0x3C` bits 8 and 15 (`and word [eax+0x3C],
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
    entity: Entity,
    mut controller: HumanAnimationControllerNEW,
    physics: &mercs2_formats::human_physics::HumanPhysics,
    orientation: [f32; 4],
    riding: crate::locomotion::Riding,
    agents: &mut crate::locomotion::AgentWorld<'_>,
) -> Result<(), String> {
    let guid = controller.guid;
    let q = mercs2_core::glam::Quat::from_array(orientation);
    ecs.insert_one(entity, mercs2_core::RtHuman::at_creation(Some(q), false))
        .map_err(|e| format!("idx42 (0x6680AC): human 0x{guid:08X}'s entity {entity:?}: {e}"))?;
    let stance = match riding {
        crate::locomotion::Riding::OnFoot => DEFAULT_STANCE,
        crate::locomotion::Riding::Seated(_) => mercs2_formats::anim_select::STANCE_IN_VEHICLE,
    };
    let speeds = [physics.upright_walk_speed, physics.upright_jog_speed, physics.upright_run_speed];
    let mut flags = ecs.get::<&mercs2_core::RtHuman>(entity).map_err(|e| format!("idx42: human 0x{guid:08X}'s RTHuman: {e}"))?.flags_3c & 0x7EFF;
    {
        let world: &World = ecs;
        let soldier = &mut agents.soldier;
        let mut build = |rng: &mut mercs2_core::random::Lcg| match soldier.as_deref_mut() {
            Some(s) => s(world, SoldierAt { entity, guid, orientation }, rng, &mut flags),
            None => Err(format!("idx42 (0x689CB3): Upright soldier 0x{guid:08X} and no soldier-node builder attached to the drain")),
        };
        controller.activate(stance, speeds, orientation, agents.rng, &mut build)?;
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

    /// A human template becomes what its activation's listeners build from its records: RuntimeHealth
    /// at the template's Health, the HumanStateMachine in `(Upright, Idle)`, the animation identity
    /// `{Gender, CharacterName}`, the model, and the raw `Association` as its faction — and nothing the
    /// records do not give (no AI component without its decode, no ragdoll at spawn).
    #[test]
    fn a_human_template_spawns_its_records() {
        use crate::ai::{AiFaction, Perception};
        use crate::anim::{AnimController, HumanAnimationSet};
        use mercs2_core::{Health, HumanState, ModelRef};

        let mut world = World::new();
        let npc = spawn_character(&mut world, &oc_soldier(), 0x0D0B_8CF5, Transform::from_translation(Vec3::new(3.0, 0.0, 4.0)));
        assert_eq!(*world.get::<&Health>(npc).unwrap(), Health { cur: 125.0, max: 125.0 });
        let st = *world.get::<&HumanState>(npc).unwrap();
        assert_eq!((st.stance, st.action), (DEFAULT_STANCE, DEFAULT_ACTION));
        let set = *world.get::<&HumanAnimationSet>(npc).unwrap();
        assert_eq!((set.gender, set.character), (0, 0));
        assert!(world.get::<&AnimController>(npc).is_ok());
        let rt = *world.get::<&mercs2_core::RtHuman>(npc).unwrap();
        assert_eq!(rt, mercs2_core::RtHuman::at_creation(Some(mercs2_core::glam::Quat::IDENTITY), false));
        assert_eq!(rt.facing, Vec3::Z, "an unrotated spawn faces +Z");
        assert_eq!(world.get::<&ModelRef>(npc).unwrap().model, 0x0D0B_8CF5);
        assert_eq!(world.get::<&AiFaction>(npc).unwrap().0, 0x8000_56C5, "the template's Association, raw");
        assert!(world.get::<&Perception>(npc).is_err(), "no AI component without the template's decoded records");
        assert!(world.get::<&crate::combat::Ragdollable>(npc).is_err(), "no ragdoll at spawn");
    }

    /// The default state's two hashes are the names the exe's constants carry.
    #[test]
    fn the_default_state_is_upright_idle() {
        use mercs2_formats::hash::pandemic_hash_m2;
        assert_eq!(DEFAULT_STANCE, pandemic_hash_m2("Upright"));
        assert_eq!(DEFAULT_ACTION, pandemic_hash_m2("Idle"));
    }

    /// A spawned character is a **person** but not possessed: retail possession is applied on attach
    /// (`FUN_006A4060` writes the character GUID to `player+0x20`), never at spawn.
    #[test]
    fn character_spawns_as_a_human_but_unpossessed() {
        use mercs2_core::{HumanState, PlayerControlled};

        let mut world = World::new();
        let npc = spawn_character(&mut world, &oc_soldier(), 1, Transform::IDENTITY);

        assert!(world.get::<&mercs2_core::Human>(npc).is_ok(), "a spawned character is a person");
        assert!(world.get::<&HumanState>(npc).unwrap().can_fire(), "spawns armed and unlocked");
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
        let mut build = |_: &mut Lcg| {
            built += 1;
            pool.fetch()
        };

        let mut soldier = HumanAnimationControllerNEW::spawned(0x4004_08AA, false, None);
        soldier.activate(DEFAULT_STANCE, speeds, q, &mut rng, &mut build).unwrap();
        assert!(matches!(&soldier.node, Some(StanceNode::Soldier(p)) if p.wrapper == 0), "the pool's free-list head");
        let t = &soldier.top.slots()[soldier.track.unwrap()];
        assert_eq!((t.progress, t.rate, t.eased, t.weight, t.flags), (0.0, 5.0, 0.0, 1.0, 0x28));
        assert_eq!(rng.state, 7, "the dispatch draws nothing itself");

        let mut rider = HumanAnimationControllerNEW::spawned(0x4004_B452, true, None);
        rider.activate(STANCE_IN_VEHICLE, speeds, q, &mut rng, &mut build).unwrap();
        assert!(rider.node.is_none() && rider.track.is_none() && rider.top.active().is_empty());
        assert_eq!(rng.state, 7);

        let e = soldier.activate(0x614D_B965, speeds, q, &mut rng, &mut build).unwrap_err();
        assert!(e.starts_with("0x00689CE5:"), "{e}");
        let e = HumanAnimationControllerNEW::spawned(1, true, None).activate(DEFAULT_STANCE, speeds, q, &mut rng, &mut build).unwrap_err();
        assert!(e.contains("without its civ node's reads"), "{e}");
        assert_eq!(built, 1, "only the Upright soldier's dispatch builds a soldier node");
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
            gp.tick(&mut world, &mut mercs2_player::PlayerWorld::new(), &crate::gameplay::test_frame(), &crate::water_sim::WaterWorld::new().waterline(), 1.0 / 60.0);
        }
        let z1 = world.get::<&Transform>(car).unwrap().translation.z;
        assert_eq!(z1, z0, "the stand-in drive does not move a car");
    }
}
