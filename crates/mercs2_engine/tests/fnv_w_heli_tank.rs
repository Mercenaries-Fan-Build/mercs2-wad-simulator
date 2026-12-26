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
/// The parameter that is the speed across, over the top speed.
const SIDE_SPEED: u32 = 0x79A9_E4CC;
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
    clock: f32,
    stream: Rc<RefCell<mercs2_engine::game_world::StreamingWorld>>,
    drive: [f32; 3],
    spin: [f32; 3],
}

/// The frame's inputs to the Havok step, as `runtime.rs` publishes them: the clock, the player table and the seats.
fn frame_inputs(stream: &Rc<RefCell<mercs2_engine::game_world::StreamingWorld>>, hero: u32, clock: f32) -> havok::CarFrameInputs {
    let seats = havok::ScriptSeats::of_stream(&stream.borrow()).with_characters(&[u64::from(hero)]).unwrap_or_else(|e| panic!("{e}"));
    let mut players = [None; havok::CAR_PLAYER_SLOTS];
    players[0] = Some(hero);
    havok::CarFrameInputs { clock: Some(clock), players: Some(players), seats: Some(seats) }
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
            game.car_inputs = frame_inputs(&stream, hero, 0.0);
            game.sync_boats(&mut world, &mut havok).unwrap_or_else(|e| panic!("{e}"));
            game.sync_cars(&mut world, &mut havok).unwrap_or_else(|e| panic!("{e}"));
            game.sync_tanks(&mut world, &mut havok).unwrap_or_else(|e| panic!("{e}"));
            game.sync_helis(&mut world, &mut havok).unwrap_or_else(|e| panic!("{e}"));
            game.flush(&mut havok);
        }
        let mut rig = Rig { host, lua, ecs, game, havok, vehicle: key, sounds, steps, clock: 0.0, stream, drive: [0.0; 3], spin: [0.0; 3] };
        rig.frames(2);
        rig
    }

    /// The vehicle's links' bodies.
    fn bodies(&self) -> Vec<usize> {
        let car = self.game.car(self.vehicle).map(|c| c.bodies.clone());
        let tank = self.game.tank(self.vehicle).map(|t| t.bodies.clone());
        let heli = self.game.heli(self.vehicle).map(|h| h.bodies.clone());
        car.or(tank).or(heli).unwrap_or_default()
    }

    /// Every link moves at `self.drive` and turns at `self.spin`: there is no ground here, so the step's forces are not
    /// left to add up.
    fn pin(&mut self) {
        for body in self.bodies() {
            let motion = self.havok.motion_mut(body);
            motion.linear_velocity = [self.drive[0], self.drive[1], self.drive[2], 0.0];
            motion.set_angular_velocity([self.spin[0], self.spin[1], self.spin[2], 0.0]);
        }
    }

    /// The physics and sound halves of `n` game frames, in the game's order (`world.rs`), the listener riding with the
    /// vehicle. Returns the mix's loudest sample and its root mean square.
    fn mixed(&mut self, n: usize) -> (i32, f64) {
        let audio = self.host.borrow().audio();
        let (mut peak, mut squares, mut samples) = (0, 0.0, 0usize);
        for _ in 0..n {
            let (ecs, guids) = (self.ecs.clone(), self.host.borrow().guids());
            mercs2_engine::riding::drain_seat_changes(&self.host, &ecs, &guids, &mut self.game, &mut self.havok).unwrap_or_else(|e| panic!("{e}"));
            if self.steps {
                let hero = u32::try_from(self.host.borrow().hero_key()).expect("a 32-bit key");
                self.clock += DT;
                self.game.car_inputs = frame_inputs(&self.stream, hero, self.clock);
                self.pin();
                havok::step(&mut self.havok, &mut self.game, &mut ecs.borrow_mut(), &Dry, DT, &mut |_, _, _| Ok(())).unwrap_or_else(|e| panic!("{e}"));
                self.pin();
                mercs2_engine::riding::scene_follows_vehicles(&ecs.borrow(), &mut guids.borrow_mut());
                let at = guids.borrow().scene(self.vehicle).map(|r| r.pos).expect("the vehicle's row");
                audio.borrow_mut().set_listener(0, Listener::from_record(at.into(), [0.0, 0.0, 0.0, 1.0], at.into(), 0.0));
            }
            self.host.borrow_mut().serve_sound_banks().unwrap_or_else(|e| panic!("{e}"));
            self.host.borrow_mut().update_sound_events(&mut self.game, &self.havok, DT).unwrap_or_else(|e| panic!("{e}"));
            self.host.borrow().update_sound_emitters(DT);
            audio.borrow_mut().tick(DT);
            let mix = audio.borrow_mut().render(1600);
            peak = peak.max(mix.iter().map(|s| i32::from(*s).abs()).max().unwrap_or(0));
            squares += mix.iter().map(|&s| f64::from(s) * f64::from(s)).sum::<f64>();
            samples += mix.len();
        }
        (peak, (squares / samples.max(1) as f64).sqrt())
    }

    /// [`Self::mixed`]'s loudest sample.
    fn frames(&mut self, n: usize) -> i32 {
        self.mixed(n).0
    }

    fn voices(&self) -> usize {
        self.host.borrow().audio().borrow().pool.active_count()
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

/// The shipped tank `ZTZ98` and its sound set.
const TANK: u32 = 0x8000_6CC8;
const TANK_SET: u32 = 0x12FF_5975;
/// The shipped helicopter `UH1 Transport (GR)` and its sound set.
const HELI: u32 = 0x8000_8205;
const HELI_SET: u32 = 0x882C_8C08;
/// An engine's loops for the player and for everybody else, its starter, its shutdown and the throttle going on, by the
/// tables' action.
const ENGINE_OWN: [u32; 3] = [0x8257_7648, 0x514C_1ED1, 0x6477_FFE6];
const ENGINE_ANY: [u32; 3] = [0xFBF9_A4B4, 0x8A55_F77D, 0xA1CE_D25E];
const ENGINE_STARTUP: u32 = 0x72B6_619E;
const ENGINE_SHUTDOWN: u32 = 0xC8F1_7F2A;
const THROTTLE_ON: u32 = 0xA99C_0571;
/// The parameters: rpm, load, how a tank turns, and a helicopter's pitch and roll.
const RPM: u32 = 0x8834_A6B4;
const LOAD: u32 = 0xE092_4DF9;
const TURNING: u32 = 0xB40E_4180;
const PITCH: u32 = 0x712B_7201;
const ROLL: u32 = 0x67CD_58DC;
/// The command slot's climb input of a helicopter.
const HELI_CLIMB: u32 = 0xE6FA_6B1B;
/// The helicopter owner's message that destroys it: its rotor runs down.
const HELI_DESTROYED: u32 = 0xC433_22C3;

impl Rig {
    /// The set's cues for `actions`, those the tables have.
    fn cues_for(&self, set: u32, actions: &[u32]) -> Vec<u32> {
        actions.iter().filter_map(|&a| self.cue(set, a)).collect()
    }

    fn plays(&self, cues: &[u32]) -> bool {
        let playing = self.cues();
        !cues.is_empty() && cues.iter().all(|c| playing.contains(c))
    }

    /// `n` frames with a helicopter's climb input held (`heli`), and the mix's mean level over them.
    fn hold(&mut self, n: usize, heli: bool) -> f64 {
        let mut level = 0.0;
        for _ in 0..n {
            if heli {
                let command = mercs2_engine::vehicle::CommandRecord::new(self.vehicle, HELI_CLIMB, 1.0);
                self.game.heli_command(&mut self.havok, &command);
            }
            level += self.mixed(1).1;
        }
        level / n as f64
    }

    fn exit_hero(&self) {
        self.lua.exec("assert(Vehicle.Exit(uHero))", "@exit").unwrap_or_else(|e| panic!("{e}"));
    }

    /// The entity's forward and side axes (`GetTransform`).
    fn entity_axes(&self) -> (mercs2_core::glam::Vec3, mercs2_core::glam::Vec3) {
        let (_, q) = self.stream.borrow().get_transform(self.vehicle).unwrap_or_else(|e| panic!("{e}"));
        let q = mercs2_core::glam::Quat::from_array(q).normalize();
        (q * mercs2_core::glam::Vec3::Z, q * mercs2_core::glam::Vec3::X)
    }

    fn tank_actor(&self) -> (f32, f32, f32) {
        let actor = self.game.tank(self.vehicle).and_then(|t| t.actor.as_ref()).expect("the tank's actor");
        (actor.throttle, actor.turn, actor.speed_ratio)
    }

    fn rotor(&self) -> f32 {
        self.game.heli(self.vehicle).and_then(|h| h.actor.as_ref()).expect("the helicopter's actor").rotor
    }

    fn command_tank(&mut self, id: u32, value: f32) {
        self.game.tank_command(&mut self.havok, self.vehicle, id, value).unwrap_or_else(|e| panic!("{e}"));
    }
}

/// The level of the mid-mission car's mix in the same rig, at rest with the player in it.
fn car_level() -> f64 {
    let mut rig = Rig::new(CAR, true);
    rig.enter("uHero");
    rig.hold(360, false);
    rig.hold(120, false)
}

fn close(port: Option<f32>, expected: f32) {
    let port = port.expect("a playing cue reads the parameter");
    assert!((port - expected).abs() < 1e-3, "{port} against {expected}");
}

/// The player takes a shipped tank: everybody's loop starts at once, its own when its bank is in, it is heard at about a
/// car's level, its speed and turning parameters follow the actor and the body, the throttle's cue comes with the throttle,
/// and it stops after the exit once the tank has nearly stopped, with its shutdown. Boarded again, with the bank in, the
/// starter is heard. Control: the empty tank is silent.
#[test]
fn a_tanks_engine_sounds_from_seat_to_exit() {
    let car = car_level();
    let mut rig = Rig::new(TANK, true);
    let (own, any) = (rig.cues_for(TANK_SET, &ENGINE_OWN), rig.cues_for(TANK_SET, &ENGINE_ANY));
    let starter = rig.cues_for(TANK_SET, &[ENGINE_STARTUP]);
    let shutdown = rig.cues_for(TANK_SET, &[ENGINE_SHUTDOWN]);
    let pedal = rig.cues_for(TANK_SET, &[THROTTLE_ON]);
    assert_eq!(rig.frames(60), 0, "nobody aboard: silent");
    assert!(rig.cues().is_empty());

    rig.enter("uHero");
    rig.frames(1);
    assert_eq!(rig.cues(), any, "the bank is still out: everybody's loop");
    rig.hold(360, false);
    assert_eq!(rig.cues(), own, "the player's own loop");
    let rest = rig.hold(120, false);
    assert!(rest > car / 4.0 && rest < car * 4.0, "the tank {rest}, the car {car}");
    assert!(rig.voices() <= 7, "{}", rig.voices());
    close(rig.param(SPEED), rig.tank_actor().2);
    close(rig.param(TURNING), 0.5);

    rig.drive = [0.0, 0.0, 6.0];
    rig.spin = [0.0, 0.3, 0.0];
    rig.command_tank(havok::CAR_COMMAND_THROTTLE, -1.0);
    let moving = rig.hold(120, false);
    let (throttle, _, ratio) = rig.tank_actor();
    assert_eq!(throttle, -1.0);
    assert!(ratio > 0.3, "{ratio}");
    close(rig.param(SPEED), ratio);
    close(rig.param(TURNING), 0.5 - 0.3 * 0.5);
    assert!(moving > rest * 1.5, "louder moving: {moving} against {rest}");
    // The loop of this set has no curve on rpm or load: the model's values reach no cue.
    assert_eq!((rig.param(RPM), rig.param(LOAD)), (None, None));

    assert!(!rig.plays(&pedal), "the throttle is negative going ahead");
    rig.command_tank(havok::CAR_COMMAND_THROTTLE, 1.0);
    rig.hold(10, false);
    assert!(rig.plays(&pedal), "{:08X?}", rig.cues());
    rig.command_tank(havok::CAR_COMMAND_THROTTLE, 0.0);

    rig.exit_hero();
    rig.frames(30);
    assert!(rig.plays(&own), "the player is out, but the tank still moves: {:08X?}", rig.cues());
    (rig.drive, rig.spin) = ([0.0; 3], [0.0; 3]);
    rig.frames(2);
    assert!(rig.plays(&shutdown) && !rig.plays(&own), "it shuts down: {:08X?}", rig.cues());
    rig.frames(600);
    assert!(rig.cues().is_empty(), "{:08X?}", rig.cues());
    assert_eq!((rig.frames(30), rig.voices()), (0, 0), "silent again");

    rig.enter("uHero");
    rig.frames(1);
    assert!(rig.plays(&starter) && rig.plays(&own), "the bank is in: {:08X?}", rig.cues());
}

/// Somebody else drives the tank: everybody's loop, on three voices.
#[test]
fn a_tank_somebody_else_drives_holds_three_voices() {
    let mut rig = Rig::new(TANK, true);
    let any = rig.cues_for(TANK_SET, &ENGINE_ANY);
    rig.enter("uOther");
    rig.hold(360, false);
    assert_eq!((rig.cues(), rig.voices()), (any, 3));
}

/// The player takes a shipped helicopter: everybody's loop starts at once, its own when its bank is in, it is heard at
/// about a car's level, its rpm, speed, pitch and roll parameters follow the rotor and the entity's transform, it goes on
/// after the exit while the rotor turns and stops under a twentieth of it. Control: the empty helicopter is silent.
#[test]
fn a_helicopters_engine_sounds_from_seat_to_exit() {
    let car = car_level();
    let mut rig = Rig::new(HELI, true);
    let (own, any) = (rig.cues_for(HELI_SET, &ENGINE_OWN), rig.cues_for(HELI_SET, &ENGINE_ANY));
    // The tables give this set no starter and no shutdown cue.
    assert!(rig.cues_for(HELI_SET, &[ENGINE_STARTUP, ENGINE_SHUTDOWN]).is_empty());
    assert_eq!(rig.frames(60), 0, "nobody aboard: silent");
    assert!(rig.cues().is_empty());

    rig.enter("uHero");
    rig.frames(1);
    assert_eq!(rig.cues(), any, "the bank is still out: everybody's loop");
    rig.hold(360, true);
    assert_eq!(rig.cues(), own, "the player's own loop");
    let rest = rig.hold(120, true);
    assert!(rest > car / 4.0 && rest < car * 4.0, "the helicopter {rest}, the car {car}");
    assert!(rig.voices() <= 3, "{}", rig.voices());

    let axes = |rig: &Rig| {
        let (forward, side) = rig.entity_axes();
        close(rig.param(PITCH), (forward.y.asin() + 0.5).clamp(0.0, 1.0));
        close(rig.param(ROLL), (side.y.asin() + 0.5).clamp(0.0, 1.0));
        (forward, rig.param(PITCH).expect("the pitch"), rig.param(ROLL).expect("the roll"))
    };
    close(rig.param(RPM), rig.rotor());
    close(rig.param(SPEED), 0.5);
    let level = axes(&rig);
    rig.drive = [0.0, 0.0, 6.0];
    rig.spin = [0.4, 0.0, 0.3];
    rig.hold(20, true);
    rig.spin = [0.0; 3];
    rig.hold(5, true);
    let tilted = axes(&rig);
    // Far more than the tolerance the angles are matched to.
    assert!((tilted.1 - level.1).abs() > 0.01 && (tilted.2 - level.2).abs() > 0.01, "{level:?} {tilted:?}");
    let top = rig.game.heli(rig.vehicle).and_then(|h| h.actor.as_ref()).expect("the actor").record[1];
    close(rig.param(SPEED), (tilted.0.dot(rig.drive.into()) / top).clamp(-1.0, 1.0) * 0.5 + 0.5);

    rig.drive = [0.0; 3];
    rig.exit_hero();
    rig.frames(120);
    assert_eq!(rig.rotor(), 1.0, "in the air the rotor keeps its speed");
    assert!(rig.plays(&own), "{:08X?}", rig.cues());
    rig.game.heli_message(&rig.havok, rig.vehicle, HELI_DESTROYED, [0.0; 3]);
    rig.frames(60);
    let rotor = rig.rotor();
    assert!(rotor < 0.9 && rotor > 0.05, "{rotor}");
    close(rig.param(RPM), rotor);
    for _ in 0..600 {
        if !rig.plays(&own) {
            break;
        }
        assert!(rig.rotor() > 0.04, "still heard at {}", rig.rotor());
        rig.frames(1);
    }
    assert!(!rig.plays(&own) && rig.rotor() < 0.05, "{:08X?} at {}", rig.cues(), rig.rotor());
    rig.frames(300);
    assert!(rig.cues().is_empty(), "{:08X?}", rig.cues());
    assert_eq!((rig.frames(30), rig.voices()), (0, 0), "silent again");
}

/// Somebody else flies the helicopter: everybody's loop, on three voices.
#[test]
fn a_helicopter_somebody_else_flies_holds_three_voices() {
    let mut rig = Rig::new(HELI, true);
    let any = rig.cues_for(HELI_SET, &ENGINE_ANY);
    rig.enter("uOther");
    rig.hold(360, true);
    assert_eq!((rig.cues(), rig.voices()), (any, 3));
}

/// Ground for the Havok world: a fixed box whose top is at height `top`, 600 m square about [`POS`].
fn put_floor(rig: &mut Rig, top: f32) {
    use mercs2_core::glam::{Quat, Vec3};
    use mercs2_engine::physics::hkp::body::WorldBody;
    use mercs2_engine::physics::hkp::entity::RESPONSE_SIMPLE_CONTACT;
    use mercs2_engine::physics::hkp::shape::{Convex, ConvexVerticesShape, RootShape};
    use mercs2_engine::physics::hkp::{Material, Motion, RigidBody};
    let (lo, hi) = (Vec3::new(POS[0] - 300.0, top - 4.0, POS[2] - 300.0), Vec3::new(POS[0] + 300.0, top, POS[2] + 300.0));
    // The box shrunk by its convex radius: eight vertices in two blocks of four.
    let radius = 0.05;
    let (a, b) = (lo + Vec3::splat(radius), hi - Vec3::splat(radius));
    let v: Vec<Vec3> = (0..8).map(|i| Vec3::new(if i & 1 == 0 { a.x } else { b.x }, if i & 2 == 0 { a.y } else { b.y }, if i & 4 == 0 { a.z } else { b.z })).collect();
    let block = |k: usize| [0, 1, 2].map(|c| [0, 1, 2, 3].map(|l| v[4 * k + l][c]));
    let (he, c) = ((b - a) * 0.5, (a + b) * 0.5);
    let shape = RootShape::Convex(Convex::Vertices(ConvexVerticesShape { radius, aabb_half_extents: [he.x, he.y, he.z, 0.0], aabb_center: [c.x, c.y, c.z, 0.0], rotated_vertices: vec![block(0), block(1)], num_vertices: 8, plane_equations: Vec::new() }));
    let material = Material { response_type: RESPONSE_SIMPLE_CONTACT, friction: 0.5, restitution: 0.0 };
    let body = RigidBody::new(Motion::new_fixed([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1), material, 0xFFFF_FFFF, 0xFFFF);
    // The static owner class, `0xBA9368`.
    let owner = havok::link_owner(0x0070_0000, 0x00BA_9368, false).unwrap_or_else(|e| panic!("{e}"));
    let bodies = vec![WorldBody { body, shape: Some(shape), collision_filter_info: 0, quality_type: 1 }];
    rig.game.insert_unit(&mut rig.havok, 0x70_0000, owner, bodies, (Vec3::ZERO, Quat::IDENTITY)).unwrap_or_else(|e| panic!("{e}"));
}

/// A helicopter left 4 m over the ground comes down by itself, its rotor runs down and its engine stops: nothing sends it a
/// message. Control: in the air, a second after the pilot is gone, it is still heard at full rotor.
#[test]
fn a_helicopter_left_over_the_ground_lands_and_goes_silent() {
    let mut rig = Rig::new(HELI, true);
    let any = rig.cues_for(HELI_SET, &ENGINE_ANY);
    rig.enter("uOther");
    rig.hold(360, true);
    put_floor(&mut rig, POS[1] - 4.0);
    rig.havok.world.gravity = [0.0, -9.81, 0.0, 0.0];
    // What the game posts for a player who leaves (`0x6994E0`): every input released.
    let release = mercs2_engine::vehicle::CommandRecord::new(rig.vehicle, 0x6C5F_1491, 1.0);
    rig.game.heli_command(&mut rig.havok, &release);
    rig.lua.exec("assert(Vehicle.Exit(uOther))", "@exit").unwrap_or_else(|e| panic!("{e}"));
    let audio = rig.host.borrow().audio();
    // The frames without [`Rig::pin`]: the step moves the helicopter.
    for frame in 0..600 {
        let (ecs, guids) = (rig.ecs.clone(), rig.host.borrow().guids());
        mercs2_engine::riding::drain_seat_changes(&rig.host, &ecs, &guids, &mut rig.game, &mut rig.havok).unwrap_or_else(|e| panic!("{e}"));
        let hero = u32::try_from(rig.host.borrow().hero_key()).expect("a 32-bit key");
        rig.clock += DT;
        rig.game.car_inputs = frame_inputs(&rig.stream, hero, rig.clock);
        havok::step(&mut rig.havok, &mut rig.game, &mut ecs.borrow_mut(), &Dry, DT, &mut |_, _, _| Ok(())).unwrap_or_else(|e| panic!("{e}"));
        mercs2_engine::riding::scene_follows_vehicles(&ecs.borrow(), &mut guids.borrow_mut());
        rig.host.borrow_mut().serve_sound_banks().unwrap_or_else(|e| panic!("{e}"));
        rig.host.borrow_mut().update_sound_events(&mut rig.game, &rig.havok, DT).unwrap_or_else(|e| panic!("{e}"));
        rig.host.borrow().update_sound_emitters(DT);
        audio.borrow_mut().tick(DT);
        audio.borrow_mut().render(1600);
        if frame == 30 {
            assert_eq!((rig.rotor(), rig.cues()), (1.0, any.clone()), "still in the air");
        }
    }
    assert!(rig.rotor() < 0.05, "{}", rig.rotor());
    assert_eq!((rig.cues(), rig.voices()), (Vec::new(), 0));
}

/// `Object.SetTransformToObject` of a shipped tank, helicopter and car (the listener `0x434EA0` → `0x430540`): every
/// link's body goes over rigidly with the entity, at once, and the entity's row stays where the call put it through the
/// frames after.
#[test]
fn a_scripted_transform_moves_a_tanks_a_helicopters_and_a_cars_bodies() {
    use mercs2_core::glam::{Quat, Vec3};
    for template in [TANK, HELI, CAR] {
        let mut rig = Rig::new(template, false);
        let guids = rig.host.borrow().guids();
        let row = |guids: &mercs2_core::GuidMap, key| -> ([f32; 3], [f32; 4]) {
            let row = guids.scene(key).expect("a row");
            (row.pos, row.quat)
        };
        let before = row(&guids.borrow(), rig.vehicle);
        let bodies = rig.bodies();
        assert!(!bodies.is_empty(), "{template:08X}");
        let old: Vec<(Vec3, Quat)> = bodies.iter().map(|&b| rig.havok.motion(b).transform()).collect();

        let at = [POS[0] + 40.0, POS[1] + 25.0, POS[2] - 30.0];
        let turn = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
        guids.borrow_mut().set_scene(SOMEONE_ELSE, mercs2_core::SceneRow { pos: at, quat: turn.to_array(), template: 0, state: 2 });
        rig.lua.exec("Object.SetTransformToObject(uVehicle, uOther)", "@move").unwrap_or_else(|e| panic!("{e}"));
        mercs2_engine::locomotion::humans_take_row_writes(&rig.ecs.borrow(), &mut guids.borrow_mut(), &mut rig.game, &mut rig.havok);

        let after = row(&guids.borrow(), rig.vehicle);
        assert!((Vec3::from(after.0) - Vec3::from(at)).length() < 1e-3, "{template:08X}: {:?}", after.0);
        let delta = Quat::from_array(after.1) * Quat::from_array(before.1).inverse();
        for (&b, &(p, q)) in bodies.iter().zip(&old) {
            let (np, nq) = rig.havok.motion(b).transform();
            let expected = Vec3::from(at) + delta * (p - Vec3::from(before.0));
            assert!((np - expected).length() < 0.02 && nq.dot(delta * q).abs() > 1.0 - 1e-4, "{template:08X}: body {b} at {np:?}, {expected:?} expected");
        }

        rig.steps = true;
        rig.frames(5);
        let later = row(&guids.borrow(), rig.vehicle);
        assert!((Vec3::from(later.0) - Vec3::from(at)).length() < 0.05, "{template:08X}: {:?}", later.0);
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
    // Across the entity, along the body's forward: slot `0x430990` takes the entity's side, so it is all speed across
    // (2.5 times as much, `0xBBB7B4`) and none ahead.
    rig.havok.motion_mut(body).linear_velocity = [10.0, 0.0, 0.0, 0.0];
    rig.frames(10);
    let (share, across) = (rig.param(SPEED).expect("the loop reads the speed"), rig.param(SIDE_SPEED).expect("the loop reads the speed across"));
    assert!(share.abs() < 1e-4, "{share}");
    assert!((across - 10.0 * 2.5 / CAR_TOP_SPEED).abs() < 1e-4, "{across}");
}
