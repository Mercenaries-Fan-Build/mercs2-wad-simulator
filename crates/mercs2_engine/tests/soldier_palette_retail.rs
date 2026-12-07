//! The soldier pose path on retail data (ws-anim21, ws-anim22): the hero `mattias` (template 0x80000003) on foot, built as the spawn
//! path builds a soldier node (`SoldierInputs::read` → `build_soldier_node`, the `0x73B550` Init), activated through the controller
//! (`DispatchReads` → `soldier`), then run frame by frame: the controller Update (the node's Update on its `SoldierFrame`), and
//! `soldier_step` (the node's Evaluate `0x73A0E0` pulling the samplers, the blends, the two Subtracts, Hand Fixup, GlobalSRT
//! and Foot Placement; the Result root's stand-in; the slot-5 sequence `civ_palette_of`), which writes the model instance's own
//! records (`ModelInstance.pose`, built from the init `0x690190`) in place.
//!
//! The hero is armed (the rifle class `0xD0459A41`, Hand Fixup byte 0x24), so the IK main body and its sub-block run.
//!
//! (a) the palette leaves the rest palette after the fade-in (`last_diff > 1e-3` at the final posed frame);
//! (b) the hand bone's hardpoint world transform, [`find_transforms`] `FindTransforms` on the instance records (the lookup
//!     `GameWorld::instance_hardpoint` runs), equals the transform computed from the hand bone's record, and changes
//!     frame to frame exactly when that record does. Control: with the records frozen at their init values the same check
//!     must fail;
//! (c) each completed step adds 2 to every instance record's counter, from the instance's init records.
//!
//! Scope of (b): the hand bone is `bone_rhand` (name hash `pandemic_hash_m2("bone_rhand")` = skeleton bone 82; PROVEN by the
//! name hash). It is NOT the held rifle's hardpoint: the hero's equipped rifle rows carry DockHardpoint 0
//! (`equipment_link_rows`), so the link solve never looks up a hardpoint for it (`link_tree.rs` solves a child's hardpoint only
//! when its record's hardpoint is non-zero).
//!
//! Game-gated: built by the `retail` feature and read from the retail `vz.wad` named by the repo-root `.mercs2-local.toml`.

use mercs2_anim::foot_placement::EntityTransform;
use mercs2_anim::graph::{BoneTable, ClipEventQueue};
use mercs2_anim::soldier::{LandMovement, PooledNode};
use mercs2_anim::soldier_update::{SoldierActor, SoldierFrame};
use mercs2_core::glam::Vec3;
use mercs2_core::random::Lcg;
use mercs2_core::RtHuman;
use mercs2_engine::asset::AssetSource;
use mercs2_engine::game_world::{civ_skeleton_of, find_transforms, model_instance_init, pose_record_matrix, soldier_clip, HardpointLookup, InstancePose};
use mercs2_engine::spawn::{
    build_soldier_node, civ_palette_of, soldier_step, CivSkeleton, ControllerFrame, DispatchReads, HumanAnimationControllerNEW, InventoryReads,
    SoldierInputs, SoldierNodes, SoldierSkeleton, SoldierTemplate, DEFAULT_STANCE,
};
use mercs2_engine::wad;
use mercs2_engine::worldutil::TemplateRecords;
use mercs2_formats::anim_select::{EquipmentWords, HeldItems};
use mercs2_core::PoseRecord;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

const DT: f32 = 1.0 / 30.0;
const IDENTITY: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
/// The hero's template (`mattias`, `havok.rs`'s `mattias()` fixture and `MrxPlayer.CreatePlayerCharacter`).
const MATTIAS_TEMPLATE: u32 = 0x8000_0003;
/// The hero's guid in the captures (`havok.rs`, `npc_actors_retail.rs`).
const HERO_GUID: u32 = 0x4000_5398;
/// The rifle equipment class (`game_world.rs` `RIFLE`, `anim_select.rs`), which sets Hand Fixup's byte to 0x24.
const RIFLE_CLASS: u32 = 0xD045_9A41;
/// Frames run: the fade-in takes a few steps (the civilian test needs 12 frames for its fade).
const FRAMES: usize = 40;
/// The hand bone's name: `bone_rhand` (its hash is `pandemic_hash_m2` of the name; ws-anim22's probe found it at skeleton bone 82).
const HAND_BONE: &str = "bone_rhand";
/// A record moved between two posed frames when its position or rotation changed by more than this.
const RECORD_MOVED: f32 = 1e-4;
/// The hardpoint matrix moved between two posed frames when an entry changed by more than this.
const HARDPOINT_MOVED: f32 = 1e-4;
/// The hardpoint must move on at least this many frame steps, else the chain is not following the hand.
const MIN_HARDPOINT_MOVES: usize = 3;

