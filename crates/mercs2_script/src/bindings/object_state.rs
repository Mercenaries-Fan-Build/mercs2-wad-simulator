//! `ObjectState` engine binding namespace — luaL_Reg table VA 0x00b995b0, 9 cfuncs.
//!
//! `REQUIRED` is the full cfunc surface this namespace must eventually back with
//! real bodies (source: the live Surface-B trace `mods/lua_trace_asi/reference/binding_map.json`;
//! `corpus_calls` = call sites observed in `docs/mercs2-luacd`). The exe is the oracle — do not trim
//! this list; a name leaves the "stubs remaining" tally only when [`install`] gives it a real body.
//!
//! To back this namespace: add real bindings inside [`install`] via `b.real(..)` (or
//! `b.stub(..)` for a deliberate faithful no-op), then `b.install_global("ObjectState")`. Nothing else in
//! the crate changes — the coverage harness (see `super`) picks up the delta automatically.

use mercs2_luac::rt::{Lua, MultiValue, Result as LuaResult, Value};

use crate::{Guid, SharedHost};
use super::{Installed, NsBuilder, Required};

const FNV1A_OFFSET_BASIS: u32 = 0x811C_9DC5;
const FNV1A_PRIME: u32 = 0x0100_0193;

/// Pandemic Mercs-2 string hash (FNV-1a, case-suppressed, `^0x2A` + `*prime` finalize). Same algorithm
/// as `mercs2_formats::hash::pandemic_hash_m2`, inlined because this crate stays dependency-light.
/// Verified vectors: `m2("texture") == 0xF011157A`, `m2("model") == 0x5B724250`.
fn pandemic_hash_m2(text: &str) -> u32 {
    if text.is_empty() {
        return 0;
    }
    let mut h = FNV1A_OFFSET_BASIS;
    for &byte in text.as_bytes() {
        h ^= (byte | 0x20) as u32;
        h = h.wrapping_mul(FNV1A_PRIME);
    }
    h ^= 0x2A;
    h.wrapping_mul(FNV1A_PRIME)
}

/// The exe's `ObjectState.StartEmitter` / `StopEmitter` with handle arguments: logged once per binding, nothing done.
fn log_unported_emitter(address: u32, name: &str) {
    use std::sync::atomic::{AtomicU8, Ordering};
    static LOGGED: AtomicU8 = AtomicU8::new(0);
    let bit = if name == "StartEmitter" { 1 } else { 2 };
    if LOGGED.fetch_or(bit, Ordering::Relaxed) & bit == 0 {
        println!("[unported] 0x{address:08X} ObjectState.{name}(guid, node, effect): the object's emitter is not started or stopped by a script's call");
    }
}

/// Stable coverage key (unique per luaL_Reg table; two tables may share a Lua global).
pub const NAMESPACE: &str = "ObjectState";
/// The Lua global table this namespace installs as.
pub const GLOBAL: &str = "ObjectState";
/// luaL_Reg table VA in the unpacked SecuROM image (`mercs2_unpacked.exe`, base 0x00400000).
pub const TABLE_VA: u32 = 0x00b995b0;

pub const REQUIRED: &[Required] = &[
    Required { name: "SendMessage", corpus_calls: 0 },
    Required { name: "SendDamage", corpus_calls: 1 },
    Required { name: "SetState", corpus_calls: 0 },
    Required { name: "GetLinkGuid", corpus_calls: 7 },
    Required { name: "StartEmitter", corpus_calls: 14 },
    Required { name: "StopEmitter", corpus_calls: 14 },
    Required { name: "GetStringHash", corpus_calls: 3 },
    Required { name: "PrintStateMachine", corpus_calls: 0 },
    Required { name: "DebugStateMachine", corpus_calls: 0 },
];

/// Object state-machine + node FX driver. `GetStringHash` is a pure engine string hash (real). The
/// message/damage/state/emitter cfuncs drive the native FX + state machine we don't own yet, so they
/// are faithful no-ops; `GetLinkGuid` returns nil (no link) until the native state object exists.
pub fn install(lua: &Lua, host: &SharedHost) -> LuaResult<Installed> {
    let mut b = NsBuilder::new(lua)?;

    // Pure hash — fully faithful.
    b.real("GetStringHash", lua.create_function(|_, s: String| Ok(pandemic_hash_m2(&s) as i64))?)?;

    // Query — no linked object until the native state machine is backed. `Guid::NONE` pushes nil, so
    // the callers' `if not uLink then` stays authentic, and when this gains a body the return type is
    // already the lightuserdata handle the scripts type-check.
    b.real("GetLinkGuid", lua.create_function(|_, _: MultiValue| Ok(Guid::NONE))?)?;

    // SendDamage(target, amount) → apply damage to the target's health (returns whether it died).
    let h = host.clone();
    b.real("SendDamage", lua.create_function(move |_, (target, amount, _rest): (Guid, f32, MultiValue)| {
        Ok(h.borrow_mut().object_send_damage(target.raw(), amount))
    })?)?;

    // State-machine state + node emitters → real host state (the emitter's particle *rendering* is a
    // separate render pass; the active-emitter set + state name are engine state).
    let h = host.clone();
    b.real("SetState", lua.create_function(move |_, (guid, state): (Guid, String)| {
        h.borrow_mut().object_sm_set_state(guid.raw(), &state);
        Ok(())
    })?)?;
    let h = host.clone();
    b.real("StartEmitter", lua.create_function(move |_, (guid, node, rest): (Guid, Value, MultiValue)| {
        match (node, rest.len()) {
            (Value::String(name), 0) => h.borrow_mut().object_start_emitter(guid.raw(), &name.to_string_lossy()),
            // The exe's binding `0x5D2FA0` reads `(guid, node, effect)` as handles and calls `0x4D28C0`, which the
            // machine's StartEmitter command also reaches; the script side of it is not ported.
            _ => log_unported_emitter(0x005D_2FA0, "StartEmitter"),
        }
        Ok(())
    })?)?;
    let h = host.clone();
    b.real("StopEmitter", lua.create_function(move |_, (guid, node, rest): (Guid, Value, MultiValue)| {
        match (node, rest.len()) {
            (Value::String(name), 0) => h.borrow_mut().object_stop_emitter(guid.raw(), &name.to_string_lossy()),
            _ => log_unported_emitter(0x005D_3090, "StopEmitter"),
        }
        Ok(())
    })?)?;

    // Cross-object state-machine messaging → recorded ObjectState commands. The Print/Debug dumps are
    // genuine dev stubs (PC strips the debug menu).
    super::record_all(&mut b, lua, host, "ObjectState", &[("SendMessage", 0x005D2AE0)])?;
    b.stub("PrintStateMachine", lua.create_function(|_, _: MultiValue| Ok(()))?)?;
    b.stub("DebugStateMachine", lua.create_function(|_, _: MultiValue| Ok(()))?)?;

    b.install_global(GLOBAL)
}
