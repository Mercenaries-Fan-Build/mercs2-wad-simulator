//! `VO` engine binding namespace — luaL_Reg table VA 0x00b988b0, 11 cfuncs.
//!
//! `REQUIRED` is the full cfunc surface this namespace must eventually back with
//! real bodies (source: the live Surface-B trace `mods/lua_trace_asi/reference/binding_map.json`;
//! `corpus_calls` = call sites observed in `docs/mercs2-luacd`). The exe is the oracle — do not trim
//! this list; a name leaves the "stubs remaining" tally only when [`install`] gives it a real body.
//!
//! To back this namespace: add real bindings inside [`install`] via `b.real(..)` (or
//! `b.stub(..)` for a deliberate faithful no-op), then `b.install_global("VO")`. Nothing else in
//! the crate changes — the coverage harness (see `super`) picks up the delta automatically.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use mercs2_luac::rt::{Function, Lua, MultiValue, Result as LuaResult, Value};

use crate::attribution::call_handler;
use crate::{Guid, SharedHost};
use super::{Installed, NsBuilder, Required};

/// The callbacks of the VO lines the scripts started, by line id: the function and the argument table
/// its `VO.Cue` call passed.
type VoCallbacks = Rc<RefCell<BTreeMap<u32, (Function, Vec<Value>)>>>;

/// Run the callbacks of every VO line the engine has ended since the last pump, as
/// `fCallback(unpack(tCallbackArgs), sVoState)` with `sVoState` `"complete"` or `"cancel"`.
pub fn pump_vo_callbacks(lua: &Lua, host: &SharedHost) -> LuaResult<()> {
    let Some(cbs) = lua.app_data_ref::<VoCallbacks>().map(|c| c.clone()) else { return Ok(()) };
    loop {
        // The host borrow ends before the callback runs: a callback may start the next line.
        let ended = host.borrow_mut().vo_take_ended();
        let Some((id, complete)) = ended else { break };
        fire(&cbs, lua, id, complete)?;
    }
    Ok(())
}

/// Call the callback of line `id` with its arguments and the state the dispatcher reports.
fn fire(cbs: &VoCallbacks, lua: &Lua, id: u32, complete: bool) -> LuaResult<()> {
    let entry = cbs.borrow_mut().remove(&id);
    let Some((f, mut args)) = entry else { return Ok(()) };
    let state = if complete { "complete" } else { "cancel" };
    args.push(Value::String(lua.create_string(state)?));
    call_handler(&f, MultiValue::from_vec(args), "VO.Callback");
    Ok(())
}

/// The priority argument as the `VO.Cue` shim reads it (`FUN_0059F820`): a number, truncated, or a
/// numeric string. Anything else leaves the shim's default, `VO.PRIORITY_SCRIPTED_FREEPLAY` (4).
fn priority_of(v: Option<Value>) -> i64 {
    let n = match v {
        Some(Value::Number(n)) => Some(f64::from(n)),
        Some(Value::String(s)) => s.to_string_lossy().trim().parse::<f64>().ok(),
        _ => None,
    };
    n.map(|n| n.trunc() as i64).unwrap_or(4)
}

/// The net-replication flag (`FUN_0059F6D0`): its truth value, `true` when the argument is absent.
fn net_of(v: Option<Value>) -> bool {
    match v {
        None => true,
        Some(Value::Nil) | Some(Value::Boolean(false)) => false,
        Some(_) => true,
    }
}

/// The arguments of `VO.Cue` / `VO.CueWithoutSubtitles`, in call order: `(speaker, cue, onEnd, args,
/// priority, net)`.
type CueArgs = (Option<Guid>, Option<String>, Option<Function>, Option<Value>, Option<Value>, Option<Value>);

/// `VO.Cue` / `VO.CueWithoutSubtitles`. `nil` when the speaker or the cue is missing, or the cue name
/// is empty (the shim's failure path returns nil, `0x005E9DE0`); otherwise the engine's verdict as a
/// boolean (`FUN_004B86E0`): `false` when the line is refused, `true` when it is accepted.
fn cue_line(lua: &Lua, host: &SharedHost, cbs: &VoCallbacks, subtitles: bool, args: CueArgs) -> LuaResult<Option<bool>> {
    let (speaker, cue, callback, ctx, priority, net) = args;
    let (Some(speaker), Some(cue)) = (speaker, cue) else { return Ok(None) };
    if cue.is_empty() {
        return Ok(None);
    }
    let start = host.borrow_mut().vo_cue(speaker.0, &cue, priority_of(priority), subtitles, net_of(net));
    let Some(start) = start else { return Ok(Some(false)) };
    if let Some(f) = callback {
        cbs.borrow_mut().insert(start.id, (f, super::unpack_ctx(ctx)));
    }
    // The line it pre-empted ends as cancelled, now.
    if let Some(prev) = start.displaced {
        fire(cbs, lua, prev, false)?;
    }
    Ok(Some(true))
}