fn vz_wad_path() -> String {
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    path.to_str().unwrap_or_else(|| panic!("vz.wad path is not UTF-8: {}", path.display())).to_string()
}

fn max_abs_diff(a: &[[[f32; 4]; 4]], b: &[[[f32; 4]; 4]]) -> f32 {
    assert_eq!(a.len(), b.len(), "palette lengths");
    let mut worst = 0f32;
    for (ma, mb) in a.iter().zip(b) {
        for r in 0..4 {
            for c in 0..4 {
                worst = worst.max((ma[r][c] - mb[r][c]).abs());
            }
        }
    }
    worst
}

fn max_abs_diff_16(a: &[f32; 16], b: &[f32; 16]) -> f32 {
    a.iter().zip(b).map(|(x, y)| (x - y).abs()).fold(0.0, f32::max)
}

/// The record's frame moved from `a` to `b` by more than [`RECORD_MOVED`] (position or rotation).
fn record_moved(a: &PoseRecord, b: &PoseRecord) -> bool {
    let dp = (0..3).map(|i| (a.pos[i] - b.pos[i]).abs()).fold(0.0, f32::max);
    let dq = (0..4).map(|i| (a.quat[i] - b.quat[i]).abs()).fold(0.0, f32::max);
    dp.max(dq) > RECORD_MOVED
}

/// The hand bone's hardpoint world transform on `records`: [`find_transforms`] `FindTransforms`, the lookup
/// `GameWorld::instance_hardpoint` makes on the instance's records (root node index 0, the NG capture's value).
fn hand_hardpoint(records: &[PoseRecord], bones: &BoneTable, hand_hash: u32) -> [f32; 16] {
    let instance = InstancePose { records, root_node: 0, table: bones };
    find_transforms(HardpointLookup::FindTransforms, hand_hash, Some(instance), None)
        .unwrap_or_else(|e| panic!("hand hardpoint: {e}"))
        .unwrap_or_else(|| panic!("the hand bone {HAND_BONE} is not answered by the instance's skeleton table"))
}

/// One posed frame: the instance records after the step, and the hand bone's hardpoint on them.
struct HandFrame {
    records: Vec<PoseRecord>,
    hardpoint: [f32; 16],
}

/// Check (b) over the posed frames: each hardpoint equals the transform computed from the hand bone's record, and the hardpoint
/// moves between two frames exactly when the hand record moves, on at least [`MIN_HARDPOINT_MOVES`] steps. Answers the number
/// of hardpoint moves, or the first failure.
fn check_hand_hardpoint(frames: &[HandFrame], hand: usize) -> Result<usize, String> {
    let mut moves = 0usize;
    for (f, fr) in frames.iter().enumerate() {
        let record = fr.records.get(hand).ok_or_else(|| format!("frame {f}: the hand's record {hand} is not in {} records", fr.records.len()))?;
        let want = pose_record_matrix(record);
        let diff = max_abs_diff_16(&fr.hardpoint, &want);
        if diff > 1e-6 {
            return Err(format!("frame {f}: the hardpoint differs from the hand record's matrix by {diff}"));
        }
        if f > 0 {
            let prev = &frames[f - 1];
            let hand_moved = record_moved(&prev.records[hand], record);
            let hardpoint_moved = max_abs_diff_16(&prev.hardpoint, &fr.hardpoint) > HARDPOINT_MOVED;
            if hardpoint_moved {
                moves += 1;
            }
            if hand_moved != hardpoint_moved {
                return Err(format!("frame {f}: the hand record moved {hand_moved} but the hardpoint moved {hardpoint_moved}"));
            }
        }
    }
    if moves < MIN_HARDPOINT_MOVES {
        return Err(format!("the hardpoint moved on {moves} of {} steps (need {MIN_HARDPOINT_MOVES}): it does not follow the hand", frames.len().saturating_sub(1)));
    }
    Ok(moves)
}

