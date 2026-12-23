//! NPC actors against the retail captures (npc_actors notes, gate G5).
//!
//! Tables in `gate_data/npc_actors/`, written by the notes' generators
//! ([`g5_upright_nodes.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/npc_actors/gates/g5_upright_nodes.py),
//! [`g5_equipment.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/npc_actors/gates/g5_equipment.py))
//! from `20261021_chris-jacobs-mid-mission.dmp`:
//! - `g5_upright_slots_mid_mission.tsv`: every clip node (vtable `0x00BD3330`) inside the
//!   stance-locomotion node of each of the 18 live Upright humans — its Handle and the clip it holds.
//! - `g5_equipment_mid_mission.tsv`: what each of them holds — RuntimeInventory `+0x00` (primary) and
//!   `+0x20` (in use) — with each item template's `Equipment` class and name words.
//!
//! Game-gated: built by the `retail` feature, reads the retail `vz.wad` named by the repo-root
//! `.mercs2-local.toml`, and fails when it is absent.

use std::collections::HashMap;

use mercs2_engine::asset::AssetSource;
use mercs2_engine::game_world::HumanAnimData;
use mercs2_formats::anim_select::{EquipmentWords, HeldItems, LookupKey};

/// One table row, by column name.
struct Row {
    line: usize,
    fields: HashMap<String, String>,
}

impl Row {
    fn s(&self, col: &str) -> &str {
        self.fields.get(col).unwrap_or_else(|| panic!("line {}: no column {col}", self.line))
    }
    fn hex(&self, col: &str) -> u32 {
        let s = self.s(col);
        let digits = s.strip_prefix("0x").unwrap_or_else(|| panic!("line {}: {col} {s:?} is not 0x-hex", self.line));
        u32::from_str_radix(digits, 16).unwrap_or_else(|e| panic!("line {}: {col} {s:?}: {e}", self.line))
    }
}

/// Every row of `gate_data/npc_actors/<name>`: tab-separated, `#` comment lines, a header row.
fn rows(name: &str) -> Vec<Row> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/npc_actors").join(name);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut lines = text.lines().enumerate().filter(|(_, l)| !l.starts_with('#') && !l.is_empty());
    let (_, header) = lines.next().unwrap_or_else(|| panic!("{}: no header", path.display()));
    let cols: Vec<&str> = header.split('\t').collect();
    lines
        .map(|(n, l)| {
            let vals: Vec<&str> = l.split('\t').collect();
            assert_eq!(vals.len(), cols.len(), "{} line {}: {} fields for {} columns", path.display(), n + 1, vals.len(), cols.len());
            Row { line: n + 1, fields: cols.iter().zip(vals).map(|(c, v)| (c.to_string(), v.to_string())).collect() }
        })
        .collect()
}

fn assets() -> AssetSource {
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().unwrap_or_else(|| panic!("vz.wad path is not UTF-8: {}", path.display())).to_string();
    AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"))
}

/// "OC Soldier" and "Civ Business B (male)": the two P1 population humans.
const OC_SOLDIER: u32 = 0x8000_56E4;
const CIV_BUSINESS_B: u32 = 0x8000_819E;

/// A population human is built from its template's records, as gate G1 (the 46 live humans of the
/// mid-mission capture against `we-template`) reads them: RuntimeHealth max = cur = the template's
/// `Health` word 0 (OC Soldier 125, Civ Business B 40), the animation identity `{Gender, CharacterName}` (`{0, 0}`;
/// `{Male, Civilian}`), its `ModelName` model, and the raw `Association`; no HumanStateMachine before idx42 creates it
/// (`0x667E18`).
#[test]
fn population_humans_spawn_their_template_records() {
    use mercs2_engine::spawn::{spawn_character, HumanTemplate};
    use mercs2_formats::hash::pandemic_hash_m2;
    let mut assets = assets();
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    for (template, health, identity, model, association) in [
        (OC_SOLDIER, 125.0, (0, 0), 0x0D0B_8CF5u32, Some(0x8000_56C5u32)),
        (CIV_BUSINESS_B, 40.0, (pandemic_hash_m2("Male"), pandemic_hash_m2("Civilian")), 0x3C9A_5987, templates.factions.get(&CIV_BUSINESS_B).copied()),
    ] {
        let human = HumanTemplate::of(&templates, template).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(human.health, health, "0x{template:08X}: Health word 0");
        assert_eq!((human.identity.gender, human.identity.character), identity, "0x{template:08X}: HumanAnimationSet");
        assert_eq!(templates.models.get(&template), Some(&model), "0x{template:08X}: ModelName");
        assert_eq!(templates.archetypes.get(&template), Some(&mercs2_engine::spawn::Archetype::Character));
        let mut world = mercs2_core::World::new();
        let e = spawn_character(&mut world, &human, model, mercs2_core::Transform::IDENTITY);
        assert_eq!(*world.get::<&mercs2_core::Health>(e).unwrap(), mercs2_core::Health { cur: health, max: health });
        assert!(world.get::<&mercs2_core::HumanState>(e).is_err(), "0x{template:08X}: idx42 creates the HumanStateMachine");
        assert_eq!(world.get::<&mercs2_engine::ai::AiFaction>(e).ok().map(|f| f.0), association);
    }
}

/// A runtime spawn of a template with an `EquipmentLink` record (the OC Soldier's, `mercs2_probe
/// we-template --class EquipmentLink`) completes inside the call, and the EquipmentLink listener's complete
/// The human-op drain of one queued complete ([`mercs2_engine::locomotion::apply_human_ops`]) on `game` (whose transition
/// queue takes idx42's setter records) and a Havok world, AI manager and seat map of its own: every human on foot with no
/// RiderLink row (idx42 creates it Upright / Idle), no agent inputs, the soldier nodes built by `soldier`.
fn drain(
    ecs: &std::cell::RefCell<mercs2_core::World>,
    game: &mut mercs2_engine::havok::HavokGame,
    ops: Vec<mercs2_engine::game_world::HavokOp>,
    soldier: &mut mercs2_engine::spawn::SoldierBuilder<'_>,
) -> mercs2_engine::locomotion::HumanOpCounts {
    let no_row = |_: u32| Ok(mercs2_engine::spawn::hsm_creation(None, &|_| false, mercs2_engine::spawn::CARRIED, false));
    drain_with(ecs, game, ops, soldier, &no_row)
}

/// [`drain`] with idx42's HumanStateMachine creation read by `hsm_of`.
fn drain_with(
    ecs: &std::cell::RefCell<mercs2_core::World>,
    game: &mut mercs2_engine::havok::HavokGame,
    ops: Vec<mercs2_engine::game_world::HavokOp>,
    soldier: &mut mercs2_engine::spawn::SoldierBuilder<'_>,
    hsm_of: &dyn Fn(u32) -> Result<(u32, u32), String>,
) -> mercs2_engine::locomotion::HumanOpCounts {
    use mercs2_engine::locomotion::{apply_human_ops, AgentWorld, Riding};
    let mut world = mercs2_engine::physics::hkp::HavokWorld::default();
    let mut ai = mercs2_engine::ai::AiWorld::new();
    let mut rng = mercs2_core::random::Lcg::game();
    let no_world = |_: &mercs2_core::World, _: u32| Ok(mercs2_engine::ai::AgentInputs { transform: None, anchor: None, seat: None, perception: None, carrier: 0, carrier_perception: None });
    apply_human_ops(
        &mut ecs.borrow_mut(),
        game,
        &mut world,
        &mut ai,
        ops,
        &mut |_| Ok(Riding::OnFoot),
        &|_| Ok(None),
        &mut AgentWorld { rng: &mut rng, inputs_of: &no_world, soldier: Some(soldier), hsm_of: Some(hsm_of), equipment: None },
    )
    .unwrap_or_else(|e| panic!("{e}"))
}

/// The wired soldier node of `sw` ([`mercs2_engine::game_world::StreamingWorld::soldier_node`]) for a drain, the human not a
/// player.
fn wired(sw: &mut mercs2_engine::game_world::StreamingWorld) -> impl FnMut(&mercs2_core::World, mercs2_engine::spawn::SoldierAt, &mut mercs2_core::random::Lcg, &mut u16) -> Result<mercs2_engine::anim::soldier::PooledNode, String> + '_ {
    move |ecs, at, rng, rt| sw.soldier_node(ecs, at, false, rng, rt)
}

/// The `[npc] idx42 … LandMovement built` node of the human on `e`: its controller holds the soldier node.
/// The SkinPalette a spawned human carries in the game (`spawn_visual`). The headless spawn builds no visual, so this gives the
/// entity the palette the controller pass writes ([`mercs2_engine::spawn::soldier_step`]); the pass's rest pose is not read here.
fn give_palette(ecs: &std::cell::RefCell<mercs2_core::World>, e: mercs2_core::Entity) {
    ecs.borrow_mut().insert_one(e, mercs2_core::SkinPalette { mats: Vec::new() }).expect("the human's SkinPalette");
}

fn holds_a_soldier_node(ecs: &std::cell::RefCell<mercs2_core::World>, e: mercs2_core::Entity) -> bool {
    let ecs = ecs.borrow();
    let c = ecs.get::<&mercs2_engine::spawn::HumanAnimationControllerNEW>(e).expect("idx42's controller");
    matches!(&c.node, Some(mercs2_engine::spawn::StanceNode::Soldier(p)) if p.node.guid == c.guid)
}

/// A spawned soldier's complete runs its listeners in the activation array's order (`0x4F8114..0x4F815D`), across the
/// streaming world's complete and the human-op drain: the streaming world runs HibernationControl's and ModelName's (the
/// key at state 2 inside the call, the RuntimeSceneObject record) and queues the rest, `_HumanPhysics` 16, Ai 21,
/// Stimulus 29, HibernationControl's second 41, HumanAnimationSystem 42, EquipmentLink 81, SoundEffect 85, ObjectScript
/// 89 (the capture's soldier set, `npc_actors/activation.md` §1.2), on the entity bound to the key; nothing of the
/// queued ones has run (no `RuntimeInventory`). The drain runs them: HumanAnimationSystem's complete finds no
/// `RuntimeInventory` (EquipmentLink's `FUN_00667210`, vtable `0xBCC4D4`, makes it after), and the soldier then holds one
/// whose only slot is the equipped primary its spawn-loop weapon fills (`FUN_00527E70`); the unported ones it went past
/// are 29 and 85 (ObjectScript 89 is ported: its call is queued for the script drain). Negative control: the same complete with
/// EquipmentLink's run before HumanAnimationSystem's (the port's old order) has idx42 find the record. A template
/// without an EquipmentLink or a `_HumanPhysics` record (the hero's starting boat) makes no entity and queues nothing.
#[test]
fn a_spawned_soldiers_complete_runs_its_listeners_in_the_arrays_order() {
    use mercs2_engine::combat::components::RuntimeInventory;
    use mercs2_engine::game_world::HavokOp;
    use std::{cell::RefCell, rc::Rc};
    const BOAT: u32 = 0x8000_6A22;
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().expect("UTF-8 path").to_string();
    let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    assert!(templates.equipment_links.contains(&OC_SOLDIER) && !templates.equipment_links.contains(&BOAT));
    assert_eq!(templates.human_listeners.get(&OC_SOLDIER).map(Vec::as_slice), Some(&[3u8, 4, 16, 21, 29, 41, 42, 81, 85, 89][..]));
    let data = mercs2_engine::game_world::load_streaming_world_data(&path, templates, &mercs2_engine::render::LoadProgress::new(8))
        .unwrap_or_else(|e| panic!("{e}"));
    let guids = Rc::new(RefCell::new(mercs2_core::GuidMap::new()));
    let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
    let (_, mut sw) = data.into_streaming_world(guids.clone(), Some(ecs.clone()), Rc::new(RefCell::new(0)), mercs2_engine::scene::WorldScope::new());
    sw.attach_links(Rc::new(RefCell::new(mercs2_core::RuntimePhysicalLinks::new())));
    // the kit model's load draws its mixer's lists from the game LCG (0x02F90000)
    sw.attach_rng(Rc::new(RefCell::new(mercs2_core::random::Lcg::game())));
    let pos = [2305.8, -33.7, 1516.1];
    // A viewer at the spawn, so the spawn is in range and activates inside the call.
    sw.step_headless(pos).unwrap_or_else(|e| panic!("{e}"));
    let soldier = sw.spawn(OC_SOLDIER, pos, 0.0, false, false).unwrap_or_else(|e| panic!("{e}")).expect("a key");
    assert_eq!(guids.borrow().state(soldier), Some(2), "activated inside the call");
    assert!(guids.borrow().runtime_scene(soldier).is_some(), "the ModelName complete made its record");
    let e = guids.borrow().entity_of(soldier).expect("the complete bound an entity to the soldier");
    let mut ops = sw.take_human_ops();
    assert_eq!(ops.len(), 1);
    match &ops[0] {
        HavokOp::ActivateHuman { entity, guid, template, listeners, controller, .. } => {
            assert_eq!((*entity, *guid, *template), (e, soldier, OC_SOLDIER));
            assert_eq!(listeners.as_slice(), [16, 21, 29, 41, 42, 81, 85, 89]);
            assert!(controller.is_some(), "the controller HumanAnimationSystem's complete builds");
        }
        _ => panic!("not the soldier's complete"),
    }
    assert!(ecs.borrow().get::<&RuntimeInventory>(e).is_err(), "no queued listener has run");
    // the drain runs before the visual: the Ai complete's agent reads GetTransform's answer, the RuntimeSceneObject record
    let inputs = mercs2_engine::locomotion::agent_inputs(&ecs.borrow(), &guids.borrow(), &sw, soldier).unwrap_or_else(|e| panic!("{e}"));
    let rso = *guids.borrow().runtime_scene(soldier).expect("ModelName's record");
    let t = inputs.transform.expect("the agent's transform without a visual");
    assert_eq!((t.pos.to_array(), t.quat), (rso.pos, rso.quat), "GetTransform 0x665AF0: the RuntimeSceneObject record");
    assert_eq!(rso.pos, pos, "at the spawn");
    // the negative control first, on a copy of the queued complete with EquipmentLink's moved before idx42
    let old_order = match &ops[0] {
        HavokOp::ActivateHuman { guid, template, physics, position, rotation, ai_record, dead, controller, state_table, .. } => HavokOp::ActivateHuman {
            entity: ecs.borrow_mut().spawn(()),
            guid: *guid ^ 0x0F00_0000,
            template: *template,
            physics: *physics,
            position: *position,
            rotation: *rotation,
            ai_record: *ai_record,
            dead: *dead,
            listeners: vec![81, 16, 21, 42],
            controller: controller.clone(),
            state_table: state_table.clone(),
        },
        _ => unreachable!("matched above"),
    };
    // (the copy's guid has no SceneObject row, so its soldier node comes from a pool of its own, no Init: the order is the check)
    let mut pool = mercs2_engine::anim::soldier::SoldierPool::new().unwrap_or_else(|e| panic!("{e}"));
    let n = drain(&ecs, &mut mercs2_engine::havok::HavokGame::default(), vec![old_order], &mut |_, _, _, _| pool.fetch());
    assert_eq!(n.idx42_inventory.len(), 1);
    assert_eq!(n.idx42_inventory[0].1, Some(None), "negative control: idx42 after EquipmentLink finds the record");
    let n = drain(&ecs, &mut mercs2_engine::havok::HavokGame::default(), std::mem::take(&mut ops), &mut wired(&mut sw));
    assert_eq!(n.idx42_inventory, [(soldier, None)], "idx42 finds no RuntimeInventory: EquipmentLink's complete comes after");
    assert!(holds_a_soldier_node(&ecs, e), "the soldier's idx42 built its LandMovement node through the streaming world");
    // The spawn worker's EquipmentLink loop gave the soldier its template's one weapon (`0x80007212`, `bIsEquipped`):
    // the complete's children walk is logged and `FUN_00527E70` makes it the equipped primary.
    let carried: Vec<_> = mercs2_engine::combat::inventory::carried(&ecs.borrow(), e).into_iter().map(|(w, c)| (w, c.flags)).collect();
    assert_eq!(carried.len(), 1);
    assert_eq!(guids.borrow().key_of(carried[0].0).and_then(|k| guids.borrow().scene(k).map(|r| r.template)), Some(0x8000_7212));
    assert_eq!(
        (*ecs.borrow().get::<&RuntimeInventory>(e).expect("its record")).clone(),
        RuntimeInventory { equipped_primary: Some(carried[0].0), ..RuntimeInventory::default() }
    );
    assert_eq!(n.unported, [(soldier, OC_SOLDIER, 29), (soldier, OC_SOLDIER, 85)]);
    {
        let w = ecs.borrow();
        let r = w.get::<&mercs2_player::state_table::HsmRecords>(e).expect("idx42's HumanStateMachine records");
        let a = r.current_action().expect("the soldier's current action record");
        assert_eq!((a.name, a.byte(0x1E).unwrap()), (mercs2_formats::hash::pandemic_hash_m2("Idle"), 1), "Upright / Idle");
    }
    let boat =sw.spawn(BOAT, pos, 0.0, false, false).unwrap_or_else(|e| panic!("{e}")).expect("a key");
    let boat_entity = guids.borrow().entity_of(boat).expect("the boat's entity is made at its activation (vehicle_body)");
    assert!(ecs.borrow().get::<&RuntimeInventory>(boat_entity).is_err(), "no listener of the boat's made a soldier's records");
    assert!(sw.take_human_ops().is_empty(), "the boat queued no human complete");
}

/// A placed person activates as a human, as a spawned one does: the opening's beach guard `vza_beachguard_1` (`0x00136951`,
/// layer `0x5D31ED31`, template "VZ Deathsquad (Mook) w/ LMG" `0x800081C3`) woken by a viewer at its place queues its
/// template's listeners from `_HumanPhysics`' on (the complete walks its own `Flags` record, which holds its template's
/// listener bits, `every_humans_signature_is_its_templates_flgs_record`), and the drain builds its actor, its
/// HumanStateMachine (Upright / Idle) and its soldier node. Killed (its RuntimeHealth below 0.01) and put to sleep, the
/// ModelName deactivate latches it dead (`0x4D0892`) and drops the record; woken again, its complete carries the latch to
/// the Ai complete. Negative control: a live guard's sleep leaves the latch clear (`0x4D0898`).
#[test]
fn a_placed_guard_activates_as_a_human_and_stays_dead_across_a_sleep() {
    use mercs2_engine::game_world::HavokOp;
    use std::{cell::RefCell, rc::Rc};
    const GUARD: u32 = 0x0013_6951;
    const LIVE_GUARD: u32 = 0x0013_6950;
    const MOOK_LMG: u32 = 0x8000_81C3;
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().expect("UTF-8 path").to_string();
    let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let template_listeners = templates.human_listeners.get(&MOOK_LMG).cloned().expect("a human template");
    let data = mercs2_engine::game_world::load_streaming_world_data(&path, templates, &mercs2_engine::render::LoadProgress::new(8))
        .unwrap_or_else(|e| panic!("{e}"));
    let guids = Rc::new(RefCell::new(mercs2_core::GuidMap::new()));
    let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
    let (_, mut sw) = data.into_streaming_world(guids.clone(), Some(ecs.clone()), Rc::new(RefCell::new(0)), mercs2_engine::scene::WorldScope::new());
    sw.attach_links(Rc::new(RefCell::new(mercs2_core::RuntimePhysicalLinks::new())));
    sw.attach_rng(Rc::new(RefCell::new(mercs2_core::random::Lcg::game())));
    guids.borrow_mut().request_layer(mercs2_core::LayerOp::Load, 0x5D31_ED31, false);
    let at = [-1476.04, -25.25, 2783.10];
    let far = [2305.8, -33.7, 1516.1];
    let mut ops = Vec::new();
    for _ in 0..200 {
        sw.step_headless(at).unwrap_or_else(|e| panic!("{e}"));
        ops.extend(sw.take_human_ops());
        if guids.borrow().state(GUARD) == Some(2) && guids.borrow().state(LIVE_GUARD) == Some(2) {
            break;
        }
    }
    assert_eq!(guids.borrow().state(GUARD), Some(2), "the guard woke");
    let e = guids.borrow().entity_of(GUARD).expect("the complete bound an entity to the guard");
    let from_physics: Vec<u8> = template_listeners.iter().copied().filter(|&i| i >= 16).collect();
    let mine: Vec<&HavokOp> = ops.iter().filter(|op| matches!(op, HavokOp::ActivateHuman { guid, .. } if *guid == GUARD)).collect();
    assert_eq!(mine.len(), 1, "one human complete queued for the placed guard");
    match mine[0] {
        HavokOp::ActivateHuman { entity, template, listeners, controller, dead, .. } => {
            assert_eq!((*entity, *template), (e, MOOK_LMG));
            assert_eq!(listeners, &from_physics, "its template's listeners from _HumanPhysics' on");
            assert!(controller.is_some() && !*dead);
        }
        _ => unreachable!("matched above"),
    }
    let n = drain(&ecs, &mut mercs2_engine::havok::HavokGame::default(), ops, &mut wired(&mut sw));
    assert!(n.activated >= 2, "both guards' completes ran: {n:?}");
    assert!(ecs.borrow().get::<&mercs2_engine::physics::hkp::character::HumanPhysicsActor>(e).is_ok(), "its actor");
    assert!(holds_a_soldier_node(&ecs, e), "its soldier node");
    // its template's two EquipmentLink weapons (0x80008A0B, 0x8000436F) are carried by the guard, so a weapon's tick finds
    // its owner's RTHuman
    let carried: Vec<u32> = mercs2_engine::combat::inventory::carried(&ecs.borrow(), e)
        .into_iter()
        .filter_map(|(w, _)| guids.borrow().key_of(w).and_then(|k| guids.borrow().scene(k).map(|r| r.template)))
        .collect();
    assert_eq!(carried.len(), 2, "the guard carries his two weapons: {carried:08X?}");
    assert!(carried.contains(&0x8000_8A0B) && carried.contains(&0x8000_436F), "{carried:08X?}");
    assert!(ecs.borrow().get::<&mercs2_core::RtHuman>(e).is_ok(), "his RTHuman record");
    {
        let w = ecs.borrow();
        let r = w.get::<&mercs2_player::state_table::HsmRecords>(e).expect("idx42's HumanStateMachine records");
        assert_eq!(r.current_action().expect("an action").name, mercs2_formats::hash::pandemic_hash_m2("Idle"), "Upright / Idle");
    }
    // The headless complete builds no visual, so the RuntimeHealth the ModelName complete makes is put on by hand: the
    // guard killed, his comrade alive.
    ecs.borrow_mut().insert_one(e, mercs2_core::Health { max: 75.0, cur: 0.0 }).expect("the guard's RuntimeHealth");
    let live = guids.borrow().entity_of(LIVE_GUARD).expect("the comrade's entity");
    ecs.borrow_mut().insert_one(live, mercs2_core::Health::new(75.0)).expect("the comrade's RuntimeHealth");
    for _ in 0..200 {
        sw.step_headless(far).unwrap_or_else(|e| panic!("{e}"));
        drop(sw.take_human_ops());
        if guids.borrow().state(GUARD) == Some(0) && guids.borrow().state(LIVE_GUARD) == Some(0) {
            break;
        }
    }
    assert_eq!(guids.borrow().state(GUARD), Some(0), "the guard slept");
    assert_eq!(sw.dead_latch(GUARD), Some(true), "0x4D0892: latched dead");
    assert_eq!(sw.dead_latch(LIVE_GUARD), Some(false), "negative control, 0x4D0898: a live guard's latch stays clear");
    assert_eq!(sw.runtime_health(GUARD, 75.0), mercs2_core::Health { max: 75.0, cur: 0.0 }, "the next RuntimeHealth is dead");
    assert_eq!(sw.runtime_health(LIVE_GUARD, 75.0), mercs2_core::Health::new(75.0));
    let mut again = Vec::new();
    for _ in 0..200 {
        sw.step_headless(at).unwrap_or_else(|e| panic!("{e}"));
        again.extend(sw.take_human_ops());
        if guids.borrow().state(GUARD) == Some(2) {
            break;
        }
    }
    let dead: Vec<bool> = again.iter().filter_map(|op| match op {
        HavokOp::ActivateHuman { guid, dead, .. } if *guid == GUARD => Some(*dead),
        _ => None,
    }).collect();
    assert_eq!(dead, [true], "the woken guard's complete carries the latch to the Ai complete");
}

