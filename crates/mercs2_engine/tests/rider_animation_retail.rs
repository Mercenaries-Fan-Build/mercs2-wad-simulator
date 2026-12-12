//! A seated rider's clips (`mercs2_engine::riding::SeatedClips`) resolved from the retail WAD.
//!
//! * The Speed Boat's driver (`Boat` / `Cigarette`, seat `seat_driver`) plays the clip the capture
//!   `20261103_new-game-first-mission-start` holds in the hero's animation node: `0x3D50E160`, from
//!   ActionTable row 226 (Handle `0x340FE8DB`) and VehicleAnimationLookup row 1504.
//! * Its steering clips are the four the lookup lists for the Cigarette, and all five bind every
//!   track to the `pmc_hum_mattias` rig.
//!
//! Game-gated: built by the `retail` feature, reads the retail `vz.wad` named by the repo-root
//! `.mercs2-local.toml`, and fails when it is absent.

use mercs2_engine::asset::AssetSource;
use mercs2_engine::game_world::{load_model_by_hash, load_named_clips, HumanAnimData, SeatedNode};
use mercs2_engine::riding::{steers_by_sweep, SeatedClips};
use mercs2_engine::vehicle::VehicleClass;
use mercs2_formats::anim_select::{ActionKey, ACTION_IDLE, STANCE_IN_VEHICLE};
use mercs2_formats::hash::pandemic_hash_m2;

const SPEED_BOAT: u32 = 0x8000_6A22;
const MATTIAS_MODEL: u32 = 0x0BBA_3066;

fn assets() -> AssetSource {
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().unwrap_or_else(|| panic!("vz.wad path is not UTF-8: {}", path.display())).to_string();
    // vz.wad alone: the shipped game. Excluded: the DLC templates `DLC Armored Monster` 0x8000B850, `DLC_M1A3` 0x8000B854, `Panhard (DLCCON004)` 0x8000B9B9 and `DLC_Veyron (Assault)` 0x8000BA83, which only an install's `vz-patch.wad` can add (the DLC itself is `dlc01.wad`).
    AssetSource::open(&path, &[]).unwrap_or_else(|e| panic!("{e}"))
}

#[test]
fn the_speed_boats_driver_plays_the_captures_clip() {
    let mut assets = assets();
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let anim = HumanAnimData::load(&mut assets, &templates).unwrap_or_else(|e| panic!("{e}"));

    let identity = anim.vehicle_identity(SPEED_BOAT).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!((identity.class, identity.name), (pandemic_hash_m2("Boat"), pandemic_hash_m2("Cigarette")));
    assert!(!steers_by_sweep(identity, VehicleClass::Boat));

    let driver = templates.seats[&SPEED_BOAT]
        .iter()
        .find(|s| s.flags.is_some_and(|f| f.driver))
        .expect("the Speed Boat has a driver's seat");
    assert_eq!((driver.name, driver.hard_point), (pandemic_hash_m2("seat_driver"), pandemic_hash_m2("hp_seat_fr")));

    // The row the capture's controller holds a copy of (`0x2201E488`): Handle 0x340FE8DB, looping.
    let idle = ActionKey { stance: STANCE_IN_VEHICLE, action: ACTION_IDLE, seat: driver.name, ..Default::default() };
    let row = anim.selector.action(&idle).expect("the driver's Idle row");
    assert_eq!((row.handle, row.loops()), (0x340F_E8DB, true));
    // The capture's key also names the entrance the hero came through (`0x004FA930`); no driver row
    // does, so the row is the same.
    assert_eq!(anim.selector.action(&ActionKey { target: 0x004F_A930, ..idle }).unwrap().handle, 0x340F_E8DB);
    assert_eq!(
        anim.seated(SPEED_BOAT, driver.name, ACTION_IDLE),
        Ok(SeatedNode::Clip { clip: 0x3D50_E160, looping: true })
    );

    // Idle, then SteerLeft45, SteerLeft90, SteerRight45, SteerRight90: the Cigarette's rows.
    let clips = SeatedClips::of_seat(&anim, SPEED_BOAT, driver.name).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(clips.all(), vec![0x3D50_E160, 0xF1B2_2381, 0x8270_92DB, 0xED04_FC3E, 0x6AD9_BAAC]);

    // Every one is in an animgroup and drives the hero's rig with all of its tracks.
    let (model, _, _) = load_model_by_hash(assets.base_mut(), MATTIAS_MODEL).expect("pmc_hum_mattias loads");
    let hier: Vec<u32> = model.skin.rig.iter().map(|b| b.name_hash).collect();
    let loaded = load_named_clips(assets.base_mut(), &hier, &clips.all()).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(loaded.iter().map(|c| c.name_hash).collect::<Vec<_>>(), clips.all());
    for c in &loaded {
        assert!(c.track_to_hier.iter().all(|t| t.is_some()), "clip 0x{:08X}: a track binds no bone", c.name_hash);
    }
    assert!((loaded[0].clip.duration - 2.002).abs() < 1e-3, "idle runs {} s", loaded[0].clip.duration);
    assert_eq!(loaded[0].num_transform_tracks, 60);
}

