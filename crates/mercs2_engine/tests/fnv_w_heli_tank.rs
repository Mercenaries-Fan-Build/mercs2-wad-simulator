//! Vehicle engines from the seat to the mixer, on the retail data, through the script host.
//!
//! The speeds the models read are the exe's: link 0's velocity along the axes of the ENTITY's rotation (`0x430950`,
//! `0x430990` over `0x4303C0` -> `0x433C90`).
//!
//! Game-gated: built by the `retail` feature, reads the retail `vz.wad` named by the repo-root
//! `.mercs2-local.toml`, and fails when it is absent.
#![cfg(feature = "retail")]

use std::{cell::RefCell, rc::Rc};

use mercs2_engine::asset::AssetSource;
use mercs2_engine::audio::vehicle_engine::NO_PARAM;
use mercs2_engine::audio::Listener;
use mercs2_engine::havok::{self, HavokGame};
use mercs2_engine::physics::hkp::buoyancy::BuoyancyWater;
use mercs2_engine::physics::hkp::HavokWorld;
use mercs2_engine::script::{EngineHost, Guid, ScriptHost};
use mercs2_engine::script_host::GameScriptHost;
use mercs2_formats::hash::pandemic_hash_m2;
use mercs2_formats::sound_table::SoundTables;

/// The mid-mission player's car, its sound set, the loop it has for anybody else, and its top speed.
const CAR: u32 = 0x8000_63D8;
const CAR_LOOP: u32 = 0xEA05_46E8;
const CAR_TOP_SPEED: f32 = 28.0;
/// The tables' "no sound" cue.
const NO_SOUND: u32 = 0xBA71_C11C;
/// The parameter that is the share of the top speed.
const SPEED: u32 = 0x15BA_509E;
const POS: [f32; 3] = [2305.8, -33.7, 1516.1];
const DT: f32 = 1.0 / 30.0;
const SOMEONE_ELSE: u32 = 0x4001_2345;

/// No water: nothing here floats.
struct Dry;

impl BuoyancyWater for Dry {
    fn full(&self, _: [f32; 3]) -> Option<f32> {
        None
    }
    fn first(&self, _: [f32; 3]) -> Option<f32> {
        None
    }
}

struct Rig {
    host: Rc<RefCell<GameScriptHost>>,
    lua: ScriptHost,
    ecs: Rc<RefCell<mercs2_core::World>>,
    game: HavokGame,
    havok: HavokWorld,
    vehicle: u32,
    /// The sound sets' cues by action, from the `Sounds` tables.
    sounds: SoundTables,
    /// Each frame steps the Havok world, without gravity, so that the vehicle stays by the listener.
    steps: bool,
}

