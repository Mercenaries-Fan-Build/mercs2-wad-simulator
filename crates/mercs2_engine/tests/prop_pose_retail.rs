//! The poses of a placed prop's bone controllers and `AnimationResponse` clips against the retail WAD and
//! the new-game capture `20261103_new-game-first-mission-start.dmp` (notes
//! `prop_behaviours/gates/spotlights_NG.tsv`, copied to `gate_data/prop_behaviours/`).
//!
//! Game-gated: built by the `retail` feature, reads the retail `vz.wad` named by the repo-root
//! `.mercs2-local.toml`, and fails when it is absent.

use std::collections::HashMap;

use mercs2_anim::bone_controllers::{door_state, BoneController};
use mercs2_engine::game_world::load_named_clips;
use mercs2_engine::model::Model;
use mercs2_engine::pose::Posed;
use mercs2_engine::prop_runtime::PropRuntime;
use mercs2_engine::scene::ModelAnim;
use mercs2_engine::wad;
use mercs2_engine::worldutil::{layer_container, PlacedCatalog, TemplateRecords};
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
/// The largest translation-word deviation from the capture: a few ulp of the larger coordinates (the
/// retail clip `0x757EAE95` puts node 3 at 37, 3 and -70 metres, an ulp of 7.6e-6).
const TRANSLATION_BOUND: f32 = 1e-5;
/// One 60 Hz tick, seconds. The captured matrices are the clip's at the control's local time minus the dt
/// of the frame that last stepped it, which the captures do not hold: the test fits it within
/// [`LAG_WINDOW`] of one tick, in steps of 1 microsecond. The fits are 0.016615 s (the NG spotlights) and
/// 0.01667 s (`0x757EAE95` in the clean-load and Mattias-jacket captures, whose slower rotation fixes it
/// to 0.01 ms only).
const TICK: f32 = 1.0 / 60.0;
/// How far from one tick the fitted lag may lie, seconds.
const LAG_WINDOW: f32 = 1e-4;

/// The lag within [`LAG_WINDOW`] of a tick at which node 3's rotation words are closest to `want`.
fn fit_lag(rt: &PropRuntime, ma: &ModelAnim, local: f32, want: &[f32; 16]) -> (f32, f32) {
    let mut best = (0.0f32, f32::MAX);
    for k in -(LAG_WINDOW * 1e6) as i32..=(LAG_WINDOW * 1e6) as i32 {
        let lag = TICK + k as f32 * 1e-6;
        let dev = deviation(&flat(&pose_at(rt, local - lag, ma).nodes[3]), want, &ROTATION_WORDS);
        if dev < best.1 {
            best = (lag, dev);
        }
    }
    best
}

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
        t.local_rotations.get(&SPOTLIGHT_TEMPLATE),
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
/// - PROVEN on three captured controls: the captured matrices are the clip's at the local time minus a lag
///   within [`LAG_WINDOW`] of one tick ([`fit_lag`]; the fit of the NG spotlights is 0.016615 s). The
///   mechanism is INFERRED: `0x67B5A0` (slot 2) steps the skeleton by dt and `0x67B5C0` (slot 5) samples at
///   the control's local time when the pose job runs, so a pose sampled before this frame's step is one dt
///   behind, and dt is the frame's own.
/// - PROVEN: the translation words equal the capture's to float rounding, which they did not until the
///   wavelet dequantiser took the exe's `+ 0.5` on each code (`FUN_009fdd50`).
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

    let (lag, rot) = fit_lag(&rt, &ma, local, &captured_nodes("0x000CC784")[&3]);
    println!("G4: lag {lag:.6} s, node 3 rotation deviation {rot:e}");
    let posed = pose_at(&rt, local - lag, &ma);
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

