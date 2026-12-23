#![cfg(feature = "retail")]
//! `Object.PlayAnimation` and its stops on a shipped vehicle of the retail `vz.wad`, through the Lua bindings, the
//! script host and the streaming world's animation pass.
//!
//! Game-gated: built by the `retail` feature.

use std::{cell::RefCell, path::Path, rc::Rc};

use mercs2_core::{ModelRef, NodeMatrices, SkinPalette};
use mercs2_engine::asset::AssetSource;
use mercs2_engine::game_world::{clip_event_list, load_clip, StreamingWorld};
use mercs2_engine::havok::ShownWheels;
use mercs2_engine::object_anim::ObjectAnimationController;
use mercs2_engine::pose::{bind_qs, compose, pose_wheels, ShownTurret, ShownTurrets, ShownWheel};
use mercs2_engine::script::{Guid, ScriptHost};
use mercs2_engine::script_host::GameScriptHost;
use mercs2_formats::hash::pandemic_hash_m2;

/// "AMX30 Elite", and the clips `hijack_amx30.lua` plays on it.
const TEMPLATE: u32 = 0x8000_7256;
const GET_IN: &str = "all_AMX30_driverhatch_actionhijack_getin_section01_fb";
const GET_IN_2: &str = "all_AMX30_driverhatch_actionhijack_getin_section02_fb";
/// The frame's sim time step of the test.
const DT: f32 = 1.0 / 30.0;

