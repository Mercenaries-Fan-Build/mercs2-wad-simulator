//! The startup config's baked blob (`0xBAF190` in the v1.0 code layout, `0xBAF180` in v1.1's) read out
//! of the game's own exe, and the record `FUN_004C2C20` builds from it.
//!
//! Game-gated: built by the `retail` feature, reads the install and the unpacked v1.0 exe named by the
//! repo-root `.mercs2-local.toml`, and fails when either is absent.

use mercs2_engine::startup_config::{baked_from_exe, StartupConfig, BAKED_LEN};
use std::path::PathBuf;

fn start() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn vz_wad() -> String {
    let path = mercs2_formats::game_paths::local_config_vz_wad(&start()).unwrap_or_else(|e| panic!("{e}"));
    path.to_str().unwrap_or_else(|| panic!("vz.wad path is not UTF-8: {}", path.display())).to_string()
}

fn installed_exe() -> PathBuf {
    let ini = mercs2_engine::ini::path(&vz_wad()).unwrap_or_else(|e| panic!("{e}"));
    ini.parent().unwrap_or_else(|| panic!("{} has no folder", ini.display())).join("Mercenaries2.exe")
}

/// The installed exe is read at its own build's address, and the blob is the same bytes in v1.0.
#[test]
fn the_installed_exes_blob_is_0xd36_bytes_and_equals_the_v10_blob() {
    let installed = baked_from_exe(&installed_exe()).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(installed.len(), BAKED_LEN);
    let v10 = mercs2_formats::game_paths::local_config_unpacked_exe(&start()).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(baked_from_exe(&v10).unwrap_or_else(|e| panic!("{e}")), installed);
}

/// The record over the installed exe's blob and the install's own files.
#[test]
fn the_record_over_the_installed_exe_names_the_level_and_the_window() {
    let c = StartupConfig::for_wad(&vz_wad(), None).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(c.level_name(), "vz");
    assert!(c.play_intro_movies());
    assert_eq!(c.byte(0xCFE3A9), Some(1));
    assert_eq!(c.float(0xD289FC), Some(20.0 * 0.01));
    assert_eq!(c.dword(0xD289F0), Some(1280));
    assert_eq!(c.dword(0xD289F4), Some(720));
    assert!(c.camera_shake_enabled());
    // `[framerate] Preset "Variable"`: mode 0, as `[0x175186C]` holds in every capture.
    assert_eq!(c.frame_rate(), mercs2_core::FrameRate::preset(1));
    // The first line's key is the whole `mcb#DefaultLanguage`: `DefaultLanguage` is never set.
    assert_eq!(c.get(0xCF255C), None);
    assert_eq!(c.get(0x1176348), None);
}