/// Every placed person of `vz.wad` (an entity of a template with `_HumanPhysics`, 4023 over 345 layers) has what its
/// human complete reads ([`mercs2_engine::game_world::StreamingWorld`]'s `human_complete`): its template's listeners, a
/// `_HumanPhysics` record (own or its template's), its template's HumanStateTable read, a `Health` record (own or its
/// template's) and no listener the streaming world runs for other entities (the weapon listeners 24..26, LineRegion 79)
/// after `_HumanPhysics`' 16.
#[test]
fn every_placed_person_has_what_its_human_complete_reads() {
    use mercs2_engine::game_world::ACTIVATION_LISTENERS;
    use mercs2_engine::worldutil::{placed_human_records, PlacedCatalog, TemplateRecords, LAYER_TYPE_HASH};
    const STREAM_RUN: [u32; 4] = [0x0066_6220, 0x0066_6F00, 0x0066_70E0, 0x0045_E680];
    let mut assets = assets();
    let templates = TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let mut layers = std::collections::BTreeSet::new();
    for path in assets.paths().to_vec() {
        let mut f = std::fs::File::open(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
        let size = f.metadata().unwrap_or_else(|e| panic!("{path}: {e}")).len();
        let arch = mercs2_formats::ffcs::load_ffcs_archive(&mut f, size).unwrap_or_else(|e| panic!("{path}: {e}"));
        layers.extend(arch.aset.iter().filter(|e| e.type_id == mercs2_formats::types::TYPE_ID_LAYER).map(|e| e.asset_hash));
    }
    let (mut people, mut failures) = (0usize, Vec::new());
    for &h in &layers {
        let block = assets.ecs_container(LAYER_TYPE_HASH, h).unwrap_or_else(|e| panic!("{e}")).unwrap_or_else(|| panic!("0x{h:08X}: no container"));
        let mut catalog = PlacedCatalog::default();
        let keys = catalog.add_block(&block, &templates).unwrap_or_else(|e| panic!("0x{h:08X}: {e}"));
        let own = placed_human_records(&block).unwrap_or_else(|e| panic!("0x{h:08X}: {e}"));
        for k in keys {
            let o = *catalog.get(k).expect("add_block returned the key");
            let own_physics = own.get(&k).and_then(|r| r.human_physics);
            if !templates.humans.contains_key(&o.parent) && own_physics.is_none() {
                continue;
            }
            people += 1;
            let mut why = Vec::new();
            match templates.human_listeners.get(&o.parent) {
                None => why.push("no listeners".to_string()),
                Some(l) => {
                    if let Some(&i) = l.iter().find(|&&i| i >= 16 && STREAM_RUN.contains(&ACTIVATION_LISTENERS[usize::from(i)].complete)) {
                        why.push(format!("listener {i} after _HumanPhysics'"));
                    }
                    if l.contains(&42) && !templates.state_tables.contains_key(&o.parent) {
                        why.push("no HumanStateTable read".to_string());
                    }
                }
            }
            if o.health.is_none() {
                why.push("no Health record".to_string());
            }
            if !templates.health.contains_key(&o.parent) {
                why.push("its template has no Health record (HumanTemplate::of)".to_string());
            }
            if o.model.is_none() {
                why.push("no ModelName".to_string());
            }
            if !why.is_empty() {
                failures.push(format!("layer 0x{h:08X} 0x{k:08X} (template 0x{:08X}): {}", o.parent, why.join(", ")));
            }
        }
    }
    eprintln!("{people} placed people in {} layers", layers.len());
    assert!(people > 4000, "{people} placed people");
    assert!(failures.is_empty(), "{} placed people lack what their complete reads:\n{}", failures.len(), failures.join("\n"));
}

/// A seated rider the spawn worker makes gets its HumanStateMachine at idx42 from its RiderLink row (`0x667E32`): the
/// ambient vehicle of the save-1 boot (template `0x8000AC45`, the ambient creator's spawn there) spawned in range has its
/// SeatLink loop make its riders; each rider activated reaches the drain with a RiderLink row of the spawn worker's
/// ([`mercs2_engine::game_world::StreamingWorld::hsm_creation`]), and idx42 creates its machine InVehicle / Idle and
/// builds no node (no soldier node drawn from the pool, no civilian node). Negative control: the same completes with idx42
/// reading no RiderLink row are Upright and build a stance node (the car's rider `0x800082FF` is a civilian: its
/// CivLandMovement).
#[test]
fn a_spawned_vehicles_rider_is_created_in_vehicle_with_no_soldier_node() {
    use mercs2_engine::game_world::HavokOp;
    use mercs2_formats::anim_select::STANCE_IN_VEHICLE;
    use std::{cell::RefCell, rc::Rc};
    const CAR: u32 = 0x8000_AC45;
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().expect("UTF-8 path").to_string();
    let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let data = mercs2_engine::game_world::load_streaming_world_data(&path, templates, &mercs2_engine::render::LoadProgress::new(8))
        .unwrap_or_else(|e| panic!("{e}"));
    let guids = Rc::new(RefCell::new(mercs2_core::GuidMap::new()));
    let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
    let (_, mut sw) = data.into_streaming_world(guids.clone(), Some(ecs.clone()), Rc::new(RefCell::new(0)), mercs2_engine::scene::WorldScope::new());
    sw.attach_links(Rc::new(RefCell::new(mercs2_core::RuntimePhysicalLinks::new())));
    // the rider's kit model's load draws its mixer's lists from the game LCG (0x02F90000)
    sw.attach_rng(Rc::new(RefCell::new(mercs2_core::random::Lcg::game())));
    let pos = [2694.94, -31.72, -86.02];
    sw.step_headless(pos).unwrap_or_else(|e| panic!("{e}"));
    let car = sw.spawn(CAR, pos, 0.0, false, false).unwrap_or_else(|e| panic!("{e}")).expect("a key");
    assert_eq!(guids.borrow().state(car), Some(2), "activated inside the call");
    let ops = sw.take_human_ops();
    // its seats (SeatLink rows under the car) and their riders (RiderLink rows under each seat)
    let riders: Vec<u32> = sw.seat_links().attached_under(car).into_iter().flat_map(|seat| sw.rider_links().attached_under(seat)).collect();
    assert!(!riders.is_empty(), "the SeatLink loop's Rider arm made the car's riders");
    // The car's complete walks its SeatLink children, and each seat its RiderLink children (the exe's RiderLink walk
    // at 0x4F7EA8): the riders' completes are queued by the car's own complete, so the car's drain holds exactly them.
    let woke: Vec<u32> = ops
        .iter()
        .filter_map(|op| match op {
            HavokOp::ActivateHuman { guid, .. } => Some(*guid),
            _ => None,
        })
        .collect();
    assert_eq!((ops.len(), woke), (riders.len(), riders.clone()), "the car's complete queues exactly its riders' completes");
    for &r in &riders {
        assert_eq!(guids.borrow().state(r), guids.borrow().state(car), "0x{r:08X}: activated by the car's walk, as the car is");
    }
    // Each seat's RiderLink listener complete `0x66BF70` ran after its rider's complete: the immediate seat `0x539FF0`
    // linked the rider under the car (`0x534B81`, the RuntimePhysicalLink row `0x5709F0` reads at the rider's agent) and
    // queued one seat change, with the EnterVehicleImmediate message for the machine idx42 makes in the queued complete
    // and the link events of kinds 2 and 3.
    let changes = sw.take_seat_changes();
    let seats: Vec<Option<u32>> = riders.iter().map(|&r| sw.rider_links().owner_of(r)).collect();
    assert_eq!(changes.iter().map(|c| (c.rider, c.from, c.to)).collect::<Vec<_>>(), riders.iter().zip(&seats).map(|(&r, &s)| (r, None, s)).collect::<Vec<_>>());
    for c in &changes {
        assert_eq!(sw.physical_link_owner(c.rider), car, "0x{:08X}: linked under the car", c.rider);
        assert_eq!(c.ring, [[c.rider, mercs2_engine::riding::EVENT_ENTER_VEHICLE_IMMEDIATE, 0]], "0x{:08X}: the message", c.rider);
        assert_eq!(c.posts.iter().map(|e| e.kind).collect::<Vec<_>>(), [2, 3]);
    }
    let mut created = HashMap::new();
    for &r in &riders {
        assert_eq!(sw.rider_links().record_of(r).map(|rec| rec.words), Some([0; 3]), "0x{r:08X}: the SeatLink Rider arm's row");
        created.insert(r, sw.hsm_creation(r).unwrap_or_else(|e| panic!("{e}")));
    }
    let copy = |ops: &[HavokOp]| -> Vec<HavokOp> {
        ops.iter()
            .map(|op| match op {
                HavokOp::ActivateHuman { guid, template, physics, position, rotation, ai_record, dead, listeners, controller, state_table, .. } => HavokOp::ActivateHuman {
                    entity: ecs.borrow_mut().spawn(()),
                    guid: *guid,
                    template: *template,
                    physics: *physics,
                    position: *position,
                    rotation: *rotation,
                    ai_record: *ai_record,
                    dead: *dead,
                    listeners: listeners.clone(),
                    controller: controller.clone(),
                    state_table: state_table.clone(),
                },
                _ => panic!("a body op among the human ops"),
            })
            .collect()
    };
    // negative control first, on copies on entities of their own: no RiderLink row read → Upright, a soldier node each
    let negative = copy(&ops);
    let entities: Vec<mercs2_core::Entity> = negative
        .iter()
        .map(|op| match op {
            HavokOp::ActivateHuman { entity, .. } => *entity,
            _ => unreachable!("copied above"),
        })
        .collect();
    let mut pool = mercs2_engine::anim::soldier::SoldierPool::new().unwrap_or_else(|e| panic!("{e}"));
    drain(&ecs, &mut mercs2_engine::havok::HavokGame::default(), negative, &mut |_, _, _, _| pool.fetch());
    for &e in &entities {
        let ecs = ecs.borrow();
        let st = *ecs.get::<&mercs2_core::HumanState>(e).expect("idx42 created it");
        assert_eq!(st.stance, mercs2_engine::spawn::DEFAULT_STANCE, "negative control: read without the row, Upright");
        let c = ecs.get::<&mercs2_engine::spawn::HumanAnimationControllerNEW>(e).expect("idx42's controller");
        assert!(c.node.is_some() && c.track.is_some(), "negative control: Upright builds a stance node (the civilian's CivLandMovement)");
    }
    let mut fetched = 0;
    let n = drain_with(
        &ecs,
        &mut mercs2_engine::havok::HavokGame::default(),
        ops,
        &mut |_, _, _, _| {
            fetched += 1;
            Err("a seated rider's idx42 drew a soldier node".to_string())
        },
        &|g| created.get(&g).copied().ok_or_else(|| format!("0x{g:08X} is not a rider of the car")),
    );
    assert_eq!((n.activated, fetched), (riders.len(), 0));
    for &r in &riders {
        let e = guids.borrow().entity_of(r).expect("bound");
        let ecs = ecs.borrow();
        let st = *ecs.get::<&mercs2_core::HumanState>(e).expect("idx42 created it");
        assert_eq!((st.stance, st.action), (STANCE_IN_VEHICLE, mercs2_engine::spawn::DEFAULT_ACTION), "0x{r:08X}");
        let c = ecs.get::<&mercs2_engine::spawn::HumanAnimationControllerNEW>(e).expect("idx42's controller");
        assert!(c.node.is_none() && c.track.is_none(), "0x{r:08X}: InVehicle builds no node");
    }
}

/// The hero a save load spawns (`MrxPlayer.CreatePlayerCharacter` → `Pg.Spawn("mattias", …)`, template `0x80000003`) holds
/// at its HumanAnimationSystem complete what the on-foot captures' heroes hold for the soldier node's Init: its complete runs
/// `_HumanPhysics` 16, Stimulus 29, HibernationControl's second 41, HumanAnimationSystem 42, the bone controllers 48 and 49,
/// EquipmentLink 81, SoundEffect 85, ObjectScript 89 (no Ai record), and idx42 finds no `RuntimeInventory`, which Init's
/// read takes as it takes a record whose `+0` is 0 (`0x73BBD7` / `0x73BBDD`, both the default class `0xD20EC345`): the
/// clean-load and Mattias captures hold `+0` = 0 (`mercs2_probe` `the_on_foot_heroes_hold_no_equipped_primary`). The
/// loadout a load gives (`Human.Inventory.SetAllWeapons` → `FUN_005283F0`, which gives nothing to a human without the
/// record, `0x528409`) comes after the complete, so it finds the record EquipmentLink's complete made.
#[test]
fn the_heros_complete_finds_no_inventory_at_idx42() {
    use mercs2_engine::combat::components::RuntimeInventory;
    use std::{cell::RefCell, rc::Rc};
    const MATTIAS: u32 = 0x8000_0003;
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().expect("UTF-8 path").to_string();
    let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(templates.human_listeners.get(&MATTIAS).map(Vec::as_slice), Some(&[3u8, 4, 16, 29, 41, 42, 48, 49, 81, 85, 89][..]));
    let data = mercs2_engine::game_world::load_streaming_world_data(&path, templates, &mercs2_engine::render::LoadProgress::new(8))
        .unwrap_or_else(|e| panic!("{e}"));
    let guids = Rc::new(RefCell::new(mercs2_core::GuidMap::new()));
    let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
    let (_, mut sw) = data.into_streaming_world(guids.clone(), Some(ecs.clone()), Rc::new(RefCell::new(0)), mercs2_engine::scene::WorldScope::new());
    sw.attach_links(Rc::new(RefCell::new(mercs2_core::RuntimePhysicalLinks::new())));
    let pos = [2305.8, -33.7, 1516.1];
    sw.step_headless(pos).unwrap_or_else(|e| panic!("{e}"));
    let hero = sw.spawn(MATTIAS, pos, 0.0, false, false).unwrap_or_else(|e| panic!("{e}")).expect("a key");
    assert_eq!(guids.borrow().state(hero), Some(2), "activated inside the call");
    let ops = sw.take_human_ops();
    let n = drain(&ecs, &mut mercs2_engine::havok::HavokGame::default(), ops, &mut wired(&mut sw));
    assert_eq!(n.idx42_inventory, [(hero, None)], "idx42 finds no RuntimeInventory");
    let e = guids.borrow().entity_of(hero).expect("bound");
    assert!(holds_a_soldier_node(&ecs, e), "the hero's idx42 built its LandMovement node through the streaming world");
    // The spawn worker's EquipmentLink loop gave the hero its template's four weapons, in its rows' order (`0x8000436F`
    // and `0x80002331` with `bIsEquipped`, `0x80005FD3`, `0x8000437B`): the complete's children walk is logged and
    // `FUN_00527E70` fills the slots from the edges.
    let carried: Vec<_> = mercs2_engine::combat::inventory::carried(&ecs.borrow(), e).into_iter().map(|(w, _)| w).collect();
    let templates: Vec<u32> = carried.iter().map(|&w| guids.borrow().key_of(w).and_then(|k| guids.borrow().scene(k).map(|r| r.template)).expect("a weapon key")).collect();
    assert_eq!(templates, [0x8000_436F, 0x8000_2331, 0x8000_5FD3, 0x8000_437B]);
    assert_eq!(
        (*ecs.borrow().get::<&RuntimeInventory>(e).expect("EquipmentLink's record")).clone(),
        RuntimeInventory {
            equipped_primary: Some(carried[0]),
            equipped_secondary: Some(carried[1]),
            last_primary: Some(carried[3]),
            last_secondary: Some(carried[2]),
            ..RuntimeInventory::default()
        }
    );
    let listeners: Vec<u8> = n.unported.iter().map(|&(_, _, i)| i).collect();
    assert_eq!(listeners, [29, 48, 49, 85]);
    // idx42's table install (0x667DF7..): the on-foot hero's current record is Upright / Idle, whose +0x1D and +0x1E
    // (the on-foot mapper's reads, 0x0069CBAA / 0x0069C245) are 1 (gate G32).
    let h = mercs2_formats::hash::pandemic_hash_m2;
    let ecs = ecs.borrow();
    let records = ecs.get::<&mercs2_player::state_table::HsmRecords>(e).expect("idx42's HumanStateMachine records");
    let t = records.table.as_deref().expect("the hero's HumanStateTable");
    let at = records.current.expect("the hero's current records");
    assert_eq!((t.stances[at.stance].name, records.current_action().map(|a| a.name)), (h("Upright"), Some(h("Idle"))));
    let idle = records.current_action().unwrap();
    assert_eq!((idle.byte(0x1D).unwrap(), idle.byte(0x1E).unwrap()), (1, 1));
}

/// A runtime spawn answers its template's `Equipment` row (`FUN_005857E0` slow path `FUN_00649C00` through
/// SceneObject `+0x14`; the container's `[+0x08]` is 0 in both captures): the hero's three startup weapons
/// (`vzacon001.lua:69`, Carbine, Grenade, C4) are Primary, Secondary, Secondary on the entity bound to each key,
/// inside the call; a template without a row (the boat) binds none. The exe's answer, `FUN_005857E0` run from the
/// bytes on the new-game capture's spawned instances 0x40005256 / 0x40005258 / 0x40005259
/// ([`run_equipment_lookup_spawned.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/weapons_damage/gates/run_equipment_lookup_spawned.py)):
/// each returns its template's row (the same pointer as the template key's lookup), TYPE 0 / 1 / 1.
#[test]
fn a_spawned_weapon_answers_its_template_equipment_row() {
    use mercs2_engine::combat::components::{Equipment, EquipmentType};
    use std::{cell::RefCell, rc::Rc};
    const BOAT: u32 = 0x8000_6A22;
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().expect("UTF-8 path").to_string();
    let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    // the rows' animation class and name (+0x04, +0x08), as the template catalog reads them
    let words: std::collections::BTreeMap<u32, (u32, u32)> = templates.weapons.equipment.iter().map(|(&k, r)| (k, (r.equipment_class, r.equipment_name))).collect();
    let data = mercs2_engine::game_world::load_streaming_world_data(&path, templates, &mercs2_engine::render::LoadProgress::new(8))
        .unwrap_or_else(|e| panic!("{e}"));
    let guids = Rc::new(RefCell::new(mercs2_core::GuidMap::new()));
    let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
    let (_, mut sw) = data.into_streaming_world(guids.clone(), Some(ecs.clone()), Rc::new(RefCell::new(0)), mercs2_engine::scene::WorldScope::new());
    sw.attach_links(Rc::new(RefCell::new(mercs2_core::RuntimePhysicalLinks::new())));
    let pos = [2305.8, -33.7, 1516.1];
    sw.step_headless(pos).unwrap_or_else(|e| panic!("{e}"));
    // TYPE and the hand attach's +0x0C / +0x10 (the Carbine: 0, bone_attach_rhand 0xF450ED0D; worldentity,
    // docs/data/weapon_fields.tsv 8261..8265; the NG capture's Carbine row, ws-weapons33 explore.txt).
    for (template, class, remote) in
        [(0x8000_7212, EquipmentType::Primary, 0xF450_ED0D), (0x8000_2331, EquipmentType::Secondary, 0), (0x8000_5FD3, EquipmentType::Secondary, 0)]
    {
        let key = sw.spawn_unit(template, pos, [0.0, 0.0, 0.0, 1.0], 1).unwrap_or_else(|e| panic!("{e}")).expect("a key");
        assert_eq!(guids.borrow().scene(key).map(|r| r.template), Some(template), "SceneObject +0x14");
        let e = guids.borrow().entity_of(key).unwrap_or_else(|| panic!("0x{template:08X}: no entity bound to 0x{key:08X}"));
        let (equipment_class, equipment_name) = words[&template];
        let want = Equipment { class, equipment_class, equipment_name, local_hardpoint: 0, remote_hardpoint: remote };
        assert_eq!(ecs.borrow().get::<&Equipment>(e).ok().map(|q| *q), Some(want), "0x{template:08X}");
    }
    let boat = sw.spawn(BOAT, pos, 0.0, false, false).unwrap_or_else(|e| panic!("{e}")).expect("a key");
    let boat_entity = guids.borrow().entity_of(boat).expect("the boat's entity is made at its activation (vehicle_body)");
    assert!(ecs.borrow().get::<&Equipment>(boat_entity).is_err(), "a template without an Equipment row binds no Equipment");
}

/// The weapon listeners on the hero's startup weapons: the Carbine has a WeaponProjectileBase record
/// (SpecialCaseType 0, iClipSize 30), the Grenade and the C4 a WeaponThrown record, the C4 Detonator a
/// WeaponTrigger record (`mercs2_probe we-template --class …`, `handoff/parity/ws-weapons31/we_*.txt`). Each
/// complete gives the spawned weapon's entity its `RuntimeWeapon` inside the call: `+0x18` / `+0x1C` 0, `+0x24` 0,
/// `+0x26` 0 and `+0x30` 30 (`0x00666220` / `FUN_00671CB0`), `+0x26` 1 (`0x00666F00`), `+0x24` 1 and `+0x26` 2
/// (`0x006670E0`): each the exe's complete run from the bytes on the new-game capture with the stack zeroed
/// (`run_weapon_owner.py`, `handoff/parity/ws-weapons31/emu_owner_0x0.txt`); each deactivate drops it when the
/// viewer leaves. The Carbine's link child (template `0x8000844E`) has none of the three and gets no row: the
/// new-game capture's RuntimeWeapon `0x017BEC08` holds exactly the three weapons `0x40005256`, `0x40005258`,
/// `0x40005259`, not the child `0x40005257` (`mercs2_probe dump-pool <NG> 0x017BEC08`,
/// `handoff/parity/ws-weapons31/NG_rw.txt`).
#[test]
fn a_spawned_weapon_has_its_runtime_weapon_until_it_deactivates() {
    use mercs2_engine::combat::components::{Equipment, RuntimeWeapon};
    use mercs2_engine::combat::inventory::WeaponListener;
    use std::{cell::RefCell, rc::Rc};
    const DETONATOR: u32 = 0x8000_5FD5;
    const MAGAZINE: u32 = 0x8000_844E;
    let rw = |reserve, flags, clip| RuntimeWeapon { reserve, flags, clip, ..RuntimeWeapon::default() };
    // WeaponThrown's builder writes `+0x28` the float `[0x00DFDB5C]`, -1.0 (`0x00666F8B`).
    let thrown = RuntimeWeapon { parent: (-1.0f32).to_bits(), ..rw(0, 1, 0) };
    let weapons = [(0x8000_7212u32, rw(0, 0, 30)), (0x8000_2331, thrown), (0x8000_5FD3, thrown), (DETONATOR, rw(1, 2, 0))];
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().expect("UTF-8 path").to_string();
    let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let listeners = |t: u32| templates.weapon_listeners.get(&t).cloned().unwrap_or_default();
    assert_eq!(listeners(0x8000_7212), vec![WeaponListener::ProjectileBase { special_case_type: 0, clip_size: 30 }]);
    assert_eq!(listeners(0x8000_2331), vec![WeaponListener::Thrown]);
    assert_eq!(listeners(0x8000_5FD3), vec![WeaponListener::Thrown]);
    assert_eq!(listeners(DETONATOR), vec![WeaponListener::Trigger]);
    assert_eq!(listeners(MAGAZINE), vec![]);
    let data = mercs2_engine::game_world::load_streaming_world_data(&path, templates, &mercs2_engine::render::LoadProgress::new(8))
        .unwrap_or_else(|e| panic!("{e}"));
    let guids = Rc::new(RefCell::new(mercs2_core::GuidMap::new()));
    let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
    let (_, mut sw) = data.into_streaming_world(guids.clone(), Some(ecs.clone()), Rc::new(RefCell::new(0)), mercs2_engine::scene::WorldScope::new());
    sw.attach_links(Rc::new(RefCell::new(mercs2_core::RuntimePhysicalLinks::new())));
    let pos = [2305.8, -33.7, 1516.1];
    sw.step_headless(pos).unwrap_or_else(|e| panic!("{e}"));
    let mut keys = Vec::new();
    for (template, row) in weapons {
        let key = sw.spawn_unit(template, pos, [0.0, 0.0, 0.0, 1.0], 1).unwrap_or_else(|e| panic!("{e}")).expect("a key");
        let e = guids.borrow().entity_of(key).expect("bound");
        assert_eq!(ecs.borrow().get::<&RuntimeWeapon>(e).ok().map(|r| *r), Some(row), "0x{template:08X}");
        let equipped = ecs.borrow().get::<&Equipment>(e).is_ok();
        keys.push((key, e, equipped));
    }
    let child = keys[0].0 + 1;
    assert_eq!(guids.borrow().scene(child).map(|r| r.template), Some(MAGAZINE));
    let child_row = guids.borrow().entity_of(child).and_then(|e| ecs.borrow().get::<&RuntimeWeapon>(e).ok().map(|r| *r));
    assert_eq!(child_row, None, "the link child has no WeaponTrigger");
    let far = [pos[0] + 3000.0, pos[1], pos[2] + 3000.0];
    for _ in 0..4 {
        sw.step_headless(far).unwrap_or_else(|e| panic!("{e}"));
    }
    for (key, e, equipped) in keys {
        assert_eq!(guids.borrow().state(key), Some(0));
        let w = ecs.borrow();
        assert!(w.get::<&RuntimeWeapon>(e).is_err(), "0x{key:08X}: the deactivate dropped the row");
        assert_eq!(w.get::<&Equipment>(e).is_ok(), equipped, "0x{key:08X}: its other records stay");
    }
}

/// The ModelName complete `0x6696A0` gives each awake spawn the RuntimeSceneObject record the new-game capture holds
/// for the hero `0x40004E98` (template `0x80000003`) and its Carbine, Grenade and C4 (`handoff/parity/ws-weapons34/
/// explore.txt`, `explore2.txt`, `explore6.txt`):
/// - `+0x34` is the full node (class `0xBAB0F0`: none of the four has a TinyGeometryObject row), whose `+0x1E4` is the
///   `+0x30` instance;
/// - the instance's model is the resource's hash (`[inst] = resource + 0x98`): `0x0BBA3066`, `0xA250FA25`,
///   `0x0847080C`, `0x849972EE`;
/// - only the Carbine's resource has `+0xC4` (the state machine, vtable `0xBB12B4`): the models' containers;
/// - the record's frame is its SceneObject row's and its counter 4 (the create's 3, then the `+0x30` set's 1, as the
///   NG bytes ran them: `explore4.txt`);
/// - `+0x22` is `FUN_00517590`'s: an unlinked hero is its own link root, whose `HibernationControl` row (the
///   template's, `0x80000003`: `Distance` `0x78` = 120 in NG, `explore9.txt`) gives `cvtt(1.2 · 120)` = 144 in
///   single player, either value of SceneObject `+0x1A` bit 2. NG's hero record holds `0x12C`, which `FUN_00517590`
///   gives on NG's hero (`explore5.txt`): its link root's, the boat `0x000B378F` (template `0x80006A22`, `Distance`
///   `0xFA` = 250, cvtt(1.2 · 250) = 300): NG's RPL index `0xDF9160` walks the hero to the boat (PROVEN,
///   `handoff/parity/ws-weapons34/explore10.txt`).
///
/// The activation's complete runs the create (listener 4); when the viewer leaves, its deactivate runs `0x6693B0`, which
/// clears both words and so removes the record and its instance and node.
#[test]
fn the_model_name_complete_makes_the_records_the_new_game_capture_holds() {
    use mercs2_core::RenderNodeClass;
    use std::{cell::RefCell, rc::Rc};
    let units = [(0x8000_0003u32, 0x0BBA_3066u32, false), (0x8000_7212, 0xA250_FA25, true), (0x8000_2331, 0x0847_080C, false), (0x8000_5FD3, 0x8499_72EE, false)];
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().expect("UTF-8 path").to_string();
    let mut wad = mercs2_engine::wad::open(&path).unwrap_or_else(|e| panic!("{e}"));
    for (template, model, machine) in units {
        let c = mercs2_engine::wad::extract_container(&mut wad, model).unwrap_or_else(|e| panic!("0x{model:08X}: {e}"));
        assert_eq!(mercs2_formats::orchestrator::parse_state_machine(&c).is_some(), machine, "template 0x{template:08X}: resource +0xC4");
    }
    let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    for (template, _, _) in units {
        assert!(!templates.tiny_geometry.contains(&template), "0x{template:08X} has no TinyGeometryObject row");
    }
    let data = mercs2_engine::game_world::load_streaming_world_data(&path, templates, &mercs2_engine::render::LoadProgress::new(8))
        .unwrap_or_else(|e| panic!("{e}"));
    let guids = Rc::new(RefCell::new(mercs2_core::GuidMap::new()));
    let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
    let (_, mut sw) = data.into_streaming_world(guids.clone(), Some(ecs.clone()), Rc::new(RefCell::new(0)), mercs2_engine::scene::WorldScope::new());
    sw.attach_links(Rc::new(RefCell::new(mercs2_core::RuntimePhysicalLinks::new())));
    let pos = [2305.8, -33.7, 1516.1];
    sw.step_headless(pos).unwrap_or_else(|e| panic!("{e}"));
    let mut made = Vec::new();
    for (template, model, _) in units {
        let key = sw.spawn_unit(template, pos, [0.0, 0.0, 0.0, 1.0], 1).unwrap_or_else(|e| panic!("{e}")).expect("a key");
        assert_eq!(guids.borrow().state(key), Some(2), "0x{template:08X} is awake");
        let before = guids.borrow().runtime_scene(key).copied();
        assert!(before.is_some(), "0x{template:08X}: the activation's complete ran the create");
        // A second complete finds `+0x34` set and makes nothing (`0x669752`).
        sw.model_name_complete(key).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(guids.borrow().runtime_scene(key).copied(), before);
        let g = guids.borrow();
        let r = *g.runtime_scene(key).unwrap_or_else(|| panic!("0x{template:08X}: no RuntimeSceneObject record"));
        let node = *g.render_node(r.render_object).expect("+0x34 names a node");
        assert_eq!((node.class, node.model, node.instance), (RenderNodeClass::Full, model, r.model_instance), "0x{template:08X}: the node");
        assert_eq!(g.model_instance(r.model_instance).map(|i| i.model), Some(model), "0x{template:08X}: the instance");
        let (row_pos, row_quat) = g.scene_frame(key).expect("a SceneObject row");
        assert_eq!((r.pos, r.quat, r.stamp), (row_pos, row_quat, 4), "0x{template:08X}: the frame");
        if template == 0x8000_0003 {
            assert_eq!(r.wake_radius, 144, "the hero's +0x22, its own link root");
        }
        made.push((key, r));
    }
    let far = [pos[0] + 3000.0, pos[1], pos[2] + 3000.0];
    for _ in 0..4 {
        sw.step_headless(far).unwrap_or_else(|e| panic!("{e}"));
    }
    for (key, r) in made {
        assert_eq!(guids.borrow().state(key), Some(0));
        let g = guids.borrow();
        assert_eq!(g.runtime_scene(key), None, "0x{key:08X}: the activation's deactivate ran the clears, which leave no record");
        assert_eq!((g.render_node(r.render_object), g.model_instance(r.model_instance)), (None, None), "0x{key:08X}");
    }
}

/// A Carbine spawned out of every viewer's range stays asleep, so the give finds no `RuntimeWeapon` row and
/// `FUN_0051FEE0` leaves the pending owner `RuntimeOwnerGuid {hero}` (`0x0051FF3D..0x0051FF47`). When a viewer
/// comes in range its WeaponProjectileBase complete builds the row and applies the pending owner through the
/// Players relation the script host shares with the streaming world (`0x0066628B..0x006662AE`): `+0x18` = the
/// hero, `+0x1C` = the roster player possessing it, the pending owner erased. The exe's complete run from the
/// bytes on the new-game capture (`run_weapon_owner.py` `wpb_stash_given` / `wpb_stash_complete`, notes
/// `weapons_damage/gates/`, `handoff/parity/ws-weapons32/emu_owner_0x0.txt`): the Carbine's row erased, the owner
/// hero `0x40004E98` stashed, the complete gives `+0x18 0x40004E98`, `+0x1C 0x40000014` (the Players row of the
/// hero's player), `+0x30` 30 and no stash; with an owner no Players row names (`wpb_stash_unposs`), `+0x1C` 0.
///
/// `host`: the script host the streaming world is attached to (`attach_stream`, which shares its roster), or
/// none (a bare streaming world: no roster). `owner` runs after the attach and answers the pending owner.
fn pending_owner_at_a_later_activation(
    host: Option<&std::rc::Rc<std::cell::RefCell<mercs2_engine::script_host::GameScriptHost>>>,
    owner: impl FnOnce() -> u32,
) -> Result<(mercs2_engine::combat::components::RuntimeWeapon, bool), String> {
    use mercs2_engine::combat::components::{RuntimeOwnerGuid, RuntimeWeapon};
    use std::{cell::RefCell, rc::Rc};
    const CARBINE: u32 = 0x8000_7212;
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().expect("UTF-8 path").to_string();
    let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let data = mercs2_engine::game_world::load_streaming_world_data(&path, templates, &mercs2_engine::render::LoadProgress::new(8))
        .unwrap_or_else(|e| panic!("{e}"));
    let guids = host.map_or_else(|| Rc::new(RefCell::new(mercs2_core::GuidMap::new())), |h| h.borrow().guids());
    let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
    let sw = data.into_streaming_world(guids.clone(), Some(ecs.clone()), Rc::new(RefCell::new(0)), mercs2_engine::scene::WorldScope::new()).1;
    let sw = Rc::new(RefCell::new(sw));
    match host {
        Some(h) => h.borrow_mut().attach_stream(sw.clone()),
        None => sw.borrow_mut().attach_links(Rc::new(RefCell::new(mercs2_core::RuntimePhysicalLinks::new()))),
    }
    let owner = owner();
    let pos = [2305.8, -33.7, 1516.1];
    let far = [pos[0] + 3000.0, pos[1], pos[2] + 3000.0];
    sw.borrow_mut().step_headless(far).unwrap_or_else(|e| panic!("{e}"));
    let key = sw
        .borrow_mut()
        .spawn_unit(CARBINE, pos, [0.0, 0.0, 0.0, 1.0], 1)
        .unwrap_or_else(|e| panic!("{e}"))
        .expect("a key: the Carbine has no HibernationControl Flags");
    assert_eq!(guids.borrow().state(key), Some(0), "out of range: asleep");
    let e = guids.borrow().entity_of(key).expect("the Equipment row's entity");
    assert!(ecs.borrow().get::<&RuntimeWeapon>(e).is_err(), "asleep: no row");
    // What FUN_0051FEE0 leaves on a weapon without a row (the give's 0x0052749D).
    ecs.borrow_mut().insert_one(e, RuntimeOwnerGuid(owner)).expect("the entity is in the world");
    for _ in 0..4 {
        sw.borrow_mut().step_headless(pos)?;
    }
    assert_eq!(guids.borrow().state(key), Some(2), "in range: awake");
    let w = ecs.borrow();
    let row = w.get::<&RuntimeWeapon>(e).map(|r| *r).map_err(|_| "the complete made no row".to_string())?;
    let pending = w.get::<&RuntimeOwnerGuid>(e).is_ok();
    drop(w);
    Ok((row, pending))
}

/// The script host's roster is the one the streaming world reads: the possession is made AFTER `attach_stream`
/// (the new-game hero key `0x40004E98` possessed by the host's slot-0 player), so a copy taken at the attach
/// would answer 0.
#[test]
fn a_pending_weapon_owner_resolves_through_the_shared_roster_at_activation() {
    use mercs2_engine::combat::components::RuntimeWeapon;
    use mercs2_engine::script_host::GameScriptHost;
    use std::{cell::RefCell, rc::Rc};
    const HERO: u32 = 0x4000_4E98;
    let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
    let possess = || {
        let mut h = host.borrow_mut();
        let mut players = h.player_mut();
        assert!(mercs2_player::possession::attach_to_character(&mut players.roster, 0, u64::from(HERO), mercs2_player::CheatFlags::default()));
        HERO
    };
    let (row, pending) = pending_owner_at_a_later_activation(Some(&host), possess).unwrap_or_else(|e| panic!("{e}"));
    let player = u32::try_from(host.borrow().player().roster.get(0).expect("slot 0").guid).expect("a 32-bit key");
    assert_ne!(player, 0);
    assert_eq!(row, RuntimeWeapon { owner: HERO, player, clip: 30, ..RuntimeWeapon::default() });
    assert!(!pending, "the complete erased the pending owner");
    // An owner the roster's player does not possess: no Players row, `+0x1C` 0 (`wpb_stash_unposs`).
    let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
    let (row, pending) = pending_owner_at_a_later_activation(Some(&host), || 0x4000_5257).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(row, RuntimeWeapon { owner: 0x4000_5257, clip: 30, ..RuntimeWeapon::default() });
    assert!(!pending);
}

/// Without the roster attached the streaming world cannot answer the Players relation: the activation that
/// applies a pending owner stops with an error naming it, never a silent 0.
#[test]
fn a_pending_weapon_owner_without_the_roster_is_an_error() {
    let err = pending_owner_at_a_later_activation(None, || 0x4000_4E98).expect_err("no roster attached");
    assert!(err.contains("FUN_0051FEE0") && err.contains("0x00DF9BE0"), "{err}");
}

/// The Havok and collision ops a step left for `unit`: `I` an owner's bodies in, `R` out; `C` / `c` its
/// collision copy in / out.
fn unit_ops(sw: &mut mercs2_engine::game_world::StreamingWorld, unit: u32) -> String {
    use mercs2_engine::game_world::{CollisionOp, HavokOp};
    let unit = u64::from(unit);
    let mut s = String::new();
    for op in sw.take_havok_ops() {
        match op {
            HavokOp::Insert(u, ..) | HavokOp::InsertOwner(u, ..) if u == unit => s.push('I'),
            HavokOp::Remove(u) if u == unit => s.push('R'),
            _ => {}
        }
    }
    for op in sw.take_collision_ops() {
        match op {
            CollisionOp::Insert(u, _) if u == unit => s.push('C'),
            CollisionOp::Remove(u) if u == unit => s.push('c'),
            _ => {}
        }
    }
    s
}

/// The give's physics notify (`0x5274A5`): `FUN_00432740` answers the weapon's PhysicsActor (`0x017BF888`) and
/// its vtable `+0x20`, `FUN_00430280` for the dynamic prop owner `0xBA9C28`, clears the in-world byte `+0x130` and
/// takes the actor's bodies out of the Havok world; a second give finds it out and does nothing. The new-game
/// capture's held Carbine and Grenade: PhysicsActor objects of vtable `0xBA9C28` with `+0x130` = 0
/// (`handoff/parity/ws-weapons32/NG_carbine_pa_obj.txt`, `NG_grenade_c4_pa_obj.txt`). In the port an awake
/// Carbine (`_PropPhysics`) gets its owner's bodies and collision copy at its visual; given, they go out and stay
/// out; an asleep one has no actor and the notify does nothing. The last assertion pins the PORT's behaviour for a
/// weapon given asleep (its actor goes in at its later activation); whether retail's does is unread.
#[test]
fn a_given_weapon_leaves_the_havok_world_and_stays_out() {
    use std::{cell::RefCell, rc::Rc};
    const CARBINE: u32 = 0x8000_7212;
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().expect("UTF-8 path").to_string();
    let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let data = mercs2_engine::game_world::load_streaming_world_data(&path, templates, &mercs2_engine::render::LoadProgress::new(8))
        .unwrap_or_else(|e| panic!("{e}"));
    let guids = Rc::new(RefCell::new(mercs2_core::GuidMap::new()));
    let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
    let (_, mut sw) = data.into_streaming_world(guids.clone(), Some(ecs), Rc::new(RefCell::new(0)), mercs2_engine::scene::WorldScope::new());
    sw.attach_links(Rc::new(RefCell::new(mercs2_core::RuntimePhysicalLinks::new())));
    let pos = [2305.8, -33.7, 1516.1];
    sw.step_headless(pos).unwrap_or_else(|e| panic!("{e}"));
    let held = |sw: &mut mercs2_engine::game_world::StreamingWorld| {
        sw.physics_headless().unwrap_or_else(|e| panic!("{e}"));
        sw.collision_headless().unwrap_or_else(|e| panic!("{e}"));
    };
    held(&mut sw);
    let _ = (sw.take_havok_ops(), sw.take_collision_ops());
    let key = sw.spawn_unit(CARBINE, pos, [0.0, 0.0, 0.0, 1.0], 1).unwrap_or_else(|e| panic!("{e}")).expect("a key");
    assert_eq!(guids.borrow().state(key), Some(2));
    held(&mut sw);
    assert_eq!(unit_ops(&mut sw, key), "IC", "awake: the owner's bodies and their collision copy go in");
    sw.physics_actor_given(key).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(unit_ops(&mut sw, key), "Rc", "the give takes them out");
    held(&mut sw);
    assert_eq!(unit_ops(&mut sw, key), "", "and they stay out");
    sw.physics_actor_given(key).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(unit_ops(&mut sw, key), "", "a second give finds the actor out");
    // An asleep weapon has no PhysicsActor: the notify does nothing, and its bodies go in when it wakes.
    let far = [pos[0] + 3000.0, pos[1], pos[2] + 3000.0];
    for _ in 0..4 {
        sw.step_headless(far).unwrap_or_else(|e| panic!("{e}"));
    }
    let asleep = sw.spawn_unit(CARBINE, pos, [0.0, 0.0, 0.0, 1.0], 1).unwrap_or_else(|e| panic!("{e}")).expect("a key");
    assert_eq!(guids.borrow().state(asleep), Some(0));
    sw.physics_actor_given(asleep).unwrap_or_else(|e| panic!("{e}"));
    for _ in 0..4 {
        sw.step_headless(pos).unwrap_or_else(|e| panic!("{e}"));
    }
    let _ = unit_ops(&mut sw, asleep);
    held(&mut sw);
    assert_eq!(unit_ops(&mut sw, asleep), "IC", "given asleep: the actor made at its activation is in the world");
}

/// `Human.Inventory.SetAllWeapons` with an awake Carbine instance, through the script host its streaming world
/// is attached to: the give (`FUN_00527450`) posts its event, applies the owner, and its physics notify takes the
/// Carbine's bodies and collision copy out (`0x5274A5`, the stream borrowed inside the binding while the guid map,
/// the roster and the ECS world are borrowed); the loadout then runs the holster attach `FUN_00527030`, whose dock
/// pick `FUN_00526C70` walks the Carbine template's four EquipmentDock rows, finds no RuntimePhysicalLink record under
/// the hero holding them, and asks the hero's model hardpoint lookup `0x688770` for each: this script host's hero has
/// no RuntimeSceneObject record (no model instance), so each answers 0, as the new-game run with the hero's `+0x30`
/// zeroed did (`run_holster_attach.py`, no_model); the attach then inserts the identity record at hardpoint 0 under
/// the hero (the hero has a SceneObject row: `FUN_006F8EF0`'s GetTransform needs one, else nothing is applied) and
/// sets bit 0 of the Carbine's render node `+0x10` (`0x52721E`: `0x0294` → `0x0295`, as run_holster_attach's
/// no_model run gives); the hand-ready `FUN_005272E0` then attaches it with its Equipment row (weapon hardpoint 0,
/// the hero's `0xF450ED0D`), which rewrites the hero's row of it to the hand record run_holster_attach's hand_carbine
/// gives, and the binding answers the apply's true.
#[test]
fn set_all_weapons_gives_an_awake_carbine_and_hangs_it_at_hardpoint_0() {
    use mercs2_engine::combat::components::{RuntimeInventory, RuntimeWeapon};
    use mercs2_engine::script::EngineHost;
    use mercs2_engine::script_host::GameScriptHost;
    use std::{cell::RefCell, rc::Rc};
    const CARBINE: u32 = 0x8000_7212;
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().expect("UTF-8 path").to_string();
    let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let data = mercs2_engine::game_world::load_streaming_world_data(&path, templates, &mercs2_engine::render::LoadProgress::new(8))
        .unwrap_or_else(|e| panic!("{e}"));
    let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
    let guids = host.borrow().guids();
    let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
    host.borrow_mut().attach_world(ecs.clone());
    let sw = data.into_streaming_world(guids.clone(), Some(ecs.clone()), Rc::new(RefCell::new(0)), mercs2_engine::scene::WorldScope::new()).1;
    let sw = Rc::new(RefCell::new(sw));
    host.borrow_mut().attach_stream(sw.clone());
    let pos = [2305.8, -33.7, 1516.1];
    sw.borrow_mut().step_headless(pos).unwrap_or_else(|e| panic!("{e}"));
    let carbine = sw.borrow_mut().spawn_unit(CARBINE, pos, [0.0, 0.0, 0.0, 1.0], 1).unwrap_or_else(|e| panic!("{e}")).expect("a key");
    {
        let mut s = sw.borrow_mut();
        s.physics_headless().unwrap_or_else(|e| panic!("{e}"));
        s.collision_headless().unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(unit_ops(&mut s, carbine), "IC");
    }
    let hero = host.borrow().hero_key();
    guids.borrow_mut().set_scene(hero as u32, mercs2_core::SceneRow { pos, quat: [0.0, 0.0, 0.0, 1.0], template: 0, state: 2 });
    let ch = ecs.borrow_mut().spawn((RuntimeInventory::default(),));
    host.borrow().bind_entity(hero, ch);
    let ro = guids.borrow().runtime_scene(carbine).expect("the Carbine's activation made its record").render_object;
    assert_eq!(guids.borrow().render_node(ro).map(|n| n.flags), Some(0x0294), "the constructor's +0x10");
    assert!(host.borrow_mut().inventory_set_weapons(hero, vec![u64::from(carbine)]), "the loadout applied");
    assert_eq!(guids.borrow().render_node(ro).map(|n| n.flags), Some(0x0295), "the mark 0x52721E");
    let r = *host.borrow().physical_links().borrow().record(hero as u32, carbine).expect("the hero's row of the Carbine");
    assert_eq!(
        (r.hardpoint, r.position, r.rotation, r.serial),
        (0xF450_ED0D, [0.0; 3], [0.0, 0.0, 0.0, 1.0], 2),
        "the hand-ready FUN_005272E0's attach with the Equipment row: the hand record (run_holster_attach hand_carbine, FILL 0)"
    );
    assert_eq!(unit_ops(&mut sw.borrow_mut(), carbine), "Rc", "the give's notify took the Carbine out");
    let e = guids.borrow().entity_of(carbine).expect("bound");
    let player = u32::try_from(host.borrow().player().roster.get(0).expect("slot 0").guid).expect("32-bit");
    let row = ecs.borrow().get::<&RuntimeWeapon>(e).map(|r| *r).expect("the WPB row");
    assert_eq!((row.owner, row.player), (hero as u32, player), "the owner applied to the row");
}

/// `Human.Inventory.SetAllWeapons` with the startup Carbine's TEMPLATE key `0x80007212` (`vzacon001.lua:69`):
/// `FUN_006F8EF0` reads the character's transform (`0x665AF0`) and spawns the template there through the spawn worker
/// with flags 1 (`0x6F8F40..0x6F8F54`), then hands the new key to the apply. A hero without a SceneObject row or
/// RuntimeSceneObject record has no transform: nothing is spawned or applied and the binding answers false
/// (`0x6F8F1F`). With a row, the Carbine is spawned at the hero's position (its RuntimeSceneObject record, made by its
/// activation inside the spawn), given (its RuntimeWeapon owner the hero), hung at hardpoint 0 (the hero has no model
/// instance, so no dock answers), its render node marked (`0x52721E`), and the binding answers the apply's true.
#[test]
fn set_all_weapons_spawns_a_template_key_at_the_characters_transform() {
    use mercs2_engine::combat::components::{RuntimeInventory, RuntimeWeapon};
    use mercs2_engine::script::EngineHost;
    use mercs2_engine::script_host::GameScriptHost;
    use std::{cell::RefCell, rc::Rc};
    const CARBINE: u32 = 0x8000_7212;
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().expect("UTF-8 path").to_string();
    let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let data = mercs2_engine::game_world::load_streaming_world_data(&path, templates, &mercs2_engine::render::LoadProgress::new(8))
        .unwrap_or_else(|e| panic!("{e}"));
    let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
    let guids = host.borrow().guids();
    let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
    host.borrow_mut().attach_world(ecs.clone());
    let sw = data.into_streaming_world(guids.clone(), Some(ecs.clone()), Rc::new(RefCell::new(0)), mercs2_engine::scene::WorldScope::new()).1;
    let sw = Rc::new(RefCell::new(sw));
    host.borrow_mut().attach_stream(sw.clone());
    let pos = [2305.8, -33.7, 1516.1];
    sw.borrow_mut().step_headless(pos).unwrap_or_else(|e| panic!("{e}"));
    let hero = host.borrow().hero_key();
    let ch = ecs.borrow_mut().spawn((RuntimeInventory::default(),));
    host.borrow().bind_entity(hero, ch);
    let links = host.borrow().physical_links();

    // No transform: no spawn, no apply, false.
    assert!(!host.borrow_mut().inventory_set_weapons(hero, vec![u64::from(CARBINE)]));
    assert!(links.borrow().attached_under(hero as u32).is_empty(), "nothing hung under the hero");
    assert!(guids.borrow().entity_of(0x4000_0002).is_none(), "no key was spawned");

    guids.borrow_mut().set_scene(hero as u32, mercs2_core::SceneRow { pos, quat: [0.0, 0.0, 0.0, 1.0], template: 0, state: 2 });
    assert!(host.borrow_mut().inventory_set_weapons(hero, vec![u64::from(CARBINE)]), "the loadout applied");
    let under = links.borrow().attached_under(hero as u32);
    let [carbine] = under[..] else { panic!("one key hung under the hero: {under:08X?}") };
    assert_eq!(guids.borrow().scene(carbine).map(|r| r.template), Some(CARBINE), "the spawned key's template");
    let rso = *guids.borrow().runtime_scene(carbine).expect("the Carbine's activation made its record");
    assert_eq!(rso.pos, pos, "spawned at the hero's transform");
    assert_eq!(guids.borrow().render_node(rso.render_object).map(|n| n.flags), Some(0x0295), "the mark 0x52721E");
    let e = guids.borrow().entity_of(carbine).expect("bound");
    assert_eq!(ecs.borrow().get::<&RuntimeWeapon>(e).map(|r| r.owner).ok(), Some(hero as u32), "given to the hero");
}

/// The `GuiWeaponEquippedUpdate` checker on the hero `SetAllWeapons` armed with the startup Carbine and Grenade
/// templates (`vzacon001.lua:69`): the update `0x5F00C0` sees the new primary and secondary, and the push `0x5F01F0`
/// reads their `WeaponUI` rows through `FUN_005857E0` (`0x5F0234`, `0x5F04D5`) and their `HomingWeapon` rows
/// (`0x5F0349`): a runtime spawn's are its template's. The rows are the ones the exe's `FUN_005857E0` answers for the
/// new-game Carbine `0x40005256` and Grenade `0x40005258` run from the bytes (`handoff/parity/ws-weapons41/
/// explore_hud.txt`: WeaponUI `0E5422C8 9F3E7371 0 0 0 1` and `B8B97569 9F3E7371 0 0 0 1`, no HomingWeapon row).
#[test]
fn the_equipped_hud_push_reads_the_spawned_weapons_template_rows() {
    use mercs2_engine::combat::components::RuntimeInventory;
    use mercs2_engine::script::{EngineHost, GuiArg, GuiField, GuiTick, EQUIPPED_INITIAL};
    use mercs2_engine::script_host::GameScriptHost;
    use std::{cell::RefCell, rc::Rc};
    const CARBINE: u32 = 0x8000_7212;
    const GRENADE: u32 = 0x8000_2331;
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().expect("UTF-8 path").to_string();
    let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let data = mercs2_engine::game_world::load_streaming_world_data(&path, templates, &mercs2_engine::render::LoadProgress::new(8))
        .unwrap_or_else(|e| panic!("{e}"));
    let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
    let guids = host.borrow().guids();
    let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
    host.borrow_mut().attach_world(ecs.clone());
    let sw = data.into_streaming_world(guids.clone(), Some(ecs.clone()), Rc::new(RefCell::new(0)), mercs2_engine::scene::WorldScope::new()).1;
    let sw = Rc::new(RefCell::new(sw));
    host.borrow_mut().attach_stream(sw.clone());
    let pos = [2305.8, -33.7, 1516.1];
    sw.borrow_mut().step_headless(pos).unwrap_or_else(|e| panic!("{e}"));
    let hero = host.borrow().hero_key();
    let ch = ecs.borrow_mut().spawn((RuntimeInventory::default(),));
    host.borrow().bind_entity(hero, ch);
    guids.borrow_mut().set_scene(hero as u32, mercs2_core::SceneRow { pos, quat: [0.0, 0.0, 0.0, 1.0], template: 0, state: 2 });
    assert!(host.borrow_mut().inventory_set_weapons(hero, vec![u64::from(CARBINE), u64::from(GRENADE)]), "the loadout applied");
    let under = host.borrow().physical_links().borrow().attached_under(hero as u32);
    let template = |k: u32| guids.borrow().scene(k).map(|r| r.template);
    let carbine = *under.iter().find(|&&k| template(k) == Some(CARBINE)).unwrap_or_else(|| panic!("the Carbine under the hero: {under:08X?}"));
    let grenade = *under.iter().find(|&&k| template(k) == Some(GRENADE)).unwrap_or_else(|| panic!("the Grenade under the hero: {under:08X?}"));
    let owner = host.borrow().player().roster.get(0).expect("slot 0").guid;
    let mut record = EQUIPPED_INITIAL.to_vec();
    record[1] = u32::try_from(hero).expect("32-bit");
    let tick = host.borrow().gui_equipped_tick(&mut record).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(tick, GuiTick::Post, "the new primary and secondary post");
    let payload = host.borrow().gui_equipped_payload(owner, &record).unwrap_or_else(|e| panic!("{e}"));
    let want = vec![GuiArg::Record(vec![
        ("uNewCurrentGun", GuiField::Handle(0x0E54_22C8)),
        ("sReticleType", GuiField::Str("Normal")),
        ("sReticleHealthType", GuiField::Str("curved")),
        ("uReticleTexture", GuiField::Handle(0x9F3E_7371)),
        ("bReticleCrosshair", GuiField::Bool(true)),
        ("uNewCurrentGunGuid", GuiField::Handle(carbine)),
        ("uNewCurrentExplosive", GuiField::Handle(0xB8B9_7569)),
    ])];
    assert_eq!(payload, want, "Carbine 0x{carbine:08X}, Grenade 0x{grenade:08X}");
    // The realisation's fade range (`0x669854`–`0x66989A`, in the ModelName complete the spawn runs) reads the
    // RuntimeSceneObject record's `+0x22` (`FUN_00665DC0`, `0x665E21`), which the complete wrote while the Grenade
    // was its own link root (`HibernationControl` Distance 125: 150). The new-game capture's Grenade render object
    // holds `+0x1B0` / `+0x1B4` = `0x42FEDC4F` / `0x419BEA2C` from its `+0x90` `0x3DA7FB34` and that word
    // (`n12_distance/B_faderange.tsv`; the record there now holds 300: a later setter call rewrote it).
    let word = guids.borrow().runtime_scene(grenade).expect("the Grenade's complete made its record").wake_radius;
    let fade = mercs2_engine::render_state::fade_range(mercs2_engine::render_state::wake_radius(word, 1.0), f32::from_bits(0x3DA7_FB34));
    assert_eq!((fade.0.to_bits(), fade.1.to_bits()), (0x42FE_DC4F, 0x419B_EA2C), "the Grenade's fade range from its record's +0x22 ({word})");
}

/// `Human.Inventory.SetAllWeapons` with an awake Grenade (`0x80002331`, no EquipmentDock row) alone: the give runs,
/// then the holster attach `FUN_00527030` (the dock pick answers none), whose record `{0, Grenade, identity}` goes
/// into RuntimePhysicalLink `0xDF9110` under the hero through the streaming world's insert (`0x5271ED`, with the guid
/// map, the roster and the ECS world borrowed by the binding) and whose edge `+0x04` is 0, as the new-game capture's
/// Grenade row and edge are (`handoff/parity/ws-weapons33/explore.txt`); the attach then reads the render object
/// `FUN_00649C60` (the record the Grenade's activation made, `0x6696A0`) and sets bit 0 of its `+0x10` (`0x52721E`):
/// the node's word goes from the constructor's `0x0294` (the Grenade model's INFO `+0x1C` `0x0290`, or 4) to `0x0295`,
/// as the exe's attach run from the bytes on the new-game capture does (`run_holster_attach.py`, holster_grenade,
/// `handoff/parity/ws-weapons33/emu_attach_*.txt`), and the binding answers the apply's true.
#[test]
fn set_all_weapons_hangs_a_dockless_grenade_at_hardpoint_0_and_marks_its_render_object() {
    use mercs2_engine::combat::components::{CarriedBy, RuntimeInventory};
    use mercs2_engine::script::EngineHost;
    use mercs2_engine::script_host::GameScriptHost;
    use std::{cell::RefCell, rc::Rc};
    const GRENADE: u32 = 0x8000_2331;
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().expect("UTF-8 path").to_string();
    let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let data = mercs2_engine::game_world::load_streaming_world_data(&path, templates, &mercs2_engine::render::LoadProgress::new(8))
        .unwrap_or_else(|e| panic!("{e}"));
    let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
    let guids = host.borrow().guids();
    let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
    host.borrow_mut().attach_world(ecs.clone());
    let sw = data.into_streaming_world(guids.clone(), Some(ecs.clone()), Rc::new(RefCell::new(0)), mercs2_engine::scene::WorldScope::new()).1;
    let sw = Rc::new(RefCell::new(sw));
    host.borrow_mut().attach_stream(sw.clone());
    let pos = [2305.8, -33.7, 1516.1];
    sw.borrow_mut().step_headless(pos).unwrap_or_else(|e| panic!("{e}"));
    let grenade = sw.borrow_mut().spawn_unit(GRENADE, pos, [0.0, 0.0, 0.0, 1.0], 1).unwrap_or_else(|e| panic!("{e}")).expect("a key");
    let hero = host.borrow().hero_key();
    // The hero's SceneObject row, awake (the RuntimePhysicalLink add listener 0x5182C0 reads the link root's row).
    guids.borrow_mut().set_scene(hero as u32, mercs2_core::SceneRow { pos, quat: [0.0, 0.0, 0.0, 1.0], template: 0, state: 2 });
    let ch = ecs.borrow_mut().spawn((RuntimeInventory::default(),));
    host.borrow().bind_entity(hero, ch);
    let ro = guids.borrow().runtime_scene(grenade).expect("the Grenade's activation made its record").render_object;
    assert_eq!(guids.borrow().render_node(ro).map(|n| n.flags), Some(0x0294), "the constructor's +0x10: INFO +0x1C 0x0290, or 4");
    assert!(host.borrow_mut().inventory_set_weapons(hero, vec![u64::from(grenade)]), "the loadout applied");
    assert_eq!(guids.borrow().render_node(ro).map(|n| n.flags), Some(0x0295), "the mark 0x52721E (run_holster_attach holster_grenade)");
    let links = host.borrow().physical_links();
    let r = *links.borrow().record(hero as u32, grenade).expect("the hero's row of the Grenade");
    assert_eq!((r.hardpoint, r.child, r.position, r.rotation, r.serial), (0, grenade, [0.0; 3], [0.0, 0.0, 0.0, 1.0], 2));
    let e = guids.borrow().entity_of(grenade).expect("bound");
    assert_eq!(ecs.borrow().get::<&CarriedBy>(e).map(|c| c.hardpoint).ok(), Some(0), "edge +0x04");
}

/// The spawn worker's PhysicalLink loop (`FUN_00673070`, `0x6731B4..0x6733A3`) on the hero's startup Carbine
/// (`0x80007212`, `vzacon001.lua:69`): its one template row (`0x8000844E`, NAME `0xC26AD8AB`) spawns the child
/// as the next key, at the Carbine's transform, and adds the RuntimePhysicalLink row
/// `00000000 C26AD8AB 0 0 0 80007213 0 0 0 3F800000` under sub-key `0xC26AD8AB` — what the new-game capture holds
/// for its Carbine `0x40005256` / child `0x40005257`, and what the exe's loop gives run from the bytes on a fresh
/// key (`run_physical_link_loop.py new`, notes `weapons_damage/gates/`). The add listener `0x5182C0` takes the
/// child out of the grid (in all four captures a runtime key is out of the grid exactly when it is a link
/// child), and the activation inside the call wakes the child with the Carbine (begin and complete walk the
/// link children); the deactivate walks them too.
#[test]
fn a_spawned_carbine_links_its_template_child_as_the_exe_does() {
    use std::{cell::RefCell, rc::Rc};
    const CARBINE: u32 = 0x8000_7212;
    const MAGAZINE: u32 = 0x8000_844E;
    const NAME: u32 = 0xC26A_D8AB;
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().expect("UTF-8 path").to_string();
    let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let rows = templates.physical_links.get(&CARBINE).cloned().expect("the Carbine template's PhysicalLink rows");
    // The capture's template row (ws-weapons25 we_carbine.txt): `8000844E | 00000000 C26AD8AB 0 0 0 0 0 0 0 3F800000`.
    let words = |l: &mercs2_formats::physical_link::PhysicalLink| {
        [l.child, l.hard_point, l.name, l.pos[0].to_bits(), l.pos[1].to_bits(), l.pos[2].to_bits(), l.serial, l.quat[0].to_bits(), l.quat[1].to_bits(), l.quat[2].to_bits(), l.quat[3].to_bits()]
    };
    assert_eq!(rows.iter().map(words).collect::<Vec<_>>(), vec![[MAGAZINE, 0, NAME, 0, 0, 0, 0, 0, 0, 0, 0x3F80_0000]]);
    let data = mercs2_engine::game_world::load_streaming_world_data(&path, templates, &mercs2_engine::render::LoadProgress::new(8))
        .unwrap_or_else(|e| panic!("{e}"));
    let guids = Rc::new(RefCell::new(mercs2_core::GuidMap::new()));
    let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
    let (_, mut sw) = data.into_streaming_world(guids.clone(), Some(ecs.clone()), Rc::new(RefCell::new(0)), mercs2_engine::scene::WorldScope::new());
    let links = Rc::new(RefCell::new(mercs2_core::RuntimePhysicalLinks::new()));
    sw.attach_links(links.clone());
    let pos = [2305.8, -33.7, 1516.1];
    let quat = [0.0, 0.38268343, 0.0, 0.9238795];
    sw.step_headless(pos).unwrap_or_else(|e| panic!("{e}"));
    let key = sw.spawn_unit(CARBINE, pos, quat, 1).unwrap_or_else(|e| panic!("{e}")).expect("a key");
    let child = key + 1;
    assert_eq!(links.borrow().attached_under(key), vec![child], "the child is the next key");
    assert_eq!(links.borrow().owner_of(child), Some(key));
    let r = *links.borrow().record(key, NAME).expect("the row under sub-key NAME");
    let got = [r.hardpoint, r.child, r.position[0].to_bits(), r.position[1].to_bits(), r.position[2].to_bits(), r.serial, r.rotation[0].to_bits(), r.rotation[1].to_bits(), r.rotation[2].to_bits(), r.rotation[3].to_bits()];
    assert_eq!(got, [0, NAME, 0, 0, 0, 0x8000_7213, 0, 0, 0, 0x3F80_0000], "the record's 10 dwords");
    let row = guids.borrow().scene(child).copied().expect("the child's SceneObject row");
    assert_eq!((row.template, row.pos, row.quat), (MAGAZINE, pos, quat), "the child's row: its template, at the Carbine's transform");
    let o = sw.placed(child).expect("the child is catalogued");
    assert!(o.runtime && o.is_static && !o.fade_in, "a link child: runtime, static, no fade-in: {o:?}");
    assert!(sw.in_grid(key) && !sw.in_grid(child), "the add listener took the child out of the grid");
    assert_eq!((guids.borrow().state(key), guids.borrow().state(child)), (Some(2), Some(2)), "the child woke with the Carbine");
    let far = [pos[0] + 3000.0, pos[1], pos[2] + 3000.0];
    for _ in 0..4 {
        sw.step_headless(far).unwrap_or_else(|e| panic!("{e}"));
    }
    assert_eq!((guids.borrow().state(key), guids.borrow().state(child)), (Some(0), Some(0)), "the deactivate walked the child");
}

/// A man given two long guns away from the origin hangs each one on its own hardpoint, and the stowed one's
/// RuntimePhysicalLink record takes the hardpoint's LOCAL frame: `FUN_00527030`'s `0x688720` -> `0x004C0E30` (`push 0`
/// at `0x4C0E87`) passes no record, so the matrix is the weapon's hardpoint offset, not the weapon's world frame. The
/// offset is centimetres to a metre; with the world frame multiplied in (`instance_hardpoint`) the record sits at the
/// weapon's world position, about 2.7 km from the origin at this placement. The weapons are spawned with their model
/// instances (`spawn_unit`, the `model_name_complete` test's records).
#[test]
fn a_stowed_long_gun_hangs_at_its_local_hardpoint_frame() {
    use mercs2_engine::combat::components::RuntimeInventory;
    use mercs2_engine::script::EngineHost;
    use mercs2_engine::script_host::GameScriptHost;
    use std::{cell::RefCell, rc::Rc};
    const SOLDIER: u32 = 0x8000_56E4;
    const RIFLE: u32 = 0x8000_436F;
    const CARBINE: u32 = 0x8000_7212;
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().expect("UTF-8 path").to_string();
    let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let data = mercs2_engine::game_world::load_streaming_world_data(&path, templates, &mercs2_engine::render::LoadProgress::new(8))
        .unwrap_or_else(|e| panic!("{e}"));
    let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
    let guids = host.borrow().guids();
    let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
    host.borrow_mut().attach_world(ecs.clone());
    let sw = data.into_streaming_world(guids.clone(), Some(ecs.clone()), Rc::new(RefCell::new(0)), mercs2_engine::scene::WorldScope::new()).1;
    let sw = Rc::new(RefCell::new(sw));
    host.borrow_mut().attach_stream(sw.clone());
    let links = host.borrow().physical_links();
    let pos = [2305.8, -33.7, 1516.1];
    let quat = [0.0, 0.0, 0.0, 1.0];
    sw.borrow_mut().step_headless(pos).unwrap_or_else(|e| panic!("{e}"));
    let man = sw.borrow_mut().spawn_unit(SOLDIER, pos, quat, 1).unwrap_or_else(|e| panic!("{e}")).expect("a key");
    let rifle = sw.borrow_mut().spawn_unit(RIFLE, pos, quat, 1).unwrap_or_else(|e| panic!("{e}")).expect("a key");
    let carbine = sw.borrow_mut().spawn_unit(CARBINE, pos, quat, 1).unwrap_or_else(|e| panic!("{e}")).expect("a key");
    for weapon in [rifle, carbine] {
        assert!(guids.borrow().runtime_scene(weapon).is_some_and(|r| r.model_instance != 0), "{weapon:08X}: a model instance");
    }
    let ch = ecs.borrow_mut().spawn((RuntimeInventory::default(),));
    host.borrow().bind_entity(u64::from(man), ch);
    assert!(host.borrow_mut().inventory_set_weapons(u64::from(man), vec![u64::from(rifle), u64::from(carbine)]), "the loadout applied");
    let under = links.borrow().attached_under(man);
    let mut framed = 0;
    for weapon in [rifle, carbine] {
        assert!(under.contains(&weapon), "{weapon:08X} hangs under the man: {under:08X?}");
        let r = *links.borrow().record(man, weapon).expect("the weapon's row under the man");
        let far = r.position.iter().map(|v| v * v).sum::<f32>().sqrt();
        assert!(far < 5.0, "{weapon:08X}: the record's position {:?} is the hardpoint's local offset, {far} m from the carrier", r.position);
        if r.position != [0.0; 3] {
            framed += 1;
        }
    }
    assert_eq!(framed, 1, "the stowed gun takes its hardpoint's frame; the hand gun's is the identity");
}

/// The template PhysicalLink rows the port holds (`TemplateRecords::physical_links`, from
/// [`mercs2_formats::physical_link::template_physical_links`]) are the
/// container `0xDF6D88`'s rows in the NG and MM captures, in dense order (`ws-weapons29/pl_dups2.txt`,
/// `pl_dups3.txt`): one row per NAME where vanilla names a NAME twice (`0x8000769A`, 7 NAMEs each named
/// twice), and for `0x800085EE`, whose two records of each NAME differ in `HardPoint`, the later record's.
/// Each row: child template (the index-2 key), then the 40 bytes `HardPoint, NAME, position, serial, quat`.
#[test]
fn template_physical_links_are_the_captured_container_rows() {
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets()).unwrap_or_else(|e| panic!("{e}"));
    let words = |l: &mercs2_formats::physical_link::PhysicalLink| {
        [l.child, l.hard_point, l.name, l.pos[0].to_bits(), l.pos[1].to_bits(), l.pos[2].to_bits(), l.serial, l.quat[0].to_bits(), l.quat[1].to_bits(), l.quat[2].to_bits(), l.quat[3].to_bits()]
    };
    let rows = |k: u32| templates.physical_links.get(&k).unwrap_or_else(|| panic!("0x{k:08X}'s rows")).iter().map(words).collect::<Vec<_>>();
    const ONE: u32 = 0x3F80_0000;
    const HALF: u32 = 0x3F35_04F3;
    let row = |child: u32, hp: u32, name: u32, qz: u32, qw: u32| [child, hp, name, 0, 0, 0, 0, 0, 0, qz, qw];
    assert_eq!(
        rows(0x8000_85EE),
        vec![
            row(0x8000_8C08, 0, 0xC256_41DF, 0, ONE),
            row(0x8000_9201, 0, 0x014B_C12C, 0, ONE),
            row(0x8000_9201, 0, 0x5768_56E6, HALF, HALF),
        ]
    );
    assert_eq!(
        rows(0x8000_769A),
        vec![
            row(0x8000_56B6, 0xB73B_AC72, 0x1E1E_05B8, 0, ONE),
            row(0x8000_5FB6, 0x2166_9A59, 0x87C3_B8EB, 0, ONE),
            row(0x8000_5FB6, 0xBF5F_444E, 0xADC6_3354, 0, ONE),
            row(0x8000_5FB6, 0x61E7_820A, 0x6866_AE00, 0, ONE),
            row(0x8000_5FB6, 0x03EF_3CD5, 0x9264_B187, 0, ONE),
            row(0x8000_56B6, 0x3772_8FEC, 0xBDFA_DC56, 0, ONE),
            row(0x8000_9B0B, 0x2F54_6E40, 0x2B6A_5C3D, 0, ONE),
        ]
    );
}