/// The hero seated in the opening boat, placed by the link solve (`mercs2_engine::link_tree::solve`,
/// `FUN_004FC470`) from the shipped data: his RuntimePhysicalLink row hangs at the driver `SeatLink`'s
/// `HardPoint` `0xD6EBE292`, and the node's matrix is the boat model's `HIER` at rest
/// (`game_world::node_places`). Against the run of the bytes on the NG capture
/// (`handoff/parity/ws-weapons35/explore_0x0.txt`): the boat's slot frame (its RuntimeSceneObject record
/// through GetTransform) gives the hero's frame bit for bit, which is also the capture's hero record
/// (`0x21156CC0`: position and rotation; its counter `0xBF808432` is stale-stack built, catalog 75).
#[test]
fn the_seated_hero_sits_where_the_capture_holds_him() {
    use mercs2_core::LinkRecord;
    use mercs2_engine::game_world::node_places;
    use mercs2_engine::link_tree::{solve, LinkFrame, LinkHost};

    const BOAT_KEY: u32 = 0x000B_378F;
    const HERO_KEY: u32 = 0x4000_4E98;
    const BOAT_MODEL: u32 = 0xB1EB_099F;
    const DRIVER: u32 = 0xD6EB_E292;

    struct Boat(Vec<(u32, [[f32; 4]; 4])>, Vec<(u32, LinkFrame)>);
    impl LinkHost for Boat {
        fn children(&self, _root: u32, _cap: usize) -> Result<Vec<(u32, LinkRecord)>, String> {
            Ok(Vec::new())
        }
        fn hardpoint(&mut self, root: u32, hardpoint: u32) -> Result<Option<[f32; 16]>, String> {
            assert_eq!(root, BOAT_KEY);
            Ok(self.0.iter().find(|(h, _)| *h == hardpoint).map(|(_, m)| {
                let mut out = [0.0f32; 16];
                for (i, row) in m.iter().enumerate() {
                    out[4 * i..4 * i + 4].copy_from_slice(row);
                }
                out
            }))
        }
        fn has_row(&self, _child: u32) -> Result<bool, String> {
            Ok(true)
        }
        fn write(&mut self, child: u32, frame: &LinkFrame) -> Result<(), String> {
            self.1.push((child, *frame));
            Ok(())
        }
    }

    let mut assets = assets();
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(templates.models.get(&SPEED_BOAT), Some(&BOAT_MODEL));
    let driver = mercs2_formats::seat_link::seat_of_type(&templates.seats[&SPEED_BOAT], "driver").expect("the Speed Boat has a driver's seat");
    assert_eq!(driver.hard_point, DRIVER);
    let (model, _, _) = load_model_by_hash(assets.base_mut(), BOAT_MODEL).expect("the Speed Boat's model loads");
    let mut host = Boat(node_places(&model.skin.rig), Vec::new());
    let node = host.hardpoint(BOAT_KEY, DRIVER).unwrap().expect("the boat's model has the driver's node");
    assert_eq!(node.map(f32::to_bits)[12..15], [0xBF26_6666, 0, 0xC000_0000], "FUN_006889F0's answer in the run");

    let boat = LinkFrame {
        pos: [0xC4D7_DEED, 0xC211_6D8A, 0x4501_4CA7].map(f32::from_bits),
        counter: 0x4F0,
        quat: [0x3A4C_CE0C, 0x3EAB_C7B4, 0x3BAC_093E, 0x3F71_2862].map(f32::from_bits),
    };
    let row = LinkRecord { hardpoint: DRIVER, child: HERO_KEY, position: [0.0; 3], serial: BOAT_KEY + 1, rotation: [0.0, 0.0, 0.0, 1.0] };
    solve(&mut host, BOAT_KEY, &boat, &[(HERO_KEY, row)]).unwrap_or_else(|e| panic!("{e}"));
    let (key, hero) = host.1[0];
    assert_eq!(key, HERO_KEY);
    assert_eq!(hero.pos.map(f32::to_bits), [0xC4D8_1780, 0xC211_78AC, 0x4501_3A6E]);
    assert_eq!(hero.quat.map(f32::to_bits), [0x3A4C_CE0B, 0x3EAB_C7B4, 0x3BAC_093F, 0x3F71_2862]);
    assert_eq!(hero.counter, 2, "the first child's counter from 0 (catalog 75): max(0, 1) + 1");
}

