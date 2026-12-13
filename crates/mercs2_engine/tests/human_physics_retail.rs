//! The heroes' `_HumanPhysics` and `ControllerPlayer` records read from the retail WAD
//! (`mercs2_formats::human_physics`, through `mercs2_engine::worldutil::TemplateRecords::hero_records`).
//!
//! The values are the ones `mercs2_probe we-template <hero> --class _HumanPhysics` prints, and the
//! live Chris physics actor of the capture `20261021_clean-load-chris-jacobs-7-percent` holds Chris's
//! (`+0x258` = 10, `+0x260` = 0.15 / 0.45 / 0.625 / 1.0; the notes repo's
//! [`docs/reverse_engineer/controls/onfoot_velocity_and_camera.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/controls/onfoot_velocity_and_camera.md) §1.2).
//!
//! Game-gated: built by the `retail` feature, reads the retail `vz.wad` named by the repo-root
//! `.mercs2-local.toml`, and fails when it is absent.

use mercs2_engine::asset::AssetSource;

fn assets() -> AssetSource {
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().unwrap_or_else(|| panic!("vz.wad path is not UTF-8: {}", path.display())).to_string();
    AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"))
}

#[test]
fn the_three_heroes_physics_records() {
    let mut assets = assets();
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let speeds = |name: &str| {
        let (h, c) = templates.hero_records(name).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(c.time_for_aim_state, 2.0, "{name}: TimeForAimState");
        assert_eq!(h.crouch_walk_speed, 1.5, "{name}: CrouchWalkSpeed");
        assert_eq!((h.gravity, h.jump_height, h.max_rotation_speed), (16.5, 1.0, 700.0), "{name}");
        assert_eq!(h.jump_grace_seconds, f32::from_bits(0x3E99_999A), "{name}: JumpGraceSeconds 0.3");
        assert_eq!(
            (h.proxy_capsule_radius, h.proxy_capsule_height, h.proxy_capsule_crouch_height),
            (f32::from_bits(0x3ECC_CCCD), f32::from_bits(0x3FE6_6666), f32::from_bits(0x3F8C_CCCD)),
            "{name}: capsule 0.4 / 1.8 / 1.1"
        );
        ([h.upright_walk_speed, h.upright_jog_speed, h.upright_run_speed, h.upright_sprint_speed], h.max_air_speed)
    };
    assert_eq!(speeds("mattias"), ([1.5, 4.5, 5.5, 10.0], 10.0));
    assert_eq!(speeds("Chris"), ([1.5, 4.5, 6.25, 10.0], 10.0));
    assert_eq!(speeds("Jen"), ([2.0, 5.0, 7.0, 12.0], 12.0));
}

/// The two records whose activation `mercs2_physics::hkp::character`'s gate compares with the captured
/// hero and NPC are vz.wad's: template 0x800075E7 "Chris" and the record of 0x8000437E "human" (every
/// soldier's and civilian's), word for word as `character_proxy/captures/we_template_HumanPhysics.txt`
/// lists them; and every record's ImpassableSlopeAngle is 45° or 60°, the two the gate's maxSlopeCosine
/// rows cover.
#[test]
fn the_activation_gates_records_are_the_wads() {
    let mut assets = assets();
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let words = |key: u32| {
        let h = templates.humans.get(&key).unwrap_or_else(|| panic!("template 0x{key:08X} has no _HumanPhysics record"));
        [
            h.mass, h.proxy_capsule_radius, h.proxy_capsule_height, h.proxy_capsule_crouch_height, h.static_friction, h.dynamic_friction, h.character_strength, h.jump_height,
            h.upright_walk_speed, h.upright_jog_speed, h.upright_run_speed, h.upright_sprint_speed, h.swim_walk_speed, h.swim_jog_speed, h.swim_run_speed, h.swim_sprint_speed,
            h.carry_walk_speed, h.carry_jog_speed, h.crouch_walk_speed, h.max_air_speed, h.max_fall_speed, h.max_rotation_speed, h.gravity, h.impassable_slope_angle,
            h.fall_distance_light, h.fall_distance_heavy, h.fall_distance_death, h.fall_damage_light, h.fall_damage_heavy, h.stagger_cooldown, h.stagger_reset_seconds,
            h.jump_grace_seconds, h.toss_getup_seconds,
        ]
        .map(f32::to_bits)
    };
    assert_eq!(
        words(0x8000_75E7),
        [
            0x42C80000, 0x3ECCCCCD, 0x3FE66666, 0x3F8CCCCD, 0x00000000, 0x3F800000, 0x43FA0000, 0x3F800000, 0x3FC00000, 0x40900000, 0x40C80000, 0x41200000, 0x3F800000, 0x40000000, 0x40400000,
            0x40A00000, 0x3FC00000, 0x4039999A, 0x3FC00000, 0x41200000, 0x40400000, 0x442F0000, 0x41840000, 0x42340000, 0x40A00000, 0x41700000, 0x41F00000, 0x41200000, 0x42480000, 0x00000000,
            0x3F800000, 0x3E99999A, 0x40400000,
        ],
        "Chris"
    );
    assert_eq!(
        words(0x8000_437E),
        [
            0x42C80000, 0x3EB33333, 0x3FE00000, 0x3FACCCCD, 0x00000000, 0x3F800000, 0x447A0000, 0x3FC00000, 0x3F99999A, 0x40200000, 0x40A00000, 0x41000000, 0x3F800000, 0x40000000, 0x40400000,
            0x40A00000, 0x3FC00000, 0x4039999A, 0x3FC00000, 0x40800000, 0x40E00000, 0x43B40000, 0x411CCCCD, 0x42700000, 0x40000000, 0x40400000, 0x40800000, 0x41200000, 0x42480000, 0x00000000,
            0x3F800000, 0x3E99999A, 0x40400000,
        ],
        "human"
    );
    let slopes: std::collections::BTreeSet<u32> = templates.humans.values().map(|h| h.impassable_slope_angle.to_bits()).collect();
    assert_eq!(slopes.into_iter().collect::<Vec<_>>(), [0x4234_0000, 0x4270_0000], "45° and 60°");
}