/// `Object.Attach` (`0x5D11DD` → `FUN_00649180(&0xDF9110, …)`) runs the container's listeners as the spawn
/// worker's link loop does. On a new row the add listeners (`+0x58` `0x640870`, the NG / MM list: vtable
/// `0xBB32E4` then `0xBB3834`): `0x4FD4C0` activates an asleep child under an awake parent (`0x4FD510`), and
/// `0x5182C0` takes the child out of the grid (`0x517010`). A second attach of the pair rewrites the record in
/// place and adds no row. This test does not tell the add listeners from the update listeners on that second
/// attach (no port state differs between them yet); that split rests on the bytes (`0x64938E` → `+0x5C`).
#[test]
fn object_attach_runs_the_link_add_listeners() {
    use mercs2_engine::script::EngineHost;
    use mercs2_engine::script_host::GameScriptHost;
    use std::{cell::RefCell, rc::Rc};
    const CARBINE: u32 = 0x8000_7212;
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().expect("UTF-8 path").to_string();
    let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let data = mercs2_engine::game_world::load_streaming_world_data(&path, templates, &mercs2_engine::render::LoadProgress::new(8))
        .unwrap_or_else(|e| panic!("{e}"));
    let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
    let guids = host.borrow().guids();
    let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
    let sw = data.into_streaming_world(guids.clone(), Some(ecs), Rc::new(RefCell::new(0)), mercs2_engine::scene::WorldScope::new()).1;
    let sw = Rc::new(RefCell::new(sw));
    host.borrow_mut().attach_stream(sw.clone());
    let pos = [2305.8, -33.7, 1516.1];
    let quat = [0.0, 0.0, 0.0, 1.0];
    sw.borrow_mut().step_headless(pos).unwrap_or_else(|e| panic!("{e}"));
    let parent = sw.borrow_mut().spawn_unit(CARBINE, pos, quat, 1).unwrap_or_else(|e| panic!("{e}")).expect("a key in range");
    let far = [pos[0] + 3000.0, pos[1], pos[2] + 3000.0];
    let child = sw.borrow_mut().spawn_unit(CARBINE, far, quat, 1).unwrap_or_else(|e| panic!("{e}")).expect("a key out of range");
    let state = |k: u32| guids.borrow().state(k);
    assert_eq!((state(parent), state(child)), (Some(2), Some(0)), "the parent awake, the child asleep");
    assert!(sw.borrow().in_grid(child), "the child is in the grid before the attach");

    let got = host.borrow_mut().object_attach(u64::from(parent), 0, u64::from(child)).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(got, Some(u64::from(child)));
    assert_eq!(state(child), Some(2), "0x4FD4C0 woke the child under its awake parent");
    let magazine = child + 1;
    assert_eq!(state(magazine), Some(2), "the child's own link child woke with it");
    assert!(!sw.borrow().in_grid(child), "0x5182C0 took the child out of the grid");

    // The second attach of the pair finds the row (sub-key = child): its record is rewritten in place.
    let links = host.borrow().physical_links();
    let rows = links.borrow().attached_under(parent);
    host.borrow_mut().object_attach(u64::from(parent), 7, u64::from(child)).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(links.borrow().attached_under(parent), rows, "no row is added");
    assert_eq!(links.borrow().record(parent, child).expect("the row").hardpoint, 7, "the record is rewritten");
    assert_eq!((state(child), sw.borrow().in_grid(child)), (Some(2), false));
}

