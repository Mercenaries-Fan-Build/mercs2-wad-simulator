//! The atmosphere regions (`mercs2_engine::atmosphere_regions`) built from the retail WAD.
//!
//! * The region table holds the 40 `AtmosphereBase` entities in record order, and
//!   `rgn_atmo_carmonaislandrain` (`0x000CC5DC`) is slot 26, the slot that holds `night` in the live
//!   dump of retail's manager (`0x00ED3A00[26]`).
//! * The opening mission's `ChangeLineRegionSetting(rgn_atmo_carmonaislandrain, "night")` stores
//!   `night` for that region without applying it while the global default is current.
//!
//! Game-gated: built by the `retail` feature, reads the retail `vz.wad` named by the repo-root
//! `.mercs2-local.toml`, and fails when it is absent.

use mercs2_engine::asset::AssetSource;
use mercs2_engine::atmosphere_regions::{AtmosphereRegionData, AtmosphereRegions, SettingChange, GLOBAL_DEFAULT_KEY};
use mercs2_formats::hash::pandemic_hash_m2;

const CARMONA_RAIN: u32 = 0x000C_C5DC;

#[test]
fn the_retail_regions_load_in_record_order() {
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().unwrap_or_else(|| panic!("vz.wad path is not UTF-8: {}", path.display())).to_string();
    let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let (_, ls) = mercs2_engine::worldutil::find_terrain_blocks(assets.base_mut()).unwrap_or_else(|e| panic!("{e}"));
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    // 7 of `Atmosphere (interior)`, 14 of `Will_atmospheres` and the global default's.
    assert_eq!(templates.atmospheres.len(), 22, "the worldentity's AtmosphereBase records");
    let data = AtmosphereRegionData::load(&ls, &mut assets, &templates.atmospheres).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!((data.regions.len(), data.settings.len()), (40, 56));
    // The setting outside every region, as the live capture of entity 0x900000CF has it.
    let global = data.global.as_ref().expect("the worldentity's global default");
    assert_eq!((global.light_intensity, global.light_time, global.interpolate_time), (1.15, 0.2, 20.0));
    assert!(data.regions.iter().all(|r| r.points.len() >= 3));

    let mut m = AtmosphereRegions::empty();
    m.load(data).unwrap_or_else(|e| panic!("{e}"));
    let keys = m.region_keys();
    assert_eq!(keys.iter().position(|&k| k == CARMONA_RAIN), Some(26));

    let night = pandemic_hash_m2("night");
    assert_eq!(m.change_region_setting(CARMONA_RAIN, night), SettingChange::Stored { applied_now: false });
    assert_eq!(m.region_setting(CARMONA_RAIN), Some(night));
    assert_eq!(m.current(), (GLOBAL_DEFAULT_KEY, pandemic_hash_m2("default")));
}