/// A script that spawns a vehicle and seats a rider in it within one Lua entry (`Pg.Spawn` then
/// `Vehicle.Enter`): the vehicle has a SceneObject row and its entity (made at its activation) when the frame loop drains the
/// seat changes, and the rider's physics actor takes each seat object's `SeatParameters`. The
/// Speed Boat's driver seat (`0x8000A01D`, `SeatParameters` 0x1021) takes the phantom out of the
/// world; the R90's (`0x800063DC`, 0x1521) keeps it in, so moving from the one to the other turns
/// the physics on (the immediate seat `0x539FF0`'s exit first, `0x535103`), and getting out of the R90
/// leaves it on.
#[test]
fn a_vehicle_spawned_and_entered_in_one_pump_seats_its_rider() {
    use mercs2_engine::locomotion::{activate_human, Riding};
    use mercs2_engine::physics::hkp::character::HumanPhysicsActor;
    use mercs2_engine::script::{Guid, ScriptHost};
    use mercs2_engine::script_host::GameScriptHost;
    use std::{cell::RefCell, rc::Rc};
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().unwrap_or_else(|| panic!("vz.wad path is not UTF-8: {}", path.display())).to_string();
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets()).unwrap_or_else(|e| panic!("{e}"));
    let (chris, _) = templates.hero_records("Chris").unwrap_or_else(|e| panic!("{e}"));
    let data = mercs2_engine::game_world::load_streaming_world_data(&path, templates, &mercs2_engine::render::LoadProgress::new(8)).unwrap_or_else(|e| panic!("{e}"));
    let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
    let guids = host.borrow().guids();
    let streamed = Rc::new(RefCell::new(mercs2_core::World::new()));
    let sw = data.into_streaming_world(guids.clone(), Some(streamed.clone()), Rc::new(RefCell::new(0)), mercs2_engine::scene::WorldScope::new()).1;
    let sw = Rc::new(RefCell::new(sw));
    host.borrow_mut().attach_stream(sw.clone());
    let at = [100.0f32, 0.0, 100.0];
    sw.borrow_mut().step_headless(at, &|_| false).unwrap_or_else(|e| panic!("{e}"));
    let sh = ScriptHost::bare().unwrap_or_else(|e| panic!("{e}"));
    sh.register_engine(host.clone()).unwrap_or_else(|e| panic!("{e}"));

    // The rider: the hero "Chris" spawned by `Pg.Spawn` (a key with its SceneObject row, which the immediate seat's
    // `0x6657F0` asks for), its entity in the streamed world, its physics actor activated on foot.
    let (mut game, mut havok) = (mercs2_engine::havok::HavokGame::default(), mercs2_engine::physics::hkp::HavokWorld::default());
    let rider_key = {
        let g: Guid = sh.eval(&format!("return Pg.Spawn(\"Chris\", {}, {}, {})", at[0], at[1], at[2])).unwrap_or_else(|e| panic!("Chris: {e}"));
        u32::try_from(g.raw()).unwrap_or_else(|_| panic!("Chris: no entity key"))
    };
    let rider = streamed.borrow_mut().spawn((mercs2_core::Transform::IDENTITY,));
    guids.borrow_mut().bind(rider_key, rider);
    activate_human(&mut streamed.borrow_mut(), &mut game, &mut havok, rider, rider_key, &chris, mercs2_core::glam::Vec3::from(at), Riding::OnFoot).unwrap_or_else(|e| panic!("{e}"));
    let phantom = streamed.borrow().get::<&HumanPhysicsActor>(rider).expect("activated").phantom();
    sh.lua().globals().set("uRider", Guid(u64::from(rider_key))).unwrap_or_else(|e| panic!("{e}"));

    let mut drain = |spawned: Option<(u32, u32)>| {
        if let Some((vehicle, template)) = spawned {
            let g = guids.borrow();
            assert_eq!(g.scene(vehicle).map(|r| r.template), Some(template), "the spawn's SceneObject row");
            assert!(g.entity_of(vehicle).is_some(), "0x{vehicle:08X} has its entity from its activation, before its picture");
        }
        let changes = sw.borrow_mut().take_seat_changes();
        assert!(!changes.is_empty(), "the script changed a seat");
        mercs2_engine::riding::apply_seat_changes(&mut streamed.borrow_mut(), &guids.borrow(), &sw.borrow(), &mut game, &mut havok, &changes)
            .unwrap_or_else(|e| panic!("{e}"));
        havok.phantom(phantom).in_world()
    };
    let spawn_and_enter = |name: &str| {
        let v: Guid = sh
            .eval(&format!("local v = Pg.Spawn({name:?}, {}, {}, {}); assert(Vehicle.Enter(v, uRider, \"d\")); return v", at[0], at[1], at[2]))
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        u32::try_from(v.raw()).unwrap_or_else(|_| panic!("{name}: no entity key"))
    };
    let (boat, car) = (0x8000_6A22u32, 0x8000_75F2u32);
    {
        let seats = sw.borrow();
        let driver = |t: u32| mercs2_formats::seat_link::seat_of_type(&seats.template_seats()[&t], "d").map(|s| (s.template, s.flags.map(|f| f.rider_vulnerable)));
        assert_eq!((driver(boat), driver(car)), (Some((0x8000_A01D, Some(false))), Some((0x8000_63DC, Some(true)))));
    }
    let b = spawn_and_enter("Speed Boat");
    assert!(!drain(Some((b, boat))), "the boat's driver seat takes the phantom out");
    let c = spawn_and_enter("R90");
    assert!(drain(Some((c, car))), "the R90's driver seat puts it back");
    sh.exec("assert(Vehicle.Exit(uRider))", "@exit").unwrap_or_else(|e| panic!("{e}"));
    assert!(drain(None), "out of the R90 it stays");
    assert!(!streamed.borrow().get::<&HumanPhysicsActor>(rider).expect("activated").seated);
}