/// The spawn worker `FUN_006746D0` as the population calls it (`flags` 5, `0x4E42E2`) registers the
/// unit non-static and with `SceneObject+0x1B` bit 7 set (the 0.75 s activation fade-in); as
/// `Pg.Spawn` calls it without the net flag, neither.
#[test]
fn the_population_spawn_flags_give_the_fade_in() {
    use mercs2_engine::game_world::POPULATION_SPAWN_FLAGS;
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().expect("UTF-8 path").to_string();
    let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let data = mercs2_engine::game_world::load_streaming_world_data(
        &path,
        templates,
        &mercs2_engine::render::LoadProgress::new(8),
    )
    .unwrap_or_else(|e| panic!("{e}"));
    let guids = std::rc::Rc::new(std::cell::RefCell::new(mercs2_core::GuidMap::new()));
    let ecs = std::rc::Rc::new(std::cell::RefCell::new(mercs2_core::World::new()));
    let (_, mut sw) = data.into_streaming_world(guids, Some(ecs), std::rc::Rc::new(std::cell::RefCell::new(0)), mercs2_engine::scene::WorldScope::new());
    sw.attach_links(std::rc::Rc::new(std::cell::RefCell::new(mercs2_core::RuntimePhysicalLinks::new())));
    let pos = [2305.8, -33.7, 1516.1];
    let pop = sw.spawn_unit(OC_SOLDIER, pos, [0.0, 0.0, 0.0, 1.0], POPULATION_SPAWN_FLAGS).unwrap_or_else(|e| panic!("{e}")).expect("a key");
    let o = sw.placed(pop).expect("catalogued");
    assert!(o.runtime && o.fade_in && !o.is_static, "population: runtime, fade-in, non-static: {o:?}");
    assert_eq!((o.parent, o.archetype), (OC_SOLDIER, mercs2_engine::spawn::Archetype::Character));
    let script = sw.spawn(OC_SOLDIER, pos, 0.0, false, false).unwrap_or_else(|e| panic!("{e}")).expect("a key");
    assert!(!sw.placed(script).expect("catalogued").fade_in, "Pg.Spawn sets no fade-in");
}

/// Gate G3, the dressing: every live OC Soldier of the mid-mission capture shows exactly one outfit of
/// its kit's profile — its render object's node enables (`g3_oc_soldier_nodes_mid_mission.tsv`, from
/// `mercs2_probe dump-object`, written by
/// [`g3_kit_nodes.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/npc_actors/gates/g3_kit_nodes.py))
/// equal the table the port builds for one entry of [`mercs2_formats::mixr::Mixr::outfits`] (the
/// exe's enumeration `0x006A1BEC` / `FUN_00460710`): the part nodes set `visible`
/// (`Mixr::outfit_node_states`, the spawn loop at `0x004D03F3`) run through the model's state
/// machine (`orchestrator::machine_node_enable`). Read from the base `vz.wad` only.
#[test]
fn g3_every_live_oc_soldier_shows_one_outfit_of_its_profile() {
    use mercs2_formats::orchestrator as orch;
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().expect("UTF-8 path").to_string();
    let mut base = AssetSource::open(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut base).unwrap_or_else(|e| panic!("{e}"));
    let model = *templates.models.get(&OC_SOLDIER).expect("OC Soldier names a model");
    assert_eq!(model, 0x0D0B_8CF5);
    let c = base.extract_container(model).unwrap_or_else(|e| panic!("{e}"));
    let mixr = mercs2_formats::mixr::Mixr::find(&c).unwrap_or_else(|e| panic!("{e}")).expect("the OC Soldier kit has a MIXR");
    let hier = orch::parse_hier(&c);
    let sm = orch::parse_state_machine(&c).expect("the kit has a state machine");
    let profile = mixr.profile_index(0xFD7F_47D9).expect("ModelMixerProfile 0xFD7F47D9 is a profile of the kit");
    let tables: Vec<Vec<bool>> = mixr
        .outfits(profile)
        .iter()
        .map(|&o| orch::machine_node_enable(&sm, &hier, &mixr.outfit_node_states(&sm, &hier, o).unwrap_or_else(|e| panic!("{e}"))).unwrap_or_else(|e| panic!("{e}")))
        .collect();
    let soldiers = rows("g3_oc_soldier_nodes_mid_mission.tsv");
    assert_eq!(soldiers.len(), 14, "the 14 live OC Soldiers");
    let mut shown = Vec::new();
    for r in &soldiers {
        let n: usize = r.s("nodes").parse().unwrap_or_else(|e| panic!("line {}: {e}", r.line));
        let off: Vec<usize> = r.s("off").split(',').map(|x| x.parse().unwrap_or_else(|e| panic!("line {}: {e}", r.line))).collect();
        let live: Vec<bool> = (0..n).map(|i| !off.contains(&i)).collect();
        let hits: Vec<usize> = tables.iter().enumerate().filter(|(_, t)| **t == live).map(|(i, _)| i).collect();
        assert_eq!(hits.len(), 1, "line {} ({}): live enables match outfits {hits:?} of {}", r.line, r.s("key"), tables.len());
        shown.push((r.s("key").to_string(), hits[0]));
    }
    println!("[g3] {} outfits; by key: {shown:?}", tables.len());

    // The live mixer's per-slot lists hold exactly the port's enumeration of each profile (slot 0
    // empty), in a stored order of their own (`FUN_004603A0` shuffles at load); the PC selector run
    // on the capture (`g3_selector_emulated_mid_mission.tsv`) over those lists is `OutfitSelector`.
    let live = rows("g3_oc_kit_mixer_mid_mission.tsv");
    assert_eq!(live.len(), 1 + mixr.profiles.len(), "slot 0 + one slot per profile");
    let mut lists = Vec::new();
    for (slot, r) in live.iter().enumerate() {
        assert_eq!(r.s("slot"), slot.to_string(), "line {}: slots in order", r.line);
        let masks: Vec<u32> = match r.s("masks") {
            "-" => Vec::new(),
            m => m.split(',').map(|x| u32::from_str_radix(x.trim_start_matches("0x"), 16).unwrap_or_else(|e| panic!("line {}: {e}", r.line))).collect(),
        };
        let mut sorted = masks.clone();
        sorted.sort_unstable();
        let mut enumerated = if slot == 0 { Vec::new() } else { mixr.outfits(slot - 1) };
        enumerated.sort_unstable();
        assert_eq!(sorted, enumerated, "slot {slot}: the live list holds the enumeration's outfits");
        if slot > 0 {
            assert_eq!(mixr.profiles[slot - 1].hash, r.hex("profile"), "slot {slot}'s profile");
        }
        lists.push(masks);
    }
    let fresh = mercs2_formats::mixr::OutfitSelector::from_lists(lists);
    let mut selector = fresh.clone();
    let mut run = String::new();
    for r in rows("g3_selector_emulated_mid_mission.tsv") {
        if r.s("run") != run {
            run = r.s("run").to_string();
            selector = fresh.clone();
        }
        let slot: usize = r.s("slot").parse().unwrap();
        let before: usize = r.s("cursor_before").parse().unwrap();
        if slot > 0 && r.s("call") == "0" {
            selector.set_cursor(slot, before);
        }
        assert_eq!(selector.cursor(slot), before, "line {}: cursor before", r.line);
        assert_eq!(selector.select(&mixr, r.hex("profile")), r.hex("mask"), "line {}: mask", r.line);
        assert_eq!(selector.cursor(slot), r.s("cursor_after").parse::<usize>().unwrap(), "line {}: cursor after", r.line);
    }
}

