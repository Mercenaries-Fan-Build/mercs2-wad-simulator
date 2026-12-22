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

/// A hash argument as `0x5A0000` reads it: only a lightuserdata (Lua type word 2, `0x5A0032..0x5A0038`); any other
/// value, a number included, is a failed read (`0x5A0072`). The hash is the lightuserdata's value (`0x5A008A`).
fn hash_arg(v: &Value) -> Option<u64> {
    matches!(v, Value::LightUserData(_)).then(|| Guid::from_value(v).raw())
}

/// The exe's `ObjectState.SetState` / `SendDamage` with a good read of every argument: logged once per binding, nothing done.
fn log_unported_node(address: u32, name: &str) {
    use std::sync::atomic::{AtomicU8, Ordering};
    static LOGGED: AtomicU8 = AtomicU8::new(0);
    let bit = if name == "SetState" { 1 } else { 2 };
    if LOGGED.fetch_or(bit, Ordering::Relaxed) & bit == 0 {
        println!("[unported] 0x{address:08X} ObjectState.{name}: the object's state machine node is not reached by a script's call");
    }
}

/// `0x5D2FA0` / `0x5D3090` read `(guid, node, effect)` and, when an argument is not a handle, report it through `0x4B2A50`
/// and answer nothing; the port says so once per binding and answers nothing.
fn log_bad_emitter_arguments(address: u32, name: &str) {
    use std::sync::atomic::{AtomicU8, Ordering};
    static LOGGED: AtomicU8 = AtomicU8::new(0);
    let bit = if name == "StartEmitter" { 1 } else { 2 };
    if LOGGED.fetch_or(bit, Ordering::Relaxed) & bit == 0 {
        println!("[script] 0x{address:08X} ObjectState.{name}: the node and the effect must be handles (0x4B2A50 reports the argument): nothing is done");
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

    // `0x5D3180`: the string argument's hash (`0x59FB00` → `0x824270`) as a lightuserdata (type word 2,
    // `0x5D31E2`); an absent argument or a hash of 0 (the empty string, `0x59FB35..0x59FB3F`) answers nil
    // (`0x5D31AA..0x5D31C3`), which `Guid` pushes for 0.
    b.real("GetStringHash", lua.create_function(|lua, v: Value| {
        Ok(Guid(lua.coerce_string(v)?.map_or(0, |s| u64::from(mercs2_formats::hash::pandemic_hash_m2_bytes(&s.as_bytes())))))
    })?)?;

    // Query — no linked object until the native state machine is backed. `Guid::NONE` pushes nil, so
    // the callers' `if not uLink then` stays authentic, and when this gains a body the return type is
    // already the lightuserdata handle the scripts type-check.
    b.real("GetLinkGuid", lua.create_function(|_, _: MultiValue| Ok(Guid::NONE))?)?;

    // `0x5D2BE0` `SendDamage(guid, nodeHash, damage)`: the guid is read by `0x59FF50` (a lightuserdata), the node as a
    // hash (`0x5A0000`), the damage as a number (`0x59F780`); a bad read of any of them answers one nil and does
    // nothing (`0x5D2BEF..0x5D2C0F`, `0x4B2A50`). With all three good the exe damages the node (`0x4D2580`), which the
    // port does not reach.
    b.real("SendDamage", lua.create_function(|_, (target, node, damage): (Value, Value, Value)| {
        let good = matches!(target, Value::LightUserData(_)) && hash_arg(&node).is_some() && matches!(damage, Value::Number(_));
        if good {
            log_unported_node(0x005D_2BE0, "SendDamage");
        }
        Ok(super::nil_unless(good))
    })?)?;

    // `0x5D2CE0` `SetState(guid, nodeHash, stateHash)`: the guid and both hashes read as above; a bad read answers
    // one nil. With all three good the exe sets the node's state (`0x2908000` / `0x24EF740`), which the port does not
    // reach.
    b.real("SetState", lua.create_function(|_, (guid, node, state): (Value, Value, Value)| {
        let good = matches!(guid, Value::LightUserData(_)) && hash_arg(&node).is_some() && hash_arg(&state).is_some();
        if good {
            log_unported_node(0x005D_2CE0, "SetState");
        }
        Ok(super::nil_unless(good))
    })?)?;
    let h = host.clone();
    b.real("StartEmitter", lua.create_function(move |_, (guid, node, rest): (Guid, Value, MultiValue)| {
        match (node, rest.len()) {
            (Value::String(name), 0) => h.borrow_mut().object_start_emitter(guid.raw(), &name.to_string_lossy()),
            // The exe's binding `0x5D2FA0` reads `(guid, node, effect)` as handles (`0x59FF50`, then `0x5A0000` twice) and
            // calls `0x4D28C0(guid, node, effect)`, which the machine's StartEmitter command also reaches.
            (node, _) => match (hash_arg(&node), rest.into_iter().next().as_ref().and_then(hash_arg)) {
                (Some(node), Some(effect)) => h.borrow_mut().object_start_emitter_at(guid.raw(), node as u32, effect as u32),
                _ => log_bad_emitter_arguments(0x005D_2FA0, "StartEmitter"),
            },
        }
        Ok(())
    })?)?;
    let h = host.clone();
    b.real("StopEmitter", lua.create_function(move |_, (guid, node, rest): (Guid, Value, MultiValue)| {
        match (node, rest.len()) {
            (Value::String(name), 0) => h.borrow_mut().object_stop_emitter(guid.raw(), &name.to_string_lossy()),
            // `0x5D3090` reads the same three handles (the node is overwritten by the effect in the same slot, so only its
            // type is checked) and calls `0x4D2AF0(guid, effect)`.
            (node, _) => match (hash_arg(&node), rest.into_iter().next().as_ref().and_then(hash_arg)) {
                (Some(_), Some(effect)) => h.borrow_mut().object_stop_emitter_of(guid.raw(), effect as u32),
                _ => log_bad_emitter_arguments(0x005D_3090, "StopEmitter"),
            },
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
