//! The car camera's presets read from the retail WAD (`mercs2_formats::camera_car_preset`, through
//! `mercs2_engine::worldutil::TemplateRecords`).
//!
//! * The Speed Boat (`0x80006A22`) links its driver's seat, `seat_driver`, to `Cigarette_Driver`
//!   (`0x8000A410`), whose values are the ones the capture `20261103_new-game-first-mission-start`
//!   holds in the hero's car camera: chase 14.0 → 13.5, focus (0, 1.8, −0.3), reset time 6.0, rest
//!   pitch −0.25, spring 2.0 / 1.0, FOV 55 → 65 at 100 km/h.
//! * Every link names a preset record, and the CRX (`0x8000473F`) links its driver's seat to
//!   `CRX_Driver` (`0x8000A3F2`): 5.7 m, its top distance −1 (the rest distance).
//!
//! Game-gated: built by the `retail` feature, reads the retail `vz.wad` named by the repo-root
//! `.mercs2-local.toml`, and fails when it is absent.

use mercs2_engine::asset::AssetSource;
use mercs2_formats::hash::pandemic_hash_m2;

const SPEED_BOAT: u32 = 0x8000_6A22;
const CRX: u32 = 0x8000_473F;

fn assets() -> AssetSource {
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().unwrap_or_else(|| panic!("vz.wad path is not UTF-8: {}", path.display())).to_string();
    AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"))
}

#[test]
fn the_speed_boats_driver_rides_the_cigarette_preset() {
    let mut assets = assets();
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));

    let driver = templates.seats[&SPEED_BOAT].iter().find(|s| s.flags.is_some_and(|f| f.driver)).expect("the Speed Boat has a driver's seat");
    assert_eq!(driver.name, pandemic_hash_m2("seat_driver"));
    // The seat's controller picks the boat's mapper (`FUN_006AB040`).
    assert_eq!(driver.controller, Some("ControllerBoat"));
    let links = &templates.camera_presets[&SPEED_BOAT];
    let (_, p) = links.iter().find(|(seat, _)| *seat == driver.name).expect("the driver's seat names a preset");
    assert_eq!((p.stick_length, p.stick_length_at_max_fov_speed), (14.0, 13.5));
    assert_eq!(p.focus_offset, [0.0, f32::from_bits(0x3FE6_6666), f32::from_bits(0xBE99_999A)]);
    assert_eq!((p.yaw_reset_time, p.default_pitch, p.spring_strength, p.spring_dampening), (6.0, -0.25, 2.0, 1.0));
    assert_eq!(p.first_person_offset, [0.0, 2.0, f32::from_bits(0xBEB3_3333)]);
    assert_eq!(p.first_person_reverse_offset, [0.0, f32::from_bits(0x3FD9_999A), -1.5]);
    assert_eq!((p.first_person_pitch, p.first_person_reverse_pitch), (f32::from_bits(0x3DCC_CCCD), f32::from_bits(0x3DCC_CCCD)));
    assert_eq!((p.default_fov, p.max_fov, p.fov_max_speed), (55.0, 65.0, 100.0));

    let crx_driver = templates.seats[&CRX].iter().find(|s| s.flags.is_some_and(|f| f.driver)).expect("the CRX has a driver's seat");
    let (_, crx) = templates.camera_presets[&CRX].iter().find(|(seat, _)| *seat == crx_driver.name).expect("the CRX's driver names a preset");
    assert_eq!((crx.stick_length, crx.stick_length_at_max_fov_speed), (f32::from_bits(0x40B6_6666), -1.0));
    assert_eq!(crx.fov_max_speed, 150.0);
}

/// Every car and boat template's player-usable `ControllerCar` / `ControllerBoat` seat names a
/// car-camera preset, so the hero can drive every one the car camera frames — but five: "Monster
/// truck test" `0x800085AA`, "MotorcycleOld" `0x80009D61` and three "(DoNotUse)" ZBD2000 boats
/// `0x8000A2A8`, `0x8000A2AA`, `0x8000A2AD`, whose driver seats link none. What the camera's
/// constructor takes for such a seat is not read; the game stops on it.
#[test]
fn every_drivable_cars_and_boats_control_seat_has_a_preset() {
    use mercs2_engine::spawn::Archetype;
    use mercs2_engine::vehicle::VehicleClass;
    let mut assets = assets();
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let mut checked = 0;
    let mut missing = Vec::new();
    for (template, seats) in &templates.seats {
        let Some(Archetype::Vehicle(VehicleClass::Car | VehicleClass::Bike | VehicleClass::Boat)) = templates.archetypes.get(template) else { continue };
        let drives = |s: &&mercs2_formats::seat_link::Seat| matches!(s.controller, Some("ControllerCar" | "ControllerBoat"));
        for seat in seats.iter().filter(drives).filter(|s| s.flags.is_some_and(|f| f.player_usable)) {
            checked += 1;
            let linked = templates.camera_presets.get(template).is_some_and(|l| l.iter().any(|(s, _)| *s == seat.name));
            if !linked {
                missing.push((*template, seat.name));
            }
        }
    }
    assert_eq!(checked, 606);
    let driver = pandemic_hash_m2("seat_driver");
    assert_eq!(missing, [(0x8000_85AA, driver), (0x8000_9D61, driver), (0x8000_A2A8, driver), (0x8000_A2AA, driver), (0x8000_A2AD, driver)]);
}
