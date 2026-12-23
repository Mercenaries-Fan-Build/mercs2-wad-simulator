//! `Sys` engine binding namespace — luaL_Reg table VA 0x00b98a78, 64 cfuncs.
//!
//! `REQUIRED` is the full cfunc surface this namespace must eventually back with
//! real bodies (source: the live Surface-B trace `mods/lua_trace_asi/reference/binding_map.json`;
//! `corpus_calls` = call sites observed in `docs/mercs2-luacd`). The exe is the oracle — do not trim
//! this list; a name leaves the "stubs remaining" tally only when [`install`] gives it a real body.
//!
//! To back this namespace: add real bindings inside [`install`] via `b.real(..)` (or
//! `b.stub(..)` for a deliberate faithful no-op), then `b.install_global("Sys")`. Nothing else in
//! the crate changes — the coverage harness (see `super`) picks up the delta automatically.

use mercs2_luac::rt::{IntoLua, Lua, MultiValue, Result as LuaResult, Table, Value};

use super::{Installed, NsBuilder, Required};
use crate::{Guid, SharedHost};

/// A stamp's tick word into its table. The VM's number is an f32, which keeps 24 bits: slot 1 holds the word as the stamp's
/// readers of [`super::TimeStamp`] see it, and slots 3 and 4 hold its two 16-bit halves, which are exact.
fn set_stamp_ticks(t: &Table, ticks: u32) -> LuaResult<()> {
    t.raw_set(1, f64::from(ticks))?;
    t.raw_set(3, f64::from(ticks >> 16))?;
    t.raw_set(4, f64::from(ticks & 0xFFFF))
}

/// The stamp's tick word as `0x5E5830` reads it from the 8-byte userdata: exact from the halves, else `approx`.
fn stamp_ticks(t: &Table, approx: u32) -> u32 {
    match (t.raw_get::<Option<f64>>(3), t.raw_get::<Option<f64>>(4)) {
        (Ok(Some(hi)), Ok(Some(lo))) => ((hi as u32) << 16) | lo as u32,
        _ => approx,
    }
}

/// The integer the exe's number readers (`0x59F820`) keep: `cvttss2si`, which truncates and gives `0x80000000` for a NaN, an
/// infinity and any value outside `i32`.
fn cvttss2si(f: f32) -> i32 {
    if f.is_nan() || !(-2_147_483_648.0..2_147_483_648.0).contains(&f) {
        i32::MIN
    } else {
        f as i32
    }
}

/// `0x5E4FF0` / `0x5E5050`: a name buffer's text as a Lua string, or nil when the buffer's first byte is 0 (the text read as a C
/// string, so a name that starts with a NUL byte is empty too).
fn name_or_nil(lua: &Lua, name: &str) -> LuaResult<Value> {
    let text = name.split('\0').next().unwrap_or("");
    if text.is_empty() {
        Ok(Value::Nil)
    } else {
        Ok(Value::String(lua.create_string(text)?))
    }
}

/// `0x5E4910`: the 32-bit word the exe builds from a handle's text. Base 10, or base 16 when the second byte is `x` or `X` (the text then
/// starts 2 bytes later); the bytes are summed from the last to the first, a digit or a letter `a`..`f` / `A`..`F` giving its value and any
/// other byte repeating the value of the byte after it (the first byte seen starts at 0); the sum wraps in 32 bits. The text ends at its
/// first NUL byte.
fn string_to_guid_word(text: &[u8]) -> u32 {
    let text = text.split(|&b| b == 0).next().unwrap_or(&[]);
    let (base, digits) = match text.get(1) {
        Some(b'x' | b'X') => (16i32, &text[2..]),
        _ => (10i32, text),
    };
    let (mut sum, mut place, mut value) = (0i32, 1i32, 0i32);
    for &c in digits.iter().rev() {
        value = match c {
            b'0'..=b'9' => i32::from(c) - 0x30,
            b'a'..=b'f' => i32::from(c) - 0x57,
            b'A'..=b'F' => i32::from(c) - 0x37,
            _ => value,
        };
        sum = sum.wrapping_add(value.wrapping_mul(place));
        place = place.wrapping_mul(base);
    }
    sum as u32
}