/// The seat's RuntimePhysicalLink row comes and goes with the seat, through the game's route (`Vehicle.Enter` /
/// `Vehicle.Exit` → `StreamingWorld::immediate_seat` / `immediate_exit`, inside the binding):
/// - in the Speed Boat's driver seat, the boat holds the rider's row: the seat's SeatLink hardpoint, the rider,
///   no offset, identity, and the serial the seat link writes (the boat's key + 1, `0x534B14`..`0x534B81`)
///   after the seat complete's rewrite (`max_u(s, 1) + 2`, `FUN_0053A460` at `0x53A2CA`); the add listener
///   `0x5182C0` took the rider out of the grid, and a link-tree pass over the boat writes the rider's row;
/// - moved to the passenger seat, the rider has one row, at the passenger seat's hardpoint. Whether the switch
///   exits first (`0x53A13F`) does not show here: the erase and the add leave the same row and grid state as an
///   update in place would;
/// - out, the unseat `FUN_00534BE0` (`0x534D13`) leaves no row and no owner, the remove listener `0x5181E0` put
///   the rider back into the grid, and a pass over the boat no longer moves it.
#[test]
fn the_seat_row_comes_and_goes_with_the_seat() {
    use mercs2_engine::script::{Guid, ScriptHost};
    use mercs2_engine::script_host::GameScriptHost;
    use std::{cell::RefCell, rc::Rc};
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().unwrap_or_else(|| panic!("vz.wad path is not UTF-8: {}", path.display())).to_string();
    let mut discovered = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut discovered).unwrap_or_else(|e| panic!("{e}"));
    let data = mercs2_engine::game_world::load_streaming_world_data(&path, templates, &mercs2_engine::render::LoadProgress::new(8)).unwrap_or_else(|e| panic!("{e}"));
    let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
    let guids = host.borrow().guids();
    let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
    let sw = data.into_streaming_world(guids.clone(), Some(ecs.clone()), Rc::new(RefCell::new(0)), mercs2_engine::scene::WorldScope::new()).1;
    let sw = Rc::new(RefCell::new(sw));
    host.borrow_mut().attach_stream(sw.clone());
    let links = host.borrow().physical_links();
    let at = [100.0f32, 0.0, 100.0];
    sw.borrow_mut().step_headless(at, &|_| false).unwrap_or_else(|e| panic!("{e}"));
    let sh = ScriptHost::bare().unwrap_or_else(|e| panic!("{e}"));
    sh.register_engine(host.clone()).unwrap_or_else(|e| panic!("{e}"));

    let spawn = |name: &str, x: f32| {
        let g: Guid = sh.eval(&format!("return Pg.Spawn({name:?}, {x}, {}, {})", at[1], at[2])).unwrap_or_else(|e| panic!("{name}: {e}"));
        u32::try_from(g.raw()).unwrap_or_else(|_| panic!("{name}: no entity key"))
    };
    let boat = spawn("Speed Boat", at[0]);
    let rider = spawn("Chris", at[0] + 10.0);
    assert_eq!(guids.borrow().scene(boat).map(|r| r.template), Some(SPEED_BOAT));
    assert!(sw.borrow().in_grid(rider), "the spawned rider is in the grid");
    sh.lua().globals().set("uBoat", Guid(u64::from(boat))).unwrap_or_else(|e| panic!("{e}"));
    sh.lua().globals().set("uRider", Guid(u64::from(rider))).unwrap_or_else(|e| panic!("{e}"));
    let hardpoint = |kind: &str| {
        let seats = sw.borrow();
        mercs2_formats::seat_link::seat_of_type(&seats.template_seats()[&SPEED_BOAT], kind).unwrap_or_else(|| panic!("the Speed Boat has no seat {kind:?}")).hard_point
    };
    let drain = || {
        let changes = sw.borrow_mut().take_seat_changes();
        assert!(!changes.is_empty(), "the script changed a seat");
    };
    let row = || links.borrow().record(boat, rider).copied();
    // A pass over the boat (its row posted as its SetTransform's listener `0x4FD400` posts it), the rider's row
    // first moved away: whether the pass writes the rider's row back.
    let pass_moves_rider = || {
        let away = mercs2_core::SceneRow { pos: [-1.0, -2.0, -3.0], ..*guids.borrow().scene(rider).expect("the rider's row") };
        guids.borrow_mut().set_scene(rider, away);
        let b = *guids.borrow().scene(boat).expect("the boat's row");
        let write = mercs2_core::TransformWrite { key: boat, pos: b.pos, quat: mercs2_core::hibernation::scene_object_quat(b.quat) };
        sw.borrow_mut().link_tree_hears(&[write]).unwrap_or_else(|e| panic!("{e}"));
        sw.borrow_mut().link_pass(&mut ecs.borrow_mut()).unwrap_or_else(|e| panic!("{e}"));
        guids.borrow().scene(rider).expect("the rider's row").pos != away.pos
    };

    sh.exec("assert(Vehicle.Enter(uBoat, uRider, \"d\"))", "@enter").unwrap_or_else(|e| panic!("{e}"));
    drain();
    let seated = mercs2_core::LinkRecord { hardpoint: hardpoint("d"), child: rider, position: [0.0; 3], serial: (boat + 1).max(1) + 2, rotation: [0.0, 0.0, 0.0, 1.0] };
    assert_eq!(row(), Some(seated), "the driver seat's row");
    assert_eq!(links.borrow().owner_of(rider), Some(boat));
    assert!(!sw.borrow().in_grid(rider), "0x5182C0 took the rider out of the grid");
    assert!(pass_moves_rider(), "the pass places the seated rider");

    sh.exec("assert(Vehicle.Enter(uBoat, uRider, \"p\"))", "@move").unwrap_or_else(|e| panic!("{e}"));
    drain();
    assert_ne!(hardpoint("p"), hardpoint("d"));
    assert_eq!(row().map(|r| r.hardpoint), Some(hardpoint("p")), "the passenger seat's row");
    assert_eq!(links.borrow().attached_under(boat).iter().filter(|&&k| k == rider).count(), 1, "one row of the rider");

    sh.exec("assert(Vehicle.Exit(uRider))", "@exit").unwrap_or_else(|e| panic!("{e}"));
    drain();
    assert_eq!(row(), None, "the unseat erased the row");
    assert_eq!(links.borrow().owner_of(rider), None);
    assert!(sw.borrow().in_grid(rider), "0x5181E0 put the rider back into the grid");
    assert!(!pass_moves_rider(), "a pass over the boat leaves the rider");
}

