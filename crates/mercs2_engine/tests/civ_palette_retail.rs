//! The civilian pose path on retail data: the controller Update, then `civ_step` (the node's Update on its `CivFrame` reads,
//! the Result root's stand-in, and the slot-5 sequence `civ_palette_of`: the copy with flags 2, the model-space sync
//! `0x878AE0`, the instance records' `0x68FC30`, and the skin palette).
//!
//! 1. Positive control, every labelled civilian model: the skeleton's reference pose through `civ_palette_of` equals the
//!    model's shipped rest palette (`SkinData::rest_palette`) within 1e-5. A wrong space, convention or rig mapping fails here.
//! 2. An activated civilian, run through its controller Update and `civ_step` frame by frame: the palette leaves the rest
//!    palette, and each completed step adds 2 to every instance record's counter.
//!
//! Game-gated: built by the `retail` feature and read from the retail `vz.wad` named by the repo-root `.mercs2-local.toml`.

use mercs2_anim::graph::BoneTable;
use mercs2_anim::soldier::LandMovement;
use mercs2_core::glam::Vec3;
use mercs2_core::random::Lcg;
use mercs2_core::RtHuman;
use mercs2_engine::asset::AssetSource;
use mercs2_engine::game_world::{civ_skeleton_of, load_clip};
use mercs2_engine::model::Model;
use mercs2_engine::spawn::{civ_palette_of, civ_step, CivActorReads, CivInputs, CivSkeleton, ControllerFrame, DispatchReads, HumanAnimationControllerNEW};
use mercs2_engine::spawn::{CIV_HANDLES, DEFAULT_STANCE, LABEL_CIV};

use mercs2_engine::wad;
use mercs2_engine::worldutil::TemplateRecords;
use mercs2_formats::anim_select::LookupKey;
use std::sync::Arc;

const DT: f32 = 1.0 / 30.0;
const IDENTITY: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
const FRAMES: usize = 12;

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

/// The labelled civilian templates that carry a `_HumanPhysics` record (the set `civ_build_retail` reads), in key order,
/// each with its ModelName.
fn civilian_templates(templates: &TemplateRecords) -> Vec<(u32, u32)> {
    let mut out: Vec<(u32, u32)> = templates
        .labels
        .iter()
        .filter(|(t, l)| l.contains(&LABEL_CIV) && templates.humans.contains_key(t))
        .filter_map(|(&t, _)| templates.models.get(&t).map(|&m| (t, m)))
        .collect();
    out.sort_unstable();
    out
}

#[test]
fn civilian_reference_palette_is_the_shipped_rest_palette() {
    let path = vz_wad_path();
    let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let mut w = wad::open(&path).unwrap_or_else(|e| panic!("open {path}: {e}"));
    let mut checked: Vec<u32> = Vec::new();
    let mut no_model = Vec::new();
    let mut worst = 0f32;
    for (template, model) in civilian_templates(&templates) {
        if checked.contains(&model) {
            continue;
        }
        if let Err(e) = wad::extract_model_lods(&mut w, model) {
            assert_eq!(e, format!("no model ASET for 0x{model:08X}"), "template 0x{template:08X}");
            no_model.push(template);
            continue;
        }
        let sk = civ_skeleton_of(&mut w, model).unwrap_or_else(|e| panic!("model 0x{model:08X}: {e}"));
        let m = Model::load(&mut w, model).unwrap_or_else(|e| panic!("model 0x{model:08X}: {e}"));
        let (verts, _, _, stats) = m.flatten();
        let rest = stats.skin_data().rest_palette(&verts).unwrap_or_else(|e| panic!("model 0x{model:08X}: {e}"));
        // the model instance's init records, as ModelName complete builds them (0x690190)
        let mut init = mercs2_engine::game_world::model_instance_init(sk.parents.clone(), &sk.reference).unwrap_or_else(|e| panic!("model 0x{model:08X}: {e}"));
        let palette = civ_palette_of(&sk, &mut init, &sk.reference).unwrap_or_else(|e| panic!("model 0x{model:08X}: {e}"));
        let diff = max_abs_diff(&palette, &rest);
        worst = worst.max(diff);
        assert!(diff < 1e-5, "model 0x{model:08X}: the reference pose's palette differs from the shipped rest palette by {diff}");
        checked.push(model);
    }
    println!("[civ-palette] reference pose == shipped rest palette on {} civilian models, worst |diff| {worst:e}", checked.len());
    assert_eq!(no_model, vec![0x8000_82DD], "the labelled human templates whose model is in no ASET row");
    assert!(!checked.is_empty(), "no labelled civilian model in the archive");
}