/// Gate G3b, the outfit-list shuffle `FUN_004603A0`: `g3_shuffle_emulated_constructed.tsv` holds the
/// exe's own bytes run in the notes emulator
/// ([`g3_shuffle_emu.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/npc_actors/gates/g3_shuffle_emu.py))
/// on run tables of several shapes (the OC Soldier kit's profiles among them) from several LCG states:
/// the order the call stores the list in and `DAT_00DFCBAC` after it. [`shuffle_outfit_list`] over
/// `mercs2_core::random::Lcg` gives the same order and the same state — two steps per outfit.
#[test]
fn g3b_the_outfit_shuffle_equals_the_exe() {
    use mercs2_core::random::Lcg;
    use mercs2_formats::mixr::shuffle_outfit_list;
    let mut shapes: Vec<Vec<usize>> = Vec::new();
    for r in rows("g3_shuffle_emulated_constructed.tsv") {
        let lens: Vec<usize> = r.s("runs").split(',').map(|x| x.parse().unwrap_or_else(|e| panic!("line {}: {e}", r.line))).collect();
        let order: Vec<usize> = r.s("order").split(',').map(|x| x.parse().unwrap_or_else(|e| panic!("line {}: {e}", r.line))).collect();
        let total: usize = lens.iter().sum();
        assert_eq!(order.len(), total, "line {}: one order entry per outfit", r.line);
        let mut starts = Vec::new();
        let mut at = 0;
        for &n in &lens {
            starts.push(at);
            at += n;
        }
        let list: Vec<u32> = (0..total as u32).map(|i| 0x100 + i).collect();
        let mut lcg = Lcg::new(r.hex("lcg_before"));
        let got = shuffle_outfit_list(&mut || lcg.next_draw(), &starts, &list).unwrap_or_else(|e| panic!("line {}: {e}", r.line));
        let want: Vec<u32> = order.iter().map(|&i| 0x100 + i as u32).collect();
        assert_eq!(got, want, "line {}: order", r.line);
        assert_eq!(lcg.state, r.hex("lcg_after"), "line {}: LCG after {total} outfits", r.line);
        if !shapes.contains(&lens) {
            shapes.push(lens);
        }
    }

    // The OC Soldier kit's profiles: each one's run table is a shape the table covers.
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().expect("UTF-8 path").to_string();
    let mut base = AssetSource::open(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let c = base.extract_container(0x0D0B_8CF5).unwrap_or_else(|e| panic!("{e}"));
    let mixr = mercs2_formats::mixr::Mixr::find(&c).unwrap_or_else(|e| panic!("{e}")).expect("the OC Soldier kit has a MIXR");
    let mut missing = Vec::new();
    for (i, p) in mixr.profiles.iter().enumerate() {
        let (runs, total) = (mixr.outfit_runs(i), mixr.outfits(i).len());
        let lens: Vec<usize> = runs.iter().enumerate().map(|(k, &s)| runs.get(k + 1).copied().unwrap_or(total) - s).collect();
        if !shapes.contains(&lens) {
            missing.push(format!("profile {i} (0x{:08X}): {lens:?}", p.hash));
        }
    }
    assert!(missing.is_empty(), "run lengths the table does not hold: {missing:?}");
}

/// Gate G3c, the MIXR loader's post-step `0x02F90000`: `g3c_lists.tsv` holds the exe's own
/// bytes run in the notes emulator
/// ([`g3c_outfit_lists_emu.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/npc_actors/gates/g3c_outfit_lists_emu.py))
/// on constructed mixers from several LCG states: each slot's stored list and `DAT_00DFCBAC` after.
/// [`store_outfit_lists`] over `mercs2_core::random::Lcg` gives the same lists and the same state, through the shuffle
/// `FUN_004603A0` for a slot of several runs and the permutation `FUN_004602C0` for one run or none.
///
/// Then every MIXR kit of the base `vz.wad`: each profile's outfits pass the spawn loop `0x004D03F3`'s states
/// ([`Mixr::outfit_node_states`] holds no error for a shipped kit), and its selector builds.
#[test]
fn g3c_the_outfit_list_post_step_equals_the_exe() {
    use mercs2_core::random::Lcg;
    use mercs2_formats::mixr::{store_outfit_lists, Mixr};
    let (mut permuted, mut shuffled) = (0, 0);
    for r in rows("g3c_lists.tsv") {
        let mut slots: Vec<(Vec<u32>, Vec<usize>)> = Vec::new();
        for (s, enc) in r.s("slots").split(';').enumerate() {
            let (count, runs) = enc.split_once('/').unwrap_or_else(|| panic!("line {}: slot {enc:?}", r.line));
            let count: u32 = count.parse().unwrap_or_else(|e| panic!("line {}: {e}", r.line));
            let lens: Vec<usize> = match runs {
                "-" => Vec::new(),
                l => l.split(',').map(|x| x.parse().unwrap_or_else(|e| panic!("line {}: {e}", r.line))).collect(),
            };
            let mut starts = Vec::new();
            let mut at = 0;
            for &n in &lens {
                starts.push(at);
                at += n;
            }
            match (count, lens.len()) {
                (0, _) => {}
                (_, 0 | 1) => permuted += 1,
                _ => shuffled += 1,
            }
            slots.push(((0..count).map(|i| 0x10000 * s as u32 + i).collect(), starts));
        }
        let mut lcg = Lcg::new(r.hex("lcg_before"));
        let got = store_outfit_lists(&mut || lcg.next_draw(), &slots).unwrap_or_else(|e| panic!("line {}: {e}", r.line));
        let want: Vec<Vec<u32>> = r
            .s("lists")
            .split(';')
            .enumerate()
            .map(|(s, l)| match l {
                "-" => Vec::new(),
                l => l.split(',').map(|x| 0x10000 * s as u32 + x.parse::<u32>().unwrap_or_else(|e| panic!("line {}: {e}", r.line))).collect(),
            })
            .collect();
        assert_eq!(got, want, "line {}: the stored lists", r.line);
        assert_eq!(lcg.state, r.hex("lcg_after"), "line {}: DAT_00DFCBAC after the post-step", r.line);
    }
    println!("[g3c] slots permuted {permuted}, shuffled {shuffled}");
    assert!(permuted > 0 && shuffled > 0, "both paths of 0x2F9007B");

    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().expect("UTF-8 path").to_string();
    let mut base = AssetSource::open(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut base).unwrap_or_else(|e| panic!("{e}"));
    let models: std::collections::BTreeSet<u32> = templates.models.values().copied().collect();
    let mut kits = 0;
    for model in models {
        let Ok(c) = base.extract_container(model) else { continue };
        let Some(mixr) = Mixr::find(&c).unwrap_or_else(|e| panic!("model 0x{model:08X}: {e}")) else { continue };
        let hier = mercs2_formats::orchestrator::parse_hier(&c);
        let sm = mercs2_formats::orchestrator::parse_state_machine(&c).unwrap_or_else(|| panic!("kit 0x{model:08X} has no state machine"));
        for p in 0..mixr.profiles.len() {
            for o in mixr.outfits(p) {
                mixr.outfit_node_states(&sm, &hier, o).unwrap_or_else(|e| panic!("kit 0x{model:08X} profile {p}: {e}"));
            }
        }
        mixr.outfit_node_states(&sm, &hier, u32::MAX).unwrap_or_else(|e| panic!("kit 0x{model:08X}, every part: {e}"));
        let mut lcg = Lcg::game();
        mixr.selector(&mut || lcg.next_draw()).unwrap_or_else(|e| panic!("kit 0x{model:08X}: {e}"));
        kits += 1;
    }
    println!("[g3c] {kits} MIXR kits worn by templates");
    assert!(kits > 0);
}

/// Gate G5, the AnimationLookup query: for every clip node of every live Upright human, the row the
/// port's query ([`HumanAnimData::row`]) picks for the node's Handle and the human's key holds the
/// clip the capture's node holds.
///
/// The key is built as the exe's key builder `0x743B20` builds it: the template's
/// `HumanAnimationSet` Gender / CharacterName (each only when non-zero); the primary item's
/// `Equipment` class and name, or `Bare` with no name when there is no primary item or no
/// RuntimeInventory (`0x743B92` / `0x743B98` → `0x743BC9` / `0x743BFC`); the in-use item's class and
/// name when there is one.
///
/// Strength: a row with one clip is checked exactly. A row with several clips is checked for
/// membership only — the exe draws one of them per node with the game LCG (`FUN_00743CD0`
/// `0x743D25..0x743D5B`), and the spawn-time draw index cannot be pinned because the capture does not
/// hold the LCG state at spawn. The test prints the count of each kind.
#[test]
fn g5_every_upright_slot_resolves_to_the_captured_clip() {
    let mut assets = assets();
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let anim = HumanAnimData::load(&mut assets, &templates).unwrap_or_else(|e| panic!("{e}"));
    let held: HashMap<String, Row> = rows("g5_equipment_mid_mission.tsv").into_iter().map(|r| (r.s("key").to_string(), r)).collect();
    assert_eq!(held.len(), 18, "the 18 live Upright humans");

    let slots = rows("g5_upright_slots_mid_mission.tsv");
    assert_eq!(slots.len(), 450, "rows of g5_upright_slots_mid_mission.tsv");
    let (mut exact, mut member) = (0usize, 0usize);
    let mut failures = Vec::new();
    for r in &slots {
        let at = format!("line {} ({} {} slot {})", r.line, r.s("key"), r.s("name"), r.s("slot"));
        let h = held.get(r.s("key")).unwrap_or_else(|| panic!("{at}: no equipment row"));
        let identity = anim.identity_of_key(r.hex("template")).unwrap_or_else(|e| panic!("{at}: {e}"));
        let (primary, in_use) = (h.hex("primary_item"), h.hex("in_use_item"));
        let held = (h.s("has_inventory") == "1").then_some(HeldItems { primary, in_use });
        let equipment = |item: u32| {
            if item == primary {
                Some(EquipmentWords { class: h.hex("primary_class"), name: h.hex("primary_name") })
            } else if item == in_use {
                Some(EquipmentWords { class: h.hex("in_use_class"), name: h.hex("in_use_name") })
            } else {
                None
            }
        };
        let key = LookupKey::of_human(Some(identity), held, equipment);
        let (handle, clip) = (r.hex("handle"), r.hex("clip"));
        let row = match anim.row(handle, &key) {
            Ok(row) => row,
            Err(e) => {
                failures.push(format!("{at}: {e}"));
                continue;
            }
        };
        match row.clips.as_slice() {
            [one] if *one == clip => exact += 1,
            [one] => failures.push(format!("{at}: handle 0x{handle:08X} → 0x{one:08X}, capture 0x{clip:08X} (key {key:08X?})")),
            many if many.contains(&clip) => member += 1,
            many => failures.push(format!("{at}: handle 0x{handle:08X} → {many:08X?}, capture 0x{clip:08X} (key {key:08X?})")),
        }
    }
    println!("[g5] {} slots: {exact} one-clip rows matched exactly, {member} multi-clip rows by membership, {} failed", slots.len(), failures.len());
    assert!(failures.is_empty(), "{} of {} slots differ:\n{}", failures.len(), slots.len(), failures.join("\n"));
}

/// The inputs the wired soldier node's Init reads ([`mercs2_engine::spawn::SoldierInputs::read`], what
/// `StreamingWorld::soldier_node` assembles at the HumanAnimationSystem complete) for gate A9's hero (the mid-mission
/// capture's `0x40005398`: template `0x800075E7`, model `0x39F47E08`, skeleton argument `0x1F235F18`;
/// `mercs2_anim/gate_data/a9/a9_soldier_init.tsv`), from vz.wad, against A9's rows, so A9 gates the wired Init:
/// - the `_HumanPhysics` words (`phys`) and the HumanAnimationSystem `+0x28`/`+0x2C`/`+0x30` (`rec28`), word for word;
/// - the skeleton: bone count (`skel`), the bone table's answers (`bone`), every reference rotation (`refq`);
/// - (a) no RuntimeInventory, what a first activation finds (`npc_actors/activation.md` §1.4a): the key `0x743B20` builds,
///   its rewrite `0x740C10` and record key `0x7408C0` equal `keyw … recycled_hit_bare`, the class the default;
/// - (b) a RuntimeInventory whose primary item's `Equipment` holds the capture's rifle words (the extended combat
///   component, A9's `keyw` cells 3 and 4): the key equals `keyw … recycled_miss`, the class the rifle's, and each of the
///   29 queries on the rewritten cells (`AnimSelector::query_cells`) equals the `look` row 0x743CD0 answered, and each
///   listed clip an A9 case bound has its `atype` row's asset kind (`soldier_clip`).
///
/// Negative controls: (a)'s key is not (b)'s; OC Soldier's `_HumanPhysics` words are not A9's hero's.
#[test]
fn the_wired_soldier_inputs_are_gate_a9s_hero_rows() {
    use mercs2_engine::anim::soldier::{LookupCache, HANDLE_TABLE};
    use mercs2_engine::combat::components::{Equipment, EquipmentType, RuntimeInventory};
    use mercs2_engine::spawn::{inventory_reads, SoldierInputs, SoldierSkeleton, SoldierTemplate};
    const CHRIS: u32 = 0x8000_75E7;
    const HERO: &str = "0x40005398";
    const SKELETON: &str = "0x1F235F18";
    let table = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../mercs2_anim/gate_data/a9/a9_soldier_init.tsv");
    let text = std::fs::read_to_string(&table).unwrap_or_else(|e| panic!("{}: {e}", table.display()));
    let rows: Vec<Vec<&str>> = text.lines().filter(|l| !l.starts_with('#') && !l.starts_with("kind\t")).map(|l| l.split('\t').collect()).collect();
    let of = |kind: &str, key: &str, case: &str| -> Vec<&Vec<&str>> { rows.iter().filter(|r| r[0] == kind && r[1] == key && r[2] == case).collect() };
    let hex = |s: &str| u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or_else(|e| panic!("{s:?}: {e}"));
    let keyw = |case: &str| -> ([u32; 7], [u32; 7], u32) {
        let r = of("keyw", HERO, case);
        assert_eq!(r.len(), 1, "keyw {case}");
        let parts: Vec<&str> = r[0][4].split(';').collect();
        let cells = |s: &str| -> [u32; 7] { s.split(',').map(hex).collect::<Vec<_>>().try_into().expect("seven cells") };
        (cells(parts[0]), cells(parts[1]), hex(parts[2]))
    };

    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().expect("UTF-8 path").to_string();
    let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let selector = templates.animation_lookup.as_ref().expect("load reads the AnimationLookup");
    let model = templates.models[&CHRIS];
    assert_eq!(model, 0x39F4_7E08, "Chris's model");
    let mut w = mercs2_engine::wad::open(&path).unwrap_or_else(|e| panic!("{e}"));
    let lods = mercs2_engine::wad::extract_model_lods(&mut w, model).unwrap_or_else(|e| panic!("{e}"));
    let hashes = mercs2_formats::render_node::skeleton_bones(&lods[0].container).unwrap_or_else(|e| panic!("{e}"));
    let bones = std::sync::Arc::new(mercs2_engine::anim::graph::BoneTable::of_skeleton(&hashes).unwrap_or_else(|e| panic!("{e}")));
    let (_, reference) = mercs2_engine::game_world::model_skeleton_reference(&lods[0].container).unwrap_or_else(|e| panic!("{e}"));
    let physics = templates.humans[&CHRIS];
    let template = SoldierTemplate { identity: templates.animation_sets.get(&CHRIS).copied(), physics: &physics, animation_system: templates.animation_systems[&CHRIS] };
    let skeleton = SoldierSkeleton { bones: &bones, reference: &reference };
    let q = [0.0, 0.0, 0.0, 1.0];
    let mut ecs = mercs2_core::World::new();

    // (a) no RuntimeInventory
    let bare = ecs.spawn(());
    let a = SoldierInputs::read(selector, 0x4000_5398, q, skeleton, template, inventory_reads(&ecs, bare), true);
    let words = |kind: &str| -> Vec<u32> {
        let m: std::collections::BTreeMap<u32, u32> = of(kind, HERO, "-").iter().map(|r| (hex(r[3]), hex(r[4]))).collect();
        m.into_values().collect()
    };
    assert_eq!(a.physics.map(f32::to_bits).to_vec(), words("phys"), "_HumanPhysics +0x20 +0x24 +0x28 +0x2C +0x40 +0x44 +0x54");
    assert_eq!(a.animation_system.map(f32::to_bits).to_vec(), words("rec28"), "HumanAnimationSystem +0x28 +0x2C +0x30");
    let skel: Vec<&str> = of("skel", SKELETON, "-")[0][4].split(',').collect();
    assert_eq!(a.bone_count, skel[2].parse::<usize>().unwrap(), "the bone count");
    let refq = of("refq", SKELETON, "-");
    assert_eq!(refq.len(), a.bone_count, "a refq row per bone");
    for r in refq {
        let b: usize = r[3].parse().unwrap();
        let want: Vec<u32> = r[4].split(',').map(hex).collect();
        assert_eq!(a.reference_rotations[b].map(f32::to_bits).to_vec(), want, "bone {b}'s reference rotation");
    }
    // the capture's table slot for slot (an empty slot holds hash 0), and its missing value
    let (slot_hashes, slot_values): (Vec<u32>, Vec<u32>) = of("bone", SKELETON, "-")[0][4]
        .split(',')
        .map(|p| {
            let (h, v) = p.split_once(':').expect("hash:value");
            (hex(h), hex(v))
        })
        .unzip();
    let captured = mercs2_engine::anim::graph::BoneTable::new(slot_hashes, slot_values, hex(skel[1])).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(*a.bones, captured, "the skeleton's bone table, slot for slot");
    let cache = LookupCache::of_lookup(selector).unwrap_or_else(|e| panic!("{e}"));
    let (built, rewritten, record) = keyw("recycled_hit_bare");
    assert_eq!((a.key, a.primary_class), (built, mercs2_formats::anim_select::EQUIPMENT_BARE), "(a) the built key and class");
    assert_eq!(cache.rewrite(a.key), rewritten, "(a) the rewrite");
    assert_eq!(LookupCache::record_key(&rewritten, HANDLE_TABLE), record, "(a) the record key");

    // (b) the rifle as the primary item
    let (built, rewritten, record) = keyw("recycled_miss");
    let rifle = ecs.spawn((Equipment { class: EquipmentType::Primary, equipment_class: built[3], equipment_name: built[4], local_hardpoint: 0, remote_hardpoint: 0 },));
    let hero = ecs.spawn((RuntimeInventory { equipped_primary: Some(rifle), ..RuntimeInventory::default() },));
    let b = SoldierInputs::read(selector, 0x4000_5398, q, skeleton, template, inventory_reads(&ecs, hero), true);
    assert_eq!((b.key, b.primary_class), (built, built[3]), "(b) the built key and class");
    assert_eq!(cache.rewrite(b.key), rewritten, "(b) the rewrite");
    assert_eq!(LookupCache::record_key(&rewritten, HANDLE_TABLE), record, "(b) the record key");
    let atype: HashMap<u32, u16> = rows.iter().filter(|r| r[0] == "atype").map(|r| (hex(r[3]), u16::from_str_radix(r[4], 16).unwrap())).collect();
    let mut clip_assets = HashMap::new();
    let mut clip_anims = HashMap::new();
    // A9's atype rows are the assets its cases bound (a9_soldier_init_emu.py: "each bound asset's type word"); a row's
    // clip no case drew has none
    let (mut compared, mut unbound) = (0usize, Vec::new());
    let looks = of("look", HERO, "recycled_miss");
    assert_eq!(looks.len(), 29, "the 29 lookups of a miss");
    for r in looks {
        let v: Vec<&str> = r[4].split(',').collect();
        let handle = hex(v[0]);
        let port = selector.query_cells(handle, &rewritten);
        assert_eq!(port.is_some(), v[6] == "1", "handle 0x{handle:08X}: a row");
        let Some(row) = port else { continue };
        let clips: Vec<u32> = v[10..].iter().map(|c| hex(c)).collect();
        assert_eq!(clips.len(), v[7].parse::<usize>().unwrap());
        assert_eq!((row.clips.clone(), row.min_time_scale.to_bits(), row.max_time_scale.to_bits()), (clips.clone(), hex(v[8]), hex(v[9])), "handle 0x{handle:08X}: the row");
        for clip in clips {
            let kind = mercs2_engine::game_world::soldier_clip(&mut w, &mut clip_assets, &mut clip_anims, clip).unwrap_or_else(|e| panic!("{e}")).map(|x| x.kind);
            match atype.get(&clip) {
                Some(&t) => {
                    assert_eq!(kind, Some(t), "clip 0x{clip:08X}: the asset kind");
                    compared += 1;
                }
                None => unbound.push((clip, kind)),
            }
        }
    }

    println!("[a9] {compared} bound clips' kinds equal; clips no A9 case drew (clip, the port's kind): {unbound:08X?}");
    assert_eq!(unbound, [(0xD687_7C4A, Some(2))], "the one clip of the 29 rows no A9 case drew: the second of handle 0x700D4DE0's two");
    // negative controls
    assert_ne!(a.key, b.key, "the bare key is not the rifle's");
    let s = SoldierInputs::read(
        selector,
        0x4000_5398,
        q,
        skeleton,
        SoldierTemplate { identity: None, physics: &templates.humans[&OC_SOLDIER], animation_system: templates.animation_systems[&OC_SOLDIER] },
        inventory_reads(&ecs, bare),
        true,
    );
    assert_ne!(s.physics.map(f32::to_bits).to_vec(), words("phys"), "OC Soldier's _HumanPhysics words are not the hero's");
}

/// The controller pass's reads of a streaming world for [`aim_bit_through_the_per_frame_pass`] and
/// [`a_walk_leaves_the_stationary_mode_through_the_per_frame_pass`] (as `mercs2_game`'s world does), with the player's key and
/// its on-foot move's writes when a test drives one.
struct PassReads<'a> {
    sw: &'a mut mercs2_engine::game_world::StreamingWorld,
    guids: &'a std::cell::RefCell<mercs2_core::GuidMap>,
    player: Option<(u32, mercs2_engine::spawn::PlayerMotion)>,
}

impl mercs2_engine::spawn::ControllerWorld for PassReads<'_> {
    fn orientation(&self, guid: u32) -> Option<[f32; 4]> {
        self.sw.get_transform_orientation(guid)
    }
    fn speeds(&self, guid: u32) -> Result<[f32; 3], String> {
        self.sw.human_speeds(guid)
    }
    fn thrown(&self, _: &mercs2_core::World, item: mercs2_core::Entity) -> Result<bool, String> {
        let key = self.guids.borrow().key_of(item).ok_or_else(|| format!("0x6899AA: the primary item {item:?} has no key"))?;
        Ok(self.sw.has_weapon_thrown(key))
    }
    fn soldier(&mut self, ecs: &mercs2_core::World, at: mercs2_engine::spawn::SoldierAt, rng: &mut mercs2_core::random::Lcg, rt: &mut u16) -> Result<mercs2_engine::anim::soldier::PooledNode, String> {
        self.sw.soldier_node(ecs, at, true, rng, rt)
    }
    fn release(&mut self, node: mercs2_engine::anim::soldier::PooledNode) -> Result<(), String> {
        self.sw.release_soldier_node(node)
    }
    fn player_motion(&self, guid: u32) -> Option<mercs2_engine::spawn::PlayerMotion> {
        self.player.filter(|(key, _)| *key == guid).map(|(_, m)| m)
    }
    fn skeleton(&mut self, guid: u32) -> Result<std::sync::Arc<mercs2_engine::spawn::CivSkeleton>, String> {
        self.sw.soldier_skeleton(guid)
    }
    fn pose_records(&self, guid: u32) -> Result<std::cell::RefMut<'_, Vec<mercs2_core::PoseRecord>>, String> {
        mercs2_engine::spawn::instance_pose_records(self.guids, guid)
    }
    fn clip_anim(&self, clip: u32) -> Option<std::sync::Arc<mercs2_formats::anim::AnimClip>> {
        self.sw.soldier_clip_anim(clip)
    }
    fn action_row(&self, key: &mercs2_formats::anim_select::ActionKey) -> Option<mercs2_formats::anim_select::ActionRow> {
        self.sw.action_row(key)
    }
    fn action_clip(&mut self, ecs: &mercs2_core::World, entity: mercs2_core::Entity, guid: u32, handle: u32, rng: &mut mercs2_core::random::Lcg) -> Result<Option<mercs2_engine::spawn::ActionClip>, String> {
        self.sw.action_clip(ecs, entity, guid, handle, rng)
    }
    fn asset_clip(&mut self, guid: u32, clip: u32) -> Result<Option<mercs2_engine::spawn::ActionClip>, String> {
        self.sw.asset_clip(guid, clip)
    }
    fn physics(&self, guid: u32) -> Result<mercs2_formats::human_physics::HumanPhysics, String> {
        self.sw.human_physics(guid)
    }
    fn is_player(&self, guid: u32) -> bool {
        self.player.is_some_and(|(key, _)| key == guid)
    }
    fn health(&self, _guid: u32) -> Option<f32> {
        None
    }
}