/// The four spotlights of the new-game layer `0x43DC30EE`, each with the records its placement gives it
/// (the 45 degree Door of `0x000CC784` and `0x000CC785`, the template's 60 degrees on the other two).
fn layer_spotlight_runtimes(path: &str) -> Vec<(&'static str, PropRuntime)> {
    let mut assets = mercs2_engine::asset::AssetSource::discover(path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let mut w = wad::open(path).unwrap_or_else(|e| panic!("open {path}: {e}"));
    let block = layer_container(&mut w, 0x43DC_30EE).unwrap_or_else(|e| panic!("{e}")).expect("the layer is in vz.wad");
    let mut catalog = PlacedCatalog::default();
    catalog.add_block(&block, &templates).unwrap_or_else(|e| panic!("{e}"));
    [("0x000CC784", 0x000C_C784u32), ("0x000CC785", 0x000C_C785), ("0x000CC786", 0x000C_C786), ("0x000CC787", 0x000C_C787)]
        .into_iter()
        .map(|(name, key)| {
            let records = catalog.entity_records(key, &templates).unwrap_or_else(|| panic!("{name} is not placed"));
            (name, PropRuntime::build(key, &records).unwrap_or_else(|e| panic!("{e}")))
        })
        .collect()
}

/// G1: the four spotlights of the capture, each posed at the capture's controller state (the Door open,
/// state 1 with t = 1.5; the swivel control at local time `41AA235F` less the fitted lag), have every one of
/// their 14 nodes at the captured model-space matrix. Node 4 is the door node (45 or 60 degrees about +X
/// from the reference), nodes 11 to 13 hang under it, nodes 5 to 10 are disabled break pieces at their HIER
/// local.
#[test]
fn g1_the_four_spotlights_pose_every_node_as_captured() {
    let path = vz_wad_path();
    let mut w = wad::open(&path).unwrap_or_else(|e| panic!("open {path}: {e}"));
    let runtimes = layer_spotlight_runtimes(&path);
    let ma = spotlight_anim(&mut w, &runtimes[0].1);
    let local = f32::from_bits(CAPTURED_LOCAL_TIME);
    let (lag, rot) = fit_lag(&runtimes[0].1, &ma, local, &captured_nodes("0x000CC784")[&3]);
    println!("G1: lag {lag:.6} s, node 3 rotation deviation {rot:e}");
    let (mut worst_rot, mut worst_tr) = (0.0f32, 0.0f32);
    let mut compared = 0;
    for (entity, rt) in &runtimes {
        let mut r = rt.clone();
        r.advance(local - lag, &ma, &spotlight_state).unwrap_or_else(|e| panic!("{e}"));
        let posed = r.pose(&ma).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(posed.nodes.len(), 14);
        let BoneController::Door(d) = &r.controllers().controllers()[0] else { panic!("{entity}: the Door is first") };
        assert_eq!((d.state(), d.t.to_bits()), (door_state::OPEN, 1.5f32.to_bits()), "{entity}: the Door holds open at t = 1.5");
        let cap = captured_nodes(entity);
        for node in 0..14 {
            let got = flat(&posed.nodes[node]);
            let (r, t) = (deviation(&got, &cap[&node], &ROTATION_WORDS), deviation(&got, &cap[&node], &TRANSLATION_WORDS));
            assert!(r <= ROTATION_BOUND, "{entity} node {node}: rotation deviates by {r:e}");
            assert!(t <= TRANSLATION_BOUND, "{entity} node {node}: translation deviates by {t:e}");
            worst_rot = worst_rot.max(r);
            worst_tr = worst_tr.max(t);
            compared += 1;
        }
        println!("G1 {entity}: node 4 {:?}", flat(&posed.nodes[4]));
    }
    assert_eq!(compared, 56);
    println!("G1: worst rotation deviation {worst_rot:e}, worst translation deviation {worst_tr:e}");
}

/// The merc bar building `_outskirt_bld_mercbar`, placed as entity `0x000C7042` (layer `0xD51825F2`): its
/// model and its own records.
const MERCBAR: u32 = 0x000C_7042;

/// The model and the records of the placed entity `key`, from the layer of `vz.wad` that places it.
fn placed_entity(path: &str, w: &mut wad::Wad, key: u32) -> (u32, EntityRecords) {
    use mercs2_formats::types::TYPE_ID_LAYER;
    let mut assets = mercs2_engine::asset::AssetSource::discover(path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let hashes: std::collections::BTreeSet<u32> = wad::aset_entries(w).iter().filter(|e| e.type_id == TYPE_ID_LAYER).map(|e| e.asset_hash).collect();
    for h in hashes {
        let Some(block) = layer_container(w, h).unwrap_or_else(|e| panic!("layer 0x{h:08X}: {e}")) else { continue };
        let mut catalog = PlacedCatalog::default();
        let keys = catalog.add_block(&block, &templates).unwrap_or_else(|e| panic!("layer 0x{h:08X}: {e}"));
        if keys.contains(&key) {
            let model = catalog.get(key).and_then(|o| o.model).unwrap_or_else(|| panic!("0x{key:08X} has no model"));
            return (model, catalog.entity_records(key, &templates).unwrap_or_else(|| panic!("0x{key:08X} is not placed")));
        }
    }
    panic!("no layer of vz.wad places 0x{key:08X}");
}

/// Entity `0x000C7042`: no clip, no `AnimationResponse`: two coupled `Door` records (80 degrees about
/// -Y and +Y, 0.5 s to open, 0.6 s to close, neither open at start) are all that poses its model.
/// - Built, it stands at its reference pose: every node matrix is the rig's bind world.
/// - A message that opens the primary door of the coupling swings that door about its axis by
///   80 degrees x t / 0.5 s, and its secondary 0.1 s of door time later: each door node's matrix is its
///   hinge rotation (a rotation about the door axis, the local reference translation kept) over its
///   parent's bind world, to the sine table's quantisation of half the angle (`FUN_0040B470`, 1e-3).
///   G2 gates the arithmetic bit for bit; this checks the whole path on a prop that no capture holds.
/// - Both doors end open (state 1, t = 0.6 s) with their opening and opened notifications.
#[test]
fn the_mercbar_doors_swing_when_opened() {
    use mercs2_anim::bone_controllers::{door_message, DoorMessage};
    use mercs2_formats::skeleton::mat4_mul;
    let path = vz_wad_path();
    let mut w = wad::open(&path).unwrap_or_else(|e| panic!("open {path}: {e}"));
    let (model, records) = placed_entity(&path, &mut w, MERCBAR);
    assert_eq!(model, 0x91E2_FC68);
    assert_eq!(records.doors.len(), 2);
    let m = Model::load(&mut w, model).unwrap_or_else(|e| panic!("{e}"));
    let (_, _, _, stats) = m.flatten();
    let ma = ModelAnim { rig: stats.skin_data().rig, clips: Default::default() };
    let container = mercs2_engine::wad::extract_container(&mut w, model).unwrap_or_else(|e| panic!("{e}"));
    let machine = mercs2_formats::orchestrator::parse_state_machine(&container);
    let template = mercs2_formats::orchestrator::TemplateStates::new();
    let state = |node: u32| mercs2_anim::bone_controllers::door_model_state(MERCBAR, machine.as_ref(), &template, node, false);
    let mut rt = PropRuntime::build(MERCBAR, &records).unwrap_or_else(|e| panic!("{e}"));
    assert!(rt.clips().is_empty());

    let bind = mercs2_engine::pose::compose(&ma.rig, &mercs2_engine::pose::bind_qs(&ma.rig));
    let rest = rt.pose(&ma).unwrap_or_else(|e| panic!("{e}"));
    let mut worst = 0.0f32;
    for b in 0..ma.rig.len() {
        worst = worst.max(deviation(&flat(&rest.nodes[b]), &flat(&bind.nodes[b]), &(0..16).collect::<Vec<_>>()));
    }
    println!("MERCBAR: closed pose deviates from the bind pose by {worst:e}");
    assert!(worst <= 1e-5, "{worst:e}");

    let coupling = records.door_couplings[0];
    let primary = records.doors.iter().find(|d| d.name == coupling.primary).expect("the coupling's primary is a door of the entity");
    rt.post(DoorMessage { kind: door_message::OPEN, entity: MERCBAR, name: primary.name, flag: 0 });
    // The hinge: a rotation of `theta` about the door's axis (+Y or -Y) over the bone's reference
    // translation, in the row-vector convention of `D3DXMatrixRotationY`, over the parent's bind world.
    let expected = |d: &mercs2_anim::bone_controllers::DoorController, bone: usize| {
        let b = &ma.rig[bone];
        assert!(d.axis[0] == 0.0 && d.axis[2] == 0.0 && d.axis[1].abs() == 1.0, "a door about Y");
        for r in 0..3 {
            for c in 0..3 {
                assert!((b.local_bind[r][c] - if r == c { 1.0 } else { 0.0 }).abs() < 1e-6, "the door bone's reference rotation is the identity");
            }
        }
        let frac = match d.state() {
            door_state::CLOSED => 0.0,
            door_state::OPENING => d.t / d.open_time,
            _ => d.t / d.close_time,
        };
        let (s, c) = (d.angle * frac * d.axis[1]).sin_cos();
        let mut local = b.local_bind;
        local[0] = [c, 0.0, -s, 0.0];
        local[2] = [s, 0.0, c, 0.0];
        assert!(!records.doors.iter().any(|o| ma.rig.iter().position(|r| r.name_hash == o.node) == Some(b.parent as usize)), "a door bone's parent is no door bone");
        mat4_mul(&local, &bind.nodes[b.parent as usize])
    };
    let mut worst = 0.0f32;
    let mut peak = [0.0f32; 2];
    for _ in 0..75 {
        rt.advance(1.0 / 60.0, &ma, &|n| state(n)).unwrap_or_else(|e| panic!("{e}"));
        let posed = rt.pose(&ma).unwrap_or_else(|e| panic!("{e}"));
        for (i, c) in rt.controllers().controllers().iter().enumerate() {
            let BoneController::Door(d) = c else { panic!("only doors") };
            let bone = ma.rig.iter().position(|b| b.name_hash == d.node).unwrap_or_else(|| panic!("door node 0x{:08X} is not a bone of the model", d.node));
            let want = expected(d, bone);
            let dev = deviation(&flat(&posed.nodes[bone]), &flat(&want), &(0..16).collect::<Vec<_>>());
            assert!(dev <= 1e-3, "door 0x{:08X} at t = {} state {}: deviates by {dev:e}", d.name, d.t, d.state());
            worst = worst.max(dev);
            peak[i] = peak[i].max(d.t);
        }
    }
    println!("MERCBAR: worst deviation from the hinge {worst:e}; door clocks peak at {peak:?}");
    for c in rt.controllers().controllers() {
        let BoneController::Door(d) = c else { panic!("only doors") };
        assert_eq!((d.state(), d.t), (door_state::OPEN, d.close_time), "door 0x{:08X} ends open", d.name);
    }
    let mut kinds: Vec<(u32, u32)> = rt.notifications().iter().map(|m| (m.kind, m.name)).collect();
    kinds.sort_unstable();
    let mut want: Vec<(u32, u32)> = records.doors.iter().flat_map(|d| [(door_message::OPENING, d.name), (door_message::OPENED, d.name)]).collect();
    want.sort_unstable();
    assert_eq!(kinds, want, "each door announced opening and opened once");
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

/// The default `AnimationResponse` of the props of model `0x125512D6` (entity `0x0013C8C7`; a save boots
/// its layer) names `0x75AEE840`, an animgroup entry with no transform track that no clip load decodes:
/// it is a `MANM` material animation, which `FUN_00693BB0` starts in the material controller, not on
/// the rig. The spotlight's swivel clip `0x68C0FEB2` is a Havok clip.
#[test]
fn a_default_response_of_model_125512d6_names_a_material_animation() {
    let path = vz_wad_path();
    let mut w = wad::open(&path).unwrap_or_else(|e| panic!("open {path}: {e}"));
    let ix = mercs2_engine::game_world::clip_index(&mut w);
    assert!(ix.clips.iter().any(|c| c.name_hash == 0x75AE_E840 && c.num_transform_tracks == 0), "0x75AEE840 is not a trackless animgroup entry");
    assert!(mercs2_engine::game_world::is_material_animation(&mut w, 0x75AE_E840).unwrap_or_else(|e| panic!("{e}")));
    assert!(!mercs2_engine::game_world::is_material_animation(&mut w, 0x68C0_FEB2).unwrap_or_else(|e| panic!("{e}")));
    let e = mercs2_engine::game_world::is_material_animation(&mut w, 0x1234_5678).unwrap_err();
    assert!(e.contains("0x12345678"), "{e}");
}

/// G4b: the same for the retail clip of template `0x8000A166` (model `0x757EAE95`, one wavelet track on
/// node 3), against the clean-load and Mattias-jacket captures of entity `0x000C7435` (notes
/// `props_controllers.tsv`, copied to `gate_data/prop_behaviours/clip757_CL_MN.tsv`). Node 3's rotation
/// and translation (the clip animates all three of x, y and z) equal the capture's at the fitted lag
/// ([`fit_lag`]) before the control's local time.
#[test]
fn g4b_the_clip_of_template_a166_poses_node_3_as_captured() {
    const TEMPLATE: u32 = 0x8000_A166;
    const MODEL: u32 = 0x757E_AE95;
    let path = vz_wad_path();
    let mut w = wad::open(&path).unwrap_or_else(|e| panic!("open {path}: {e}"));
    let mut assets = mercs2_engine::asset::AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let t = TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let records = OwnRecords::default().over(
        t.controller_classes.get(&TEMPLATE).copied().unwrap_or(0),
        t.doors.get(&TEMPLATE),
        t.door_couplings.get(&TEMPLATE),
        t.animation_responses.get(&TEMPLATE),
        t.local_rotations.get(&TEMPLATE),
    );
    let rt = PropRuntime::build(0x000C_7435, &records).unwrap_or_else(|e| panic!("{e}"));
    let m = Model::load(&mut w, MODEL).unwrap_or_else(|e| panic!("{e}"));
    let (_, _, _, stats) = m.flatten();
    let rig = stats.skin_data().rig;
    let hier: Vec<u32> = rig.iter().map(|b| b.name_hash).collect();
    let clips = load_named_clips(&mut w, &hier, &rt.clip_hashes()).unwrap_or_else(|e| panic!("{e}"));
    let ma = ModelAnim { rig, clips: clips.into_iter().map(|c| (c.name_hash, c)).collect() };

    let table = include_str!("../gate_data/prop_behaviours/clip757_CL_MN.tsv");
    let mut sections: Vec<(String, [f32; 16], f32)> = Vec::new();
    let mut capture = String::new();
    let mut node3 = None;
    for line in table.lines() {
        let c: Vec<&str> = line.split('\t').collect();
        if c[0] == "# capture" {
            capture = c[1].to_string();
        } else if c.len() >= 6 && c[0] == "captured" && c[1] == "0x000C7435" && c[2] == "3" {
            let words: Vec<f32> = c[5].split(' ').map(|w| f32::from_bits(u32::from_str_radix(w, 16).unwrap())).collect();
            node3 = Some(<[f32; 16]>::try_from(words).unwrap());
        } else if c.len() >= 8 && c[0] == "anim" && c[1] == "0x000C7435" {
            let at = c.iter().position(|x| *x == "local_time_bits").unwrap();
            let local = f32::from_bits(u32::from_str_radix(c[at + 1], 16).unwrap());
            sections.push((capture.clone(), node3.take().expect("node 3 row precedes the anim row"), local));
        }
    }
    assert_eq!(sections.len(), 2, "the clean-load and Mattias-jacket captures");
    for (capture, want, local) in sections {
        let (lag, _) = fit_lag(&rt, &ma, local, &want);
        let posed = pose_at(&rt, local - lag, &ma);
        let got = flat(&posed.nodes[3]);
        let (r, tr) = (deviation(&got, &want, &ROTATION_WORDS), deviation(&got, &want, &TRANSLATION_WORDS));
        println!("G4b {capture}: lag {lag:.6} s, rotation deviation {r:e}, translation deviation {tr:e}");
        assert!(r <= ROTATION_BOUND, "{capture}: rotation deviates by {r:e}");
        assert!(tr <= TRANSLATION_BOUND, "{capture}: translation deviates by {tr:e}");
    }
}

/// Every wavelet clip of `vz.wad`'s animgroups (4103 of the 4261 entries; census
/// `anim_codec_census`) decodes. 307 of them hold dynamic DOFs of 16 bits, which the decoder took as
/// constants before the entropy unpacker was gated for that width.
#[test]
fn every_shipped_wavelet_clip_decodes() {
    use mercs2_formats::anim::AnimType;
    use mercs2_formats::animgroup::parse_animgroup;
    let path = vz_wad_path();
    let mut w = wad::open(&path).unwrap_or_else(|e| panic!("open {path}: {e}"));
    let (mut wavelet, mut undecoded) = (0, Vec::new());
    for blk in wad::animgroup_blocks(&w) {
        let data = wad::decompress_block_index(&mut w, blk).unwrap_or_else(|e| panic!("block {blk}: {e}"));
        let ag = parse_animgroup(&data).unwrap_or_else(|e| panic!("block {blk}: {e}"));
        for c in &ag.clips {
            let Ok(pk) = c.packfile(&data) else { continue };
            let Ok(a) = mercs2_formats::anim::parse_anim(pk) else { continue };
            if a.anim_type == AnimType::Wavelet {
                wavelet += 1;
                if !a.decoded {
                    undecoded.push(c.name_hash);
                }
            }
        }
    }
    assert_eq!(wavelet, 4103);
    assert!(undecoded.is_empty(), "wavelet clips that do not decode: {undecoded:08X?}");
}