/// Stable coverage key (unique per luaL_Reg table; two tables may share a Lua global).
pub const NAMESPACE: &str = "VO";
/// The Lua global table this namespace installs as.
pub const GLOBAL: &str = "VO";
/// luaL_Reg table VA in the unpacked SecuROM image (`mercs2_unpacked.exe`, base 0x00400000).
pub const TABLE_VA: u32 = 0x00b988b0;

pub const REQUIRED: &[Required] = &[
    Required { name: "Cue", corpus_calls: 7 },
    Required { name: "CueWithoutSubtitles", corpus_calls: 5 },
    Required { name: "Cancel", corpus_calls: 11 },
    Required { name: "CancelAll", corpus_calls: 6 },
    Required { name: "Pause", corpus_calls: 0 },
    Required { name: "PauseAll", corpus_calls: 0 },
    Required { name: "Unpause", corpus_calls: 0 },
    Required { name: "UnpauseAll", corpus_calls: 0 },
    Required { name: "SetCinematicMode", corpus_calls: 8 },
    Required { name: "AddSequence", corpus_calls: 1 },
    Required { name: "RemoveSequence", corpus_calls: 1 },
];

/// Voice-over playback. `Cue` / `CueWithoutSubtitles` start a line through the audio host
/// ([`crate::EngineHost::vo_cue`]) with the exe's argument reading: `(speaker, cue, [onEnd, args],
/// [priority], [net])`. A line's callback runs when it ends (`"complete"`) or is cancelled, pre-empted
/// or missing its sound data (`"cancel"`): cancels run inside the `VO.Cancel` call, ends in the frame's
/// callback pump ([`pump_vo_callbacks`]). Subtitles and network replication are recorded on the line,
/// not yet wired. The pause controls are faithful no-ops until the engine pauses a line's playback.
pub fn install(lua: &Lua, host: &SharedHost) -> LuaResult<Installed> {
    let mut b = NsBuilder::new(lua)?;
    let callbacks: VoCallbacks = Rc::new(RefCell::new(BTreeMap::new()));
    lua.set_app_data(callbacks.clone());

    for (verb, subtitles) in [("Cue", true), ("CueWithoutSubtitles", false)] {
        let h = host.clone();
        let cbs = callbacks.clone();
        b.real(verb, lua.create_function(move |lua, args: CueArgs| {
            cue_line(lua, &h, &cbs, subtitles, args)
        })?)?;
    }

    // `VO.Cancel(uSpeaker, [vCue])` — argument 2 is **not always a cue name**: `mrxfactionmanager.lua:957,1121`
    // pass `false`, `wifpmcinterior.lua:1775` omits it entirely, and only `gurpodium.lua:109` /
    // `mrxvosequence.lua:205` pass a cue. A non-string reads as "no cue": the speaker's line, whatever it is.
    let h = host.clone();
    let cbs = callbacks.clone();
    b.real("Cancel", lua.create_function(move |lua, (speaker, cue): (Option<Guid>, Option<Value>)| {
        let Some(speaker) = speaker else { return Ok(()) };
        let name = match cue {
            Some(Value::String(s)) => s.to_string_lossy(),
            _ => String::new(),
        };
        let cancelled = h.borrow_mut().vo_cancel(speaker.0, &name);
        if let Some(id) = cancelled {
            fire(&cbs, lua, id, false)?;
        }
        Ok(())
    })?)?;
    let h = host.clone();
    let cbs = callbacks.clone();
    b.real("CancelAll", lua.create_function(move |lua, _: MultiValue| {
        let cancelled = h.borrow_mut().vo_cancel_all();
        if let Some(id) = cancelled {
            fire(&cbs, lua, id, false)?;
        }
        Ok(())
    })?)?;
    let h = host.clone();
    b.real("Pause", lua.create_function(move |_, _: MultiValue| { h.borrow_mut().vo_set_paused(true); Ok(()) })?)?;
    let h = host.clone();
    b.real("PauseAll", lua.create_function(move |_, _: MultiValue| { h.borrow_mut().vo_set_paused(true); Ok(()) })?)?;
    let h = host.clone();
    b.real("Unpause", lua.create_function(move |_, _: MultiValue| { h.borrow_mut().vo_set_paused(false); Ok(()) })?)?;
    let h = host.clone();
    b.real("UnpauseAll", lua.create_function(move |_, _: MultiValue| { h.borrow_mut().vo_set_paused(false); Ok(()) })?)?;
    let h = host.clone();
    b.real("SetCinematicMode", lua.create_function(move |_, on: Option<bool>| { h.borrow_mut().vo_set_cinematic_mode(on.unwrap_or(true)); Ok(()) })?)?;

    // VO sequence playlists → recorded VO commands; no dialogue director reads them.
    super::record_all(&mut b, lua, host, "Vo", &[("AddSequence", 0x005EA3C0), ("RemoveSequence", 0x005EA470)])?;

    b.install_global(GLOBAL)
}