/// The aim bit through the real per-frame path: the hero a save load spawns (`mattias`, on foot, a player) gets its soldier
/// node at idx42 from the streaming world's Init (bare: no RuntimeInventory yet), then [`mercs2_engine::spawn::update_human_controllers`]
/// runs every frame (dt 1/30): the controller Update `0x689980`, which runs the node's Update `0x73CC40`. The hero then takes
/// its startup Carbine (`0x80007212`) as its primary item: the next Update rebuilds the node Upright (trigger 1, `0x6899DE`;
/// Init with the rifle's class) and releases the bare one; the new top track fades in over 0.2 s, and `0x689B0C` clears the
/// bit while it is under 1.0. With RTHuman `+0x3C` stance bits 2 (the player controller's aim, `0x426D90` kind 3) the aim
/// track `+0x11A8` fades in at 5/s and the bit `0x20` is set by `0x74054E` in the frame after its weight reaches exactly 1.0
/// (gate A12's `aim2` case: the seventh frame); with the stance dropped to 0 `0x740560` clears it in that frame. Dropping
/// stance 2 to 1 keeps it and 1 to 0 leaves it (gate A12's `aim2_to_1_to_0`). Negative control: stance 1 alone never sets it.
#[test]
fn aim_bit_through_the_per_frame_pass() {
    use std::{cell::RefCell, rc::Rc};
    const MATTIAS: u32 = 0x8000_0003;
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().expect("UTF-8 path").to_string();
    let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let data = mercs2_engine::game_world::load_streaming_world_data(&path, templates, &mercs2_engine::render::LoadProgress::new(8))
        .unwrap_or_else(|e| panic!("{e}"));
    let guids = Rc::new(RefCell::new(mercs2_core::GuidMap::new()));
    let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
    let (_, mut sw) = data.into_streaming_world(guids.clone(), Some(ecs.clone()), Rc::new(RefCell::new(0)), mercs2_engine::scene::WorldScope::new());
    sw.attach_links(Rc::new(RefCell::new(mercs2_core::RuntimePhysicalLinks::new())));
    let pos = [2305.8, -33.7, 1516.1];
    sw.step_headless(pos).unwrap_or_else(|e| panic!("{e}"));
    let hero = sw.spawn(MATTIAS, pos, 0.0, false, false).unwrap_or_else(|e| panic!("{e}")).expect("a key");
    let ops = sw.take_human_ops();
    // One game for the drain and every pass: idx42's setter record waits in its transition queue for the first pass.
    let mut game = mercs2_engine::havok::HavokGame::default();
    drain(&ecs, &mut game, ops, &mut |w, at, rng, rt| sw.soldier_node(w, at, true, rng, rt));
    let e = guids.borrow().entity_of(hero).expect("bound");
    give_palette(&ecs, e);
    assert!(holds_a_soldier_node(&ecs, e), "idx42 built the hero's LandMovement node");
    assert!(ecs.borrow().get::<&mercs2_engine::physics::hkp::character::HumanPhysicsActor>(e).is_ok(), "the hero's physics actor (0x17BF888)");
    assert_eq!(game.transition_queue.queue.count, 1, "idx42's setter (0x667F25) posted its record");

    let pass = |game: &mut mercs2_engine::havok::HavokGame, sw: &mut mercs2_engine::game_world::StreamingWorld, rng: &mut mercs2_core::random::Lcg, s: u16| {
        {
            let w = ecs.borrow();
            let mut rt = w.get::<&mut mercs2_core::RtHuman>(e).expect("idx42's RTHuman record");
            rt.flags_3c = (rt.flags_3c & 0xFFFC) | s;
        }
        let passes = mercs2_engine::spawn::update_human_controllers(&ecs.borrow(), &mut game.transition_queue, 1.0 / 30.0, rng, &mut PassReads { sw, guids: &guids, player: None })
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(passes.len(), 1);
        passes.into_iter().next().unwrap()
    };
    let run = |game: &mut mercs2_engine::havok::HavokGame, sw: &mut mercs2_engine::game_world::StreamingWorld, rng: &mut mercs2_core::random::Lcg, stances: &[u16]| -> Vec<bool> {
        let mut bits = Vec::new();
        for &s in stances {
            let p = pass(game, sw, rng, s);
            assert!(p.dispatched.is_empty() && p.released_wrappers.is_empty(), "no rebuild: {p:?}");
            bits.push(ecs.borrow().get::<&mercs2_core::RtHuman>(e).unwrap().flags_3c & 0x20 != 0);
        }
        bits
    };
    let mut rng = mercs2_core::random::Lcg::game();
    // The drain's EquipmentLink complete gave the hero its template's weapons, the first one its equipped primary: the first
    // Update rebuilds the bare node Upright for it (0x6899DE) and releases the bare one.
    let first = pass(&mut game, &mut sw, &mut rng, 0);
    assert_eq!(first.dispatched, [mercs2_engine::spawn::DEFAULT_STANCE], "the hero's own primary item rebuilds Upright (0x6899DE)");
    assert_eq!(first.released_wrappers.len(), 1, "the bare node goes back to the pool in the same Update");
    let settle = run(&mut game, &mut sw, &mut rng, &[0; 10]);
    assert!(settle.iter().all(|&b| !b), "not aiming: {settle:?}");
    let anim = mercs2_engine::subscriber_queue::TRANSITION_ANIM;
    assert_eq!((game.transition_queue.queue.count, game.transition_queue.taken[anim]), (0, 1), "the first pass delivered idx42's record (0x696D00)");
    // the startup Carbine becomes the primary item: the next Update rebuilds the node with the rifle's class
    let carbine = sw.spawn_unit(0x8000_7212, pos, [0.0, 0.0, 0.0, 1.0], 1).unwrap_or_else(|e| panic!("{e}")).expect("a key");
    let item = guids.borrow().entity_of(carbine).expect("the Carbine's entity");
    ecs.borrow().get::<&mut mercs2_engine::combat::components::RuntimeInventory>(e).expect("EquipmentLink's record").equipped_primary = Some(item);
    let p = pass(&mut game, &mut sw, &mut rng, 0);
    assert_eq!(p.dispatched, [mercs2_engine::spawn::DEFAULT_STANCE], "the primary item's arrival rebuilds Upright (0x6899DE)");
    assert_eq!(p.released_wrappers.len(), 1, "the bare node goes back to the pool in the same Update");
    {
        let w = ecs.borrow();
        let c = w.get::<&mercs2_engine::spawn::HumanAnimationControllerNEW>(e).unwrap();
        let Some(mercs2_engine::spawn::StanceNode::Soldier(n)) = &c.node else { panic!("the rebuilt soldier node") };
        assert_eq!(n.node.hand_fixup.b_e0, 0x24, "Init took the rifle's class (Hand Fixup byte 0x24)");
    }
    // the new top track fades in over 0.2 s: aiming during it, 0x689B0C clears the bit each frame the track is under 1.0
    let settle = run(&mut game, &mut sw, &mut rng, &[0; 10]);
    assert!(settle.iter().all(|&b| !b), "not aiming: {settle:?}");
    let aim = run(&mut game, &mut sw, &mut rng, &[2; 9]);
    assert_eq!(aim, [false, false, false, false, false, false, true, true, true], "stance 2: set in the seventh frame and kept");
    let drop = run(&mut game, &mut sw, &mut rng, &[0; 3]);
    assert_eq!(drop, [false, false, false], "stance 0: cleared in the frame it drops (0x740560)");
    let again = run(&mut game, &mut sw, &mut rng, &[2; 12]);
    assert!(again[again.len() - 1], "stance 2 again sets it");
    let to1 = run(&mut game, &mut sw, &mut rng, &[1; 4]);
    assert_eq!(to1, [true, true, true, true], "stance 2 to 1 keeps it (0x740560 clears, 0x740130 sets again)");
    // stance 1 to 0: the aim leave of state 1 is 0x7406F0, which does not touch the bit, and 0x740130 no longer sets it
    // (+0x15EC is 0): the bit stays, as the exe's bytes leave it (no other writer clears it in the node)
    let drop = run(&mut game, &mut sw, &mut rng, &[0; 2]);
    assert_eq!(drop, [true, true], "stance 1 to 0 leaves the bit set (0x7406F0)");
    let fresh = run(&mut game, &mut sw, &mut rng, &[2; 1]);
    assert_eq!(fresh, [true], "stance 2 from 0: 0x740750 / 0x7400B0, the bit was never cleared");
    let clear = run(&mut game, &mut sw, &mut rng, &[0; 1]);
    assert_eq!(clear, [false], "stance 2 to 0: 0x740560 clears it");
    let only1 = run(&mut game, &mut sw, &mut rng, &[1; 12]);
    assert!(only1.iter().all(|&b| !b), "negative control: stance 1 alone never sets it: {only1:?}");
}

/// A flat floor at `y` and no water: the ground the on-foot move stands on in
/// [`a_walk_leaves_the_stationary_mode_through_the_per_frame_pass`].
struct FlatFloor(f32);

impl mercs2_core::physics_query::PhysicsQuery for FlatFloor {
    fn raycast(&self, _: mercs2_core::glam::Vec3, _: mercs2_core::glam::Vec3, _: f32) -> Option<mercs2_core::physics_query::RayHit> {
        None
    }
    fn closest_point(&self, _: mercs2_core::glam::Vec3, _: f32) -> Option<mercs2_core::physics_query::ClosestPoint> {
        None
    }
    fn move_character(&self, pos: mercs2_core::glam::Vec3, delta: mercs2_core::glam::Vec3, _: f32, _: f32, _: f32) -> mercs2_core::glam::Vec3 {
        pos + mercs2_core::glam::Vec3::new(delta.x, 0.0, delta.z)
    }
}

impl mercs2_core::LocomotionQuery for FlatFloor {
    fn ground_height(&self, _: mercs2_core::glam::Vec3, _: f32, _: f32) -> Option<f32> {
        Some(self.0)
    }
    fn water_column(&self, _: f32, _: f32) -> Option<mercs2_core::WaterColumn> {
        None
    }
}

/// The player's motion reaches its soldier node through the per-frame pass: the hero a save load spawns (`mattias`) with its
/// soldier node built at idx42, driven by the port's on-foot move (mercs2_player's `PlayerController`, the move `0x428C70`,
/// on a flat floor, dt 1/30), then [`mercs2_engine::spawn::update_human_controllers`] with the move's proxy velocity and start
/// state `+0x184` ([`mercs2_engine::spawn::ControllerWorld::player_motion`]). The node's mode (`+0x30`): stationary (2) with
/// no move; a full walk input holds it stationary while the start ramp starts (`+0x184` = 1, `0x73D13E`: the first two
/// frames, though the second already moves faster than the node's threshold), then the moving mode (0, not aiming) from the
/// third; let go, the velocity decays and the node is stationary again. Controls: no input keeps it stationary; the same
/// walk with `+0x184` read as 0 moves in its second frame (so the hold is `0x73D13E`'s, not a one-frame lag); the same walk
/// with the motion not routed (the pass before this part: the actor's activation zeros) never leaves it.
#[test]
fn a_walk_leaves_the_stationary_mode_through_the_per_frame_pass() {
    use mercs2_core::glam::Vec3;
    use std::{cell::RefCell, rc::Rc};
    const MATTIAS: u32 = 0x8000_0003;
    const THRESHOLD_SQ: f32 = f32::from_bits(0x3C23_D70B);
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().expect("UTF-8 path").to_string();
    let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let data = mercs2_engine::game_world::load_streaming_world_data(&path, templates, &mercs2_engine::render::LoadProgress::new(8))
        .unwrap_or_else(|e| panic!("{e}"));
    let guids = Rc::new(RefCell::new(mercs2_core::GuidMap::new()));
    let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
    let (_, mut sw) = data.into_streaming_world(guids.clone(), Some(ecs.clone()), Rc::new(RefCell::new(0)), mercs2_engine::scene::WorldScope::new());
    sw.attach_links(Rc::new(RefCell::new(mercs2_core::RuntimePhysicalLinks::new())));
    let pos = [2305.8, -33.7, 1516.1];
    sw.step_headless(pos).unwrap_or_else(|e| panic!("{e}"));
    let hero = sw.spawn(MATTIAS, pos, 0.0, false, false).unwrap_or_else(|e| panic!("{e}")).expect("a key");
    let ops = sw.take_human_ops();
    let mut game = mercs2_engine::havok::HavokGame::default();
    drain(&ecs, &mut game, ops, &mut |w, at, rng, rt| sw.soldier_node(w, at, true, rng, rt));
    let e = guids.borrow().entity_of(hero).expect("bound");
    give_palette(&ecs, e);
    assert!(holds_a_soldier_node(&ecs, e), "idx42 built the hero's LandMovement node");

    // The port's on-foot move, on its own (no entity: it moves its own position over the floor).
    let mut player = mercs2_engine::player::PlayerController::new(Vec3::from_array(pos));
    player.activate(sw.human_physics(hero).unwrap_or_else(|e| panic!("{e}")));
    let floor = FlatFloor(pos[1]);
    let mut scratch = mercs2_core::World::new();
    let mut rng = mercs2_core::random::Lcg::game();
    // The drain's EquipmentLink complete gave the hero its template's weapons, the first one its equipped primary: the first
    // Update rebuilds the bare node Upright for it (0x6899DE) and releases the bare one; the frames below start from there.
    {
        let first = mercs2_engine::spawn::update_human_controllers(&ecs.borrow(), &mut game.transition_queue, 1.0 / 30.0, &mut rng, &mut PassReads { sw: &mut sw, guids: &guids, player: None })
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].dispatched, [mercs2_engine::spawn::DEFAULT_STANCE], "the hero's own primary item rebuilds Upright (0x6899DE)");
        assert_eq!(first[0].released_wrappers.len(), 1, "the bare node goes back to the pool in the same Update");
    }
    // One frame: the move with `walk`, then the pass with its motion routed (`routed`) or not, its start state replaced by
    // `start` when given; answers the node's mode, the start state the node read and the squared horizontal speed.
    let mut frame = |sw: &mut mercs2_engine::game_world::StreamingWorld, player: &mut mercs2_engine::player::PlayerController, walk: bool, routed: bool, start: Option<u32>| {
        let input = mercs2_engine::player::LocomotionInput { move_dir: if walk { Vec3::Z } else { Vec3::ZERO }, ..Default::default() };
        player.update(&mut scratch, input, &floor, 1.0 / 30.0);
        let motion = mercs2_engine::spawn::PlayerMotion { velocity: player.velocity.to_array(), start_state: start.unwrap_or(player.start_state()), heading: player.heading().to_array() };
        let reads_player = routed.then_some((hero, motion));
        let passes = mercs2_engine::spawn::update_human_controllers(&ecs.borrow(), &mut game.transition_queue, 1.0 / 30.0, &mut rng, &mut PassReads { sw, guids: &guids, player: reads_player })
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(passes.len(), 1);
        let p = &passes[0];
        assert!(p.dispatched.is_empty() && p.released_wrappers.is_empty(), "no rebuild: {p:?}");
        assert_eq!(p.unported.contains(&0x0042_44A0), !routed, "the proxy velocity is logged unported only when not routed: {:08X?}", p.unported);
        let w = ecs.borrow();
        let c = w.get::<&mercs2_engine::spawn::HumanAnimationControllerNEW>(e).unwrap();
        let Some(mercs2_engine::spawn::StanceNode::Soldier(n)) = &c.node else { panic!("the hero's soldier node") };
        let v = player.velocity;
        (n.node.mode, motion.start_state, v.x * v.x + v.z * v.z)
    };

    let idle: Vec<_> = (0..10).map(|_| frame(&mut sw, &mut player, false, true, None)).collect();
    assert!(idle.iter().all(|f| f.0 == 2 && f.1 == 0), "negative control: no input stays stationary: {idle:?}");
    let walk: Vec<_> = (0..12).map(|_| frame(&mut sw, &mut player, true, true, None)).collect();
    assert_eq!(walk[0].1, 1, "the start ramp starts (0x427DD0)");
    assert_eq!(walk[1].1, 1, "still starting at 0.067 s");
    assert!(walk[1].2 > THRESHOLD_SQ, "the second frame already moves past the node's threshold: {:?}", walk[1]);
    assert_eq!((walk[0].0, walk[1].0), (2, 2), "+0x184 = 1 holds the node stationary (0x73D13E)");
    assert!(walk[2..].iter().all(|f| f.1 == 2 && f.0 == 0), "moving: the node's moving mode from the third frame: {walk:?}");
    let stop: Vec<_> = (0..20).map(|_| frame(&mut sw, &mut player, false, true, None)).collect();
    assert_eq!(stop.last().map(|f| f.0), Some(2), "let go: stationary again: {stop:?}");
    assert_eq!(player.start_state(), 0, "the ramp is idle again after the 0.25 s stop hold");

    // Control for the hold: the same walk with +0x184 read as 0: the second frame, as fast as the held one above, is moving.
    let unheld: Vec<_> = (0..2).map(|_| frame(&mut sw, &mut player, true, true, Some(0))).collect();
    assert_eq!(player.start_state(), 1, "the move's own ramp is starting");
    assert!(unheld[1].2 > THRESHOLD_SQ, "past the threshold: {unheld:?}");
    assert_eq!(unheld[1].0, 0, "without +0x184 = 1 the node moves in the second frame: the hold is 0x73D13E's, not a lag: {unheld:?}");
    let stop: Vec<_> = (0..20).map(|_| frame(&mut sw, &mut player, false, true, None)).collect();
    assert_eq!(stop.last().map(|f| f.0), Some(2), "stationary again: {stop:?}");

    // Negative control: the same walk, the motion not routed (the actor's activation zeros): never leaves the stationary mode.
    let unrouted: Vec<_> = (0..12).map(|_| frame(&mut sw, &mut player, true, false, None)).collect();
    assert!(unrouted.iter().any(|f| f.2 > THRESHOLD_SQ), "the move itself moves: {unrouted:?}");
    assert!(unrouted.iter().all(|f| f.0 == 2), "unrouted: stationary throughout: {unrouted:?}");
}

