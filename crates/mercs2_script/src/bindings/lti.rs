//! `Lti` engine binding namespace — luaL_Reg table VA 0x00b99c78, 52 cfuncs.
//!
//! `REQUIRED` is the full cfunc surface this namespace must eventually back with
//! real bodies (source: the live Surface-B trace `mods/lua_trace_asi/reference/binding_map.json`;
//! `corpus_calls` = call sites observed in `docs/mercs2-luacd`). The exe is the oracle — do not trim
//! this list; a name leaves the "stubs remaining" tally only when [`install`] gives it a real body.
//!
//! To back this namespace: add real bindings inside [`install`] via `b.real(..)` (or
//! `b.stub(..)` for a deliberate faithful no-op), then `b.install_global("LTILibName")`. Nothing else in
//! the crate changes — the coverage harness (see `super`) picks up the delta automatically.

use mercs2_luac::rt::{Lua, Result as LuaResult};

use crate::SharedHost;
use super::{Installed, NsBuilder, Required};

/// Stable coverage key (unique per luaL_Reg table; two tables may share a Lua global).
/// Registry row 30 (`0x00DFD5E0`) names this table **`LTILibName`**, and the game's Lua calls it
/// that (221 uses; `Lti.` appears 0 times). Corrected 2026-07-26.
pub const NAMESPACE: &str = "LTILibName";
/// The Lua global table this namespace installs as.
pub const GLOBAL: &str = "LTILibName";
/// luaL_Reg table VA in the unpacked SecuROM image (`mercs2_unpacked.exe`, base 0x00400000).
pub const TABLE_VA: u32 = 0x00b99c78;

pub const REQUIRED: &[Required] = &[
    Required { name: "LTIMovieStart", corpus_calls: 0 },
    Required { name: "LTIMovieStop", corpus_calls: 0 },
    Required { name: "LTIMoviePause", corpus_calls: 0 },
    Required { name: "LTIMovieResume", corpus_calls: 0 },
    Required { name: "LTIVideoEnter", corpus_calls: 6 },
    Required { name: "LTIVideoSwitchMode", corpus_calls: 6 },
    Required { name: "LTIVideoNextRes", corpus_calls: 6 },
    Required { name: "LTIVideoPrevRes", corpus_calls: 6 },
    Required { name: "LTIVideoNextRefresh", corpus_calls: 6 },
    Required { name: "LTIVideoPrevRefresh", corpus_calls: 6 },
    Required { name: "LTIVideoSetGamma", corpus_calls: 3 },
    Required { name: "LTIVideoGetViewDistance", corpus_calls: 2 },
    Required { name: "LTIVideoApplyChanges", corpus_calls: 6 },
    Required { name: "LTIVideoDefault", corpus_calls: 2 },
    Required { name: "LTIVideoCancel", corpus_calls: 6 },
    Required { name: "LTIVideoAdvanceEnter", corpus_calls: 8 },
    Required { name: "LTIVideoSwitchOpt1", corpus_calls: 3 },
    Required { name: "LTIVideoAdvanceDefault", corpus_calls: 6 },
    Required { name: "LTIInputGeneralEnter", corpus_calls: 8 },
    Required { name: "LTIInputGeneralOptions", corpus_calls: 2 },
    Required { name: "LTIInputGeneralInvertMouse", corpus_calls: 1 },
    Required { name: "LTIInputGeneralMouseSense", corpus_calls: 1 },
    Required { name: "LTIInputGeneralJoySense", corpus_calls: 1 },
    Required { name: "LTIInputGeneralRumble", corpus_calls: 1 },
    Required { name: "LTIInputKMEnter", corpus_calls: 6 },
    Required { name: "LTIInputKMChangeInput", corpus_calls: 3 },
    Required { name: "LTIInputKMApplyChanges", corpus_calls: 6 },
    Required { name: "LTIInputKMDefault", corpus_calls: 6 },
    Required { name: "LTIOverBoundResponse", corpus_calls: 3 },
    Required { name: "LTIInputKMCancelInput", corpus_calls: 6 },
    Required { name: "LTIInputKMExit", corpus_calls: 6 },
    Required { name: "LTIInputJoystickEnter", corpus_calls: 6 },
    Required { name: "LTIInputJoystickChangePrimary", corpus_calls: 3 },
    Required { name: "LTIInputJoystickChangeInput", corpus_calls: 3 },
    Required { name: "LTIInputJoystickCancel", corpus_calls: 6 },
    Required { name: "LTIInputJoystickApplyChanges", corpus_calls: 6 },
    Required { name: "LTIInputJoystickDefault", corpus_calls: 6 },
    Required { name: "LTIInputJoystickExit", corpus_calls: 6 },
    Required { name: "LTIInputJoystickReEnter", corpus_calls: 4 },
    Required { name: "LTIJoystickOverBoundResponse", corpus_calls: 3 },
    Required { name: "LTIGetStartButton", corpus_calls: 2 },
    Required { name: "ChangeShellState", corpus_calls: 24 },
    Required { name: "LTIProfileEnter", corpus_calls: 4 },
    Required { name: "LTIProfileExit", corpus_calls: 4 },
    Required { name: "LTIPauseItemChanged", corpus_calls: 3 },
    Required { name: "LTIPrecacheDone", corpus_calls: 4 },
    Required { name: "LTIPrecacheSmokeDone", corpus_calls: 4 },
    Required { name: "LTIChoseOnline", corpus_calls: 2 },
    Required { name: "LTIGetDateFormat", corpus_calls: 2 },
    Required { name: "LTICamera", corpus_calls: 3 },
    Required { name: "LTIupdateSupportQuickSlot", corpus_calls: 1 },
    Required { name: "FirstRun", corpus_calls: 2 },
];