/// `0x5E5780` / `0x5E57B0`: a stamp of `ticks` on the main or real counter.
fn new_stamp(lua: &Lua, ticks: u32, real: bool) -> LuaResult<Table> {
    let t = super::TimeStamp { ticks, real }.into_table(lua)?;
    set_stamp_ticks(&t, ticks)?;
    Ok(t)
}

/// Stable coverage key (unique per luaL_Reg table; two tables may share a Lua global).
pub const NAMESPACE: &str = "Sys";
/// The Lua global table this namespace installs as.
pub const GLOBAL: &str = "Sys";
/// luaL_Reg table VA in the unpacked SecuROM image (`mercs2_unpacked.exe`, base 0x00400000).
pub const TABLE_VA: u32 = 0x00b98a78;

pub const REQUIRED: &[Required] = &[
    Required { name: "WriteToConsole", corpus_calls: 0 },
    Required { name: "ToStringL", corpus_calls: 0 },
    Required { name: "MemUsage", corpus_calls: 0 },
    Required { name: "StringToGuid", corpus_calls: 2 },
    Required { name: "GuidToString", corpus_calls: 25 },
    Required { name: "RequestGameState", corpus_calls: 48 },
    Required { name: "IsLoadingOrStreaming", corpus_calls: 1 },
    Required { name: "SetNumberOfViewports", corpus_calls: 2 },
    Required { name: "SetTimeScale", corpus_calls: 2 },
    Required { name: "LTIGetPrecacheBypass", corpus_calls: 1 },
    Required { name: "GetLevelName", corpus_calls: 11 },
    Required { name: "SetLevelName", corpus_calls: 1 },
    Required { name: "GetMasterScriptName", corpus_calls: 8 },
    Required { name: "SetMasterScriptName", corpus_calls: 1 },
    Required { name: "GetCharacterTemplate", corpus_calls: 2 },
    Required { name: "RequiredAsset", corpus_calls: 2 },
    Required { name: "SetAssetRequestMax", corpus_calls: 2 },
    Required { name: "GetAssetRequestMax", corpus_calls: 2 },
    Required { name: "Callback", corpus_calls: 0 },
    Required { name: "FinishedShell", corpus_calls: 1 },
    Required { name: "AutoLoad", corpus_calls: 4 },
    Required { name: "GetSkipMission", corpus_calls: 2 },
    Required { name: "GetINIBriefing", corpus_calls: 6 },
    Required { name: "SetSkipMission", corpus_calls: 10 },
    Required { name: "SetINIBriefing", corpus_calls: 4 },
    Required { name: "GetINILoadLastSave", corpus_calls: 0 },
    Required { name: "NoHud", corpus_calls: 2 },
    Required { name: "IsDemoMode", corpus_calls: 3 },
    Required { name: "DisableAssetPreload", corpus_calls: 0 },
    Required { name: "FlushAssets", corpus_calls: 0 },
    Required { name: "Clock", corpus_calls: 0 },
    Required { name: "Date", corpus_calls: 0 },
    Required { name: "Time", corpus_calls: 0 },
    Required { name: "DiffTime", corpus_calls: 0 },
    Required { name: "MainTime", corpus_calls: 1 },
    Required { name: "RealTime", corpus_calls: 0 },
    Required { name: "MainTimeStamp", corpus_calls: 6 },
    Required { name: "RealTimeStamp", corpus_calls: 1 },
    Required { name: "TimeStampMark", corpus_calls: 6 },
    Required { name: "TimeStampGetElapsed", corpus_calls: 7 },
    Required { name: "PlayIntroMovies", corpus_calls: 2 },
    Required { name: "StartWithResources", corpus_calls: 1 },
    Required { name: "SubtitlesEnabled", corpus_calls: 4 },
    Required { name: "RumbleEnabled", corpus_calls: 2 },
    Required { name: "TutorialsEnabled", corpus_calls: 8 },
    Required { name: "SetTutorialsEnabled", corpus_calls: 1 },
    Required { name: "YAxisInverted", corpus_calls: 2 },
    Required { name: "SetLuaSaveVersion", corpus_calls: 2 },
    Required { name: "AddStringDb", corpus_calls: 3 },
    Required { name: "ClearStringDb", corpus_calls: 1 },
    Required { name: "StartSingleplayer", corpus_calls: 2 },
    Required { name: "RequestAutosave", corpus_calls: 1 },
    Required { name: "IsFinalConfig", corpus_calls: 2 },
    Required { name: "IsConfirmOnCircle", corpus_calls: 7 },
    Required { name: "GetPlatform", corpus_calls: 6 },
    Required { name: "GetLanguage", corpus_calls: 2 },
    Required { name: "IsGermanSKU", corpus_calls: 3 },
    Required { name: "HaveActiveProfile", corpus_calls: 1 },
    Required { name: "IsAutosaveEnabled", corpus_calls: 0 },
    Required { name: "SetAutosaveEnabled", corpus_calls: 0 },
    Required { name: "ForceNextAutosave", corpus_calls: 1 },
    Required { name: "GetVersion", corpus_calls: 2 },
    Required { name: "GetShellCode", corpus_calls: 2 },
    Required { name: "GetForceNewGame", corpus_calls: 1 },
];

