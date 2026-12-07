//! The soldier pose path on retail data (ws-anim21): the hero `mattias` (template 0x80000003) on foot, built as the spawn path
//! builds a soldier node (`SoldierInputs::read` → `build_soldier_node`, the `0x73B550` Init), activated through the controller
//! (`DispatchReads` → `soldier`), then run frame by frame: the controller Update (the node's Update on its `SoldierFrame`), and
//! `soldier_step` (the node's Evaluate `0x73A0E0` pulling the samplers, the blends, the two Subtracts, Hand Fixup, GlobalSRT
//! and Foot Placement; the Result root's stand-in; the slot-5 sequence `civ_palette_of`).
//!
//! The hero is armed (the rifle class `0xD0459A41`, Hand Fixup byte 0x24), so the IK main body and its sub-block run.
//!
//! (a) the palette leaves the rest palette after the fade-in (`last_diff > 1e-3` at the final posed frame);
//! (c) each completed step adds 2 to every instance record's counter, from the skeleton's init records.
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
use mercs2_engine::game_world::{civ_skeleton_of, soldier_clip};
use mercs2_engine::spawn::{
    build_soldier_node, civ_palette_of, soldier_step, CivSkeleton, ControllerFrame, DispatchReads, HumanAnimationControllerNEW, InventoryReads,
    SoldierInputs, SoldierNodes, SoldierSkeleton, SoldierTemplate, DEFAULT_STANCE,
};
use mercs2_engine::wad;
use mercs2_engine::worldutil::TemplateRecords;
use mercs2_formats::anim_select::{EquipmentWords, HeldItems};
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

#[test]
fn the_armed_hero_on_foot_leaves_its_rest_palette_under_its_soldier_pose() {
    let path = vz_wad_path();
    let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let w = RefCell::new(wad::open(&path).unwrap_or_else(|e| panic!("open {path}: {e}")));
    let model = *templates.models.get(&MATTIAS_TEMPLATE).expect("the mattias template names its model");
    let sk: Arc<CivSkeleton> = Arc::new(civ_skeleton_of(&mut w.borrow_mut(), model).unwrap_or_else(|e| panic!("model 0x{model:08X}: {e}")));
    let bones = Arc::new(BoneTable::of_skeleton(&sk.bone_hashes).unwrap_or_else(|e| panic!("{e}")));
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

    let rest = civ_palette_of(&sk, &mut Vec::new(), &sk.reference).unwrap_or_else(|e| panic!("{e}"));
    let init_counters: Vec<u32> = sk.init_records.iter().map(|r| r.counter).collect();
    let clips = |clip: u32| anims.borrow().get(&clip).cloned();

    let mut steps = 0u32;
    let mut last_diff = 0f32;
    let mut unported_all: Vec<u32> = Vec::new();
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
        let stepped = soldier_step(&mut c, &sk, &clips, &mut unported).unwrap_or_else(|e| panic!("frame {f}: {e}"));
        unported_all.extend(unported.iter().copied());
        let Some(palette) = stepped else {
            println!("[soldier-palette] frame {f}: no pose (unported {unported:08X?}); the palette keeps its previous value");
            continue;
        };
        steps += 1;
        for (i, r) in c.civ_records.iter().enumerate() {
            assert_eq!(r.counter, init_counters[i].wrapping_add(2 * steps), "frame {f}: bone {i}'s counter after {steps} steps");
        }
        last_diff = max_abs_diff(&palette, &rest);
        println!("[soldier-palette] frame {f}: max |palette - rest| {last_diff:.6}");
    }
    unported_all.sort_unstable();
    unported_all.dedup();
    println!("[soldier-palette] posed frames {steps} of {FRAMES}; unported addresses {unported_all:08X?}; final max |palette - rest| {last_diff:.6}");
    assert!(steps >= 3, "the pose ran on {steps} of {FRAMES} frames; the pose path ran too rarely");
    assert!(last_diff > 1e-3, "the hero's palette stayed at rest ({last_diff}) after {steps} steps");
}
