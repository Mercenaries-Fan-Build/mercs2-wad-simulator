//! The poses of a placed prop's bone controllers and `AnimationResponse` clips against the retail WAD and
//! the new-game capture `20261103_new-game-first-mission-start.dmp` (notes
//! `prop_behaviours/gates/spotlights_NG.tsv`, copied to `gate_data/prop_behaviours/`).
//!
//! Game-gated: built by the `retail` feature, reads the retail `vz.wad` named by the repo-root
//! `.mercs2-local.toml`, and fails when it is absent.

use std::collections::HashMap;

use mercs2_engine::game_world::load_named_clips;
use mercs2_engine::model::Model;
use mercs2_engine::pose::Posed;
use mercs2_engine::prop_runtime::PropRuntime;
use mercs2_engine::scene::ModelAnim;
use mercs2_engine::wad;
use mercs2_engine::worldutil::TemplateRecords;
use mercs2_formats::bone_controllers::{EntityRecords, OwnRecords};

const SPOTLIGHT_MODEL: u32 = 0xF747_670D;
/// `_global_spotlight`.
const SPOTLIGHT_TEMPLATE: u32 = 0x8000_AAB7;
/// The local time of the swivel clip's control in all four spotlights of the capture (`41AA235F`).
const CAPTURED_LOCAL_TIME: u32 = 0x41AA_235F;

/// The words of a node matrix that are its 3×3 rotation block.
const ROTATION_WORDS: [usize; 9] = [0, 1, 2, 4, 5, 6, 8, 9, 10];
/// The words that are its translation row.
const TRANSLATION_WORDS: [usize; 3] = [12, 13, 14];

/// The largest rotation-word deviation the pose may have from the capture, at the pose time the capture
/// fits. The clip decode and the compose are exact to float rounding: against the retail clip `0x757EAE95`
/// (template `0x8000A166`, notes `props_controllers.tsv`) the rotation words fit to 6e-8 and 2.4e-7.
const ROTATION_BOUND: f32 = 1e-6;
/// The largest translation-word deviation of the spotlight's nodes from the capture: the measured error,
/// an OPEN finding. The swivel clip's node-3 ty is DOF 0 of the wavelet (dynamic, 11 bits, range
/// 0..0.806003) and the decoder gives it constant at 0.8056094 (the top code minus one step, 3.9e-4); the
/// capture has 0.8059684. The decode of dynamic translation DOFs is the suspect (the retail clip
/// `0x757EAE95`'s x and y are constant in the decoder and differ between two captures).
const TRANSLATION_BOUND: f32 = 4e-4;
/// How far before its local time the capture's pose may have been sampled, seconds. The rotation words
/// of the three captured controls fit the clip at 1.1 ms, 7.9 ms and 26.1 ms before their local times.
const POSE_LAG_MAX: f32 = 0.05;

fn vz_wad_path() -> String {
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    path.to_str().unwrap_or_else(|| panic!("vz.wad path is not UTF-8: {}", path.display())).to_string()
}

