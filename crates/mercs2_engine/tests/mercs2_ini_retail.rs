//! The install's own `Mercs2.ini` read by the port's readers, against the exe's rules
//! (`docs/reverse_engineer/options_config/README.md`; the reader `FUN_00753280` and the control readers).
//!
//! Game-gated: built by the `retail` feature, reads the install named by the repo-root
//! `.mercs2-local.toml`, and fails when it is absent. The expected values are the ones in that file.

use mercs2_engine::{ini, options::Options};
use std::collections::HashMap;
use std::rc::Rc;

fn vz_wad() -> String {
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    path.to_str().unwrap_or_else(|| panic!("vz.wad path is not UTF-8: {}", path.display())).to_string()
}

/// The raw text value of a key, read without the port's readers.
fn raw(vz: &str, section: &str, key: &str) -> i64 {
    let text = std::fs::read_to_string(ini::path(vz).unwrap_or_else(|e| panic!("{e}"))).unwrap_or_else(|e| panic!("{e}"));
    ini::profile_int(ini::find(&text, section, key).unwrap_or_else(|| panic!("[{section}] {key} is not in the install's Mercs2.ini")))
}

/// `FUN_00753280`: every `[Render]`/`[Audio]`/`[Game]`/`[Joystick]`/`[Network]` key as the exe stores it.
#[test]
fn the_committed_record_is_the_installs_values_as_the_exe_stores_them() {
    let vz = vz_wad();
    let options = Options::load(&vz, Rc::new(HashMap::new())).unwrap_or_else(|e| panic!("{e}"));
    let r = options.committed();
    // ShaderLevel: whole dword `!= 0` (`0x753842`); the install has 0.
    assert_eq!(raw(&vz, "Render", "ShaderLevel"), 0);
    assert_eq!((r.shader_level, r.high_shaders), (0, false));
    assert_eq!(r.defaults as i64, raw(&vz, "Render", "Defaults").clamp(0, 3));
    assert_eq!((r.width as i64, r.height as i64), (raw(&vz, "Render", "ScrW"), raw(&vz, "Render", "ScrH")));
    assert_eq!(r.refresh as i64, raw(&vz, "Render", "RefreshRate"));
    assert_eq!(r.gamma as i64, raw(&vz, "Render", "Gamma"));
    assert_eq!(r.view_distance as i64, raw(&vz, "Render", "ViewDistance"));
    assert_eq!(r.water_detail, ini::detail_level(raw(&vz, "Render", "WaterDetail")));
    assert_eq!(r.sky_detail, ini::detail_level(raw(&vz, "Render", "SkyDetail")));
    assert_eq!(r.model_detail, ini::detail_level(raw(&vz, "Render", "ModelDetailLevel")));
    assert_eq!(r.particle_detail, ini::detail_level(raw(&vz, "Render", "ParticleDetailLevel")));
    assert_eq!(r.motion_blur, raw(&vz, "Render", "MotionBlur") != 0);
    assert_eq!(r.sfx as i64, raw(&vz, "Audio", "SFXVolume"));
    assert_eq!(r.out_voice as i64, raw(&vz, "Audio", "OutVoiceVolume"));
    assert_eq!(r.friendly_fire, raw(&vz, "Network", "FriendlyFire") != 0);
    assert_eq!(r.autosave, raw(&vz, "Game", "AutoSave") != 0);
    assert_eq!(r.rumble, raw(&vz, "Joystick", "Rumble") != 0);
}

/// `FUN_004FD740`: `[Mouse] Sensitivity` 19 is kept as 19 x 0.02.
#[test]
fn the_mouse_sensitivity_of_the_install_is_honoured() {
    let vz = vz_wad();
    assert_eq!(raw(&vz, "Mouse", "Sensitivity"), 19);
    let path = ini::path(&vz).unwrap_or_else(|e| panic!("{e}"));
    let b = mercs2_engine::input::Bindings::load(&path, mercs2_engine::input::Bindings::XBOX_360_SECTION);
    assert_eq!(b.mouse_scale, 19.0 * 0.02);
}
