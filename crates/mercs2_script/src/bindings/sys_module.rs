//! `_SYS` engine binding namespace — luaL_Reg table VA 0x00b9a854, 6 cfuncs.
//!
//! `REQUIRED` is the full cfunc surface this namespace must eventually back with
//! real bodies (source: the live Surface-B trace `mods/lua_trace_asi/reference/binding_map.json`;
//! `corpus_calls` = call sites observed in `corpus/mercs2-luacd/src`). The exe is the oracle — do not trim
//! this list; a name leaves the "stubs remaining" tally only when [`install`] gives it a real body.
//!
//! `_SYS` is the engine's low-level module-system bootstrap surface ([`docs/lua_engine_bindings_audit.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/lua_engine_bindings_audit.md)
//! §_SYS): `_IMPORT(env, name)` / `_INHERIT(env, name)` / `_DYNAMIC_IMPORT` / `_DYNAMIC_REMOVE` /
//! `_MODULEINDEX` / `_GETFENV(level)`. The script host's loader installs all six before the engine
//! bindings (`ScriptHost::with_loader`, over its script resources), and the module bootstrap wraps
//! them as `import`, `inherit`, `dynamic_import` and `dynamic_remove`; this namespace registers the
//! loader's bodies.

use mercs2_luac::rt::{Function, Lua, Result as LuaResult, Table};

use super::{Installed, NsBuilder, Required};
use crate::SharedHost;

/// Stable coverage key (unique per luaL_Reg table; two tables may share a Lua global).
pub const NAMESPACE: &str = "SysModule";
/// The Lua global table this namespace installs as.
pub const GLOBAL: &str = "_SYS";
/// luaL_Reg table VA in the unpacked SecuROM image (`mercs2_unpacked.exe`, base 0x00400000).
pub const TABLE_VA: u32 = 0x00b9a854;

pub const REQUIRED: &[Required] = &[
    Required { name: "_IMPORT", corpus_calls: 0 },
    Required { name: "_INHERIT", corpus_calls: 0 },
    Required { name: "_DYNAMIC_IMPORT", corpus_calls: 0 },
    Required { name: "_DYNAMIC_REMOVE", corpus_calls: 0 },
    Required { name: "_MODULEINDEX", corpus_calls: 0 },
    Required { name: "_GETFENV", corpus_calls: 0 },
];

/// Every `_SYS` function is the loader's: a host whose `_SYS` lacks one is an error naming it.
pub fn install(lua: &Lua, _host: &SharedHost) -> LuaResult<Installed> {
    let loader: Table = lua.globals().get(GLOBAL)?;
    let mut b = NsBuilder::new(lua)?;
    for r in REQUIRED {
        let f: Function = loader.get(r.name).map_err(|e| {
            mercs2_luac::rt::Error::RuntimeError(format!("_SYS.{}: the script host's loader installs none ({e})", r.name))
        })?;
        // `_DYNAMIC_REMOVE` reads its argument but makes no release (the edge, Deinit at 0): debt.
        if r.name == "_DYNAMIC_REMOVE" {
            b.stub(r.name, f)?;
        } else {
            b.real(r.name, f)?;
        }
    }
    b.install_global(GLOBAL)
}
