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

/// A name no template carries is an error, not a default.
#[test]
fn an_unknown_hero_has_no_records() {
    let mut assets = assets();
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    assert!(templates.hero_records("no such hero").is_err());
}