/// What one frame of [`the_gun_fires_through_the_per_frame_pass`] left: the trigger held (`+0x26 & 0x10`), the RTHuman aim bit
/// (`+0x3C & 0x20`) the fire tick read, the rounds the spawn was asked for, and the gun's (delay bits, clip, flags, state & 0x3F,
/// rounds this hold).
/// The projectile pass's state after a run: the rounds in the table, the launched rows, the pool counters, the farthest flight.
#[derive(Debug)]
struct FlightSummary {
    rows: usize,
    launched: usize,
    pooled: i32,
    unpooled: i32,
    travelled: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct FireFrame {
    trigger: bool,
    aim_bit: bool,
    rounds: u32,
    gun: (u32, u16, u8, u8, u8),
}

/// The player's gun through the real per-frame pieces, the hero and its Carbine as [`aim_bit_through_the_per_frame_pass`] makes
/// them (save-load hero `mattias`, the startup Carbine `0x80007212` as its primary item, the RuntimeWeapon / RuntimeWeaponProjectile
/// rows its listeners' completes built, owner the hero, player `0x40000014`): each frame (dt 1/30) the on-foot mapper
/// ([`mercs2_engine::onfoot::OnFootMapper`] with [`mercs2_engine::onfoot::EcsMapperWeapons`] over the engine's fire host), its
/// stance post written as `0x426D90` kind 3 does, the controller Update `0x689980` (LandMovement, the aim bit), then the
/// weapon driver's fire pass ([`mercs2_engine::combat::firing::fire_pass`]). The aim point `player+0x124` is 50 m along the
/// muzzle's forward (the hardpoint lookup through FindTransforms on the Carbine's model instance), handed to the gun by the
/// mapper (`0x51FE70`). PrimaryAttack is pressed on frame 0 and held:
/// - the press frame posts stance 2 and presses no trigger (`0x69D94B`); the second held frame presses it;
/// - no round is asked for before the aim bit is set (`0x51ADA2`), then the gun's records frame by frame equal G3's Carbine rows
///   (dt 1/30, RTHuman `+0x3C` 0x22, aim in the cone, hold; `gate_data/weapons/g3_fire_schedule.tsv`, the exe's bytes) from the
///   first round on: the delay's bits, the clip, `+0x26`, `+0x32 & 0x3F` (the capture's stale bit 6 aside) and the hold count.
///
/// Negatives: a one-frame tap asks for no round; the stance held at 0 asks for none; a mapper pressing the trigger on the press
/// frame differs from the bytes.
#[test]
fn the_gun_fires_through_the_per_frame_pass() {
    use mercs2_engine::combat::components::{RuntimeInventory, RuntimeWeapon, RuntimeWeaponProjectile, WeaponFrame};
    use mercs2_engine::combat::firing;
    use mercs2_engine::onfoot::{EcsMapperWeapons, OnFootContext, OnFootMapper, ON_FOOT_MASK};
    use std::{cell::RefCell, rc::Rc};
    const MATTIAS: u32 = 0x8000_0003;
    const CARBINE: u32 = 0x8000_7212;
    const PLAYER: u32 = 0x4000_0014;
    const DT: f32 = 1.0 / 30.0;
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().expect("UTF-8 path").to_string();
    let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let weapon_templates = assets.load_weapon_templates().unwrap_or_else(|e| panic!("{e}"));

    // One world per run: `press_frame_trigger` is the negative mapper (TriggerPress on the press frame), `hold` the frames
    // PrimaryAttack is held from frame 0, `stance0` the stance forced to 0 after the mapper.
    let mut run = |hold: usize, stance0: bool, press_frame_trigger: bool, frames: usize| -> Vec<FireFrame> {
        let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
        let data = mercs2_engine::game_world::load_streaming_world_data(&path, templates, &mercs2_engine::render::LoadProgress::new(8))
            .unwrap_or_else(|e| panic!("{e}"));
        let guids = Rc::new(RefCell::new(mercs2_core::GuidMap::new()));
        let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
        let (_, mut sw) = data.into_streaming_world(guids.clone(), Some(ecs.clone()), Rc::new(RefCell::new(0)), mercs2_engine::scene::WorldScope::new());
        sw.attach_links(Rc::new(RefCell::new(mercs2_core::RuntimePhysicalLinks::new())));
        let pos = [2305.8, -33.7, 1516.1];
        sw.step_headless(pos).unwrap_or_else(|e| panic!("{e}"));
        let hero = sw.spawn(MATTIAS, pos, 0.0, false, false).unwrap_or_else(|e| panic!("{e}")).expect("a key");
        let ops = sw.take_human_ops();
        let mut game = mercs2_engine::havok::HavokGame::default();
        drain(&ecs, &mut game, ops, &mut |w, at, rng, rt| sw.soldier_node(w, at, true, rng, rt));
        let e = guids.borrow().entity_of(hero).expect("bound");
        give_palette(&ecs, e);
        let carbine = sw.spawn_unit(CARBINE, pos, [0.0, 0.0, 0.0, 1.0], 1).unwrap_or_else(|e| panic!("{e}")).expect("a key");
        let item = guids.borrow().entity_of(carbine).expect("the Carbine's entity");
        {
            let w = ecs.borrow();
            w.get::<&mut RuntimeInventory>(e).expect("EquipmentLink's record").equipped_primary = Some(item);
            let mut rw = w.get::<&mut RuntimeWeapon>(item).expect("the Carbine's RuntimeWeapon (its listener's complete)");
            (rw.owner, rw.player) = (hero, PLAYER);
            assert!(w.get::<&RuntimeWeaponProjectile>(item).is_ok(), "the Carbine's RWP (the WPB complete)");
        }
        let sw = RefCell::new(sw);
        let mut rng = mercs2_core::random::Lcg::game();
        let mut controllers = |rng: &mut mercs2_core::random::Lcg| {
            let mut s = sw.borrow_mut();
            mercs2_engine::spawn::update_human_controllers(&ecs.borrow(), &mut game.transition_queue, DT, rng, &mut PassReads { sw: &mut s, guids: &guids, player: None }).unwrap_or_else(|e| panic!("{e}"));
        };
        // the rebuild with the rifle's class, then its top track's fade
        for _ in 0..12 {
            controllers(&mut rng);
        }
        let reported = RefCell::new(std::collections::BTreeSet::new());
        // No key is drawn here: the muzzle gate stays closed, as the stand-in byte had it.
        let drawn = std::collections::BTreeSet::new();
        let (mut events, mut camera, mut fx) = (Vec::new(), Vec::new(), Vec::new());
        let host_of = |events: &mut Vec<[u32; 4]>, camera: &mut Vec<[u32; 9]>, fx: &mut Vec<mercs2_engine::round_host::FireSpawn>, reported: &RefCell<std::collections::BTreeSet<u32>>, f: &mut dyn FnMut(&mut mercs2_engine::round_host::EngineFireHost<'_>)| {
            let (actors, infinite, linked) = mercs2_engine::round_host::fire_snapshots(&ecs.borrow(), &guids.borrow());
            let mut h = mercs2_engine::round_host::EngineFireHost {
                guids: &guids,
                stream: Some(&sw),
                templates: Some(&weapon_templates),
                actors: &actors,
                infinite: &infinite,
                linked: &linked,
                players: 1,
                events,
                camera,
                fx,
                reported,
                drawn: &drawn,
                eye: None,
            };
            f(&mut h);
        };
        // the aim point: 50 m along the muzzle's forward
        let mut muzzle = WeaponFrame { pos: [0.0; 3], stamp: 0, quat: [0.0; 4] };
        let rwp = *ecs.borrow().get::<&RuntimeWeaponProjectile>(item).unwrap();
        host_of(&mut events, &mut camera, &mut fx, &reported, &mut |h| firing::muzzle_frame(&rwp, carbine, 0, &mut muzzle, h).unwrap_or_else(|e| panic!("{e}")));
        let f = mercs2_engine::combat::projectile::forward(muzzle.quat);
        let aim_point: [f32; 3] = std::array::from_fn(|k| muzzle.pos[k] + 50.0 * f[k]);

        let player = mercs2_engine::player::PlayerController::new(mercs2_core::glam::Vec3::ZERO);
        let mut mapper = OnFootMapper::default();
        let mut held = 0u32;
        let mut out = Vec::new();
        for fr in 0..frames {
            let mut keys = [false; 25];
            keys[4] = fr < hold;
            let rec = mercs2_engine::vehicle::controls::InputRecord::new([0; mercs2_engine::vehicle::controls::PAD_LEN], keys, [0.0, 0.0], 0.18, ON_FOOT_MASK, held);
            held = rec.held;
            let (stance, state_record, inventory) = {
                let w = ecs.borrow();
                let bits = w.get::<&mercs2_core::RtHuman>(e).unwrap().flags_3c & 3;
                let hsm = w.get::<&mercs2_engine::player::state_table::HsmRecords>(e).expect("idx42's HsmRecords");
                let a = hsm.current_action().expect("a current state record");
                let inv = w.get::<&RuntimeInventory>(e).unwrap();
                let g = guids.borrow();
                let k = |x: Option<mercs2_core::Entity>| x.map_or(0, |x| g.key_of(x).unwrap());
                (
                    mercs2_engine::player::Stance::of_bits(bits).unwrap(),
                    (a.byte(0x1D).unwrap(), a.byte(0x1E).unwrap()),
                    [k(inv.equipped_primary), k(inv.equipped_secondary), k(inv.weapon_in_use)],
                )
            };
            let ctx = OnFootContext {
                player: &player,
                stance: Some(stance),
                look: mercs2_core::glam::Vec3::Z,
                aim_mode: false,
                time_for_aim_state: 2.0,
                character: hero,
                inventory: Some(inventory),
                state_record: Some(state_record),
                grappling: false,
                player_1a4_1a8: false,
                local: true,
                remote: false,
                in_game: true,
                aim_point, reticle_direction: mercs2_core::glam::Vec3::Z, moving: false, player_entry: false,
                posture: 0,
            };
            let mut posted = None;
            host_of(&mut events, &mut camera, &mut fx, &reported, &mut |h| {
                let w = ecs.borrow();
                let mut weapons = EcsMapperWeapons { world: &w, guids: &guids, host: h, reported: &mut std::collections::BTreeSet::new() };
                posted = Some(mapper.map(&rec, ctx, DT, &mut weapons).unwrap_or_else(|e| panic!("frame {fr}: {e}")).locomotion.stance);
                if press_frame_trigger && fr == 0 {
                    use mercs2_engine::onfoot::MapperWeapons;
                    let (mut rw, mut rwp) = weapons.rows(carbine).unwrap().unwrap();
                    let mut inv = weapons.inventory(hero).unwrap();
                    let records = firing::FireRecords { weapon: &mut rw, rwp: rwp.as_mut(), inventory: inv.as_mut(), rt_human: None };
                    assert!(firing::trigger_press(records, carbine, false, weapons.host()).unwrap());
                    weapons.store(carbine, &rw, rwp.as_ref(), inv.as_ref()).unwrap();
                }
            });
            // `0x426D90` kind 3: the posted stance into RTHuman +0x3C bits 0-1
            {
                let w = ecs.borrow();
                let mut rt = w.get::<&mut mercs2_core::RtHuman>(e).unwrap();
                if let Some(Some(s)) = posted {
                    rt.flags_3c = (rt.flags_3c & 0xFFFC) | s.bits();
                }
                if stance0 {
                    rt.flags_3c &= 0xFFFC;
                }
            }
            controllers(&mut rng);
            let aim_bit = ecs.borrow().get::<&mercs2_core::RtHuman>(e).unwrap().flags_3c & 0x20 != 0;
            let mut rounds = 0u32;
            host_of(&mut events, &mut camera, &mut fx, &reported, &mut |h| {
                let g = guids.clone();
                let entity_of = move |k: u32| g.borrow().entity_of(k);
                let g2 = guids.clone();
                let key_of = move |x: mercs2_core::Entity| g2.borrow().key_of(x);
                let mut pass = firing::FirePass { weapons: &[(item, carbine)], entity_of: &entity_of, key_of: &key_of, host: h, rng: &mut rng };
                let mut spawn = |_: &mut mercs2_core::World, _: u32, _: &WeaponFrame, _: &mut mercs2_engine::combat::round_spawn::RoundParams, _: &mut mercs2_core::random::Lcg| {
                    rounds += 1;
                    Ok(0)
                };
                let mut ticked = Vec::new();
                firing::fire_pass(&mut ecs.borrow_mut(), DT, &mut pass, &mut spawn, &mut ticked).unwrap_or_else(|e| panic!("frame {fr}: {e}"));
                assert_eq!(ticked.iter().filter_map(|t| t.unported).count(), 0, "frame {fr}: the hero's gun reaches no unported hand-off");
            });
            let rw = *ecs.borrow().get::<&RuntimeWeapon>(item).unwrap();
            let rwp = *ecs.borrow().get::<&RuntimeWeaponProjectile>(item).unwrap();
            out.push(FireFrame { trigger: rw.flags & 0x10 != 0, aim_bit, rounds, gun: (rw.fire_delay.to_bits(), rw.clip, rw.flags, rw.state & 0x3F, rwp.rounds_this_hold) });
        }
        out
    };

    // G3's Carbine rows at dt 1/30, stance bits 0x22, aim in the cone, hold
    let g3: Vec<(u32, u16, u8, u8, u8)> = include_str!("../../mercs2_combat/gate_data/weapons/g3_fire_schedule.tsv")
        .lines()
        .map(|l| l.split('\t').collect::<Vec<_>>())
        .filter(|c| c[0] == "f" && c[1..6] == ["Carbine", "0x3D088889", "0x22", "in", "hold"])
        .map(|c| {
            let h = |s: &str| u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap();
            (h(c[8]), c[9].parse().unwrap(), h(c[11]) as u8, (h(c[12]) & 0x3F) as u8, c[14].parse().unwrap())
        })
        .collect();
    assert_eq!(g3.len(), 104, "G3's Carbine 1/30 hold group");

    let hold = run(40, false, false, 40);
    assert!(!hold[0].trigger, "no trigger on the press frame (0x69D94B): {:?}", hold[0]);
    assert!(hold[1].trigger, "the trigger goes down on the second held frame (0x69D95B): {:?}", hold[1]);
    for (fr, f) in hold.iter().enumerate() {
        assert!(f.rounds == 0 || f.aim_bit, "frame {fr}: a round before the aim bit 0x20 (0x51ADA2): {f:?}");
    }
    let first = hold.iter().position(|f| f.rounds > 0).expect("the held gun fires");
    let n = hold.len() - first;
    let got: Vec<_> = hold[first..].iter().map(|f| f.gun).collect();
    assert_eq!(got, g3[..n].to_vec(), "from the first round (frame {first}) the gun's records equal G3's Carbine rows");
    // the Carbine shoots one bullet a round: the spawns asked for are the hold count G3 reaches
    assert_eq!(hold.iter().map(|f| f.rounds).sum::<u32>(), u32::from(g3[n - 1].4), "the rounds asked for");
    println!("[fire] first round on frame {first} (the aim bit from frame {}); {n} frames equal G3's Carbine rows", hold.iter().position(|f| f.aim_bit).unwrap());

    // negatives
    let tap = run(1, false, false, 30);
    assert!(tap.iter().all(|f| f.rounds == 0 && !f.trigger), "a one-frame tap fires nothing: {tap:?}");
    let still = run(40, true, false, 30);
    assert!(still.iter().all(|f| f.rounds == 0), "stance 0 held: no aim bit, no round");
    let early = run(40, false, true, 40);
    assert!(early[0].trigger, "the negative mapper presses on the press frame");
    assert_ne!(early.iter().map(|f| f.trigger).collect::<Vec<_>>(), hold.iter().map(|f| f.trigger).collect::<Vec<_>>(), "pressing on the press frame differs from the bytes");
}

/// The player's gun through the shipped per-frame path, as `mercs2_game`'s world drives it: the on-foot mapper through
/// [`mercs2_engine::gameplay::GameplaySystems::with_fire_host`], the stance post, the controller Update, then
/// [`mercs2_engine::runtime::GameRuntime::tick`], whose weapon pass runs the fire ticks over every RuntimeWeapon row and the
/// rounds through the engine's round host, and the posts drained by
/// [`mercs2_engine::gameplay::GameplaySystems::take_fire_posts`]. One GuidMap, one ECS world, one RuntimePhysicalLink relation
/// and one game random state are shared by the streaming world, the runtime and the controllers; the streaming world is the
/// runtime's fire reads; the hero and its Carbine are [`the_gun_fires_through_the_per_frame_pass`]'s (player `0x40000014` the
/// roster's one joined local player, its character the hero). PrimaryAttack is held from frame 0:
/// - no RefCell is borrowed twice (the fire host's hardpoint lookups and the round host's GuidMap borrows inside the tick);
/// - from the first round the gun's records frame by frame equal G3's Carbine rows (as the per-frame-pieces test), the clip
///   falls by the hold count;
/// - the drained posts are the mapper's TriggerPress `{weapon, 0x3A0AB2EF, 0, owner}` once. No `0x2C49ADC9` / camera shot:
///   the round spawn's worker `0x00531986` makes no round in the engine (reported), and `FUN_0051E550` posts them only after a
///   round with a key (`0x0051EA0E`..).
///
/// Negative: the stance held at 0 asks for no round and the clip stays full. An empty gun (clip and reserve 0) held in the
/// same way asks for no round and drains exactly the dry fire `{carbine, 0x12EBCA98, 0, 0}` (`firing::dry_fire`).
#[test]
fn the_gun_fires_through_the_runtime_tick() {
    use mercs2_engine::combat::components::{RuntimeInventory, RuntimeWeapon, RuntimeWeaponProjectile, WeaponFrame};
    use mercs2_engine::combat::firing;
    use mercs2_engine::onfoot::{EcsMapperWeapons, OnFootContext, OnFootMapper, ON_FOOT_MASK};
    use std::{cell::RefCell, rc::Rc};
    const MATTIAS: u32 = 0x8000_0003;
    const CARBINE: u32 = 0x8000_7212;
    /// The Carbine's AmmoTemplate (the rounds' template, `rwp.ammo_template`: the fired event's third word).
    const ROUND_TEMPLATE: u32 = 0x8000_AF92;
    const PLAYER: u32 = 0x4000_0014;
    const DT: f32 = 1.0 / 30.0;
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().expect("UTF-8 path").to_string();
    let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));

    // (the gun's records each frame, the clip at the start, the weapon events drained, the camera posts drained, the
    // Carbine's and the hero's keys)
    type RunOut = (Vec<FireFrame>, u16, Vec<[u32; 4]>, usize, (u32, u32), FlightSummary);
    // `release_after`: the trigger is held for the frames before it and released from it on
    let mut run = |stance0: bool, frames: usize, empty: bool, release_after: usize| -> RunOut {
        let weapon_templates = assets.load_weapon_templates().unwrap_or_else(|e| panic!("{e}"));
        let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
        let data = mercs2_engine::game_world::load_streaming_world_data(&path, templates, &mercs2_engine::render::LoadProgress::new(8))
            .unwrap_or_else(|e| panic!("{e}"));
        let guids = Rc::new(RefCell::new(mercs2_core::GuidMap::new()));
        let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
        let links = Rc::new(RefCell::new(mercs2_core::RuntimePhysicalLinks::new()));
        let (_, mut sw) = data.into_streaming_world(guids.clone(), Some(ecs.clone()), Rc::new(RefCell::new(0)), mercs2_engine::scene::WorldScope::new());
        sw.attach_links(links.clone());
        let pos = [2305.8, -33.7, 1516.1];
        sw.step_headless(pos).unwrap_or_else(|e| panic!("{e}"));
        let hero = sw.spawn(MATTIAS, pos, 0.0, false, false).unwrap_or_else(|e| panic!("{e}")).expect("a key");
        let ops = sw.take_human_ops();
        let mut game = mercs2_engine::havok::HavokGame::default();
        drain(&ecs, &mut game, ops, &mut |w, at, rng, rt| sw.soldier_node(w, at, true, rng, rt));
        let e = guids.borrow().entity_of(hero).expect("bound");
        give_palette(&ecs, e);
        let carbine = sw.spawn_unit(CARBINE, pos, [0.0, 0.0, 0.0, 1.0], 1).unwrap_or_else(|e| panic!("{e}")).expect("a key");
        let item = guids.borrow().entity_of(carbine).expect("the Carbine's entity");
        {
            let w = ecs.borrow();
            w.get::<&mut RuntimeInventory>(e).expect("EquipmentLink's record").equipped_primary = Some(item);
            let mut rw = w.get::<&mut RuntimeWeapon>(item).expect("the Carbine's RuntimeWeapon (its listener's complete)");
            (rw.owner, rw.player) = (hero, PLAYER);
            assert!(w.get::<&RuntimeWeaponProjectile>(item).is_ok(), "the Carbine's RWP (the WPB complete)");
        }
        let audio = Rc::new(RefCell::new(mercs2_engine::audio::AudioEngine::default()));
        let mut rt = mercs2_engine::runtime::GameRuntime::new(
            audio,
            Rc::new(RefCell::new(mercs2_engine::ai::AiWorld::new())),
            Rc::new(RefCell::new(mercs2_engine::population::PopulationWorld::new())),
            guids.clone(),
        );
        // the stream's Havok deltas so far, as the world applies them each frame
        rt.apply_havok_ops(sw.take_havok_ops()).unwrap_or_else(|e| panic!("{e}"));
        let sw = Rc::new(RefCell::new(sw));
        let rng = Rc::new(RefCell::new(mercs2_core::random::Lcg::game()));
        rt.gameplay.set_weapon_templates(weapon_templates);
        rt.gameplay.set_fire_reads(Some(sw.clone()), rng.clone());
        rt.gameplay.attach_stream(sw.clone());
        let mut player_world = mercs2_engine::player::PlayerWorld::new();
        player_world.roster = mercs2_engine::player::PlayerRoster::single_player(u64::from(PLAYER));
        player_world.roster.by_guid_mut(u64::from(PLAYER)).expect("the joined player").character = u64::from(hero);
        let mut controllers = || {
            let mut s = sw.borrow_mut();
            mercs2_engine::spawn::update_human_controllers(&ecs.borrow(), &mut game.transition_queue, DT, &mut rng.borrow_mut(), &mut PassReads { sw: &mut s, guids: &guids, player: None }).unwrap_or_else(|e| panic!("{e}"));
        };
        // the rebuild with the rifle's class, then its top track's fade
        for _ in 0..12 {
            controllers();
        }
        if empty {
            let w = ecs.borrow();
            let mut rw = w.get::<&mut RuntimeWeapon>(item).expect("the Carbine's RuntimeWeapon");
            (rw.clip, rw.reserve) = (0, 0);
        }
        let clip0 = ecs.borrow().get::<&RuntimeWeapon>(item).unwrap().clip;
        // the aim point: 50 m along the muzzle's forward, through the runtime's fire host
        let mut muzzle = WeaponFrame { pos: [0.0; 3], stamp: 0, quat: [0.0; 4] };
        let rwp = *ecs.borrow().get::<&RuntimeWeaponProjectile>(item).unwrap();
        rt.gameplay.with_fire_host(&ecs.borrow(), 1, |h| firing::muzzle_frame(&rwp, carbine, 0, &mut muzzle, h)).unwrap_or_else(|e| panic!("{e}"));
        let f = mercs2_engine::combat::projectile::forward(muzzle.quat);
        let aim_point: [f32; 3] = std::array::from_fn(|k| muzzle.pos[k] + 50.0 * f[k]);
        // The Players record's reticle block (`+0x124` aim, `+0x130` origin) the round's aim converge reads: the tool camera
        // casts no reticle ray, so the test sets the block as the reticle update would (the ray's end, the muzzle).
        {
            let p = player_world.roster.by_guid_mut(u64::from(PLAYER)).expect("the joined player");
            (p.reticle.aim, p.reticle.origin) = (aim_point, muzzle.pos);
        }
        let (early_events, early_camera) = rt.gameplay.take_fire_posts();
        assert!(early_events.is_empty() && early_camera.is_empty(), "the muzzle lookup posts nothing");

        let player = mercs2_engine::player::PlayerController::new(mercs2_core::glam::Vec3::ZERO);
        let mut mapper = OnFootMapper::default();
        let mut reported = std::collections::BTreeSet::new();
        let mut held = 0u32;
        let (mut out, mut posts, mut camera_posts) = (Vec::new(), Vec::new(), 0usize);
        for fr in 0..frames {
            let mut keys = [false; 25];
            keys[4] = fr < release_after;
            let rec = mercs2_engine::vehicle::controls::InputRecord::new([0; mercs2_engine::vehicle::controls::PAD_LEN], keys, [0.0, 0.0], 0.18, ON_FOOT_MASK, held);
            held = rec.held;
            let (stance, state_record, inventory) = {
                let w = ecs.borrow();
                let bits = w.get::<&mercs2_core::RtHuman>(e).unwrap().flags_3c & 3;
                let hsm = w.get::<&mercs2_engine::player::state_table::HsmRecords>(e).expect("idx42's HsmRecords");
                let a = hsm.current_action().expect("a current state record");
                let inv = w.get::<&RuntimeInventory>(e).unwrap();
                let g = guids.borrow();
                let k = |x: Option<mercs2_core::Entity>| x.map_or(0, |x| g.key_of(x).unwrap());
                (
                    mercs2_engine::player::Stance::of_bits(bits).unwrap(),
                    (a.byte(0x1D).unwrap(), a.byte(0x1E).unwrap()),
                    [k(inv.equipped_primary), k(inv.equipped_secondary), k(inv.weapon_in_use)],
                )
            };
            let ctx = OnFootContext {
                player: &player,
                stance: Some(stance),
                look: mercs2_core::glam::Vec3::Z,
                aim_mode: false,
                time_for_aim_state: 2.0,
                character: hero,
                inventory: Some(inventory),
                state_record: Some(state_record),
                grappling: false,
                player_1a4_1a8: false,
                local: true,
                remote: false,
                in_game: true,
                aim_point, reticle_direction: mercs2_core::glam::Vec3::Z, moving: false, player_entry: false,
                posture: 0,
            };
            // the mapper through the runtime's fire host, as world.rs calls it
            let players = player_world.roster.iter().filter(|p| p.viewport != -1).count() as u32;
            let posted = {
                let w = ecs.borrow();
                rt.gameplay
                    .with_fire_host(&w, players, |host| {
                        let mut weapons = EcsMapperWeapons { world: &w, guids: &guids, host, reported: &mut reported };
                        mapper.map(&rec, ctx, DT, &mut weapons)
                    })
                    .unwrap_or_else(|e| panic!("frame {fr}: {e}"))
                    .locomotion
                    .stance
            };
            // `0x426D90` kind 3: the posted stance into RTHuman +0x3C bits 0-1
            {
                let w = ecs.borrow();
                let mut rth = w.get::<&mut mercs2_core::RtHuman>(e).unwrap();
                if let Some(s) = posted {
                    rth.flags_3c = (rth.flags_3c & 0xFFFC) | s.bits();
                }
                if stance0 {
                    rth.flags_3c &= 0xFFFC;
                }
            }
            controllers();
            let aim_bit = ecs.borrow().get::<&mercs2_core::RtHuman>(e).unwrap().flags_3c & 0x20 != 0;
            let clip_before = ecs.borrow().get::<&RuntimeWeapon>(item).unwrap().clip;
            // the runtime tick as world.rs runs it: the frame's viewers, links and PhysicsActor rows
            {
                let viewers = sw.borrow().hibernation_viewers();
                let actors = mercs2_engine::runtime::AwakeActorRows(guids.clone());
                let mut frame = rt.frame(viewers, &links);
                frame.actors = &actors;
                rt.tick(&mut ecs.borrow_mut(), &mut player_world, &frame, DT, &mut |_: mercs2_engine::runtime::FrameSlot, _: &mut mercs2_engine::runtime::AfterOwners<'_>| Ok(()));
            }
            let (events, camera) = rt.gameplay.take_fire_posts();
            posts.extend(events);
            camera_posts += camera.len();
            let rw = *ecs.borrow().get::<&RuntimeWeapon>(item).unwrap();
            let rwp = *ecs.borrow().get::<&RuntimeWeaponProjectile>(item).unwrap();
            let rounds = u32::from(clip_before.wrapping_sub(rw.clip));
            out.push(FireFrame { trigger: rw.flags & 0x10 != 0, aim_bit, rounds, gun: (rw.fire_delay.to_bits(), rw.clip, rw.flags, rw.state & 0x3F, rwp.rounds_this_hold) });
        }
        let flight = {
            let w = ecs.borrow();
            let f = rt.gameplay.flight();
            let travelled = w.query::<&mercs2_engine::combat::RuntimeProjectile>().iter().map(|r| r.travelled).fold(0.0f32, f32::max);
            let launched = w.query::<&mercs2_engine::combat::RuntimeProjectile>().iter().filter(|r| r.flags & mercs2_engine::combat::components::PF_LAUNCHED != 0).count();
            FlightSummary { rows: f.table.len(), launched, pooled: f.spawn.pooled, unpooled: f.spawn.unpooled, travelled }
        };
        (out, clip0, posts, camera_posts, (carbine, hero), flight)
    };

    let g3: Vec<(u32, u16, u8, u8, u8)> = include_str!("../../mercs2_combat/gate_data/weapons/g3_fire_schedule.tsv")
        .lines()
        .map(|l| l.split('\t').collect::<Vec<_>>())
        .filter(|c| c[0] == "f" && c[1..6] == ["Carbine", "0x3D088889", "0x22", "in", "hold"])
        .map(|c| {
            let h = |s: &str| u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap();
            (h(c[8]), c[9].parse().unwrap(), h(c[11]) as u8, (h(c[12]) & 0x3F) as u8, c[14].parse().unwrap())
        })
        .collect();
    assert_eq!(g3.len(), 104, "G3's Carbine 1/30 hold group");

    let (hold_all, clip0, posts, camera_posts, keys, flight) = run(false, 40, false, usize::MAX);
    let hold = &hold_all[..];
    println!("[fire] flight after 40 frames: {flight:?}");
    assert!(!hold[0].trigger && hold[1].trigger, "the trigger goes down on the second held frame: {:?}", &hold[..2]);
    for (fr, f) in hold.iter().enumerate() {
        assert!(f.rounds == 0 || f.aim_bit, "frame {fr}: a round before the aim bit 0x20 (0x51ADA2): {f:?}");
    }
    let first = hold.iter().position(|f| f.rounds > 0).expect("the held gun fires through the runtime tick");
    let n = hold.len() - first;
    let got: Vec<_> = hold[first..].iter().map(|f| f.gun).collect();
    assert_eq!(got, g3[..n].to_vec(), "from the first round (frame {first}) the gun's records equal G3's Carbine rows");
    let asked = hold.iter().map(|f| f.rounds).sum::<u32>();
    assert_eq!(asked, u32::from(g3[n - 1].4), "the rounds asked for are G3's hold count");
    assert_eq!(u32::from(clip0) - u32::from(hold[hold.len() - 1].gun.1), asked, "the clip falls by the rounds asked for");
    let (carbine, hero) = keys;
    // The press, then one fired event per frame that asked for rounds (`FUN_0051E550` posts after a round with a key), each
    // with the AmmoTemplate, and one camera shot per such frame (the player's).
    let fired_frames = hold.iter().filter(|f| f.rounds > 0).count();
    assert_eq!(posts[0], [carbine, firing::EVENT_TRIGGER_PRESSED, 0, hero], "the mapper's TriggerPress is the first post drained");
    assert_eq!(posts.len(), 1 + fired_frames, "one fired event per frame that fired");
    assert!(posts[1..].iter().all(|p| *p == [carbine, firing::EVENT_FIRED, ROUND_TEMPLATE, hero]), "the fired events: {posts:08X?}");
    assert_eq!(camera_posts, fired_frames, "the player's shot: one camera message per fired frame");
    // the rounds fly (rows launched, the farthest one's distance) …
    assert!(flight.launched > 0 && flight.travelled > 0.0, "the rounds fly after the hold: {flight:?}");
    assert!(flight.rows >= flight.launched, "a flying round has its row: {flight:?}");
    assert_eq!((flight.pooled, flight.unpooled), (flight.launched as i32, 0), "every flying round is a counted pooled round (the Carbine's rounds are poolable)");
    // … and are removed: released from the trigger after 40 frames, the flight is empty once they have left the world box
    // (`FUN_00530340` sets `PF_OUT`; the schedule destroys the round the frame after, `FUN_00532910`)
    let (_, _, _, _, _, after) = run(false, 440, false, 40);
    assert_eq!(after.launched, 0, "every round leaves the flight after the trigger came up: {after:?}");
    println!("[fire] runtime tick: first round on frame {first}; {n} frames equal G3's Carbine rows; {asked} rounds asked; posts {posts:08X?}");

    // negative: the stance held at 0
    let (still, clip_still, _, _, _, _) = run(true, 30, false, usize::MAX);
    assert!(still.iter().all(|f| f.rounds == 0), "stance 0 held: no round");
    assert_eq!(still[still.len() - 1].gun.1, clip_still, "stance 0 held: the clip stays full");

    // an empty gun (clip and reserve 0) held: no round, and the press's dry fire is the one post drained through the tick
    let (dry, _, dry_posts, dry_camera, dry_keys, _) = run(false, 30, true, usize::MAX);
    assert!(dry.iter().all(|f| f.rounds == 0), "an empty gun fires no round");
    assert_eq!(dry_keys, keys, "the same Carbine and hero");
    assert_eq!(dry_posts, [[keys.0, firing::EVENT_DRY_FIRE, 0, 0]], "the dry fire on the press is the one post drained");
    assert_eq!(dry_camera, 0, "no camera shot");
    println!("[fire] runtime tick, empty gun: posts {dry_posts:08X?}");
}

/// A person that is not the hero takes the crouched stance through the same per-frame pass: the OC soldier's HumanStateMachine
/// moves to Crouched (the setter `0x68CC00`, as the row of a `Crouch` event does), the controller Update dispatches `0xC8886020`
/// (`0x689B90`, branch `0x689D47`), and the soldier holds a crouched node (vtable `0xBD30A0`: the table `0xCFFD68`, none of the
/// pool) whose 39 samplers are all bound and whose first plays another clip than the Upright node's. Stood up again, the
/// crouched node's track is cut at once, its count reaches 0 and it is deleted (no pool release), and the Upright node is built
/// from the pool.
#[test]
fn a_crouched_person_gets_the_crouched_node_through_the_per_frame_pass() {
    use mercs2_anim::soldier::SoldierClass;
    use mercs2_engine::spawn::{StanceNode, CROUCHED_STANCE, DEFAULT_STANCE};
    use std::{cell::RefCell, rc::Rc};
    const IDLE: u32 = 0xB4DA_003B;
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().expect("UTF-8 path").to_string();
    let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let data = mercs2_engine::game_world::load_streaming_world_data(&path, templates, &mercs2_engine::render::LoadProgress::new(8))
        .unwrap_or_else(|e| panic!("{e}"));
    let guids = Rc::new(RefCell::new(mercs2_core::GuidMap::new()));
    let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
    let (_, mut sw) = data.into_streaming_world(guids.clone(), Some(ecs.clone()), Rc::new(RefCell::new(0)), mercs2_engine::scene::WorldScope::new());
    sw.attach_links(Rc::new(RefCell::new(mercs2_core::RuntimePhysicalLinks::new())));
    sw.attach_rng(Rc::new(RefCell::new(mercs2_core::random::Lcg::game())));
    let pos = [2305.8, -33.7, 1516.1];
    sw.step_headless(pos).unwrap_or_else(|e| panic!("{e}"));
    let soldier = sw.spawn(OC_SOLDIER, pos, 0.0, false, false).unwrap_or_else(|e| panic!("{e}")).expect("a key");
    let ops = sw.take_human_ops();
    let mut game = mercs2_engine::havok::HavokGame::default();
    drain(&ecs, &mut game, ops, &mut wired(&mut sw));
    let e = guids.borrow().entity_of(soldier).expect("bound");
    give_palette(&ecs, e);
    assert!(holds_a_soldier_node(&ecs, e), "idx42 built the soldier's LandMovement node");
    let mut rng = mercs2_core::random::Lcg::game();
    let mut pass = |sw: &mut mercs2_engine::game_world::StreamingWorld, game: &mut mercs2_engine::havok::HavokGame| {
        let passes = mercs2_engine::spawn::update_human_controllers(&ecs.borrow(), &mut game.transition_queue, 1.0 / 30.0, &mut rng, &mut PassReads { sw, guids: &guids, player: None })
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(passes.len(), 1);
        let p = passes.into_iter().next().expect("one human");
        (p.dispatched, p.released_wrappers)
    };
    let state = |class_of: &dyn Fn(&mercs2_engine::spawn::HumanAnimationControllerNEW) -> usize| class_of(&ecs.borrow().get::<&mercs2_engine::spawn::HumanAnimationControllerNEW>(e).unwrap());
    // the first Update: the soldier's own primary item rebuilds Upright, the bare node goes back; then settle
    let first = pass(&mut sw, &mut game);
    assert_eq!(first.0, [DEFAULT_STANCE]);
    for _ in 0..10 {
        assert!(pass(&mut sw, &mut game).0.is_empty(), "settled Upright");
    }
    let upright_idle = {
        let w = ecs.borrow();
        let c = w.get::<&mercs2_engine::spawn::HumanAnimationControllerNEW>(e).unwrap();
        let Some(StanceNode::Soldier(p)) = &c.node else { panic!("the Upright soldier node") };
        assert!(p.node.pooled && p.node.class == SoldierClass::Upright);
        p.node.samplers[0].clip.as_ref().map(|k| k.hash)
    };
    assert!(upright_idle.is_some(), "the Upright idle sampler holds a clip");

    // Crouched
    let found = mercs2_engine::spawn::hsm_set_state(&ecs.borrow(), &mut game.transition_queue, e, soldier, CROUCHED_STANCE, IDLE).unwrap_or_else(|e| panic!("{e}"));
    assert!(found, "the state table has Crouched / Idle");
    let (dispatched, released) = pass(&mut sw, &mut game);
    assert_eq!(dispatched, [CROUCHED_STANCE], "the controller dispatches the crouched stance (0x689D47)");
    assert_eq!(released.len(), 1, "the Upright node's track is cut at once (0x689D99) and its node goes back to the pool");
    {
        let w = ecs.borrow();
        let c = w.get::<&mercs2_engine::spawn::HumanAnimationControllerNEW>(e).unwrap();
        let Some(StanceNode::Soldier(p)) = &c.node else { panic!("the crouched node") };
        assert!(!p.node.pooled && p.node.class == SoldierClass::Crouched, "a node of its own, not the pool's");
        assert_eq!(p.node.b[6], 1, "Init bound a clip on every sampler");
        let crouched_idle = p.node.samplers[0].clip.as_ref().map(|k| k.hash);
        assert!(crouched_idle.is_some() && crouched_idle != upright_idle, "the crouched table's first sampler plays another clip: {crouched_idle:08X?} against {upright_idle:08X?}");
        println!("[crouch] NPC 0x{soldier:08X}: crouched node, sampler 0 clip {crouched_idle:08X?}, Upright's {upright_idle:08X?}");
    }
    for _ in 0..12 {
        assert!(pass(&mut sw, &mut game).0.is_empty());
    }
    assert_eq!(state(&|c| c.released.len()), 0);

    // Upright again
    assert!(mercs2_engine::spawn::hsm_set_state(&ecs.borrow(), &mut game.transition_queue, e, soldier, DEFAULT_STANCE, IDLE).unwrap_or_else(|e| panic!("{e}")));
    let (dispatched, released) = pass(&mut sw, &mut game);
    assert_eq!(dispatched, [DEFAULT_STANCE]);
    assert!(released.is_empty(), "the crouched node is not the pool's: its count reaching 0 deletes it (0x736950), no release walk");
    assert_eq!(state(&|c| c.released.len()), 0);
    for _ in 0..12 {
        assert!(pass(&mut sw, &mut game).0.is_empty());
    }
    let w = ecs.borrow();
    let c = w.get::<&mercs2_engine::spawn::HumanAnimationControllerNEW>(e).unwrap();
    assert!(matches!(&c.node, Some(StanceNode::Soldier(p)) if p.node.pooled && p.node.class == SoldierClass::Upright));
}

