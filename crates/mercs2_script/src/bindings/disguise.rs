//! `Disguise` engine binding namespace — luaL_Reg table VA 0x00b98f94, 1 cfunc (registry row 28).
//!
//! `REQUIRED` is the full cfunc surface this namespace must eventually back with real bodies
//! (source: the namespace registry at `0x00DFD478` of `mercs2_unpacked.exe` and its `luaL_Reg` table;
//! `corpus_calls` = call sites in the decompiled scripts). The exe is the oracle — do not trim this
//! list; a name leaves the "stubs remaining" tally only when [`install`] gives it a real body.

use mercs2_luac::rt::{Lua, MultiValue, Result as LuaResult};

use crate::SharedHost;
use super::{Installed, NsBuilder, Required};

/// Stable coverage key (unique per luaL_Reg table; two tables may share a Lua global).
pub const NAMESPACE: &str = "Disguise";
/// The Lua global table this namespace installs as.
pub const GLOBAL: &str = "Disguise";
/// luaL_Reg table VA in the unpacked SecuROM image (`mercs2_unpacked.exe`, base 0x00400000).
pub const TABLE_VA: u32 = 0x00b98f94;

pub const REQUIRED: &[Required] = &[Required { name: "Init", corpus_calls: 1 }];

/// The vehicle-disguise investigation. `MrxFactionManager` hands `Init` its investigator callback
/// (`Disguise.Init({InvestigatorCallback = HandleInvestigator})`, retail cfunc `0x005E0B50`). No
/// system here investigates a disguise, so the callback is taken and never called: a stub, counted
/// as one.
pub fn install(lua: &Lua, _host: &SharedHost) -> LuaResult<Installed> {
    let mut b = NsBuilder::new(lua)?;
    b.stub("Init", lua.create_function(|_, _: MultiValue| Ok(()))?)?;
    b.install_global(GLOBAL)
}
