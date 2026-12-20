//! The front end a play session's leave opens, walked to the main menu's EXIT → YES with the pad.
//!
//! Game-gated: built by the `retail` feature, reads the install named by the repo-root `.mercs2-local.toml`, and
//! fails when it is absent.

use mercs2_engine::flash::Pointer;
use mercs2_engine::shell::{shell_wads, Shell, ShellExit};
use std::path::PathBuf;

const DT: f32 = 1.0 / 60.0;
/// `MrxGuiBase.Joystick`: `BUTTON_PAD1_D`, `BUTTON_PAD1_L`, `BUTTON_PAD2_D` (select).
const DOWN: i64 = 2;
const LEFT: i64 = 3;
const SELECT: i64 = 6;

fn vz_wad() -> String {
    let path = mercs2_formats::game_paths::local_config_vz_wad(&PathBuf::from(env!("CARGO_MANIFEST_DIR"))).unwrap_or_else(|e| panic!("{e}"));
    path.to_str().unwrap_or_else(|| panic!("vz.wad path is not UTF-8: {}", path.display())).to_string()
}

fn frames(shell: &mut Shell, n: u32) -> Option<ShellExit> {
    for _ in 0..n {
        if let Some(exit) = shell.tick(DT, Pointer::default(), [1280.0, 720.0]).unwrap_or_else(|e| panic!("{e}")) {
            return Some(exit);
        }
    }
    None
}

fn press(shell: &mut Shell, button: i64, wait: u32) -> Option<ShellExit> {
    shell.button(button, true).unwrap_or_else(|e| panic!("{e}"));
    shell.button(button, false).unwrap_or_else(|e| panic!("{e}"));
    frames(shell, wait)
}

/// After a game, `[0xCFE3A9]` is clear (`0x4BC744`), so the front end opens with no intros. The first select passes
/// the press start this shell opens on; then five rows down to EXIT, select, left to YES, select: the shell asks for
/// `Exiting`, which the game ends on.
#[test]
fn exit_then_yes_on_the_front_end_after_a_leave_quits() {
    let vz = vz_wad();
    let wads = shell_wads(&vz).unwrap_or_else(|e| panic!("{e}"));
    let mut shell = Shell::open(&wads, Vec::new(), &vz, false).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(frames(&mut shell, 400), None);
    assert_eq!(press(&mut shell, SELECT, 300), None);
    for _ in 0..5 {
        assert_eq!(press(&mut shell, DOWN, 30), None);
    }
    assert_eq!(press(&mut shell, SELECT, 120), None);
    assert_eq!(press(&mut shell, LEFT, 30), None);
    assert_eq!(press(&mut shell, SELECT, 200), Some(ShellExit::Quit));
}