/// The civilian's controller (activated as the spawn path does, `0x689790`'s build of a Civ human) with its skeleton.
fn activated_civilian(
    w: &mut wad::Wad,
    templates: &TemplateRecords,
    template: u32,
    model: u32,
    guid: u32,
) -> Result<(HumanAnimationControllerNEW, [f32; 3], Arc<CivSkeleton>, Lcg), String> {
    let sk = Arc::new(civ_skeleton_of(w, model)?);
    let bones = Arc::new(BoneTable::of_skeleton(&sk.bone_hashes)?);
    let identity = templates.animation_sets.get(&template).copied();
    let lookup_key = LookupKey::of_human(identity, None, |_| None);
    let selector = templates.animation_lookup.as_ref().ok_or("the template records were read without the AnimationLookup")?;
    let inputs = CivInputs::read(selector, &lookup_key, CIV_HANDLES, bones, Arc::clone(&sk), |clip| load_clip(w, clip))?;
    let physics = templates.humans.get(&template).ok_or_else(|| format!("template 0x{template:08X} has no _HumanPhysics record"))?;
    let speeds = [physics.upright_walk_speed, physics.upright_jog_speed, physics.upright_run_speed];
    let mut c = HumanAnimationControllerNEW::spawned(guid, true, Some(inputs));
    let mut rng = Lcg::new(0x1A2B_3C4D);
    let mut no_soldier = |_: mercs2_anim::soldier::SoldierClass, _: &mut Lcg, _: &mut u16| -> Result<mercs2_anim::soldier::PooledNode, String> { Err("a civilian has no soldier node".to_string()) };
    let mut flags = 0u16;
    let mut reads = DispatchReads { speeds: Some(speeds), orientation: Some(IDENTITY), rng: &mut rng, soldier: &mut no_soldier };
    c.activate(DEFAULT_STANCE, &mut reads, &mut flags)?;
    Ok((c, speeds, sk, rng))
}

#[test]
fn an_activated_civilian_leaves_its_rest_palette_under_its_update() {
    let path = vz_wad_path();
    let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let mut w = wad::open(&path).unwrap_or_else(|e| panic!("open {path}: {e}"));
    let (template, model) = civilian_templates(&templates)
        .into_iter()
        .find(|(t, _)| templates.humans.contains_key(t))
        .expect("a labelled civilian template with a _HumanPhysics record");
    let guid = 0x4004_0AA1;
    let (mut c, speeds, sk, mut rng) = activated_civilian(&mut w, &templates, template, model, guid).unwrap_or_else(|e| panic!("0x{template:08X}: {e}"));
    // The model instance's own records, built from the init 0x690190 as ModelName complete builds them.
    let mut records = mercs2_engine::game_world::model_instance_init(sk.parents.clone(), &sk.reference).unwrap_or_else(|e| panic!("0x{template:08X}: {e}"));
    let rest = civ_palette_of(&sk, &mut records.clone(), &sk.reference).unwrap_or_else(|e| panic!("0x{template:08X}: {e}"));
    let init_counters: Vec<u32> = records.iter().map(|r| r.counter).collect();

    let mut rt = RtHuman { facing: Vec3::new(0.0, 0.0, 1.0), facing_0c: Vec3::new(0.0, 0.0, 1.0), words_18: [0.0; 9], flags_3c: 0, flags_3e: 0, words_40: [0; 2] };
    let frame = ControllerFrame { primary: None, thrown: false, health: None, stance: DEFAULT_STANCE };
    let actor = CivActorReads::default();
    let mut unported = Vec::new();
    let mut steps = 0u32;
    let mut last_diff = 0f32;
    for f in 0..FRAMES {
        let mut node_update = |_: &mut LandMovement, _: &mut RtHuman, _: &mut Lcg| -> Result<(), String> { Err("a civilian is not a soldier node".to_string()) };
        let mut no_soldier = |_: mercs2_anim::soldier::SoldierClass, _: &mut Lcg, _: &mut u16| -> Result<mercs2_anim::soldier::PooledNode, String> { Err("a civilian has no soldier node".to_string()) };
        let update = {
            let mut reads = DispatchReads { speeds: Some(speeds), orientation: Some(IDENTITY), rng: &mut rng, soldier: &mut no_soldier };
            c.update(DT, &frame, &mut rt, &mut reads, &mut node_update).unwrap_or_else(|e| panic!("frame {f}: {e}"))
        };
        assert!(update.civ_update, "frame {f}: the civilian node's Update is due");
        let stepped = civ_step(&mut c, &mut records, DT, [rt.facing.x, rt.facing.z], &actor, IDENTITY, &mut unported, &mut Vec::new()).unwrap_or_else(|e| panic!("frame {f}: {e}"));
        let Some(palette) = stepped else {
            println!("[civ-palette] frame {f}: the guard holds the palette (not a stance change's fade)");
            continue;
        };
        steps += 1;
        // every completed step adds 2 to each instance record's counter, from the init records
        for (i, r) in records.iter().enumerate() {
            assert_eq!(r.counter, init_counters[i].wrapping_add(2 * steps), "frame {f}: bone {i}'s counter after {steps} steps");
        }
        last_diff = max_abs_diff(&palette, &rest);
        println!("[civ-palette] 0x{template:08X} frame {f}: max |palette - rest| {last_diff:.6}");
    }
    assert!(steps >= 3, "the guard held on {steps} of {FRAMES} frames; the pose path ran too rarely");
    assert!(last_diff > 1e-3, "the activated civilian's palette stayed at rest ({last_diff}) after {steps} steps");
    println!("[civ-palette] activated civilian 0x{template:08X} (model 0x{model:08X}): {steps} posed frames, final max |palette - rest| {last_diff:.6}");
}
