#![cfg(feature = "retail")]
//! `Object.PlayAnimation` and its stops on a shipped vehicle of the retail `vz.wad`, through the Lua bindings, the
//! script host and the streaming world's animation pass.
//!
//! Game-gated: built by the `retail` feature.

use std::{cell::RefCell, path::Path, rc::Rc};

use mercs2_core::{ModelRef, NodeMatrices, SkinPalette};
use mercs2_engine::asset::AssetSource;
use mercs2_engine::game_world::{clip_event_list, load_clip, StreamingWorld};
use mercs2_engine::object_anim::ObjectAnimationController;
use mercs2_engine::pose::{bind_qs, compose};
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
    let scripts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../mercs2_script/corpus/mercs2-luacd/src/vz_hijacks");
    let mut clips = std::collections::BTreeSet::new();
    for entry in std::fs::read_dir(&scripts).unwrap_or_else(|e| panic!("{}: {e}", scripts.display())) {
        let path = entry.expect("a directory entry").path();
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        clips.extend(text.lines().filter(|l| l.starts_with("local door_anim_")).filter_map(|l| l.split('"').nth(1)).map(str::to_string));
    }
    assert!(clips.len() > 200, "{} clip names read", clips.len());
    let path = wad_path();
    let mut w = mercs2_engine::wad::open(&path).unwrap_or_else(|e| panic!("open {path}: {e}"));
    for name in &clips {
        let hash = pandemic_hash_m2(name);
        load_clip(&mut w, hash).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(clip_event_list(&mut w, hash).unwrap_or_else(|e| panic!("{name}: {e}")), [], "{name}");
    }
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
        let path = wad_path();
        let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
        let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
        let model = *templates.models.get(&TEMPLATE).expect("the template's ModelName");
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
        let key = sw.borrow_mut().spawn(TEMPLATE, pos, 0.0, false, false).unwrap_or_else(|e| panic!("{e}")).expect("a key");
        let entity = guids.borrow().entity_of(key).expect("the vehicle's entity");
        ecs.borrow_mut().insert(entity, (ModelRef { model }, SkinPalette::default())).expect("the entity");
        sh.lua().globals().set("uVeh", Guid(u64::from(key))).unwrap_or_else(|e| panic!("{e}"));
        (Scene { sw, host, sh, ecs, entity }, model)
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
            local[bone_of[track]] = *q;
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

/// `StopAnimation` and `StopAllAnimation` drop clips at once, a clip that does not load plays nothing, and a
/// `nil` token leaves the start flag false (`mrxbriefing.lua:1668`).
#[test]
fn the_other_stops_and_a_missing_clip() {
    let (scene, model) = Scene::new();
    let path = wad_path();
    let mut w = mercs2_engine::wad::open(&path).unwrap_or_else(|e| panic!("open {path}: {e}"));
    let rig = mercs2_engine::game_world::civ_skeleton_of(&mut w, model).unwrap_or_else(|e| panic!("{e}")).rig;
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