/// The face through the real per-frame pass: the hero with its briefing set bound plays one of the set's anims, and the
/// jaw of the skin palette [`mercs2_engine::spawn::update_human_controllers`] writes leaves its place on the head. Past
/// the anim's end the player still holds the anim (`0x728EC0` does not stop it there). Unbinding the set while the jaw
/// is off the head (`0x5ADC10`, whose `0x7265B0` stops the players of that set) puts it back, as before the message.
#[test]
fn a_face_anim_moves_the_drawn_jaw_through_the_per_frame_pass_until_its_set_is_unbound() {
    use std::{cell::RefCell, rc::Rc};
    use mercs2_formats::hash::pandemic_hash_m2;
    const MATTIAS: u32 = 0x8000_0003;
    const SET: &str = "Global_Job_Briefing_mattias";
    const DT: f32 = 1.0 / 30.0;
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().expect("UTF-8 path").to_string();
    let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let data = mercs2_engine::game_world::load_streaming_world_data(&path, templates, &mercs2_engine::render::LoadProgress::new(8))
        .unwrap_or_else(|e| panic!("{e}"));
    let assets = RefCell::new(assets);
    let guids = Rc::new(RefCell::new(mercs2_core::GuidMap::new()));
    let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
    let (_, mut sw) = data.into_streaming_world(guids.clone(), Some(ecs.clone()), Rc::new(RefCell::new(0)), mercs2_engine::scene::WorldScope::new());
    sw.attach_links(Rc::new(RefCell::new(mercs2_core::RuntimePhysicalLinks::new())));
    let pos = [2305.8, -33.7, 1516.1];
    sw.step_headless(pos).unwrap_or_else(|e| panic!("{e}"));
    let hero = sw.spawn(MATTIAS, pos, 0.0, false, false).unwrap_or_else(|e| panic!("{e}")).expect("a key");
    let ops = sw.take_human_ops();
    let mut game = mercs2_engine::havok::HavokGame::default();
    drain(&ecs, &mut game, ops, &mut |w, at, rng, rt| sw.soldier_node(w, at, true, rng, rt));
    let e = guids.borrow().entity_of(hero).expect("bound");
    give_palette(&ecs, e);
    let sk = sw.soldier_skeleton(hero).unwrap_or_else(|e| panic!("{e}"));
    let rig = |name: &str| sk.rig.iter().position(|b| b.name_hash == pandemic_hash_m2(name)).unwrap_or_else(|| panic!("the skin has no {name}"));
    let (head, jaw) = (rig("bone_head"), rig("bone_jaw"));

    let mut rng = mercs2_core::random::Lcg::game();
    // One pass, then the drawn jaw's skin matrix in the drawn head's: the same while the jaw keeps its bind place on
    // the head, however the head moves.
    let mut frame = || {
        mercs2_engine::spawn::update_human_controllers(&ecs.borrow(), &mut game.transition_queue, DT, &mut rng, &mut PassReads { sw: &mut sw, guids: &guids, player: None })
            .unwrap_or_else(|e| panic!("{e}"));
        let w = ecs.borrow();
        let skin = w.get::<&mercs2_core::SkinPalette>(e).expect("the palette");
        let m = |b: usize| glam::Mat4::from_cols_array_2d(&skin.mats[b]);
        (m(head).inverse() * m(jaw)).to_cols_array()
    };
    let off = |a: &[f32; 16], b: &[f32; 16]| a.iter().zip(b).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
    const STILL: f32 = 1e-4;

    let settled: Vec<[f32; 16]> = (0..30).map(|_| frame()).collect();
    let rest = settled[29];
    assert!(settled[10..].iter().all(|m| off(m, &rest) < STILL), "control: the clip leaves the jaw on the head");

    let faces = mercs2_engine::faces::Host { world: Some(&ecs), guids: &guids, assets: Some(&assets) };
    assert!(faces.bind(u64::from(hero), SET, true), "the hero's actor and {SET} load");
    let set = mercs2_engine::faces::with(&ecs.borrow(), |f| f.load_set(&mut assets.borrow_mut(), SET))
        .expect("the world's faces")
        .unwrap_or_else(|e| panic!("{e}"))
        .expect("the set");
    let anim = set.group.anims.first().expect("an anim");
    let (first, last) = anim.bounds();
    faces.message(u64::from(hero), pandemic_hash_m2(&anim.name));
    assert_eq!(faces.current(u64::from(hero)), anim.name);
    let frames = ((last - first.min(0.0)) / DT) as usize + 30;
    let played: Vec<f32> = (0..frames).map(|_| off(&frame(), &rest)).collect();
    let most = played.iter().copied().fold(0.0f32, f32::max);
    let moving = played.iter().filter(|&&d| d > 10.0 * STILL).count();
    println!("[face-pass] {} ({first:.3}..{last:.3} s): jaw on head off by at most {most:.5}, {moving} of {frames} frames; at the end {:.5}", anim.name, played[frames - 1]);
    assert!(moving > 10, "the drawn jaw moves: at most {most} in {moving} frames");

    assert_eq!(faces.current(u64::from(hero)), anim.name, "past its end the anim is still the player's");

    // Again, unbound while the jaw is off the head.
    faces.message(u64::from(hero), pandemic_hash_m2(&anim.name));
    assert!((0..frames).any(|_| off(&frame(), &rest) > 10.0 * STILL), "the jaw moves again");
    assert!(faces.bind(u64::from(hero), SET, false), "the unbind");
    assert_eq!(faces.current(u64::from(hero)), "", "the unbind stops the player");
    let after = frame();
    assert!(off(&after, &rest) < STILL, "back on the head: off by {}", off(&after, &rest));
}

/// Someone who asks for no emote is posed bit for bit as before the composite action sources: the hero through idle, a
/// `StaggerShort` (a one-clip action over the stance node, faded in with the pose snapshot under it) and back to idle, every
/// frame's skin palette hashed. The number is the one the same run gave without the composite wiring.
#[test]
fn a_person_without_an_emote_is_posed_as_before() {
    use std::{cell::RefCell, rc::Rc};
    const MATTIAS: u32 = 0x8000_0003;
    const DT: f32 = 1.0 / 30.0;
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().expect("UTF-8 path").to_string();
    let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let data = mercs2_engine::game_world::load_streaming_world_data(&path, templates, &mercs2_engine::render::LoadProgress::new(8))
        .unwrap_or_else(|e| panic!("{e}"));
    let guids = Rc::new(RefCell::new(mercs2_core::GuidMap::new()));
    let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
    let (_, mut sw) = data.into_streaming_world(guids.clone(), Some(ecs.clone()), Rc::new(RefCell::new(0)), mercs2_engine::scene::WorldScope::new());
    sw.attach_links(Rc::new(RefCell::new(mercs2_core::RuntimePhysicalLinks::new())));
    let pos = [2305.8, -33.7, 1516.1];
    sw.step_headless(pos, &|_| false).unwrap_or_else(|e| panic!("{e}"));
    let hero = sw.spawn(MATTIAS, pos, 0.0, false, false).unwrap_or_else(|e| panic!("{e}")).expect("a key");
    let ops = sw.take_human_ops();
    let mut game = mercs2_engine::havok::HavokGame::default();
    drain(&ecs, &mut game, ops, &mut |w, at, rng, rt| sw.soldier_node(w, at, true, rng, rt));
    let e = guids.borrow().entity_of(hero).expect("bound");
    give_palette(&ecs, e);

    // the headless spawn makes no Transform, which the ActionTable driver reads
    ecs.borrow_mut().insert_one(e, mercs2_core::Transform::IDENTITY).expect("the hero");
    let mut rng = mercs2_core::random::Lcg::game();
    let mut hash = 0xCBF2_9CE4_8422_2325u64;
    let mut frames = |n: usize, action: u32| {
        ecs.borrow().get::<&mut mercs2_core::HumanState>(e).expect("idx42's HumanStateMachine").action = action;
        for _ in 0..n {
            mercs2_engine::spawn::update_human_controllers(&ecs.borrow(), &mut game.transition_queue, DT, &mut rng, &mut PassReads { sw: &mut sw, guids: &guids, player: None })
                .unwrap_or_else(|e| panic!("{e}"));
            let w = ecs.borrow();
            let skin = w.get::<&mercs2_core::SkinPalette>(e).expect("the palette");
            assert!(!skin.mats.is_empty(), "the pass writes the palette");
            for v in skin.mats.iter().flatten().flatten() {
                hash = (hash ^ u64::from(v.to_bits())).wrapping_mul(0x100_0000_01B3);
            }
        }
    };
    frames(10, mercs2_formats::anim_select::ACTION_IDLE);
    // the DamageDirection of a hit from the front (`stagger_direction`)
    let front = mercs2_engine::spawn::AnimationParams { damage_direction: mercs2_engine::spawn::stagger_direction(0.0, [0.0, 0.0, -1.0]).0, ..Default::default() };
    ecs.borrow_mut().insert_one(e, front).expect("the hero's RuntimeAnimationParams");
    frames(30, mercs2_engine::spawn::STAGGER_SHORT);
    let clip_played = ecs.borrow().get::<&mercs2_engine::spawn::HumanAnimationControllerNEW>(e).unwrap().action.is_some();
    assert!(clip_played, "the stagger's clip is on the top blend");
    frames(10, mercs2_formats::anim_select::ACTION_IDLE);
    assert_eq!(hash, 0xBAF6_7337_C3F3_C506, "the palette of every frame");
}

/// The shipped `Human.PlayRawAnimation` calls through the real path on the hero: `0x5BD450` ([`mercs2_engine::emote`]) writes
/// his `RuntimeAnimationParams` and posts `EmoteFullBody`, the HumanStateMachine takes it from the ring (`0x4F90C0`), and the
/// controller pass builds the composite of handle `0x7EB27FFB` over the named clip. `mrxbriefing`'s looping idle keeps
/// moving and never completes; a second call restarts it on another clip; `oilcon021`'s laugh posts `Complete` at its end
/// and the machine leaves the action. A message with the animation's name as the action does not move the machine.
#[test]
fn a_shipped_raw_animation_plays_on_a_person() {
    use mercs2_engine::emote::{human_emote, ActionSource, EmoteCall, ACTION_EMOTE, ACTION_EMOTE_FULL_BODY};
    use mercs2_formats::hash::pandemic_hash_m2;
    use std::{cell::RefCell, rc::Rc};
    const MATTIAS: u32 = 0x8000_0003;
    const DT: f32 = 1.0 / 30.0;
    const UPRIGHT: u32 = 0x12C0_7B18;
    let idle_clip = pandemic_hash_m2("player_mattias_job_briefing_idle_fb");
    let laugh = pandemic_hash_m2("all_aisoldiermale_bare_upright_laugh_fb");
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().expect("UTF-8 path").to_string();
    let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let data = mercs2_engine::game_world::load_streaming_world_data(&path, templates, &mercs2_engine::render::LoadProgress::new(8))
        .unwrap_or_else(|e| panic!("{e}"));
    let guids = Rc::new(RefCell::new(mercs2_core::GuidMap::new()));
    let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
    let (_, mut sw) = data.into_streaming_world(guids.clone(), Some(ecs.clone()), Rc::new(RefCell::new(0)), mercs2_engine::scene::WorldScope::new());
    sw.attach_links(Rc::new(RefCell::new(mercs2_core::RuntimePhysicalLinks::new())));
    let pos = [2305.8, -33.7, 1516.1];
    sw.step_headless(pos, &|_| false).unwrap_or_else(|e| panic!("{e}"));
    let hero = sw.spawn(MATTIAS, pos, 0.0, false, false).unwrap_or_else(|e| panic!("{e}")).expect("a key");
    let ops = sw.take_human_ops();
    let mut game = mercs2_engine::havok::HavokGame::default();
    drain(&ecs, &mut game, ops, &mut |w, at, rng, rt| sw.soldier_node(w, at, true, rng, rt));
    let e = guids.borrow().entity_of(hero).expect("bound");
    give_palette(&ecs, e);
    ecs.borrow_mut().insert_one(e, mercs2_core::Transform::IDENTITY).expect("the hero");

    let row = |action: u32| sw.action_row(&mercs2_formats::anim_select::ActionKey { stance: UPRIGHT, action, ..Default::default() });
    for action in [ACTION_EMOTE, ACTION_EMOTE_FULL_BODY] {
        assert_eq!(row(action).expect("the Upright row").handle, mercs2_anim::graph::EMOTE_HANDLE, "action 0x{action:08X}");
    }
    // a name of the AnimationLookup: the handle of the StaggerShort row for a hit from the front
    let lookup_name = {
        let damage_direction = mercs2_engine::spawn::stagger_direction(0.0, [0.0, 0.0, -1.0]).0;
        let key = mercs2_formats::anim_select::ActionKey { stance: UPRIGHT, action: mercs2_engine::spawn::STAGGER_SHORT, damage_direction, ..Default::default() };
        sw.action_row(&key).expect("the StaggerShort row").handle
    };

    struct Frame {
        palette: Vec<u32>,
        complete: bool,
        /// The composite's clip and sampler time, when it is the action's source.
        emote: Option<(u32, f32)>,
    }
    let mut rng = mercs2_core::random::Lcg::game();
    // One frame: the machine's reader over the ring, the controller pass, and its posts into the ring.
    let mut frame = |game: &mut mercs2_engine::havok::HavokGame| {
        {
            let g = guids.borrow();
            let mercs2_engine::havok::HavokGame { ai_ring, transition_queue, .. } = game;
            mercs2_engine::spawn::hsm_ring_reader(&mut ecs.borrow_mut(), ai_ring, transition_queue, &|k| g.entity_of(k)).unwrap_or_else(|e| panic!("{e}"));
        }
        let passes = mercs2_engine::spawn::update_human_controllers(&ecs.borrow(), &mut game.transition_queue, DT, &mut rng, &mut PassReads { sw: &mut sw, guids: &guids, player: None })
            .unwrap_or_else(|e| panic!("{e}"));
        let mut complete = false;
        for m in passes.iter().flat_map(|p| &p.posts) {
            complete |= m[1] == mercs2_engine::spawn::EVENT_COMPLETE;
            assert!(game.ai_ring.post(*m), "the ring takes {m:08X?}");
        }
        let w = ecs.borrow();
        let c = w.get::<&mercs2_engine::spawn::HumanAnimationControllerNEW>(e).unwrap();
        let emote = c.action.as_ref().and_then(|(a, _)| match &a.clip {
            ActionSource::Emote { node, .. } => node.child.as_ref().map(|k| (k.sampler.clip.as_ref().map_or(0, |c| c.hash), k.sampler.time)),
            ActionSource::Clip { .. } => None,
        });
        let palette = w.get::<&mercs2_core::SkinPalette>(e).expect("the palette").mats.iter().flatten().flatten().map(|v| v.to_bits()).collect();
        Frame { palette, complete, emote }
    };
    let action_of = || ecs.borrow().get::<&mercs2_core::HumanState>(e).unwrap().action;
    let call = |game: &mut mercs2_engine::havok::HavokGame, call: EmoteCall| {
        let m = human_emote(&mut ecs.borrow_mut(), hero, &call).expect("the hero has a HumanStateMachine");
        assert_eq!(m, [hero, ACTION_EMOTE_FULL_BODY, 0]);
        assert!(game.ai_ring.post(m), "the ring");
    };

    for _ in 0..10 {
        assert!(frame(&mut game).emote.is_none(), "idle has no composite");
    }
    // the message `Human.DoAction` of the animation's name would post: the machine has no such action
    let before = action_of();
    assert!(game.ai_ring.post([hero, idle_clip, 0]), "the ring");
    let f = frame(&mut game);
    assert!(f.emote.is_none() && action_of() == before, "an animation's name is no action: 0x{:08X}", action_of());

    // `mrxbriefing` `_StopAnimation`, the briefing idle: (guid, name, true, true, 0.5, false, true)
    call(&mut game, EmoteCall { looping: true, blend: 0.5, ..EmoteCall::raw_animation(idle_clip) });
    let first = frame(&mut game);
    assert_eq!(action_of(), ACTION_EMOTE_FULL_BODY, "the machine takes the action");
    assert_eq!(first.emote.map(|(clip, _)| clip), Some(idle_clip), "the named clip plays");
    let playing: Vec<Frame> = (0..400).map(|_| frame(&mut game)).collect();
    assert!(playing.iter().all(|f| !f.complete && f.emote.is_some_and(|(clip, _)| clip == idle_clip)), "a looping node never completes");
    let times: Vec<f32> = playing.iter().filter_map(|f| f.emote.map(|(_, t)| t)).collect();
    assert!(times.windows(2).any(|w| w[1] < w[0]), "the clip has looped");
    assert!(playing[30..90].windows(2).all(|w| w[0].palette != w[1].palette), "the pose is sampled again every frame");

    // `oilcon021`: (guid, name, false, false, 0, false), over the idle that is playing: the restart flag switches the row
    call(&mut game, EmoteCall { keep_blend: false, blend: 0.0, ..EmoteCall::raw_animation(laugh) });
    let first = frame(&mut game);
    assert_eq!(first.emote.map(|(clip, _)| clip), Some(laugh), "the second call's clip");
    let mut completed = None;
    for i in 1..600 {
        let f = frame(&mut game);
        if f.complete {
            completed = Some(i);
            break;
        }
        assert!(f.palette != first.palette, "frame {i}: the pose has left the first one");
    }
    let completed = completed.expect("a clip that does not loop completes");
    frame(&mut game);
    assert_ne!(action_of(), ACTION_EMOTE_FULL_BODY, "`Complete` takes the machine out of the action");
    let after = frame(&mut game);
    assert!(after.emote.is_none(), "the composite is off the action's track");
    println!("[emote] idle looped over {} frames; the laugh completed after {completed} frames; then action 0x{:08X}", times.len(), action_of());

    // `Human.Emote(guid, name)`: the upper-body action, the name drawn from the AnimationLookup, over the split with the
    // stance node
    let m = human_emote(&mut ecs.borrow_mut(), hero, &EmoteCall::emote(lookup_name)).expect("the hero");
    assert_eq!(m, [hero, ACTION_EMOTE, 0]);
    assert!(game.ai_ring.post(m), "the ring");
    let first = frame(&mut game);
    assert_eq!(action_of(), ACTION_EMOTE, "the machine takes the action");
    assert!(first.emote.is_some_and(|(clip, _)| clip != lookup_name), "a clip the lookup drew: {:?}", first.emote);
    let next = frame(&mut game);
    assert!(next.palette != first.palette, "and it moves");

    // `mrxbriefing` `_NextCinematicFrame`: (guid, name, false, false, -1, true, true), the names from a frame's `tAnims`
    // (`wifbriefingdata`): the call asks a driven action (`+0x24`), so the clip's root moves the body though the
    // `EmoteFullBody` row does not say driven; the idle call does not
    let root = || ecs.borrow().get::<&mercs2_engine::spawn::HumanAnimationControllerNEW>(e).unwrap().root_motion;
    let gesture = pandemic_hash_m2("ALL01_Contract_Briefing_Mattias");
    for _ in 0..40 {
        frame(&mut game);
    }
    call(&mut game, EmoteCall { looping: true, ..EmoteCall::raw_animation(idle_clip) });
    let idle = frame(&mut game);
    assert_eq!(idle.emote.map(|(clip, _)| clip), Some(idle_clip));
    assert!(root().is_none(), "the idle is not driven");
    call(&mut game, EmoteCall { keep_blend: false, driven: true, ..EmoteCall::raw_animation(gesture) });
    let first = frame(&mut game);
    assert_eq!(first.emote.map(|(clip, _)| clip), Some(gesture));
    assert!(root().is_some(), "the cinematic's animation is driven");

    // no HumanStateMachine, no row and no message
    assert!(human_emote(&mut ecs.borrow_mut(), hero + 1, &EmoteCall::raw_animation(laugh)).is_none());
}

/// `oilcon021`'s laugh, `(guid, name, false, false, 0, false)`, on the kind of person its scene plays it on: a soldier
/// who is not a player takes the action and the named clip moves him.
#[test]
fn a_shipped_raw_animation_plays_on_a_soldier() {
    use mercs2_engine::emote::{human_emote, EmoteCall};
    use std::{cell::RefCell, rc::Rc};
    const DT: f32 = 1.0 / 30.0;
    let laugh = mercs2_formats::hash::pandemic_hash_m2("all_aisoldiermale_bare_upright_laugh_fb");
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().expect("UTF-8 path").to_string();
    let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let data = mercs2_engine::game_world::load_streaming_world_data(&path, templates, &mercs2_engine::render::LoadProgress::new(8))
        .unwrap_or_else(|e| panic!("{e}"));
    let guids = Rc::new(RefCell::new(mercs2_core::GuidMap::new()));
    let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
    let (_, mut sw) = data.into_streaming_world(guids.clone(), Some(ecs.clone()), Rc::new(RefCell::new(0)), mercs2_engine::scene::WorldScope::new());
    sw.attach_links(Rc::new(RefCell::new(mercs2_core::RuntimePhysicalLinks::new())));
    sw.attach_rng(Rc::new(RefCell::new(mercs2_core::random::Lcg::game())));
    let pos = [2305.8, -33.7, 1516.1];
    sw.step_headless(pos, &|_| false).unwrap_or_else(|e| panic!("{e}"));
    let soldier = sw.spawn(OC_SOLDIER, pos, 0.0, false, false).unwrap_or_else(|e| panic!("{e}")).expect("a key");
    let ops = sw.take_human_ops();
    let mut game = mercs2_engine::havok::HavokGame::default();
    drain(&ecs, &mut game, ops, &mut wired(&mut sw));
    let e = guids.borrow().entity_of(soldier).expect("bound");
    give_palette(&ecs, e);
    // the headless spawn makes no Transform, which the ActionTable driver reads
    if ecs.borrow().get::<&mercs2_core::Transform>(e).is_err() {
        ecs.borrow_mut().insert_one(e, mercs2_core::Transform::IDENTITY).expect("the soldier");
    }
    let mut rng = mercs2_core::random::Lcg::game();
    let mut pass = |game: &mut mercs2_engine::havok::HavokGame| {
        {
            let g = guids.borrow();
            let mercs2_engine::havok::HavokGame { ai_ring, transition_queue, .. } = game;
            mercs2_engine::spawn::hsm_ring_reader(&mut ecs.borrow_mut(), ai_ring, transition_queue, &|k| g.entity_of(k)).unwrap_or_else(|e| panic!("{e}"));
        }
        mercs2_engine::spawn::update_human_controllers(&ecs.borrow(), &mut game.transition_queue, DT, &mut rng, &mut PassReads { sw: &mut sw, guids: &guids, player: None })
            .unwrap_or_else(|e| panic!("{e}"));
        let w = ecs.borrow();
        let c = w.get::<&mercs2_engine::spawn::HumanAnimationControllerNEW>(e).unwrap();
        let clip = c.action.as_ref().and_then(|(a, _)| a.clip.clip().map(|k| k.hash));
        let palette: Vec<u32> = w.get::<&mercs2_core::SkinPalette>(e).expect("the palette").mats.iter().flatten().flatten().map(|v| v.to_bits()).collect();
        (clip, palette)
    };
    for _ in 0..10 {
        pass(&mut game);
    }
    let m = human_emote(&mut ecs.borrow_mut(), soldier, &EmoteCall { keep_blend: false, blend: 0.0, ..EmoteCall::raw_animation(laugh) }).expect("the soldier has a HumanStateMachine");
    assert!(game.ai_ring.post(m), "the ring");
    let first = pass(&mut game);
    assert_eq!(first.0, Some(laugh), "the soldier plays the laugh");
    let later: Vec<_> = (0..10).map(|_| pass(&mut game)).collect();
    assert!(later.iter().all(|f| f.0 == Some(laugh) && f.1 != first.1), "and moves");
}