#[test]
fn the_armed_hero_on_foot_leaves_its_rest_palette_under_its_soldier_pose() {
    let path = vz_wad_path();
    let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let w = RefCell::new(wad::open(&path).unwrap_or_else(|e| panic!("open {path}: {e}")));
    let model = *templates.models.get(&MATTIAS_TEMPLATE).expect("the mattias template names its model");
    let sk: Arc<CivSkeleton> = Arc::new(civ_skeleton_of(&mut w.borrow_mut(), model).unwrap_or_else(|e| panic!("model 0x{model:08X}: {e}")));
    let bones = Arc::new(BoneTable::of_skeleton(&sk.bone_hashes).unwrap_or_else(|e| panic!("{e}")));
    let hand_hash = mercs2_formats::hash::pandemic_hash_m2(HAND_BONE);
    let hand = bones.lookup(hand_hash);
    assert_ne!(hand, BoneTable::SKELETON_MISSING, "the hero's skeleton carries {HAND_BONE} (0x{hand_hash:08X})");
    let hand = hand as usize;
    let selector = Arc::clone(templates.animation_lookup.as_ref().expect("the template records were read with the AnimationLookup"));
    let physics = *templates.humans.get(&MATTIAS_TEMPLATE).expect("the mattias template has a _HumanPhysics record");
    let animation_system = *templates.animation_systems.get(&MATTIAS_TEMPLATE).expect("the mattias template has a HumanAnimationSystem record");
    let identity = templates.animation_sets.get(&MATTIAS_TEMPLATE).copied();
    let inventory = InventoryReads {
        held: Some(HeldItems { primary: 1, in_use: 0 }),
        words: [Some(EquipmentWords { class: RIFLE_CLASS, name: 0 }), None],
    };
    let inputs = SoldierInputs::read(
        &selector,
        HERO_GUID,
        IDENTITY,
        SoldierSkeleton { bones: &bones, reference: &sk.reference },
        SoldierTemplate { identity, physics: &physics, animation_system },
        inventory,
        true,
    );
    assert_eq!(inputs.primary_class, RIFLE_CLASS, "the hero's primary class is the rifle class");

    // The clip assets and their decoded animations, as the streaming world keeps them.
    let clip_assets = RefCell::new(HashMap::<u32, Option<mercs2_anim::graph::AnimAsset>>::new());
    let anims = RefCell::new(HashMap::<u32, Arc<mercs2_formats::anim::AnimClip>>::new());
    let mut nodes = SoldierNodes::new().unwrap_or_else(|e| panic!("{e}"));
    let mut build = |rng: &mut Lcg, flags: &mut u16| -> Result<PooledNode, String> {
        let mut find_failed = None;
        let find = |clip| {
            soldier_clip(&mut w.borrow_mut(), &mut clip_assets.borrow_mut(), &mut anims.borrow_mut(), clip).unwrap_or_else(|e| {
                find_failed.get_or_insert(e);
                None
            })
        };
        let node = build_soldier_node(&mut nodes, &selector, &inputs, find, rng, flags)?;
        match find_failed {
            Some(e) => Err(e),
            None => Ok(node),
        }
    };

    let mut rng = Lcg::new(0x1A2B_3C4D);
    let mut rt = RtHuman { facing: Vec3::new(0.0, 0.0, 1.0), facing_0c: Vec3::new(0.0, 0.0, 1.0), words_18: [0.0; 9], flags_3c: 0, flags_3e: 0, words_40: [0; 2] };
    let frame = ControllerFrame { primary: None, thrown: false, health: None, stance: DEFAULT_STANCE };
    let mut c = HumanAnimationControllerNEW::spawned(HERO_GUID, false, None);
    let mut flags = 0u16;
    {
        let mut reads = DispatchReads { speeds: None, orientation: Some(IDENTITY), rng: &mut rng, soldier: &mut build };
        c.activate(DEFAULT_STANCE, &mut reads, &mut flags).unwrap_or_else(|e| panic!("activate: {e}"));
    }
    assert!(matches!(c.node, Some(mercs2_engine::spawn::StanceNode::Soldier(_))), "the hero's controller holds a soldier node");

    // The model instance's records, built from the init 0x690190 as ModelName complete builds them; the step writes them in place.
    let init = model_instance_init(sk.parents.clone(), &sk.reference).unwrap_or_else(|e| panic!("{e}"));
    let mut records = init.clone();
    let rest = civ_palette_of(&sk, &mut init.clone(), &sk.reference).unwrap_or_else(|e| panic!("{e}"));
    let init_counters: Vec<u32> = init.iter().map(|r| r.counter).collect();
    let clips = |clip: u32| anims.borrow().get(&clip).cloned();

    let mut steps = 0u32;
    let mut last_diff = 0f32;
    let mut unported_all: Vec<u32> = Vec::new();
    let mut frames: Vec<HandFrame> = Vec::new();
    for f in 0..FRAMES {
        let mut node_update = |node: &mut LandMovement, rt: &mut RtHuman, rng: &mut Lcg| -> Result<(), String> {
            let sframe = SoldierFrame {
                relation_hash: 0,
                // A standing hero: no velocity, facing +z (the human actor's heading at the activation).
                actor: Some(SoldierActor { velocity: [0.0; 3], surface: [0.0; 3], heading: [0.0, 0.0, 1.0], w184: 0 }),
                transform: EntityTransform { position: [0.0; 3], stamp: 0, orientation: IDENTITY },
                foot_selected: false,
            };
            let mut queue = ClipEventQueue::new();
            node.update(DT, &sframe, rt, rng, &mut queue).map(|_| ())
        };
        let update = {
            let mut reads = DispatchReads { speeds: None, orientation: Some(IDENTITY), rng: &mut rng, soldier: &mut build };
            c.update(DT, &frame, &mut rt, &mut reads, &mut node_update).unwrap_or_else(|e| panic!("frame {f}: {e}"))
        };
        assert!(!update.civ_update, "frame {f}: the hero is a soldier node, not a civilian");
        let mut unported = Vec::new();
        let stepped = soldier_step(&mut c, &sk, &mut records, &clips, &mut unported).unwrap_or_else(|e| panic!("frame {f}: {e}"));
        unported_all.extend(unported.iter().copied());
        let Some(palette) = stepped else {
            println!("[soldier-palette] frame {f}: no pose (unported {unported:08X?}); the palette keeps its previous value");
            continue;
        };
        steps += 1;
        for (i, r) in records.iter().enumerate() {
            assert_eq!(r.counter, init_counters[i].wrapping_add(2 * steps), "frame {f}: bone {i}'s counter after {steps} steps");
        }
        last_diff = max_abs_diff(&palette, &rest);
        let hardpoint = hand_hardpoint(&records, &bones, hand_hash);
        println!("[soldier-palette] frame {f}: max |palette - rest| {last_diff:.6}; hand record pos {:?}", records[hand].pos);
        frames.push(HandFrame { records: records.clone(), hardpoint });
    }
    unported_all.sort_unstable();
    unported_all.dedup();
    println!("[soldier-palette] posed frames {steps} of {FRAMES}; unported addresses {unported_all:08X?}; final max |palette - rest| {last_diff:.6}");
    assert!(steps >= 3, "the pose ran on {steps} of {FRAMES} frames; the pose path ran too rarely");
    assert!(last_diff > 1e-3, "the hero's palette stayed at rest ({last_diff}) after {steps} steps");

    // (b): the live records give a hardpoint that follows the hand; the frozen control (the init records on every frame) must not.
    let moves = check_hand_hardpoint(&frames, hand).unwrap_or_else(|e| panic!("(b) hand hardpoint: {e}"));
    println!("[soldier-palette] (b) hand hardpoint {HAND_BONE} moved on {moves} of {} steps and equals its record's matrix on every frame", frames.len() - 1);
    let frozen: Vec<HandFrame> = (0..frames.len()).map(|_| HandFrame { records: init.clone(), hardpoint: hand_hardpoint(&init, &bones, hand_hash) }).collect();
    let control = check_hand_hardpoint(&frozen, hand);
    println!("[soldier-palette] control (frozen records): {control:?}");
    assert!(control.is_err(), "control: with the records frozen at their init values, (b) must fail");
}
