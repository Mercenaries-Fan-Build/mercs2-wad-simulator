//! The front end a play session's leave opens, walked to the main menu's EXIT → YES with the pad.
//!
//! Game-gated: built by the `retail` feature, reads the install named by the repo-root `.mercs2-local.toml`, and
//! fails when it is absent.

use mercs2_engine::flash::Pointer;
use mercs2_engine::shell::{shell_wads, Shell, ShellExit, ShellLatches};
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
    let exit = (0..n).find_map(|_| shell.tick(DT, Pointer::default(), [1280.0, 720.0]).unwrap_or_else(|e| panic!("{e}")));
    // A movie's script failure does not come back from `tick`; `describe` lists each one.
    let failed: Vec<String> = shell.describe().into_iter().filter(|line| line.starts_with("error in ")).collect();
    assert!(failed.is_empty(), "the shell's movies failed: {failed:?}");
    exit
}

fn press(shell: &mut Shell, button: i64, wait: u32) -> Option<ShellExit> {
    shell.button(button, true).unwrap_or_else(|e| panic!("{e}"));
    shell.button(button, false).unwrap_or_else(|e| panic!("{e}"));
    frames(shell, wait)
}

/// What a play session leaves after a front end signed in: `[0xCFE3A9]` clear (`0x4BC744`), the first load over
/// (`0x4B8E16`), pad 0, the sign-in 4 (`0x61551F`), and `[0x1175FBC]` cleared by the unloading's enter (`0x4BB045`).
const AFTER_LEAVE: ShellLatches = ShellLatches { play_intro_movies: false, first_load_done: true, start_pad: 0, signin: 4, start_shell_sent: false };

/// After a leave the front end signs in again by itself (`Gui.OnShellLoaded` → `0x6153F0` → `0x6154B0`) and the
/// push's tail sends `startShell`, with no press; then five rows down to EXIT, select, left to YES, select: the shell
/// asks for `Exiting`, which the game ends on. The boot's latches (no sign-in) wait for press start instead.
#[test]
fn exit_then_yes_on_the_front_end_after_a_leave_quits() {
    let vz = vz_wad();
    let wads = shell_wads(&vz).unwrap_or_else(|e| panic!("{e}"));
    let boot = ShellLatches { play_intro_movies: false, ..ShellLatches::IMAGE };
    let mut first = Shell::open(&wads, Vec::new(), &vz, boot).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(frames(&mut first, 700), None);
    assert!(!first.latches().start_shell_sent && first.latches().signin == 0, "the boot's front end waits for press start");
    drop(first);
    let mut shell = Shell::open(&wads, Vec::new(), &vz, AFTER_LEAVE).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(frames(&mut shell, 400), None);
    assert!(shell.latches().start_shell_sent, "startShell went with no press");
    for _ in 0..5 {
        assert_eq!(press(&mut shell, DOWN, 30), None);
    }
    assert_eq!(press(&mut shell, SELECT, 120), None);
    assert_eq!(press(&mut shell, LEFT, 30), None);
    assert_eq!(press(&mut shell, SELECT, 200), Some(ShellExit::Quit));
}