/// The immediate exit's leave `0x53C2C0` posts `{rider, ExitVehicleComplete, 0}` to the AI message ring (`0x53C4A8..0x53C4C7`,
/// the call's second argument, 1 from `0x53AD30`), as the immediate seat posts EnterVehicleImmediate (`0x53A262`). The
/// HumanStateMachine's reader takes it: InVehicle goes back to Upright. The leave posts it for any rider (the reader passes
/// over a guid with no HumanStateMachine); the seat's own post needs one, so this rider (none) has none to compare.
#[test]
fn the_exit_posts_exit_vehicle_complete_as_the_seat_posts_enter() {
    use mercs2_engine::script::{Guid, ScriptHost};
    use mercs2_engine::script_host::GameScriptHost;
    use std::{cell::RefCell, rc::Rc};
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().unwrap_or_else(|| panic!("vz.wad path is not UTF-8: {}", path.display())).to_string();
    let mut discovered = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut discovered).unwrap_or_else(|e| panic!("{e}"));
    let data = mercs2_engine::game_world::load_streaming_world_data(&path, templates, &mercs2_engine::render::LoadProgress::new(8)).unwrap_or_else(|e| panic!("{e}"));
    let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
    let guids = host.borrow().guids();
    let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
    let sw = data.into_streaming_world(guids.clone(), Some(ecs.clone()), Rc::new(RefCell::new(0)), mercs2_engine::scene::WorldScope::new()).1;
    let sw = Rc::new(RefCell::new(sw));
    host.borrow_mut().attach_stream(sw.clone());
    let at = [100.0f32, 0.0, 100.0];
    sw.borrow_mut().step_headless(at, &|_| false).unwrap_or_else(|e| panic!("{e}"));
    let sh = ScriptHost::bare().unwrap_or_else(|e| panic!("{e}"));
    sh.register_engine(host.clone()).unwrap_or_else(|e| panic!("{e}"));
    let spawn = |name: &str, x: f32| {
        let g: Guid = sh.eval(&format!("return Pg.Spawn({name:?}, {x}, {}, {})", at[1], at[2])).unwrap_or_else(|e| panic!("{name}: {e}"));
        u32::try_from(g.raw()).unwrap_or_else(|_| panic!("{name}: no entity key"))
    };
    let boat = spawn("Speed Boat", at[0]);
    let rider = spawn("Chris", at[0] + 10.0);
    sh.lua().globals().set("uBoat", Guid(u64::from(boat))).unwrap_or_else(|e| panic!("{e}"));
    sh.lua().globals().set("uRider", Guid(u64::from(rider))).unwrap_or_else(|e| panic!("{e}"));
    sh.exec("assert(Vehicle.Enter(uBoat, uRider, \"d\"))", "@enter").unwrap_or_else(|e| panic!("{e}"));
    let entered = sw.borrow_mut().take_seat_changes();
    assert_eq!(entered.len(), 1, "the control: the seat is one change");
    assert!(entered[0].from.is_none() && entered[0].to.is_some(), "the control: it takes a seat");
    sh.exec("assert(Vehicle.Exit(uRider))", "@exit").unwrap_or_else(|e| panic!("{e}"));
    let left: Vec<_> = sw.borrow_mut().take_seat_changes().into_iter().flat_map(|c| c.ring).collect();
    assert_eq!(left, vec![[rider, mercs2_engine::riding::EVENT_EXIT_VEHICLE_COMPLETE, 0]], "the leave's message");
}