/// Boot slice: the level/master-script queries the bring-up path needs. `GetMasterScriptName`
/// currently returns the level name (same as `GetLevelName`) as a stand-in. The other ~61
/// `Sys.*` cfuncs (console, asset/layer load, guid marshalling, save-version) are not yet backed.
pub fn install(lua: &Lua, host: &SharedHost) -> LuaResult<Installed> {
    let mut b = NsBuilder::new(lua)?;

    // `0x5E4FF0` / `0x5E5050`: the level-name / master-script-name buffer's text, or nil when its first byte is 0.
    let h = host.clone();
    b.real(
        "GetLevelName",
        lua.create_function(move |lua, ()| name_or_nil(lua, &h.borrow().get_level_name()))?,
    )?;
    let h = host.clone();
    b.real(
        "GetMasterScriptName",
        lua.create_function(move |lua, ()| name_or_nil(lua, &h.borrow().sys_master_script_name()))?,
    )?;
    let h = host.clone();
    b.real(
        "StartWithResources",
        lua.create_function(move |_, ()| Ok(h.borrow().start_with_resources()))?,
    )?;

    // --- world-load handshake (the markers loadprobe scores) ---
    let h = host.clone();
    b.real(
        "RequestGameState",
        lua.create_function(move |_, state: String| {
            h.borrow_mut().sys_request_game_state(&state);
            Ok(())
        })?,
    )?;
    let h = host.clone();
    b.real(
        "RequestAutosave",
        // RequestAutosave(inMission, lastMission, missionTime, pct) — args recorded, ignored here.
        lua.create_function(move |_, _: mercs2_luac::rt::MultiValue| {
            h.borrow_mut().sys_request_autosave();
            Ok(())
        })?,
    )?;
    let h = host.clone();
    b.real(
        "IsLoadingOrStreaming",
        lua.create_function(move |_, ()| Ok(h.borrow().sys_is_loading_or_streaming()))?,
    )?;
    // `0x5E4A40`: a light userdata argument (`0x59FF50`) answers `sprintf("0x%08X", word)`; any other argument, or none, answers one nil.
    let h = host.clone();
    b.real(
        "GuidToString",
        lua.create_function(move |lua, args: MultiValue| match args.into_iter().next() {
            Some(handle @ Value::LightUserData(_)) => {
                let text = h.borrow().sys_guid_to_string(Guid::from_value(&handle).raw());
                Ok(Value::String(lua.create_string(text)?))
            }
            _ => Ok(Value::Nil),
        })?,
    )?;

    // `Sys.StringToGuid("0x000f9a64")` (`0x5E4910`): the text (a string, or a number as its text) read as a handle word
    // ([`string_to_guid_word`]) and answered as a **light userdata** (wifpmcgarage.lua:243 assigns it to `uVehicle`,
    // wiftutorialgatehonk.lua:10 to `uGateGuid`, and oilrig.lua:38 feeds the result straight into `Camera.Shake`'s camera-handle slot:
    // the results go into handle slots and are compared against handles minted elsewhere). A word of 0, an argument that is no text
    // and no argument answer nil.
    b.real(
        "StringToGuid",
        lua.create_function(|lua, args: MultiValue| {
            let Some(first) = args.into_iter().next() else { return Ok(Value::Nil) };
            let Some(text) = lua.coerce_string(first)? else { return Ok(Value::Nil) };
            Guid(u64::from(string_to_guid_word(&text.as_bytes()))).into_lua(lua)
        })?,
    )?;

    // --- Time / timestamp surface: the frame step's tick counters (`super::ScriptClock`), never the
    // wall clock. A stamp is a counter's ticks and the counter (`0x5E5780`, `0x5E57B0`; `super::TimeStamp`);
    // `TimeStampMark` sets it to the counter again in place (`0x5E57E0`), `TimeStampGetElapsed` reads
    // `(counter - ticks) · [0xF800AC]` in f32 (`0x5E5830`), so each frame's dropped fraction of a tick
    // is dropped here too.
    let clock = super::script_clock(lua);
    let seconds = |ticks: i32| f64::from(ticks as f32 * super::SECONDS_PER_TICK);
    let c = clock.clone();
    b.real("MainTime", lua.create_function(move |_, ()| Ok(c.now()))?)?;
    let c = clock.clone();
    // `0x5E5740`: `[0xDCBAE8]` less its base `[0xDCBAF4]` (0 from the static initializer, `0xA78225`).
    b.real("RealTime", lua.create_function(move |_, ()| Ok(seconds(c.real_ticks() as i32)))?)?;
    let c = clock.clone();
    b.real("MainTimeStamp", lua.create_function(move |lua, ()| new_stamp(lua, c.main_ticks(), false))?)?;
    let c = clock.clone();
    b.real("RealTimeStamp", lua.create_function(move |lua, ()| new_stamp(lua, c.real_ticks(), true))?)?;
    let c = clock.clone();
    let counter = move |real: bool| if real { c.real_ticks() } else { c.main_ticks() };
    let mark = counter.clone();
    b.real(
        "TimeStampMark",
        lua.create_function(move |_, ts: Value| {
            if let Some((t, s)) = super::TimeStamp::of(&ts) {
                set_stamp_ticks(&t, mark(s.real))?;
            }
            Ok(())
        })?,
    )?;
    let c = clock.clone();
    b.real("Clock", lua.create_function(move |_, ()| Ok(c.now()))?)?;
    // Nil in, nil out, deliberately: the shipped binding tolerates a nil stamp, and the
    // shipped Lua proves it. `MrxPlayState.GetTotalTimeElapsed` (`mrxplaystate.lua:100-107`) does
    //
    //     local nThisSession = Sys.TimeStampGetElapsed(_uSessionStartTimestamp)
    //     if type(nPriorSessions) == "number" and type(nThisSession) == "number" then ...
    //     else return Sys.MainTime() end
    //
    // — a type test on the RESULT plus a fallback, which is only reachable if this function can
    // return a non-number. It is reached on every real boot: `xQ!L._StartPlayerVisibleGameplay`
    // calls `WifMissionFlow.LoadSingleton` at `:861`, whose `UnlockMission` → `_fPreContractSave`
    // → `GenerateSaveData` chain reads `GetTotalTimeElapsed` while `_uSessionStartTimestamp` is
    // still nil — `StartSessionTimer()` is eight lines later, at `:869`. Declaring `ts: f64` made
    // that a hard `error converting Lua nil to f64` and stranded the resume boot mid-transition.
    // A value that is not a stamp answers nothing (`0x5E5830` returns 0 values), which Lua reads as nil.
    b.real(
        "TimeStampGetElapsed",
        lua.create_function(move |_, ts: Value| {
            let Some((t, s)) = super::TimeStamp::of(&ts) else { return Ok(MultiValue::new()) };
            let ticks = stamp_ticks(&t, s.ticks);
            Ok(MultiValue::from_vec(vec![Value::Number(seconds(counter(s.real).wrapping_sub(ticks) as i32) as f32)]))
        })?,
    )?;
    b.real("DiffTime", lua.create_function(|_, (a, b): (f64, f64)| Ok(a - b))?)?;
    // `Time`/`Date` are whole seconds of the same game clock, not seconds since the Unix epoch: no
    // shipped script calls either (no `Sys.Time`/`Sys.Date` in the corpus), and a wall-clock read here
    // would make two identical runs differ. See DEFERRED.md.
    let c = clock.clone();
    b.real("Time", lua.create_function(move |_, ()| Ok(c.now().floor() as i64))?)?;
    let c = clock.clone();
    b.real("Date", lua.create_function(move |_, ()| Ok(format!("{}", c.now().floor() as i64)))?)?;

    // --- Config / platform / profile getters the game branches on → faithful retail-PC defaults. ---
    // (No host method for these yet; each returns the value the retail PC build reports.)
    b.real("SubtitlesEnabled", lua.create_function(|_, ()| Ok(true))?)?;
    b.real("RumbleEnabled", lua.create_function(|_, ()| Ok(true))?)?;
    let h = host.clone();
    b.real("TutorialsEnabled", lua.create_function(move |_, ()| Ok(h.borrow().sys_tutorials_enabled()))?)?;
    b.real("YAxisInverted", lua.create_function(|_, ()| Ok(false))?)?;
    b.real("IsDemoMode", lua.create_function(|_, ()| Ok(false))?)?;
    b.real("NoHud", lua.create_function(|_, ()| Ok(false))?)?;
    b.real("IsFinalConfig", lua.create_function(|_, ()| Ok(true))?)?;
    b.real("IsConfirmOnCircle", lua.create_function(|_, ()| Ok(false))?)?;
    b.real("IsGermanSKU", lua.create_function(|_, ()| Ok(false))?)?;
    b.real("GetForceNewGame", lua.create_function(|_, ()| Ok(false))?)?;
    b.real("GetLanguage", lua.create_function(|_, ()| Ok("English".to_string()))?)?;
    b.real("GetPlatform", lua.create_function(|_, ()| Ok(0i64))?)?;
    b.real("MemUsage", lua.create_function(|_, ()| Ok(0i64))?)?;
    b.real("HaveActiveProfile", lua.create_function(|_, ()| Ok(true))?)?;
    b.real("IsAutosaveEnabled", lua.create_function(|_, ()| Ok(true))?)?;
    // `FUN_005E4F70` pushes a number, 1 or 0, and `ShellBootstrap.StartPrecache` compares it with `0`.
    // 1 skips the shader precache screen, which warms retail's D3D cache and has nothing to warm here.
    b.real("LTIGetPrecacheBypass", lua.create_function(|_, ()| Ok(1.0f32))?)?;
    // `FUN_005E5F80` answers the byte `[0xCFE3A9]`, the startup config's `PlayIntroMovies`.
    let h = host.clone();
    b.real("PlayIntroMovies", lua.create_function(move |_, ()| Ok(h.borrow().play_intro_movies()))?)?;
    let h = host.clone();
    b.real("GetAssetRequestMax", lua.create_function(move |_, ()| Ok(h.borrow().sys_asset_request_max() as f32))?)?;
    // Shell / flow getters — nothing to auto-load or skip. `FinishedShell` is the host's flag.
    let h = host.clone();
    b.real("FinishedShell", lua.create_function(move |_, ()| Ok(h.borrow().finished_shell()))?)?;
    b.real("AutoLoad", lua.create_function(|_, ()| Ok(false))?)?;
    b.real("GetINIBriefing", lua.create_function(|_, ()| Ok(false))?)?;
    b.real("GetINILoadLastSave", lua.create_function(|_, ()| Ok(false))?)?;
    // `Sys.GetSkipMission` (`0x5E54F0`) pushes `[0x1175B38]`; `Sys.SetSkipMission(s)` (`0x5E5510`) copies `s` there,
    // sets `[0xD002B9]` to whether it is empty, and pushes nil.
    let h = host.clone();
    b.real("GetSkipMission", lua.create_function(move |_, _: MultiValue| Ok(h.borrow().sys_skip_mission()))?)?;
    let h = host.clone();
    b.real("SetSkipMission", lua.create_function(move |_, name: String| {
        h.borrow_mut().sys_set_skip_mission(&name);
        Ok(Value::Nil)
    })?)?;
    b.real("GetCharacterTemplate", lua.create_function(|_, _: MultiValue| Ok(Value::Nil))?)?;
    b.real("GetShellCode", lua.create_function(|_, ()| Ok(String::new()))?)?;
    // Sys.GetVersion() → (sCode, sData) — two strings (mrxguishell.lua:527).
    b.real("GetVersion", lua.create_function(|_, ()| Ok((String::new(), String::new())))?)?;
    // `Sys.ToStringL(v)` — the engine's own `tostring`, and it **must actually stringify**.
    //
    // ⚠ This was a stub returning `""`, which was harmless until the recovered bootstrap glue
    // (`crate::BOOTSTRAP_GLUE`) started running `tostring = Sys.ToStringL`. That replaces Lua's global
    // `tostring` with this function, so *every* `tostring(x)` in the game returned an empty string.
    // Mostly that shows up as gutted log lines ("MrxState.Enter: state STATE_WAITFORGAME (refcount=)"),
    // but it is not merely cosmetic: `wiftutorialvehicledisguise.lua:37,41` **branches** on
    // `tostring(bState) == "true"`, so the disguise tutorial silently took the wrong arm.
    //
    // Delegating to Lua's own `tostring` is the honest implementation, and the glue's own first
    // statement — `_tostring = tostring` — is the evidence: it preserves the original precisely because
    // `Sys.ToStringL` is meant to *be* a tostring, not to replace it with nothing.
    // Resolve at CALL time, not install time: the glue runs after `install_all`, so `_tostring` does
    // not exist yet while this closure is being built.
    //
    // Order of preference matters and is not interchangeable. `_tostring` is the pristine Lua
    // `tostring` the glue stashed; prefer it. Only if the glue has *not* run is the global `tostring`
    // still Lua's own and safe to call — after the glue it IS this function, so reaching for it first
    // would recurse until the C stack overflows.
    b.real(
        "ToStringL",
        lua.create_function(|lua, v: Value| {
            let g = lua.globals();
            let f: mercs2_luac::rt::Function = match g.get::<Option<mercs2_luac::rt::Function>>("_tostring")? {
                Some(f) => f,
                None => g.get("tostring")?,
            };
            f.call::<String>(v)
        })?,
    )?;

    // --- Setters / actions / dev sinks the retail engine consumes but the game does not read back. ---
    // --- Config setters → the host settings store (Set* ↔ Get* real roundtrips). ---
    let h = host.clone();
    b.real("WriteToConsole", lua.create_function(move |_, msg: String| {
        h.borrow_mut().sys_write_to_console(&msg);
        Ok(())
    })?)?;
    // `0x5E4E70`: argument 1 is a float (`0x59F780`); a bad read answers one nil and changes nothing. The clamp to 0..1 and the
    // 1e-4 and 5 ms floors are the host's (`sys_set_time_scale`); the answer is `true`. The exe also sets the slow-motion bit
    // (value 4) of `[[0x1175CDC]+0x40]` when 0.9999 (`0xBEAA74`) is above the scale (`0x5E4F11..0x5E4F31`); nothing keeps it.
    let h = host.clone();
    let said = std::cell::Cell::new(false);
    b.real("SetTimeScale", lua.create_function(move |lua, args: MultiValue| {
        let Some([scale]) = super::number_args::<1>(lua, &args) else { return Ok(super::nil_unless(false)) };
        if !said.replace(true) {
            println!("[unported] 0x005E4F11 Sys.SetTimeScale: bit 2 of [[0x1175CDC]+0x40] (0.9999 > scale, the constant at 0xBEAA74) is not kept");
        }
        h.borrow_mut().sys_set_time_scale(scale);
        Ok(MultiValue::from_vec(vec![Value::Boolean(true)]))
    })?)?;
    // `0x5E50B0`: argument 1 (a string, or a number as its text) is copied over the level-name buffer by `0x59F8C0`, whose answer is
    // not used; any other argument leaves the buffer. The answer is `true` when the buffer then holds a name, else one nil.
    let h = host.clone();
    b.real("SetLevelName", lua.create_function(move |lua, args: MultiValue| {
        if let Some(text) = args.into_iter().next().map(|v| lua.coerce_string(v)).transpose()?.flatten() {
            h.borrow_mut().sys_set_level_name(&text.to_string_lossy());
        }
        let named = !h.borrow().get_level_name().split('\0').next().unwrap_or("").is_empty();
        Ok(if named { MultiValue::from_vec(vec![Value::Boolean(true)]) } else { super::nil_unless(false) })
    })?)?;
    let h = host.clone();
    b.real("SetMasterScriptName", lua.create_function(move |_, n: String| { h.borrow_mut().sys_set_master_script_name(&n); Ok(()) })?)?;
    // `0x5E6070`: argument 1 is a boolean or nil (`0x59F6D0`: nil reads as false); any other value, or none, answers one nil and
    // changes nothing. A good read hands `0x634A30` the hash of `gameTutorials` (`0xBB7514`) and "true" or "false", and answers
    // nothing. Its key switch has no case for that hash: it only calls `0x6366C0` (`0x634E8B`) and stores no tutorials flag.
    let h = host.clone();
    let said = std::cell::Cell::new(false);
    b.real("SetTutorialsEnabled", lua.create_function(move |_, args: MultiValue| {
        let on = match args.into_iter().next() {
            Some(Value::Boolean(on)) => on,
            Some(Value::Nil) => false,
            _ => return Ok(super::nil_unless(false)),
        };
        if !said.replace(true) {
            println!("[unported] 0x006366C0 Sys.SetTutorialsEnabled: 0x634A30 has no gameTutorials case and only calls 0x6366C0, which is not called; the host stores a flag the exe does not");
        }
        h.borrow_mut().sys_set_tutorials_enabled(on);
        Ok(super::nil_unless(true))
    })?)?;
    let h = host.clone();
    b.real("SetAutosaveEnabled", lua.create_function(move |_, on: bool| { h.borrow_mut().sys_set_autosave_enabled(on); Ok(()) })?)?;
    // `0x5E6120`: argument 1 is an integer (`0x59F820`: a number or numeric string, truncated); a bad read answers one nil and
    // stores nothing; a good one stores the word and answers nothing.
    let h = host.clone();
    b.real("SetLuaSaveVersion", lua.create_function(move |lua, args: MultiValue| {
        let Some([v]) = super::number_args::<1>(lua, &args) else { return Ok(super::nil_unless(false)) };
        h.borrow_mut().sys_set_lua_save_version(i64::from(cvttss2si(v)));
        Ok(super::nil_unless(true))
    })?)?;
    // `0x5E4DA0`: an integer in 1..=4 is stored (`[0xD289F8]`, then `0x85A740`) and answers `true`; any other value or a bad
    // read answers one nil.
    let h = host.clone();
    b.real("SetNumberOfViewports", lua.create_function(move |lua, args: MultiValue| {
        let Some([n]) = super::number_args::<1>(lua, &args) else { return Ok(super::nil_unless(false)) };
        let n = cvttss2si(n);
        if !(1..=4).contains(&n) {
            return Ok(super::nil_unless(false));
        }
        h.borrow_mut().sys_set_viewports(i64::from(n));
        Ok(MultiValue::from_vec(vec![Value::Boolean(true)]))
    })?)?;
    // `0x5E5310`: an integer argument (`0x59F820`) goes to the save manager's table resize `0x5A22E0`, whose answer is pushed as
    // a boolean; a bad read answers one nil.
    let h = host.clone();
    b.real("SetAssetRequestMax", lua.create_function(move |lua, args: MultiValue| {
        let Some([n]) = super::number_args::<1>(lua, &args) else { return Ok(super::nil_unless(false)) };
        let resized = h.borrow_mut().sys_set_asset_request_max(i64::from(cvttss2si(n)));
        Ok(MultiValue::from_vec(vec![Value::Boolean(resized)]))
    })?)?;
    let h = host.clone();
    // `FUN_005E4C50`: arguments 1 and 2 must each be a string or a number (`FUN_0059FA40`); otherwise it
    // returns nil and starts nothing. The level and master script it starts are the ones
    // `SetLevelName` / `SetMasterScriptName` stored (`FUN_006B3560(&DAT_01175AB8, &DAT_01175B78, 2, 1)`).
    b.real("StartSingleplayer", lua.create_function(move |_, args: MultiValue| {
        let args: Vec<Value> = args.into_iter().collect();
        let is_name = |i: usize| matches!(args.get(i), Some(Value::String(_) | Value::Number(_)));
        if !is_name(0) || !is_name(1) {
            return Ok(Value::Nil);
        }
        h.borrow_mut().sys_start_singleplayer();
        Ok(Value::Boolean(true))
    })?)?;

    // `Sys.RequiredAsset(sName, sType, iPriority, b)` (`0x5E51F0` → `0x4C28F0`): the request joins
    // the game state's list ([`crate::EngineHost::required_asset`]), whose processor serves it by
    // priority level; it answers true. A `"layer"` is also a layer load request: this is how the
    // level's `<LevelName>_base` layer goes live at level start (`levelbootstrap.lua:15`). It is not
    // loaded dynamically — no RuntimeLayerId rows, and the teardown can remove it only while
    // `Pg.UnloadingStaticLayers` is set (`xQ!L.lua:618-620`).
    let h = host.clone();
    b.real("RequiredAsset", lua.create_function(move |_, (name, kind, priority): (String, String, i64)| {
        if kind == "layer" {
            h.borrow_mut().layer_request("Load", &name, false);
        }
        h.borrow_mut().required_asset(&name, &kind, priority).map_err(mercs2_luac::rt::Error::RuntimeError)?;
        Ok(true)
    })?)?;

    // --- UNBACKED residue (burn-down): asset-preload/streaming controls + string-DB + intro movies +
    // mission-skip need the asset/streaming + localization subsystems. Honest no-ops. ---
    super::record_all(&mut b, lua, host, "Sys", &[
        ("Callback", 0x005E5400), ("SetINIBriefing", 0x005E55D0), ("DisableAssetPreload", 0x005E56A0),
        ("FlushAssets", 0x005E56D0), ("AddStringDb", 0x005E6180), ("ClearStringDb", 0x005E61E0), ("ForceNextAutosave", 0x005E6670),
    ])?;

    b.install_global(GLOBAL)
}
