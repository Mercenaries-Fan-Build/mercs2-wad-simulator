//! `Report` engine binding namespace — luaL_Reg table VA 0x00b98f64, 5 cfuncs.
//!
//! `REQUIRED` is the full cfunc surface this namespace must eventually back with
//! real bodies (source: the live Surface-B trace `mods/lua_trace_asi/reference/binding_map.json`;
//! `corpus_calls` = call sites observed in `docs/mercs2-luacd`). The exe is the oracle — do not trim
//! this list; a name leaves the "stubs remaining" tally only when [`install`] gives it a real body.
//!
//! To back this namespace: add real bindings inside [`install`] via `b.real(..)` (or
//! `b.stub(..)` for a deliberate faithful no-op), then `b.install_global("Report")`. Nothing else in
//! the crate changes — the coverage harness (see `super`) picks up the delta automatically.

use mercs2_luac::rt::{Lua, Result as LuaResult};

use crate::SharedHost;
use super::{Installed, NsBuilder, Required};

/// Stable coverage key (unique per luaL_Reg table; two tables may share a Lua global).
pub const NAMESPACE: &str = "Report";
/// The Lua global table this namespace installs as.
pub const GLOBAL: &str = "Report";
/// luaL_Reg table VA in the unpacked SecuROM image (`mercs2_unpacked.exe`, base 0x00400000).
pub const TABLE_VA: u32 = 0x00b98f64;

pub const REQUIRED: &[Required] = &[
    Required { name: "Init", corpus_calls: 2 },
    Required { name: "GetInfractions", corpus_calls: 1 },
    Required { name: "Completed", corpus_calls: 1 },
    Required { name: "Failed", corpus_calls: 1 },
    Required { name: "SetDelay", corpus_calls: 3 },
];

/// Faction-infraction telemetry/reporting surface. Faithful for a single-player boot: all no-op
/// stubs. The sole getter, `GetInfractions`, is consumed under an `if tInfractions then` guard in
/// `mrxfactionmanager.lua`, so a no-op (nil) return simply skips the optional mood-adjustment path —
/// a faithful degrade for a build with reporting disabled.
pub fn install(lua: &Lua, host: &SharedHost) -> LuaResult<Installed> {
    let mut b = NsBuilder::new(lua)?;

    // The faction-report lifecycle → the real faction manager (mercs2_faction mood report). Init takes
    // a reporter-config table ({Callback, SimultaneousReporters, LossThreshold, GoalPriority}); the
    // report is scored against the PMC faction.
    let h = host.clone();
    b.real("Init", lua.create_function(move |_, _config: Option<mercs2_luac::rt::Table>| { h.borrow_mut().report_init(); Ok(()) })?)?;
    let h = host.clone();
    // `Report.SetDelay(faction, seconds)` (`0x5E0920`): the faction's guid first (`0x59FF50`; none answers nil), then
    // the seconds (`0x59F780`, 15 when absent: `[0xB977CC]`).
    b.real("SetDelay", lua.create_function(move |_, (faction, secs): (mercs2_luac::rt::Value, Option<f32>)| {
        if !matches!(faction, mercs2_luac::rt::Value::LightUserData(_)) {
            return Ok(());
        }
        // `0x59F780` returns < 1 for absent seconds (`0x5E09AD`-`0x5E09B0`): nothing is written; the 15.0 preload
        // (`[0xB977CC]`) is never used.
        let Some(secs) = secs else {
            return Ok(());
        };
        h.borrow_mut().report_set_delay(secs);
        Ok(())
    })?)?;
    let h = host.clone();
    b.real("Completed", lua.create_function(move |_, _: mercs2_luac::rt::MultiValue| { h.borrow_mut().report_finish(true); Ok(()) })?)?;
    let h = host.clone();
    b.real("Failed", lua.create_function(move |_, _: mercs2_luac::rt::MultiValue| { h.borrow_mut().report_finish(false); Ok(()) })?)?;
    let h = host.clone();
    // `Report.GetInfractions(reporter)` (`0x5E0720`): the guid first (`0x59FF50`; none pushes nil), then the reporter's
    // record (`0x58DBB0`; none pushes nil), else a table of the seven keys, each `{a, b}` (`0x59F470`).
    b.real("GetInfractions", lua.create_function(move |lua, reporter: crate::guid::Guid| {
        if reporter.raw() == 0 {
            return Ok(mercs2_luac::rt::Value::Nil);
        }
        let Some(entries) = h.borrow().report_infractions(reporter.raw()) else {
            return Ok(mercs2_luac::rt::Value::Nil);
        };
        let t = lua.create_table()?;
        for (key, [a, b]) in entries {
            let pair = lua.create_table()?;
            pair.set(1, a)?;
            pair.set(2, b)?;
            t.set(key, pair)?;
        }
        Ok(mercs2_luac::rt::Value::Table(t))
    })?)?;

    b.install_global(GLOBAL)
}