/// The player's Use exit, through the calls `mercs2_game`'s world loop makes for it, in its order (the world loop
/// itself is in the game binary, which has no library target to test it through): `EngineHost::vehicle_exit` of
/// the seated hero; the seat changes drained at once (`riding::drain_seat_changes`, the function the loop's
/// `Mercs2Game::apply_seat_changes` calls), as the immediate exit `FUN_0053AD30` unseats within the call (its leave
/// `0x53AE84` → the unlink `0x534BE0`); the hero placed beside the boat (`PlayerController::place`); then a pass
/// over the boat (its SetTransform heard, then the link-tree pass). The hero stays where he was placed.
///
/// Control: placed beside the boat while still seated, the pass puts him back at the seat. (The unseat's rows go
/// inside `Vehicle.Exit` now, as the immediate exit erases them within its call; the drain only posts and moves the
/// actor, so the loop's earlier order no longer differs.)
#[test]
fn the_use_exit_leaves_the_hero_where_it_places_him() {
    use mercs2_engine::script::{EngineHost, Guid, ScriptHost};
    use mercs2_engine::script_host::GameScriptHost;
    use std::{cell::RefCell, rc::Rc};
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().unwrap_or_else(|| panic!("vz.wad path is not UTF-8: {}", path.display())).to_string();
    let mut discovered = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut discovered).unwrap_or_else(|e| panic!("{e}"));
    let data = mercs2_engine::game_world::load_streaming_world_data(&path, templates, &mercs2_engine::render::LoadProgress::new(8)).unwrap_or_else(|e| panic!("{e}"));
    let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
    let guids = host.borrow().guids();
    let ecs = Rc::new(RefCell::new(mercs2_core::World::new()));
    let sw = data.into_streaming_world(guids.clone(), Some(ecs.clone()), Rc::new(RefCell::new(0)), mercs2_engine::scene::WorldScope::new()).1;
    let sw = Rc::new(RefCell::new(sw));
    host.borrow_mut().attach_stream(sw.clone());
    let links = host.borrow().physical_links();
    let at = [100.0f32, 0.0, 100.0];
    sw.borrow_mut().step_headless(at, &|_| false).unwrap_or_else(|e| panic!("{e}"));
    let sh = ScriptHost::bare().unwrap_or_else(|e| panic!("{e}"));
    sh.register_engine(host.clone()).unwrap_or_else(|e| panic!("{e}"));
    let spawn = |name: &str, x: f32| {
        let g: Guid = sh.eval(&format!("return Pg.Spawn({name:?}, {x}, {}, {})", at[1], at[2])).unwrap_or_else(|e| panic!("{name}: {e}"));
        u32::try_from(g.raw()).unwrap_or_else(|_| panic!("{name}: no entity key"))
    };
    let boat = spawn("Speed Boat", at[0]);
    let hero = spawn("Chris", at[0] + 10.0);
    // The hero's entity, the one the player controller moves, with the Transform the game gives its player's
    // (the spawn's entity holds the records only before a presented step).
    let hero_e = guids.borrow().entity_of(hero).expect("the spawned hero's entity");
    ecs.borrow_mut().insert_one(hero_e, mercs2_core::Transform::IDENTITY).unwrap_or_else(|e| panic!("{e}"));
    let mut player = mercs2_engine::player::PlayerController::new(mercs2_core::glam::Vec3::ZERO);
    player.entity = Some(hero_e);
    sh.lua().globals().set("uBoat", Guid(u64::from(boat))).unwrap_or_else(|e| panic!("{e}"));
    sh.lua().globals().set("uHero", Guid(u64::from(hero))).unwrap_or_else(|e| panic!("{e}"));
    let (mut game, mut havok) = (mercs2_engine::havok::HavokGame::default(), mercs2_engine::physics::hkp::HavokWorld::default());
    // The drain `Mercs2Game::apply_seat_changes` makes.
    let mut drain = || {
        let n = mercs2_engine::riding::drain_seat_changes(&host, &ecs, &guids, &mut game, &mut havok).unwrap_or_else(|e| panic!("{e}"));
        assert_ne!(n, 0, "the script changed a seat");
    };
    let pass = || {
        let b = *guids.borrow().scene(boat).expect("the boat's row");
        let write = mercs2_core::TransformWrite { key: boat, pos: b.pos, quat: mercs2_core::hibernation::scene_object_quat(b.quat) };
        sw.borrow_mut().link_tree_hears(&[write]).unwrap_or_else(|e| panic!("{e}"));
        sw.borrow_mut().link_pass(&mut ecs.borrow_mut()).unwrap_or_else(|e| panic!("{e}"));
    };
    let hero_at = || ecs.borrow().get::<&mercs2_core::Transform>(hero_e).expect("the hero's Transform").translation;
    let beside = mercs2_core::glam::Vec3::new(at[0] + 2.5, at[1], at[2]);

    sh.exec("assert(Vehicle.Enter(uBoat, uHero, \"d\"))", "@enter").unwrap_or_else(|e| panic!("{e}"));
    drain();
    pass();
    assert_ne!(hero_at(), beside, "seated, the pass puts the hero at the seat");

    assert!(host.borrow_mut().vehicle_exit(u64::from(hero)), "the seated hero leaves");
    drain();
    player.place(&mut ecs.borrow_mut(), beside);
    pass();
    assert_eq!(links.borrow().record(boat, hero), None, "the unseat erased the row");
    assert_eq!(hero_at(), beside, "the pass leaves the hero where the exit placed him");

    // Control: placed beside the boat while still seated, the pass puts him back at the seat.
    sh.exec("assert(Vehicle.Enter(uBoat, uHero, \"d\"))", "@enter again").unwrap_or_else(|e| panic!("{e}"));
    drain();
    pass();
    player.place(&mut ecs.borrow_mut(), beside);
    pass();
    assert_ne!(hero_at(), beside, "placed while seated, the pass puts him back at the seat");
    assert!(host.borrow_mut().vehicle_exit(u64::from(hero)), "the seated hero leaves");
    drain();
}