fn wad_path() -> String {
    let path = mercs2_formats::game_paths::local_config_vz_wad(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap_or_else(|e| panic!("{e}"));
    path.to_str().unwrap_or_else(|| panic!("vz.wad path is not UTF-8: {}", path.display())).to_string()
}

/// Every clip a `vz_hijacks` script gives to `Object.PlayAnimation` loads and has no event, so a held one queues
/// nothing however long it is held.
#[test]
fn the_hijack_vehicle_clips_load_and_have_no_events() {
    let clips = hijack_clips();
    let path = wad_path();
    let mut w = mercs2_engine::wad::open(&path).unwrap_or_else(|e| panic!("open {path}: {e}"));
    for name in clips.keys() {
        let hash = pandemic_hash_m2(name);
        load_clip(&mut w, hash).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(clip_event_list(&mut w, hash).unwrap_or_else(|e| panic!("{name}: {e}")), [], "{name}");
    }
}

/// The clip names the `vz_hijacks` scripts hold for their vehicles, each with its script.
fn hijack_clips() -> std::collections::BTreeMap<String, String> {
    let scripts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../mercs2_script/corpus/mercs2-luacd/src/vz_hijacks");
    let mut clips = std::collections::BTreeMap::new();
    for entry in std::fs::read_dir(&scripts).unwrap_or_else(|e| panic!("{}: {e}", scripts.display())) {
        let path = entry.expect("a directory entry").path();
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let script = path.file_stem().expect("a script name").to_string_lossy().into_owned();
        let names = text.lines().filter(|l| l.starts_with("local door_anim_")).filter_map(|l| l.split('"').nth(1));
        clips.extend(names.map(|n| (n.to_string(), script.clone())));
    }
    assert_eq!(clips.len(), 245, "clip names read");
    clips
}

/// A template's `_CarWheel` records, none for another vehicle.
struct Records {
    wheels: Vec<mercs2_formats::car_physics::CarWheel>,
    turret: Option<mercs2_formats::camera_turret::Turret>,
}

struct Scene {
    sw: Rc<RefCell<StreamingWorld>>,
    host: Rc<RefCell<GameScriptHost>>,
    sh: ScriptHost,
    ecs: Rc<RefCell<mercs2_core::World>>,
    entity: mercs2_core::Entity,
}

impl Scene {
    /// A spawned vehicle of [`TEMPLATE`] with the components a drawn one carries (the headless spawn builds no
    /// visual), bound to `uVeh`.
    fn new() -> (Scene, u32) {
        let (scene, model, _) = Scene::of(TEMPLATE);
        (scene, model)
    }

    /// [`Scene::new`] for `template`, with what the test reads of its records.
    fn of(template: u32) -> (Scene, u32, Records) {
        let path = wad_path();
        let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
        let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
        let model = *templates.models.get(&template).expect("the template's ModelName");
        let records = Records {
            wheels: templates.cars.get(&template).map(|c| c.wheels.clone()).unwrap_or_default(),
            turret: templates.turrets.get(&template).and_then(|t| t.first().cloned()),
        };
        let data = mercs2_engine::game_world::load_streaming_world_data(&path, templates, &mercs2_engine::render::LoadProgress::new(8)).unwrap_or_else(|e| panic!("{e}"));
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let guids = mercs2_engine::script::EngineHost::guids(&*host.borrow());
        let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
        let sw = data.into_streaming_world(guids.clone(), Some(ecs.clone()), Rc::new(RefCell::new(0)), mercs2_engine::scene::WorldScope::new()).1;
        let sw = Rc::new(RefCell::new(sw));
        host.borrow_mut().attach_stream(sw.clone());
        sw.borrow_mut().attach_links(host.borrow().physical_links());
        let at = [100.0f32, 0.0, 100.0];
        sw.borrow_mut().step_headless(at, &|_| false).unwrap_or_else(|e| panic!("{e}"));
        let sh = ScriptHost::bare().unwrap_or_else(|e| panic!("{e}"));
        sh.register_engine(host.clone()).unwrap_or_else(|e| panic!("{e}"));
        let pos = [at[0], at[1], at[2]];
        let key = sw.borrow_mut().spawn(template, pos, 0.0, false, false).unwrap_or_else(|e| panic!("{e}")).expect("a key");
        let entity = guids.borrow().entity_of(key).expect("the vehicle's entity");
        ecs.borrow_mut().insert(entity, (ModelRef { model }, SkinPalette::default())).expect("the entity");
        sh.lua().globals().set("uVeh", Guid(u64::from(key))).unwrap_or_else(|e| panic!("{e}"));
        (Scene { sw, host, sh, ecs, entity }, model, records)
    }

    /// One frame: the calls the scripts made, then the animation pass. Answers the clip events.
    fn frame(&self) -> usize {
        let calls = self.host.borrow_mut().take_object_animations();
        self.sw.borrow_mut().object_animations(&mut self.ecs.borrow_mut(), &calls, DT);
        self.sw.borrow().animate(&mut self.ecs.borrow_mut(), DT).unwrap_or_else(|e| panic!("{e}")).len()
    }

    fn nodes(&self) -> Vec<[[f32; 4]; 4]> {
        self.ecs.borrow().get::<&NodeMatrices>(self.entity).expect("posed").mats.clone()
    }

    fn lua(&self, code: &str) {
        self.sh.exec(code, "@test").unwrap_or_else(|e| panic!("{code}: {e}"));
    }

    /// The number of clips and the first one's time and weight.
    fn clips(&self) -> Vec<(f32, f32)> {
        let ecs = self.ecs.borrow();
        let c = ecs.get::<&ObjectAnimationController>(self.entity).expect("a controller");
        c.controller().skeleton.as_ref().map_or(Vec::new(), |s| s.controls.iter().map(|(_, c)| (c.base.base.local_time, c.base.base.weight)).collect())
    }
}

/// A sample as the blend leaves it: `0x8948E0` normalises each bone's rotation, and a sampled quaternion is not
/// always of unit length.
fn unit(mut q: mercs2_formats::anim::QsTransform) -> mercs2_formats::anim::QsTransform {
    let n = q.rotation.iter().map(|c| c * c).sum::<f32>().sqrt();
    q.rotation = q.rotation.map(|c| c / n);
    q
}

/// The largest difference of two node matrices.
fn apart(a: &[[f32; 4]; 4], b: &[[f32; 4]; 4]) -> f32 {
    a.iter().flatten().zip(b.iter().flatten()).map(|(x, y)| (x - y).abs()).fold(0.0, f32::max)
}

/// `mrxactionhijack.lua:464` on the AMX30's driver hatch: the clip's bones move to its sample, it holds its last
/// frame, `StopAnimationChannel` (`:1075`) puts the reference pose back on the next frame, and a second clip with
/// the token blends over the first.
#[test]
fn the_shipped_hijack_call_moves_holds_and_releases_the_vehicle() {
    let (scene, model) = Scene::new();
    let path = wad_path();
    let mut w = mercs2_engine::wad::open(&path).unwrap_or_else(|e| panic!("open {path}: {e}"));
    let rig = mercs2_engine::game_world::civ_skeleton_of(&mut w, model).unwrap_or_else(|e| panic!("{e}")).rig;
    let (asset, clip) = load_clip(&mut w, pandemic_hash_m2(GET_IN)).unwrap_or_else(|e| panic!("{e}"));
    let bone_of: Vec<usize> = asset.clip.track_bones[..clip.num_tracks]
        .iter()
        .map(|h| rig.iter().position(|b| b.name_hash == *h).expect("every track's bone is on the AMX30"))
        .collect();
    // The animated bones and what hangs under them.
    let mut moves = vec![false; rig.len()];
    for b in 0..rig.len() {
        moves[b] = bone_of.contains(&b) || usize::try_from(rig[b].parent).is_ok_and(|p| moves[p]);
    }
    let reference = compose(&rig, &bind_qs(&rig));
    // The pose with the clip's sample at `time` on its bones.
    let at = |time: f32| {
        let mut local = bind_qs(&rig);
        for (track, q) in clip.sample_local(time).iter().enumerate() {
            local[bone_of[track]] = unit(*q);
        }
        compose(&rig, &local).nodes
    };
    let near = |got: &[[[f32; 4]; 4]], want: &[[[f32; 4]; 4]], what: &str| {
        for (b, (g, w)) in got.iter().zip(want).enumerate() {
            assert!(apart(g, w) < 1e-3, "{what}: bone {b} is {g:?}, the clip has {w:?}");
        }
    };
    let untouched = |got: &[[[f32; 4]; 4]]| {
        for (b, (g, r)) in got.iter().zip(&reference.nodes).enumerate().filter(|(b, _)| !moves[*b]) {
            assert_eq!(g, r, "bone {b}, which the clip does not animate");
        }
    };

    scene.lua(&format!(r#"assert(Object.PlayAnimation(uVeh, "{GET_IN}", false, "hijack", 0.2, true) == true)"#));
    assert_eq!(scene.frame(), 0, "no clip event");
    let first = scene.clips();
    // Started at the frame's step and stepped once; eased in, so not yet at full weight.
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].0, DT + DT);
    assert!(first[0].1 > 0.0 && first[0].1 < 1.0, "weight {}", first[0].1);
    // One clip is normalised by its own weight (threshold 0): its sample stands whole from the first frame.
    let posed = scene.nodes();
    near(&posed, &at(first[0].0), "the first frame");
    untouched(&posed);

    // To the end and past it: the last frame is held.
    let frames = (asset.clip.duration / DT) as usize + 8;
    assert!(frames < 2000, "a clip of {} s", asset.clip.duration);
    let mut moved = 0.0f32;
    for _ in 0..frames {
        assert_eq!(scene.frame(), 0, "a held clip with no event queues none");
        let now = scene.nodes();
        moved = now.iter().zip(&reference.nodes).map(|(a, b)| apart(a, b)).fold(moved, f32::max);
    }
    assert!(moved > 0.05, "the hatch moves: {moved}");
    assert_eq!(scene.clips()[0], (asset.clip.duration, 1.0), "held at the end, eased in");
    let held = scene.nodes();
    near(&held, &at(asset.clip.duration), "the held frame");
    untouched(&held);
    for _ in 0..5 {
        scene.frame();
        assert_eq!(scene.nodes(), held, "the held pose is stable");
    }

    // A second clip with the token: it takes the place of the first over the blend.
    scene.lua(&format!(r#"assert(Object.PlayAnimation(uVeh, "{GET_IN_2}", false, "hijack", 0.2, true))"#));
    scene.frame();
    assert_eq!(scene.clips().len(), 2, "the ended clip eases out");
    for _ in 0..10 {
        scene.frame();
    }
    assert_eq!(scene.clips().len(), 1, "and is dropped once faded");

    scene.lua(r##"assert(select("#", Object.StopAnimationChannel(uVeh, "hijack")) == 0)"##);
    scene.frame();
    assert!(scene.clips().is_empty());
    assert_eq!(scene.nodes(), reference.nodes, "snapped back");
    assert_eq!(scene.ecs.borrow().get::<&SkinPalette>(scene.entity).expect("drawn").mats, reference.palette);
}

/// Per `vz_hijacks` script, the shipped vehicle models that hold its clips' bones.
const VEHICLES: [(&str, &[&str]); 26] = [
    ("hijack_ah1z", &["al_veh_helicopter_ah1z"]),
    ("hijack_amx30", &["vz_veh_tank_amx30_elite"]),
    ("hijack_huey", &["pmc_veh_helicopter_uh1huey_delivery"]),
    ("hijack_ka29b", &["ch_veh_helicopter_ka29b"]),
    ("hijack_lav3", &["al_veh_apc_lav3_mgs"]),
    ("hijack_m113", &["vz_veh_apc_m113_command"]),
    ("hijack_m1a2", &["al_veh_tank_m1a2"]),
    ("hijack_m2a3", &["al_veh_tank_m2a3"]),
    ("hijack_m551", &["gr_veh_tank_m551sheridan"]),
    ("hijack_md500", &["oc_veh_helicopter_md500"]),
    ("hijack_mi26", &["vz_veh_helicopter_mi26_halo"]),
    ("hijack_mi35", &["vz_veh_helicopter_mi35hind_solano"]),
    ("hijack_mi35_solano", &["vz_veh_helicopter_mi35hind_solano"]),
    ("hijack_pgz95", &["ch_veh_tank_pgz95", "ch_veh_tank_pgz95_command"]),
    ("hijack_plz45", &["ch_veh_tank_plz45b"]),
    ("hijack_scorpion90", &["vz_veh_tank_scorpion90"]),
    ("hijack_wz10", &["oc_veh_helicopter_wz10"]),
    ("hijack_wz551", &["ch_veh_apc_wz551"]),
    ("hijack_zbd2000", &["ch_veh_apc_zbd2000"]),
    ("hijack_ztz63a", &["ch_veh_tank_ztz63a"]),
    ("hijack_ztz98", &["ch_veh_tank_ztz98"]),
    ("hijack_alouette3", &["vz_veh_helicopter_alouetteiii", "pr_veh_helicopter_alouetteiii"]),
    ("hijack_amx30aa", &["vz_veh_tank_amx30_aa"]),
    ("hijack_banktruck", &["civ_veh_truck_bank"]),
    ("hijack_mh53j", &["al_veh_helicopter_mh53pavelow"]),
    ("hijack_stingrayii", &["global_veh_stingray"]),
];

/// Every hijack clip with a track on its script's vehicle poses that model: the held frame is the clip's last sample
/// over the reference pose, and `StopAllAnimation` puts the reference pose back.
#[test]
fn every_hijack_clip_with_a_vehicle_poses_it() {
    use mercs2_engine::object_anim::ObjectAnimations;
    use mercs2_script::bindings::ObjectAnimation;
    let path = wad_path();
    let mut w = mercs2_engine::wad::open(&path).unwrap_or_else(|e| panic!("open {path}: {e}"));
    let mut vehicles = std::collections::BTreeMap::new();
    for &name in VEHICLES.iter().flat_map(|(_, models)| models.iter()) {
        let model = pandemic_hash_m2(name);
        let skeleton = mercs2_engine::game_world::civ_skeleton_of(&mut w, model).unwrap_or_else(|e| panic!("{name}: {e}"));
        vehicles.insert(name, (model, skeleton));
    }
    let mut anims = ObjectAnimations::default();
    let (mut posed, mut moved, mut used) = (0, 0, std::collections::BTreeSet::new());
    for (name, script) in &hijack_clips() {
        let Some((_, models)) = VEHICLES.iter().find(|(s, _)| s == script) else { continue };
        let (asset, clip) = load_clip(&mut w, pandemic_hash_m2(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
        let tracks = &asset.clip.track_bones[..clip.num_tracks];
        let hits = |vehicle: &str| tracks.iter().filter(|h| vehicles[vehicle].1.bone_hashes.contains(h)).count();
        let vehicle = models.iter().copied().max_by_key(|v| hits(v)).expect("a model per script");
        if hits(vehicle) == 0 {
            println!("{name}: no track on {vehicle}");
            continue;
        }
        let (model, skeleton) = &vehicles[vehicle];
        let what = format!("{name} on {vehicle}");
        let rig = &skeleton.rig;
        let mut local = bind_qs(rig);
        for (hash, q) in tracks.iter().zip(clip.sample_local(clip.duration)) {
            if let Some(bone) = skeleton.bone_hashes.iter().position(|b| b == hash) {
                local[bone] = unit(q);
            }
        }
        let want = compose(rig, &local).nodes;
        let reference = compose(rig, &bind_qs(rig)).nodes;

        let mut world = mercs2_core::World::new();
        let entity = world.spawn((ModelRef { model: *model }, SkinPalette::default()));
        let play = ObjectAnimation::Play { object: 1, clip: name.clone(), hold: true, token: String::new(), blend: 0.0, from_time: false };
        anims.call(&mut w, &mut world, Some(entity), 1, &play, DT);
        assert!(anims.step(&mut world, clip.duration + 1.0).is_empty(), "{what}: no event");
        let standing = anims.standing(&mut world);
        assert_eq!(standing.len(), 1, "{what}");
        for (b, (got, want)) in standing[0].2.nodes.iter().zip(&want).enumerate() {
            assert!(apart(got, want) < 1e-3, "{what}: bone {b} is {got:?}, the clip has {want:?}");
        }
        moved += usize::from(want.iter().zip(&reference).any(|(a, b)| apart(a, b) > 1e-3));
        anims.call(&mut w, &mut world, Some(entity), 1, &ObjectAnimation::StopAll { object: 1 }, DT);
        assert_eq!(anims.standing(&mut world)[0].2.nodes, reference, "{what}: released");
        assert!(anims.standing(&mut world).is_empty(), "{what}: and then left alone");
        posed += 1;
        used.insert(vehicle);
    }
    println!("{posed} clips posed on {} vehicles, {moved} of them end away from the reference pose", used.len());
    // The two others have one track each, on a bone their vehicle's skeleton does not hold.
    assert_eq!(posed, 243);
}

/// "LAVIII (MGS)", a car, and the clips `hijack_lav3.lua` plays on it.
const LAV3: u32 = 0x8000_85B3;
const LAV3_CLIPS: [&str; 3] = [
    "all_LAV3_driverdoor_actionhijack_getin_section01_fb",
    "all_LAV3_driverdoor_actionhijack_getin_failsection01_fb",
    "all_LAV3_driverdoor_actionhijack_getin_section02_fb",
];

/// The list an entity's controllers are in is sorted by vtable slot 7 (`0x685BF5..0x685C08`): the clips `0xBCD358`
/// answer 8 (`0x69F790`), the wheel pose `0xBCD490` answers 10 (`0x68EAE0`), so the exe poses the wheels after the
/// clips. A LAV3 whose clip keys its wheel bones keeps their sag, steer and spin while the clip is held.
#[test]
fn a_held_clip_leaves_the_cars_wheels_to_the_wheel_pose() {
    let hijack = hijack_clips();
    let (scene, model, templates) = Scene::of(LAV3);
    let path = wad_path();
    let mut w = mercs2_engine::wad::open(&path).unwrap_or_else(|e| panic!("open {path}: {e}"));
    let rig = mercs2_engine::game_world::civ_skeleton_of(&mut w, model).unwrap_or_else(|e| panic!("{e}")).rig;
    let at = |hash: u32| rig.iter().position(|b| b.name_hash == hash).unwrap_or_else(|| panic!("no node 0x{hash:08X}"));
    let rest = compose(&rig, &bind_qs(&rig));
    let records = &templates.wheels;
    assert!(records.len() >= 4, "{} wheel records", records.len());
    // Each wheel 0.1 m below its reference middle, turned about its axle, the first two steered; the bones are the
    // record's, a `Vis*Bone` of 0 being the `SuspBone` (`0x44E096..0x44E0C0`).
    let or = |bone: u32, susp: u32| if bone == 0 { susp } else { bone };
    let wheels: Vec<ShownWheel> = records
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let position_bone = or(r.vis_pos_bone, r.susp_bone);
            let mut position = rest.model[at(position_bone)].translation;
            position[1] -= 0.1;
            let (yaw_bone, spin_bone) = (or(r.vis_yaw_bone, r.susp_bone), or(r.vis_rot_bone, r.susp_bone));
            ShownWheel { position, yaw: (i < 2).then_some(0.3), spin: 1.0, position_bone, yaw_bone, spin_bone }
        })
        .collect();
    let driven = pose_wheels(&rig, &bind_qs(&rig), &wheels);
    let wheel_nodes: std::collections::BTreeSet<usize> = wheels.iter().flat_map(|w| [w.position_bone, w.yaw_bone, w.spin_bone]).map(at).collect();
    for &b in &wheel_nodes {
        assert!(apart(&driven.nodes[b], &rest.nodes[b]) > 0.05, "the control: the wheel pose moves node {b}");
    }
    scene.ecs.borrow_mut().insert_one(scene.entity, ShownWheels(wheels)).expect("the car");

    for name in LAV3_CLIPS {
        assert_eq!(hijack.get(name).map(String::as_str), Some("hijack_lav3"), "{name}");
        let (asset, clip) = load_clip(&mut w, pandemic_hash_m2(name)).unwrap_or_else(|e| panic!("{e}"));
        let tracks = &asset.clip.track_bones[..clip.num_tracks];
        let keyed = wheel_nodes.iter().filter(|&&b| tracks.contains(&rig[b].name_hash)).count();
        assert!(keyed > 0, "{name}: the clip keys wheel nodes");
        scene.lua(&format!(r#"assert(Object.PlayAnimation(uVeh, "{name}", false, "hijack", 0.2, true))"#));
        // Every frame of the clip and some of the held one. A clip may end where it began, so the other nodes are
        // looked at over the whole run.
        let mut moved = 0.0f32;
        for _ in 0..(clip.duration / DT) as usize + 8 {
            scene.frame();
            for (b, (got, want)) in scene.nodes().iter().zip(&driven.nodes).enumerate() {
                if wheel_nodes.contains(&b) {
                    assert!(apart(got, want) < 1e-3, "{name}: node {b} is {got:?}, the wheel pose has {want:?}");
                } else {
                    moved = moved.max(apart(got, want));
                }
            }
        }
        assert_eq!(scene.clips(), [(clip.duration, 1.0)], "{name}: held");
        assert!(moved > 0.05, "{name}: and the clip still poses the rest: {moved}");
        scene.lua(r##"Object.StopAllAnimation(uVeh)"##);
        scene.frame();
        assert_eq!(scene.nodes(), driven.nodes, "{name}: released, the wheels as they were");
    }

    // A car with no bone controllers is posed by the animation pass's other car query, which writes the palette only.
    scene.ecs.borrow_mut().remove_one::<mercs2_engine::prop_runtime::PropRuntime>(scene.entity).expect("the LAV3's bone controllers");
    let name = LAV3_CLIPS[0];
    let (_, clip) = load_clip(&mut w, pandemic_hash_m2(name)).unwrap_or_else(|e| panic!("{e}"));
    scene.lua(&format!(r#"assert(Object.PlayAnimation(uVeh, "{name}", false, "hijack", 0.2, true))"#));
    let mut moved = 0.0f32;
    for _ in 0..(clip.duration / DT) as usize + 8 {
        scene.frame();
        let palette = scene.ecs.borrow().get::<&SkinPalette>(scene.entity).expect("posed").mats.clone();
        assert_eq!(palette.len(), driven.palette.len());
        for (b, (got, want)) in palette.iter().zip(&driven.palette).enumerate() {
            if wheel_nodes.contains(&b) {
                assert!(apart(got, want) < 1e-3, "no controllers: bone {b} is {got:?}, the wheel pose has {want:?}");
            } else {
                moved = moved.max(apart(got, want));
            }
        }
    }
    assert!(moved > 0.05, "no controllers: and the clip poses the rest: {moved}");
}

/// The roof gun's controller `BoneCtrlPhysicsActor` answers 1 in slot 7 (`0x685EC0`, the record's first word), below
/// the clips' 8: a LAV3 turret the player has turned comes to what a held clip keys, on each of the passes that pose
/// a car (its bone controllers with wheels, wheels alone) and on the pass of an entity with neither.
#[test]
fn a_held_clip_lies_over_a_turned_turret() {
    let (scene, model, records) = Scene::of(LAV3);
    let path = wad_path();
    let mut w = mercs2_engine::wad::open(&path).unwrap_or_else(|e| panic!("open {path}: {e}"));
    let rig = mercs2_engine::game_world::civ_skeleton_of(&mut w, model).unwrap_or_else(|e| panic!("{e}")).rig;
    let (asset, clip) = load_clip(&mut w, pandemic_hash_m2(LAV3_CLIPS[0])).unwrap_or_else(|e| panic!("{e}"));
    let turret = records.turret.expect("the LAV3's Turret record");
    let tracks = &asset.clip.track_bones[..clip.num_tracks];
    let bones = [turret.bone_yaw, turret.bone_pitch].map(|h| {
        assert!(tracks.contains(&h), "the clip keys 0x{h:08X}");
        rig.iter().position(|b| b.name_hash == h).expect("the turret's node")
    });
    let turned = ShownTurrets(vec![ShownTurret { yaw_bone: turret.bone_yaw, pitch_bone: turret.bone_pitch, yaw: 0.7, pitch: 0.3 }]);
    let play = format!(r#"assert(Object.PlayAnimation(uVeh, "{}", false, "hijack", 0.2, true))"#, LAV3_CLIPS[0]);
    // The palette: every pass writes it, the pass of wheels alone writes no node matrices.
    let palette = || scene.ecs.borrow().get::<&SkinPalette>(scene.entity).expect("drawn").mats.clone();
    let held = || {
        scene.lua(&play);
        for _ in 0..(clip.duration / DT) as usize + 8 {
            scene.frame();
        }
        let posed = palette();
        scene.lua("Object.StopAllAnimation(uVeh)");
        scene.frame();
        posed
    };
    scene.ecs.borrow_mut().insert_one(scene.entity, ShownWheels(Vec::new())).expect("the car");
    for pass in ["bone controllers and wheels", "wheels", "neither"] {
        match pass {
            "wheels" => drop(scene.ecs.borrow_mut().remove_one::<mercs2_engine::prop_runtime::PropRuntime>(scene.entity).expect("the LAV3's doors")),
            "neither" => drop(scene.ecs.borrow_mut().remove_one::<ShownWheels>(scene.entity).expect("its wheels")),
            _ => {}
        }
        // The last clip of the pass before is gone: no turret, then the turret turned, with no clip.
        let _ = scene.ecs.borrow_mut().remove_one::<ShownTurrets>(scene.entity);
        let straight = held();
        scene.frame();
        let at_rest = palette();
        scene.ecs.borrow_mut().insert_one(scene.entity, turned.clone()).expect("the car");
        // The last pass leaves an entity with no clip alone, so its turret is seen after the clip.
        let under = held();
        for b in bones {
            assert!(apart(&under[b], &straight[b]) < 1e-5, "{pass}: the held clip has node {b}, {:?} for {:?}", under[b], straight[b]);
        }
        if pass != "neither" {
            let after = palette();
            for b in bones {
                assert!(apart(&after[b], &at_rest[b]) > 0.05, "{pass}: the control: the turned turret stands on node {b}");
            }
        }
    }
}

/// `wifbriefingdata.lua`'s one actor that is not a human, the hero's chair: it is awake as `Pg.Spawn` returns, so
/// `Object.PlayAnimation` starts its six clips, and each, with no event, poses the chair's model.
#[test]
fn the_briefing_chair_clips_pose_the_chair() {
    use mercs2_engine::object_anim::ObjectAnimations;
    use mercs2_script::bindings::ObjectAnimation;
    const CHAIR: &str = "_aloutpost_interior_herochair";
    let (scene, _) = Scene::new();
    let path = wad_path();
    let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let key = templates.names.iter().find(|(_, n)| n.eq_ignore_ascii_case(CHAIR)).expect("the chair's template").0;
    let model = *templates.models.get(&key).expect("the chair's ModelName");
    let mut w = mercs2_engine::wad::open(&path).unwrap_or_else(|e| panic!("open {path}: {e}"));
    let skeleton = mercs2_engine::game_world::civ_skeleton_of(&mut w, model).unwrap_or_else(|e| panic!("{e}"));
    let rig = &skeleton.rig;
    let reference = compose(rig, &bind_qs(rig)).nodes;
    let mut anims = ObjectAnimations::default();
    let mut moved = 0;
    for name in ["HeroChair-Chris", "HeroChair-Jennifer", "HeroChair-Mattias", "No_HeroChair-Chris", "No_HeroChair-Jennifer", "No_HeroChair-Mattias"] {
        let name = format!("ALL01_Contract_Briefing_{name}");
        scene.lua(&format!(r#"local u = Pg.Spawn("{CHAIR}", 105, 0, 100); assert(Object.PlayAnimation(u, "{name}", false, nil, 0, true) == true)"#));
        assert_eq!(clip_event_list(&mut w, pandemic_hash_m2(&name)).unwrap_or_else(|e| panic!("{name}: {e}")), [], "{name}");
        let (asset, clip) = load_clip(&mut w, pandemic_hash_m2(&name)).unwrap_or_else(|e| panic!("{name}: {e}"));
        let tracks = &asset.clip.track_bones[..clip.num_tracks];
        let mut local = bind_qs(rig);
        let mut hits = 0;
        for (hash, q) in tracks.iter().zip(clip.sample_local(clip.duration)) {
            if let Some(bone) = skeleton.bone_hashes.iter().position(|b| b == hash) {
                local[bone] = unit(q);
                hits += 1;
            }
        }
        assert!(hits > 0, "{name}: no track on the chair");
        let want = compose(rig, &local).nodes;
        let mut world = mercs2_core::World::new();
        let entity = world.spawn((ModelRef { model }, SkinPalette::default()));
        let play = ObjectAnimation::Play { object: 1, clip: name.clone(), hold: true, token: String::new(), blend: 0.0, from_time: false };
        anims.call(&mut w, &mut world, Some(entity), 1, &play, DT);
        assert!(anims.step(&mut world, clip.duration + 1.0).is_empty(), "{name}: no event");
        let standing = anims.standing(&mut world);
        assert_eq!(standing.len(), 1, "{name}");
        for (b, (got, want)) in standing[0].2.nodes.iter().zip(&want).enumerate() {
            assert!(apart(got, want) < 1e-3, "{name}: bone {b} is {got:?}, the clip has {want:?}");
        }
        moved += usize::from(want.iter().zip(&reference).any(|(a, b)| apart(a, b) > 1e-3));
        println!("{name}: {hits} of {} tracks on the chair", tracks.len());
    }
    println!("{moved} of the six end away from the reference pose");
}

/// The briefing's `Player1` and `Starter` go to `Human.PlayRawAnimation` because they carry the `Human` label
/// (`mrxbriefing.lua:1663`); their clips, which have events, never reach `Object.PlayAnimation`.
#[test]
fn the_heroes_and_starters_are_human() {
    let (scene, _) = Scene::new();
    for (i, name) in [
        "Mattias", "Chris", "Jen","Allied Boss (Invincible)", "Allied Starter 01", "Allied Starter 02", "Allied Starter 04", "Allied Starter 05",
        "Chinese Boss (Invincible)", "Chinese Starter 03", "Chinese Starter 04", "Guerilla Boss", "Guerilla Starter 01", "Guerilla Starter 03",
        "Guerilla Starter 04", "Guerilla Starter 05", "OC Executive (Shredder)", "OC Starter 1", "OC Starter 2", "OC Starter 3", "OC Starter 4",
        "Pirate Starter 01", "Pirate Starter 03", "Pirate Starter 04",
    ]
    .iter()
    .enumerate()
    {
        let x = 110.0 + 2.0 * i as f32;
        scene.lua(&format!(r#"local u = Pg.Spawn("{name}", {x}, 0, 100); assert(u, "no spawn of {name}"); assert(Object.HasLabel(u, "Human"), "no Human label on {name}")"#));
    }
}

/// `StopAnimation` and `StopAllAnimation` drop clips at once, a clip that does not load plays nothing, and a
/// `nil` token leaves the start flag false (`mrxbriefing.lua:1668`).
#[test]
fn the_other_stops_and_a_missing_clip() {
    let (scene, model) = Scene::new();
    let path = wad_path();
    let mut w = mercs2_engine::wad::open(&path).unwrap_or_else(|e| panic!("open {path}: {e}"));
    let rig = mercs2_engine::game_world::civ_skeleton_of(&mut w, model).unwrap_or_else(|e| panic!("{e}")).rig;
    // A key with no SceneObject row: `0x685B60` adds no controller.
    scene.sh.lua().globals().set("uNone", Guid(0x4FFF_FFFF)).unwrap_or_else(|e| panic!("{e}"));
    scene.lua(&format!(r#"assert(Object.PlayAnimation(uNone, "{GET_IN}", false) == false)"#));
    scene.lua(r#"assert(Object.PlayAnimation(uVeh, "no_such_clip", false) == true)"#);
    scene.frame();
    assert!(scene.clips().is_empty());

    scene.lua(&format!(r#"Object.PlayAnimation(uVeh, "{GET_IN}", false, nil, 0, true)"#));
    scene.frame();
    assert_eq!(scene.clips(), [(DT, 1.0)], "from 0, no easing");
    scene.lua(&format!(r#"Object.PlayAnimation(uVeh, "{GET_IN_2}", false)"#));
    scene.frame();
    assert_eq!(scene.clips().len(), 2, "with no token the clips stack");
    scene.lua(&format!(r#"Object.StopAnimation(uVeh, "{GET_IN}")"#));
    scene.frame();
    assert_eq!(scene.clips().len(), 1);
    scene.lua("Object.StopAllAnimation(uVeh)");
    scene.frame();
    assert!(scene.clips().is_empty());
    assert_eq!(scene.nodes(), compose(&rig, &bind_qs(&rig)).nodes, "the reference pose");
}
