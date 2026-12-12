//! A vehicle's engine from the seat to the mixer, on the retail data.
//!
//! The expected values are retail's: the records and the Speed Boat's one cue and its parameters are the captures', the
//! cues are the `Sounds` tables' rows for the boat's sound set.
//!
//! Game-gated: built by the `retail` feature, reads the retail `vz.wad` named by the repo-root
//! `.mercs2-local.toml`, and fails when it is absent.

use std::{cell::RefCell, rc::Rc};

use mercs2_engine::asset::AssetSource;
use mercs2_engine::audio::Listener;
use mercs2_engine::havok::{self, HavokGame};
use mercs2_engine::physics::hkp::HavokWorld;
use mercs2_engine::vehicle::components::{Vehicle, VehicleClass, VehicleControls};
use mercs2_engine::script::{EngineHost, Guid, ScriptHost};
use mercs2_engine::script_host::GameScriptHost;
use mercs2_engine::audio::vehicle_engine::NO_PARAM;
use mercs2_formats::hash::pandemic_hash_m2;
use mercs2_formats::sound_table::SoundTables;
use mercs2_formats::vehicle_engines::VehicleEngines;

const SPEED_BOAT: u32 = 0x8000_6A22;
const BOAT_SET: u32 = 0xF25B_4DE1;
/// `veh_boatracing`.
const BOAT_BANK: u32 = 0xA3CA_3B95;
/// The one cue on the boat's emitter record in the new-game capture.
const BOAT_OWN_LOOP: u32 = 0x4525_CD97;
/// The tables' "no sound" cue.
const NO_SOUND: u32 = 0xBA71_C11C;
/// The parameter that is the share of the top speed.
const SPEED: u32 = 0x15BA_509E;
const POS: [f32; 3] = [2305.8, -33.7, 1516.1];
const DT: f32 = 1.0 / 30.0;