/// LTI = the shell/front-end "library" the menu Flash calls back into: video/input/profile options,
/// precache handshakes, shell-state changes. These are UI-driver callbacks; the fixed-function shell
/// does not yet apply the option changes, and every observed call site discards the return, so the
/// whole surface is a faithful no-op.
///
/// The one exception is `FirstRun`, whose return the shell reads: `if FirstRun() == 1 then` (the
/// first-boot options prompt). Faithful default is a non-first-run session → `0`, so normal boot
/// proceeds.
///
/// The game reaches this surface exclusively through the `LTILibName` alias (`LTILibName.FirstRun()`,
/// `LTILibName.ChangeShellState(..)`, …) — never a bare `Lti.*`. The table installs as the `Lti`
/// global and is also bound to the `LTILibName` global below so those shell lookups resolve.
pub fn install(lua: &Lua, host: &SharedHost) -> LuaResult<Installed> {
    let mut b = NsBuilder::new(lua)?;
    // The options-menu / shell-state navigation surface (video/input/joystick/profile/precache) →
    // recorded LTI commands; nothing reads them.
    super::record_all(&mut b, lua, host, "Lti", &[
        ("LTIMovieStart", super::NO_OP_BODY),
        ("LTIMovieStop", 0x005C05A0),
        ("LTIMoviePause", 0x005C0600),
        ("LTIMovieResume", 0x005C0660),
        ("LTIProfileEnter", 0x005C3780),
        ("LTIProfileExit", 0x005C37A0),
        ("LTIPrecacheDone", 0x005C37C0),
        ("LTIPrecacheSmokeDone", 0x005C37D0),
        ("LTIChoseOnline", 0x005C5800),
        ("LTIGetDateFormat", 0x005C5840),
        ("LTICamera", 0x005C58B0),
        ("LTIupdateSupportQuickSlot", super::NO_OP_BODY),
    ])?;
    // `FUN_005C36D0`: hands the shell's movie the press-start line.
    let h = host.clone();
    b.real("LTIGetStartButton", lua.create_function(move |_, _: mercs2_luac::rt::MultiValue| {
        if let Some(tree) = h.borrow_mut().hud() {
            tree.request_flash(
                mercs2_ui::SHELL_MOVIE,
                mercs2_ui::FlashRequest::Invoke {
                    name: "LTIPressStart".into(),
                    args: vec![mercs2_ui::FlashArg::Text("[0x5085D0F3:[0x72a00bd4]]".into())],
                },
            );
        }
        Ok(())
    })?)?;
    // The video and control pages (`FUN_005C0A20`..`FUN_005C36B0`): the host's options answer them.
    for name in [
        "LTIVideoEnter",
        "LTIVideoSwitchMode",
        "LTIVideoNextRes",
        "LTIVideoPrevRes",
        "LTIVideoNextRefresh",
        "LTIVideoPrevRefresh",
        "LTIVideoSetGamma",
        "LTIVideoGetViewDistance",
        "LTIVideoApplyChanges",
        "LTIVideoDefault",
        "LTIVideoCancel",
        "LTIVideoAdvanceEnter",
        "LTIVideoSwitchOpt1",
        "LTIVideoAdvanceDefault",
        "LTIInputGeneralEnter",
        "LTIInputGeneralOptions",
        "LTIInputGeneralInvertMouse",
        "LTIInputGeneralMouseSense",
        "LTIInputGeneralJoySense",
        "LTIInputGeneralRumble",
        "LTIInputKMEnter",
        "LTIInputKMChangeInput",
        "LTIInputKMApplyChanges",
        "LTIInputKMDefault",
        "LTIOverBoundResponse",
        "LTIInputKMCancelInput",
        "LTIInputKMExit",
        "LTIInputJoystickEnter",
        "LTIInputJoystickChangePrimary",
        "LTIInputJoystickChangeInput",
        "LTIInputJoystickCancel",
        "LTIInputJoystickApplyChanges",
        "LTIInputJoystickDefault",
        "LTIInputJoystickExit",
        "LTIInputJoystickReEnter",
        "LTIJoystickOverBoundResponse",
    ] {
        let h = host.clone();
        b.real(name, lua.create_function(move |_, args: mercs2_luac::rt::MultiValue| {
            let arg = args.iter().next().map(super::stringify_arg);
            h.borrow_mut().options_call(name, arg).map_err(mercs2_luac::rt::Error::RuntimeError)
        })?)?;
    }
    // `FUN_005C37E0`: one string, a control word or `key=value`, for the option pages.
    let h = host.clone();
    b.real("LTIPauseItemChanged", lua.create_function(move |_, item: String| {
        h.borrow_mut().options_item_changed(&item).map_err(mercs2_luac::rt::Error::RuntimeError)
    })?)?;
    // `FUN_005C3740`: the reader `0x59D730` takes a boolean or nil (`toboolean`) into `[0x1175F2F]`; any
    // other argument is left on the stack, nothing is written, and the binding returns it.
    let h = host.clone();
    b.real("ChangeShellState", lua.create_function(move |_, args: mercs2_luac::rt::MultiValue| {
        use mercs2_luac::rt::Value;
        let first = args.into_iter().next().unwrap_or(Value::Nil);
        match first {
            Value::Nil | Value::Boolean(_) => {
                h.borrow_mut().lti_change_shell_state(matches!(first, Value::Boolean(true)));
                Ok(mercs2_luac::rt::MultiValue::new())
            }
            other => Ok(mercs2_luac::rt::MultiValue::from_vec(vec![other])),
        }
    })?)?;
    // Shell first-boot gate: `if FirstRun() == 1` — report a normal (non-first) session.
    b.real(
        "FirstRun",
        lua.create_function(|_, _: mercs2_luac::rt::MultiValue| Ok(0i64))?,
    )?;

    let installed = b.install_global(GLOBAL)?;

    // The shell Flash callbacks address this surface as `LTILibName.*`; bind that alias to the table.
    if let Ok(lti) = lua.globals().get::<mercs2_luac::rt::Table>(GLOBAL) {
        let _ = lua.globals().set("LTILibName", lti);
    }

    Ok(installed)
}