/// Every driver's seat of every vehicle template, by what its `Idle` and its steering states play.
/// The lookup's placeholder is in no animgroup (`mercs2_probe find-ref 0x9D886544`: the resident
/// tables only), so a state that resolves to it has no clip in the game's data.
#[test]
fn the_driver_seats_of_every_vehicle() {
    let mut assets = assets();
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let anim = HumanAnimData::load(&mut assets, &templates).unwrap_or_else(|e| panic!("{e}"));
    let (mut seats, mut no_set, mut full, mut idle_only, mut placeholder, mut composite) = (0, 0, 0, 0, 0, 0);
    for (&template, list) in &templates.seats {
        for seat in list.iter().filter(|s| s.flags.is_some_and(|f| f.driver)) {
            seats += 1;
            if anim.vehicle_identity(template).is_err() {
                no_set += 1;
                continue;
            }
            let clips = SeatedClips::of_seat(&anim, template, seat.name).unwrap_or_else(|e| panic!("{e}"));
            match (clips.0[0], clips.all().len()) {
                (SeatedNode::Composite(_), _) => composite += 1,
                (_, 5) => full += 1,
                (_, 1) => idle_only += 1,
                (_, 0) => placeholder += 1,
                (idle, n) => panic!("template 0x{template:08X} seat 0x{:08X}: idle {idle:08X?} and {n} clips", seat.name),
            }
        }
    }
    assert_eq!(
        (seats, no_set, full, idle_only, placeholder, composite),
        // one driver's seat per template once `SeatLink` rows are one per (template, NAME) (`template_seats`)
        (805, 7, 490, 202, 96, 10),
        "driver seats: all, on a vehicle without a VehicleAnimationSet, with the idle and four steering clips, \
         with the idle alone, with no clip, with a composite idle"
    );
}