fn assets() -> (String, AssetSource) {
    let path = mercs2_formats::game_paths::local_config_vz_wad(std::path::Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().expect("UTF-8 path").to_string();
    let assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    (path, assets)
}

/// The records `FUN_00605B90` built in the new-game capture (the first) and the mid-mission one (the manager
/// `[0x015386D4]`): each differs from the others in these three words only.
#[test]
fn the_engine_records_are_the_captures() {
    let (_, mut assets) = assets();
    let body = assets.resolve(pandemic_hash_m2("animationtable"), pandemic_hash_m2("VehicleEngines")).unwrap_or_else(|e| panic!("{e}")).expect("the table");
    let table = VehicleEngines::from_container(&body).unwrap_or_else(|e| panic!("{e}"));
    for (set, top_speed, load_time, compress) in [
        (BOAT_SET, 33.0, 0.25, 0.2),
        (0xCC42_4975, 30.0, 0.25, 0.4),
        (0xA3D3_64D5, 28.0, 0.25, 0.2),
        (0x882C_8C08, 100.0, 0.25, 0.2),
        (0xE9B4_1F9F, 23.0, 0.25, 0.2),
        (0x9840_173E, 35.0, 0.1, 0.2),
        (0x2CAE_EB60, 20.8, 0.25, 0.2),
        (0x01C8_CAF1, 30.0, 0.75, 0.2),
        (0x1FA7_4648, 28.0, 0.25, 0.2),
        (0x6C64_EF05, 100.0, 0.25, 0.2),
        (0xB951_F1DF, 23.0, 0.25, 0.2),
        (0x856F_C45D, 23.0, 0.1, 0.2),
        (0xB495_1F3A, 28.0, 0.25, 0.1),
    ] {
        let r = table.record(set).unwrap_or_else(|| panic!("0x{set:08X} has a row"));
        assert_eq!((r.sound_set, r.max_rpm, r.gears.len()), (set, 10000.0, 1));
        assert_eq!((r.top_speed(), r.load_transition_time, r.min_compress), (top_speed, load_time, compress), "0x{set:08X}");
        assert_eq!((r.blend_half_point, r.side_blend_half_point), (1.0, 8.0));
        let g = r.gears[0];
        assert_eq!([g.down_exit_rpm, g.down_entry_rpm, g.up_entry_rpm, g.up_exit_rpm, g.min_velocity], [0.0, 0.0, 0.0, 10000.0, 0.0]);
        assert_eq!([g.min_delay, g.max_delay, g.on_rate, g.off_rate, g.brake_rate, g.shift_rate], [1.5, 2.0, 1000.0, 1000.0, 2000.0, 2000.0]);
        assert_eq!([g.inertia, g.inertia_time, g.inertia_power], [0.8, 5.0, 2.0]);
    }
    assert!(table.record(0xDEAD_BEEF).is_none(), "no row");
}

/// The mid-mission player's car.
const CAR: u32 = 0x8000_63D8;
const CAR_SET: u32 = 0xA3D3_64D5;
/// The three cues on that car's emitter record in the capture, where the pedal is down (its actor's throttle is 1): two
/// loops and the pedal's. Then the one on the records of the set's three other cars, which somebody else drives.
const CAR_OWN_LOOPS: [u32; 2] = [0x8A31_1ED6, 0xCFAA_F998];
const CAR_PEDAL: u32 = 0xE345_E963;
const CAR_LOOP: u32 = 0xEA05_46E8;
/// An engine's loops for the player and for everybody else, its starter and its shutdown, by the tables' action.
const ENGINE_OWN: [u32; 3] = [0x8257_7648, 0x514C_1ED1, 0x6477_FFE6];
const ENGINE_ANY: [u32; 3] = [0xFBF9_A4B4, 0x8A55_F77D, 0xA1CE_D25E];
const ENGINE_SHUTDOWN: u32 = 0xC8F1_7F2A;
const THROTTLE_ON: u32 = 0xA99C_0571;
const LOAD: u32 = 0xE092_4DF9;
const SOMEONE_ELSE: u32 = 0x4001_2345;

struct Rig {
    host: Rc<RefCell<GameScriptHost>>,
    lua: ScriptHost,
    ecs: Rc<RefCell<mercs2_core::World>>,
    game: HavokGame,
    havok: HavokWorld,
    vehicle: u32,
    /// The sound set's cues by action, from the `Sounds` tables.
    sounds: SoundTables,
}

impl Rig {
    /// The local player's character and somebody else's beside a vehicle of `template`, with the sound and engine tables
    /// loaded.
    fn new(template: u32) -> Rig {
        let (path, mut assets) = assets();
        let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
        let model = assets.resolve(mercs2_formats::world_index::MODEL_TYPE_HASH, templates.models[&template]).unwrap_or_else(|e| panic!("{e}")).expect("the vehicle's model");
        let model = havok::UnitModel::from_container(&model).unwrap_or_else(|e| panic!("{e}")).expect("the vehicle's PHY2");
        let (boat, car, physics) = (templates.boats.get(&template).copied(), templates.cars.get(&template).cloned(), templates.physics.get(&template).copied().unwrap_or_default());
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
        {
            let mut h = host.borrow_mut();
            h.attach_stream(stream.clone());
            h.attach_sound_assets(Rc::new(RefCell::new(assets)));
            for table in ["Sounds", "SoundsAppendix", "VehicleEngines"] {
                h.request_sound_table(table, "animationtable", true);
            }
            for wave in [false, true] {
                assert!(h.sound_bank_op_with_callback("veh_shared", wave, true, 1));
            }
            h.audio().borrow_mut().set_listener(0, Listener::from_record(POS.into(), [0.0, 0.0, 0.0, 1.0], POS.into(), 0.0));
            h.audio().borrow_mut().set_rng_seed(1);
        }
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
        // The vehicle's actor and body, as the streamer's visual build makes them (`game_world.rs`, `spawn_visual`).
        let (mut game, mut havok) = (HavokGame::default(), HavokWorld::default());
        {
            let matrix = havok::placed_entity_matrix(POS, [0.0, 0.0, 0.0, 1.0]);
            let enable = model.enable_bits(&model.intact);
            let at = mercs2_core::Transform::from_translation(POS.into());
            let mut world = ecs.borrow_mut();
            let mut counter = 0;
            let groups = havok::groups(None, &mut counter);
            let health = mercs2_core::Health { cur: 75.0, max: 150.0 };
            let e = match (boat, car) {
                (Some(physics), _) => {
                    let (actor, body) = havok::boat(physics, &model, matrix, enable, groups, &mut None, &[]).unwrap_or_else(|e| panic!("{e}"));
                    world.spawn((at, Vehicle::new(VehicleClass::Boat, key), VehicleControls::default(), health, actor, body, havok::BoatUncrushable(false)))
                }
                (_, Some(car)) => {
                    let build = havok::car(car.records(), &model, key, &physics, matrix, enable, groups).unwrap_or_else(|e| panic!("{e}"));
                    world.spawn((at, Vehicle::new(VehicleClass::Car, key), VehicleControls::default(), health, havok::CarBuilt { build, template: car.physics }))
                }
                _ => panic!("0x{template:08X} is neither a boat nor a car"),
            };
            host.borrow().bind_entity(u64::from(key), e);
            game.sync_boats(&mut world, &mut havok).unwrap_or_else(|e| panic!("{e}"));
            game.sync_cars(&mut world, &mut havok).unwrap_or_else(|e| panic!("{e}"));
            game.flush(&mut havok);
        }
        let mut rig = Rig { host, lua, ecs, game, havok, vehicle: key, sounds };
        rig.frames(2);
        rig
    }

    /// The sound half of `n` game frames, in the game's order (`world.rs`). Returns the loudest mixed sample.
    fn frames(&mut self, n: usize) -> i32 {
        let audio = self.host.borrow().audio();
        let mut peak = 0;
        for _ in 0..n {
            let (ecs, guids) = (self.ecs.clone(), self.host.borrow().guids());
            mercs2_engine::riding::drain_seat_changes(&self.host, &ecs, &guids, &mut self.game, &mut self.havok).unwrap_or_else(|e| panic!("{e}"));
            self.host.borrow_mut().serve_sound_banks().unwrap_or_else(|e| panic!("{e}"));
            self.host.borrow_mut().update_sound_events(&mut self.game, &self.havok, DT).unwrap_or_else(|e| panic!("{e}"));
            self.host.borrow().update_sound_emitters(DT);
            audio.borrow_mut().tick(DT);
            let mix = audio.borrow_mut().render(1600);
            peak = peak.max(mix.iter().map(|s| i32::from(*s).abs()).max().unwrap_or(0));
        }
        peak
    }

    /// The vehicle's body goes `speed` m/s along its forward.
    fn speed(&mut self, speed: f32) {
        let e = self.host.borrow().guids().borrow().entity_of(self.vehicle).expect("the vehicle's entity");
        let body = self.game.car(self.vehicle).map_or_else(|| self.game.boat(e).expect("the boat's body").0, |c| c.bodies[0]);
        let motion = self.havok.motion_mut(body);
        let f = motion.rotation[2];
        motion.linear_velocity = [f[0] * speed, f[1] * speed, f[2] * speed, 0.0];
    }

    /// `who` (a global) takes the driver's seat.
    fn enter(&self, who: &str) {
        self.lua.exec(&format!("assert(Vehicle.Enter(uVehicle, {who}, \"d\"))"), "@enter").unwrap_or_else(|e| panic!("{e}"));
    }

    fn exit(&self, who: &str) {
        self.lua.exec(&format!("assert(Vehicle.Exit({who}))"), "@exit").unwrap_or_else(|e| panic!("{e}"));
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

/// The player takes the Speed Boat: its bank comes in, its engine becomes the one cue the new-game capture has on the
/// boat, its curves follow the speed, and the engine shuts down after the exit, but only once the boat has nearly stopped.
/// Controls: the empty boat is silent and has no cue, before and after.
#[test]
fn the_speed_boats_engine_runs_from_seat_to_exit() {
    let mut rig = Rig::new(SPEED_BOAT);
    assert_eq!(rig.frames(60), 0, "nobody aboard: silent");
    assert!(rig.cues().is_empty());

    rig.enter("uHero");
    rig.frames(1);
    assert!(!rig.cues().is_empty(), "it starts at once, with everybody's sounds");
    rig.frames(300);
    assert!(rig.host.borrow().audio().borrow().bank_loaded_by_hash(BOAT_BANK));
    assert_eq!(rig.cues(), [BOAT_OWN_LOOP], "the capture's one cue");
    assert!(rig.frames(30) > 0, "audible");

    assert_eq!(rig.param(SPEED), Some(0.0), "the one parameter this loop's curves read");
    rig.speed(20.0);
    rig.frames(10);
    assert_eq!(rig.param(SPEED), Some(20.0 / 33.0));

    rig.exit("uHero");
    rig.frames(60);
    assert!(rig.cues().contains(&BOAT_OWN_LOOP), "the player is out, but the boat still goes 20 m/s");
    rig.speed(1.0);
    rig.frames(30);
    assert!(!rig.cues().contains(&BOAT_OWN_LOOP), "under a twentieth of its top speed it shuts down: {:08X?}", rig.cues());
    rig.frames(600);
    assert!(rig.cues().is_empty(), "the shutdown has ended: {:08X?}", rig.cues());
    assert_eq!(rig.frames(30), 0, "silent again");
}

/// The mid-mission player's car. Somebody else drives it first: the one loop the capture has on that set's other cars, which
/// hears the speed. Then the player does: the capture's three cues, whose curves follow the pedal. Each time it stops once
/// the driver is out and the car has nearly stopped; the shutdown's cue is in the car's own bank, which only the player
/// brings in (the new-game capture does not have it, the mid-mission one does). Controls: the empty car is silent and has no cue, before, between
/// and after.
#[test]
fn a_cars_engine_runs_for_somebody_else_and_for_the_player() {
    let mut rig = Rig::new(CAR);
    let top_speed = 28.0;
    let shutdown = rig.cue(CAR_SET, ENGINE_SHUTDOWN).expect("a shutdown");
    let loops = |rig: &Rig, actions: [u32; 3]| actions.iter().filter_map(|&a| rig.cue(CAR_SET, a)).collect::<Vec<_>>();
    assert!(loops(&rig, ENGINE_ANY).contains(&CAR_LOOP), "the tables' {:08X?}", loops(&rig, ENGINE_ANY));
    let sorted = |mut cues: Vec<u32>| {
        cues.sort_unstable();
        cues
    };
    assert_eq!(sorted(loops(&rig, ENGINE_OWN)), CAR_OWN_LOOPS);
    assert_eq!(rig.cue(CAR_SET, THROTTLE_ON), Some(CAR_PEDAL));
    assert_eq!(rig.frames(60), 0, "nobody aboard: silent");
    assert!(rig.cues().is_empty());

    rig.enter("uOther");
    rig.frames(1);
    assert!(rig.cues().contains(&CAR_LOOP), "it starts at once: {:08X?}", rig.cues());
    rig.speed(10.0);
    rig.frames(300);
    assert_eq!(rig.cues(), [CAR_LOOP], "the capture's one cue");
    assert_eq!(rig.param(SPEED), Some(10.0 / top_speed), "its curves read the speed");
    assert!(rig.frames(30) > 0, "audible");
    rig.exit("uOther");
    rig.frames(30);
    assert!(rig.cues().contains(&CAR_LOOP), "the driver is out, but the car still goes 10 m/s");
    rig.speed(0.0);
    rig.frames(2);
    assert!(rig.cues().is_empty(), "it stops, with no shutdown to hear while the car's own bank is out: {:08X?}", rig.cues());
    rig.frames(60);
    assert_eq!(rig.frames(30), 0, "silent between the two");

    rig.enter("uHero");
    rig.frames(300);
    assert_eq!(sorted(rig.cues()), CAR_OWN_LOOPS, "the capture's two loops");
    assert!(rig.frames(30) > 0, "audible");
    assert_eq!((rig.param(LOAD), rig.param(SPEED)), (Some(0.0), Some(0.0)), "at rest");
    let pedal = |rig: &mut Rig, throttle: f32| rig.game.car_mut(rig.vehicle).expect("the car").actor.as_mut().expect("its actor").throttle = throttle;
    pedal(&mut rig, 1.0);
    rig.speed(14.0);
    rig.frames(30);
    assert_eq!((rig.param(LOAD), rig.param(SPEED)), (Some(1.0), Some(14.0 / top_speed)), "a second on the pedal, over the record's quarter");
    assert_eq!(sorted(rig.cues()), [CAR_OWN_LOOPS[0], CAR_OWN_LOOPS[1], CAR_PEDAL], "the capture's three cues");
    pedal(&mut rig, 0.0);
    rig.frames(30);
    assert_eq!(rig.param(LOAD), Some(0.0), "off the pedal");
    assert!(!rig.cues().contains(&CAR_PEDAL), "{:08X?}", rig.cues());

    rig.exit("uHero");
    rig.frames(30);
    assert!(CAR_OWN_LOOPS.iter().all(|c| rig.cues().contains(c)), "the player is out, but the car still goes 14 m/s: {:08X?}", rig.cues());
    rig.speed(1.0);
    rig.frames(2);
    assert!(rig.cues().contains(&shutdown) && !CAR_OWN_LOOPS.iter().any(|c| rig.cues().contains(c)), "it shuts down: {:08X?}", rig.cues());
    rig.frames(600);
    assert!(rig.cues().is_empty(), "the shutdown has ended: {:08X?}", rig.cues());
    assert_eq!(rig.frames(30), 0, "silent again");
}