/// The template's own records, as an entity that carries none of its own has them.
fn template_records(path: &str) -> EntityRecords {
    let mut assets = mercs2_engine::asset::AssetSource::discover(path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let t = TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    OwnRecords::default().over(
        t.controller_classes.get(&SPOTLIGHT_TEMPLATE).copied().unwrap_or(0),
        t.doors.get(&SPOTLIGHT_TEMPLATE),
        t.door_couplings.get(&SPOTLIGHT_TEMPLATE),
        t.animation_responses.get(&SPOTLIGHT_TEMPLATE),
    )
}

/// The spotlight model's rig with the swivel clip bound to it, as `StreamingWorld::spawn_visual` makes it.
fn spotlight_anim(w: &mut wad::Wad, rt: &PropRuntime) -> ModelAnim {
    let m = Model::load(w, SPOTLIGHT_MODEL).unwrap_or_else(|e| panic!("{e}"));
    let (_, _, _, stats) = m.flatten();
    let rig = stats.skin_data().rig;
    let hier: Vec<u32> = rig.iter().map(|b| b.name_hash).collect();
    let clips = load_named_clips(w, &hier, &rt.clip_hashes()).unwrap_or_else(|e| panic!("{e}"));
    ModelAnim { rig, clips: clips.into_iter().map(|c| (c.name_hash, c)).collect() }
}

/// The capture's model-space matrix of each node of `entity`: `captured` rows of the table.
fn captured_nodes(entity: &str) -> HashMap<usize, [f32; 16]> {
    let table = include_str!("../gate_data/prop_behaviours/spotlights_NG.tsv");
    let mut out = HashMap::new();
    for line in table.lines() {
        let c: Vec<&str> = line.split('\t').collect();
        if c.len() >= 6 && c[0] == "captured" && c[1] == entity {
            let words: Vec<f32> = c[5].split(' ').map(|w| f32::from_bits(u32::from_str_radix(w, 16).unwrap_or_else(|e| panic!("{w}: {e}")))).collect();
            out.insert(c[2].parse::<usize>().unwrap(), <[f32; 16]>::try_from(words).unwrap());
        }
    }
    out
}

fn flat(m: &[[f32; 4]; 4]) -> [f32; 16] {
    let mut o = [0.0; 16];
    for (r, row) in m.iter().enumerate() {
        o[r * 4..r * 4 + 4].copy_from_slice(row);
    }
    o
}

fn deviation(got: &[f32; 16], want: &[f32; 16], words: &[usize]) -> f32 {
    words.iter().map(|&i| (got[i] - want[i]).abs()).fold(0.0, f32::max)
}

/// `GetState` of the spotlight's door node: 0, the node is no node of the model's machine
/// (`worldutil` retail test `no_spotlight_door_poses_a_machine_node`).
fn spotlight_state(_node: u32) -> Result<Option<u32>, String> {
    Ok(Some(0))
}

/// The pose of `rt` with its clip controls advanced from 0 by `t` seconds.
fn pose_at(rt: &PropRuntime, t: f32, ma: &ModelAnim) -> Posed {
    let mut r = rt.clone();
    r.advance(t, ma, &spotlight_state).unwrap_or_else(|e| panic!("{e}"));
    r.pose(ma).unwrap_or_else(|e| panic!("{e}"))
}

/// G4: the swivel clip `0x68C0FEB2` of the spotlight template's `"default"` `AnimationResponse`, played
/// from local time 0 and advanced to the capture's local time `21.26727` s (`41AA235F`), poses node 3 and
/// every node the Door does not reach (0–3, 5–10).
/// - PROVEN: the control's local time is the capture's, to the bit.
/// - OPEN FINDING, not a proof: the lag. The capture's rotation words equal the clip's at a time before the
///   local time, and this test FITS that time (a free parameter, 0 to [`POSE_LAG_MAX`] in steps of
///   0.01 ms). What the exe does: `0x67B5A0` (slot 2) steps the skeleton by dt, `0x67B5C0` (slot 5)
///   samples at the control's local time when the pose job runs; a capture taken between the two sees the
///   previous pose with the stepped time (INFERRED, the lag would be one dt).
/// - OPEN FINDING, not a proof: the translation. [`TRANSLATION_BOUND`] is the measured error, not a
///   tolerance the exe justifies.
#[test]
fn g4_the_swivel_clip_poses_the_spotlight_as_captured() {
    let path = vz_wad_path();
    let mut w = wad::open(&path).unwrap_or_else(|e| panic!("open {path}: {e}"));
    let rt = PropRuntime::build(0x000C_C786, &template_records(&path)).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(rt.clip_hashes(), vec![0x68C0_FEB2], "the template's one default response");
    let ma = spotlight_anim(&mut w, &rt);
    let local = f32::from_bits(CAPTURED_LOCAL_TIME);
    let mut at_local = rt.clone();
    at_local.advance(local, &ma, &spotlight_state).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(at_local.clips()[0].time.to_bits(), CAPTURED_LOCAL_TIME, "local time wraps below the 33.33 s clip");

    let cap = captured_nodes("0x000CC784");
    let mut best = (f32::MAX, 0.0f32);
    for k in 0..=(POSE_LAG_MAX * 1e5) as u32 {
        let lag = k as f32 * 1e-5;
        let posed = pose_at(&rt, local - lag, &ma);
        let dev = deviation(&flat(&posed.nodes[3]), &cap[&3], &ROTATION_WORDS);
        if dev < best.0 {
            best = (dev, lag);
        }
    }
    println!("G4: node 3 rotation fits at {:.4} s before the local time, deviation {:e}", best.1, best.0);
    assert!(best.0 <= ROTATION_BOUND, "node 3 rotation deviates by {:e} at its best lag {}", best.0, best.1);

    let posed = pose_at(&rt, local - best.1, &ma);
    assert_eq!(posed.nodes.len(), 14);
    let (mut worst_rot, mut worst_tr) = (0.0f32, 0.0f32);
    for entity in ["0x000CC784", "0x000CC785", "0x000CC786", "0x000CC787"] {
        let cap = captured_nodes(entity);
        for node in (0..=3).chain(5..=10) {
            let got = flat(&posed.nodes[node]);
            let (r, t) = (deviation(&got, &cap[&node], &ROTATION_WORDS), deviation(&got, &cap[&node], &TRANSLATION_WORDS));
            assert!(r <= ROTATION_BOUND, "{entity} node {node}: rotation deviates by {r:e}");
            assert!(t <= TRANSLATION_BOUND, "{entity} node {node}: translation deviates by {t:e}");
            worst_rot = worst_rot.max(r);
            worst_tr = worst_tr.max(t);
        }
    }
    println!("G4: worst rotation deviation {worst_rot:e}, worst translation deviation {worst_tr:e}");
}

/// A looping control wraps at its clip's duration (33.3333 s): one second past the end is one second in.
#[test]
fn a_looping_clip_control_wraps() {
    let path = vz_wad_path();
    let mut w = wad::open(&path).unwrap_or_else(|e| panic!("open {path}: {e}"));
    let mut rt = PropRuntime::build(1, &template_records(&path)).unwrap_or_else(|e| panic!("{e}"));
    let ma = spotlight_anim(&mut w, &rt);
    let d = ma.clips[&0x68C0_FEB2].clip.duration;
    assert!((d - 33.3333).abs() < 1e-3, "{d}");
    rt.advance(d + 1.0, &ma, &spotlight_state).unwrap_or_else(|e| panic!("{e}"));
    assert!((rt.clips()[0].time - 1.0).abs() < 1e-3, "{}", rt.clips()[0].time);
}