/// The camera's hit shake scales its kick by `[ControllerPlayer + 4]` (`0x5857E0` on the pool `0x17BCEF8`; the
/// camera handler's hit ids). The record is 12 bytes and the schema's `DamageJitterModifier` is the word at +4.
/// Read from the base archive `vz.wad` alone: its 42 templates carry 0.6 or 1.0.
#[test]
fn the_controller_players_word_at_4_is_the_damage_jitter_modifier() {
    use mercs2_formats::worldentity::{WorldEntity, RETAIL_WORLDENTITY_NAME_HASH, WORLDENTITY_TYPE_HASH};
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().unwrap_or_else(|| panic!("vz.wad path is not UTF-8: {}", path.display())).to_string();
    let mut base = AssetSource::open(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let we = base.ecs_container(WORLDENTITY_TYPE_HASH, RETAIL_WORLDENTITY_NAME_HASH).unwrap_or_else(|e| panic!("{e}")).expect("worldentity 0x50075B3B");
    let we = WorldEntity::parse(&we).unwrap_or_else(|e| panic!("{e}"));
    let jitter = mercs2_formats::hash::pandemic_hash_m2("DamageJitterModifier");
    let mut groups = 0;
    for c in we.groups_of(mercs2_formats::human_physics::CONTROLLER_CLASS) {
        groups += 1;
        assert_eq!(c.schema.payload_stride, 12);
        let f = c.schema.fields.iter().find(|f| f.name_hash == jitter).expect("DamageJitterModifier");
        assert_eq!(f.byte_offset, 4);
    }
    assert!(groups > 0);
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut base).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(templates.player_controllers.len(), 42);
    let values: std::collections::BTreeSet<u32> = templates.player_controllers.values().map(|c| c.damage_jitter_modifier.to_bits()).collect();
    assert_eq!(values.into_iter().collect::<Vec<_>>(), [0x3F19_999A, 0x3F80_0000]);
}

/// A name no template carries is an error, not a default.
#[test]
fn an_unknown_hero_has_no_records() {
    let mut assets = assets();
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    assert!(templates.hero_records("no such hero").is_err());
}