impl Rig {
    /// The local player's character and somebody else's beside a vehicle of `template`, with the sound and engine tables
    /// loaded.
    fn new(template: u32, steps: bool) -> Rig {
        let path = mercs2_formats::game_paths::local_config_vz_wad(std::path::Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap_or_else(|e| panic!("{e}"));
        let path = path.to_str().expect("UTF-8 path").to_string();
        let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
        let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
        let mut table = |name| assets.resolve(pandemic_hash_m2("animationtable"), pandemic_hash_m2(name)).unwrap_or_else(|e| panic!("{e}"));
        let sounds = SoundTables::from_containers(table("Sounds").as_deref(), table("SoundsAppendix").as_deref()).unwrap_or_else(|e| panic!("{e}"));
        let data = mercs2_engine::game_world::load_streaming_world_data(&path, templates, &mercs2_engine::render::LoadProgress::new(8)).unwrap_or_else(|e| panic!("{e}"));
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let (guids, ecs) = (host.borrow().guids(), Rc::new(RefCell::new(mercs2_core::World::new())));
        host.borrow_mut().attach_world(ecs.clone());
        let lua = ScriptHost::bare().expect("a script host");
        lua.register_engine(host.clone()).expect("the bindings");
        lua.exec("Player.BindToLocal(0, 0)", "@join").expect("the join");
        let stream = data.into_streaming_world(guids.clone(), Some(ecs.clone()), Rc::new(RefCell::new(0)), mercs2_engine::scene::WorldScope::new()).1;
        let stream = Rc::new(RefCell::new(stream));
        let mut game = HavokGame::default();
        {
            let mut h = host.borrow_mut();
            h.attach_stream(stream.clone());
            h.attach_sound_assets(Rc::new(RefCell::new(assets)));
            h.attach_winches(game.winches.clone());
            for table in ["Sounds", "SoundsAppendix", "VehicleEngines"] {
                h.request_sound_table(table, "animationtable", true);
            }
            for wave in [false, true] {
                assert!(h.sound_bank_op_with_callback("veh_shared", wave, true, 1));
            }
            h.audio().borrow_mut().set_listener(0, Listener::from_record(POS.into(), [0.0, 0.0, 0.0, 1.0], POS.into(), 0.0));
            h.audio().borrow_mut().set_rng_seed(1);
        }
        game.guids = Some(guids.clone());
        stream.borrow_mut().step_headless(POS, &|_| false).unwrap_or_else(|e| panic!("{e}"));
        let hero = u32::try_from(host.borrow().hero_key()).expect("a 32-bit key");
        for character in [hero, SOMEONE_ELSE] {
            guids.borrow_mut().set_scene(character, mercs2_core::SceneRow { pos: POS, quat: [0.0, 0.0, 0.0, 1.0], template: 0, state: 2 });
            let e = ecs.borrow_mut().spawn((mercs2_engine::combat::components::RuntimeInventory::default(), mercs2_core::Health { cur: 100.0, max: 100.0 }));
            host.borrow().bind_entity(u64::from(character), e);
        }
        let key = {
            let mut s = stream.borrow_mut();
            let key = s.spawn_unit(template, POS, [0.0, 0.0, 0.0, 1.0], 1).unwrap_or_else(|e| panic!("{e}")).expect("a key");
            s.physics_headless().unwrap_or_else(|e| panic!("{e}"));
            s.collision_headless().unwrap_or_else(|e| panic!("{e}"));
            key
        };
        for (name, key) in [("uVehicle", key), ("uHero", hero), ("uOther", SOMEONE_ELSE)] {
            lua.lua().globals().set(name, Guid(u64::from(key))).expect("a global");
        }
        let mut havok = HavokWorld::default();
        havok.world.gravity = [0.0; 4];
        {
            let mut world = ecs.borrow_mut();
            let e = stream.borrow().entity_of_key(key).expect("the vehicle's entity is made at its activation");
            world.insert_one(e, mercs2_core::Health { cur: 75.0, max: 150.0 }).expect("the vehicle's entity");
            host.borrow().bind_entity(u64::from(key), e);
            game.sync_boats(&mut world, &mut havok).unwrap_or_else(|e| panic!("{e}"));
            game.sync_cars(&mut world, &mut havok).unwrap_or_else(|e| panic!("{e}"));
            game.sync_tanks(&mut world, &mut havok).unwrap_or_else(|e| panic!("{e}"));
            game.sync_helis(&mut world, &mut havok).unwrap_or_else(|e| panic!("{e}"));
            game.flush(&mut havok);
        }
        let mut rig = Rig { host, lua, ecs, game, havok, vehicle: key, sounds, steps };
        rig.frames(2);
        rig
    }

    /// The physics and sound halves of `n` game frames, in the game's order (`world.rs`). Returns the loudest mixed sample.
    fn frames(&mut self, n: usize) -> i32 {
        let audio = self.host.borrow().audio();
        let mut peak = 0;
        for _ in 0..n {
            let (ecs, guids) = (self.ecs.clone(), self.host.borrow().guids());
            mercs2_engine::riding::drain_seat_changes(&self.host, &ecs, &guids, &mut self.game, &mut self.havok).unwrap_or_else(|e| panic!("{e}"));
            if self.steps {
                havok::step(&mut self.havok, &mut self.game, &mut ecs.borrow_mut(), &Dry, DT, &mut |_, _, _| Ok(())).unwrap_or_else(|e| panic!("{e}"));
                mercs2_engine::riding::scene_follows_vehicles(&ecs.borrow(), &mut guids.borrow_mut());
            }
            self.host.borrow_mut().serve_sound_banks().unwrap_or_else(|e| panic!("{e}"));
            self.host.borrow_mut().update_sound_events(&mut self.game, &self.havok, DT).unwrap_or_else(|e| panic!("{e}"));
            self.host.borrow().update_sound_emitters(DT);
            audio.borrow_mut().tick(DT);
            let mix = audio.borrow_mut().render(1600);
            peak = peak.max(mix.iter().map(|s| i32::from(*s).abs()).max().unwrap_or(0));
        }
        peak
    }

    /// `who` (a global) takes the driver's seat.
    fn enter(&self, who: &str) {
        self.lua.exec(&format!("assert(Vehicle.Enter(uVehicle, {who}, \"d\"))"), "@enter").unwrap_or_else(|e| panic!("{e}"));
    }

    fn cues(&self) -> Vec<u32> {
        self.host.borrow().audio().borrow().object_cues(u64::from(self.vehicle))
    }

    fn param(&self, hash: u32) -> Option<f32> {
        self.host.borrow().audio().borrow().object_param(u64::from(self.vehicle), hash)
    }

    /// The cue the `Sounds` tables have for `action` of `set`.
    fn cue(&self, set: u32, action: u32) -> Option<u32> {
        self.sounds.cue(set, action, NO_PARAM).filter(|&c| c != 0 && c != NO_SOUND)
    }
}

/// A car whose body is turned a quarter against its entity and goes along the entity's forward: the share of the top speed
/// is the whole velocity's (slot `0x430950` takes the entity's axis), where the body's axis would give none.
#[test]
fn a_cars_speed_is_along_its_entitys_forward() {
    let mut rig = Rig::new(CAR, false);
    rig.enter("uOther");
    rig.frames(30);
    assert!(rig.cues().contains(&CAR_LOOP), "{:08X?}", rig.cues());
    let body = rig.game.car(rig.vehicle).expect("the car").bodies[0];
    let motion = rig.havok.motion_mut(body);
    (motion.rotation[0], motion.rotation[2]) = ([0.0, 0.0, -1.0, 0.0], [1.0, 0.0, 0.0, 0.0]);
    motion.linear_velocity = [0.0, 0.0, 10.0, 0.0];
    rig.frames(10);
    let share = rig.param(SPEED).expect("the loop reads the speed");
    assert!((share - 10.0 / CAR_TOP_SPEED).abs() < 1e-4, "{share}");
}
