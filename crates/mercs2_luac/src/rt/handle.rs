//! Full userdata that stands for a host handle.
//!
//! An engine object such as an `ObjectFilter` is a full userdata with a metatable of its own, while a GUID
//! is a light userdata. Scripts see the difference (a filter takes method calls, a GUID does not); the
//! bindings do not, because the engine reads either one through one reader (`0x0059FF50`, tags 2 and 7). So
//! a handle userdata is a real userdata inside the VM and reads in Rust as a [`LightUserData`] whose bits are
//! [`HANDLE_TAG`] plus the host's handle; pushing that value again pushes the same userdata.
//!
//! The registry table [`HANDLES`] maps each userdata to its bits and back. It holds the userdata strongly:
//! Rust keeps only the bits (an event registration stores a filter as its handle), so a userdata is never
//! collected while the state lives, and a `__gc` in its metatable is never run.

use std::ffi::CStr;
use std::os::raw::{c_int, c_void};

use super::{Balance, Error, LightUserData, Lua, Result, Table, Value};
use crate::sys::{self, lua_State};

/// The bit that marks the [`LightUserData`] of a handle userdata. A GUID is a 32-bit entity key or name
/// hash, so no GUID has it.
pub const HANDLE_TAG: u64 = 1 << 32;

const HANDLES: &CStr = c"mercs2_luac.handles";

/// The host handle `value` carries, when its bits are those of a handle userdata.
pub fn handle_of(value: LightUserData) -> Option<u32> {
    let bits = value.0 as usize as u64;
    (bits >> 32 == HANDLE_TAG >> 32).then_some(bits as u32)
}

impl Lua {
    /// A new userdata standing for `handle`, with `metatable`. Returns the value bindings see for it.
    ///
    /// Fails on a target whose pointers cannot hold [`HANDLE_TAG`].
    pub fn create_handle_userdata(&self, handle: u32, metatable: Option<&Table>) -> Result<Value> {
        let bits = usize::try_from(HANDLE_TAG | u64::from(handle)).map_err(|_| {
            Error::RuntimeError(format!("a handle userdata needs 64-bit pointers, not {}-bit", usize::BITS))
        })? as *mut c_void;
        let _balance = Balance::new(self, "Lua::create_handle_userdata");
        let l = self.state();
        // SAFETY: five slots are reserved; every push is popped by the `rawset`s and the final `pop`.
        unsafe {
            self.reserve(5);
            sys::lua_getfield(l, sys::LUA_REGISTRYINDEX, HANDLES.as_ptr());
            if sys::lua_type(l, -1) != sys::LUA_TTABLE {
                sys::lua_pop(l, 1);
                sys::lua_newtable(l);
                sys::lua_pushvalue(l, -1);
                sys::lua_setfield(l, sys::LUA_REGISTRYINDEX, HANDLES.as_ptr());
            }
            // table, bits, userdata
            sys::lua_pushlightuserdata(l, bits);
            sys::lua_newuserdata(l, 0);
            if let Some(mt) = metatable {
                mt.0.push();
                sys::lua_setmetatable(l, -2);
            }
            // table[userdata] = bits
            sys::lua_pushvalue(l, -1);
            sys::lua_pushlightuserdata(l, bits);
            sys::lua_rawset(l, -5);
            // table[bits] = userdata
            sys::lua_rawset(l, -3);
            sys::lua_pop(l, 1);
        }
        Ok(Value::LightUserData(LightUserData(bits)))
    }
}

/// Push a light userdata, or the handle userdata its bits stand for.
///
/// # Safety
/// `l` must be live with one free slot.
pub(super) unsafe fn push_light_or_handle(l: *mut lua_State, value: LightUserData) {
    if handle_of(value).is_some() {
        sys::lua_checkstack(l, 2);
        sys::lua_getfield(l, sys::LUA_REGISTRYINDEX, HANDLES.as_ptr());
        if sys::lua_type(l, -1) == sys::LUA_TTABLE {
            sys::lua_pushlightuserdata(l, value.0);
            sys::lua_rawget(l, -2);
            if sys::lua_type(l, -1) == sys::LUA_TUSERDATA {
                sys::lua_remove(l, -2);
                return;
            }
            sys::lua_pop(l, 1);
        }
        sys::lua_pop(l, 1);
    }
    sys::lua_pushlightuserdata(l, value.0);
}

/// The bits of the handle userdata at `idx`; `None` for any other userdata.
///
/// # Safety
/// `l` must be live and `idx` a stack index holding a userdata.
pub(super) unsafe fn handle_at(l: *mut lua_State, idx: c_int) -> Option<LightUserData> {
    let idx = if idx < 0 { sys::lua_gettop(l) + idx + 1 } else { idx };
    sys::lua_checkstack(l, 2);
    sys::lua_getfield(l, sys::LUA_REGISTRYINDEX, HANDLES.as_ptr());
    let mut found = None;
    if sys::lua_type(l, -1) == sys::LUA_TTABLE {
        sys::lua_pushvalue(l, idx);
        sys::lua_rawget(l, -2);
        if sys::lua_type(l, -1) == sys::LUA_TLIGHTUSERDATA {
            found = Some(LightUserData(sys::lua_touserdata(l, -1)));
        }
        sys::lua_pop(l, 1);
    }
    sys::lua_pop(l, 1);
    found
}

/// Take the metatable off every handle userdata, before the state closes: `lua_close` runs `__gc` on
/// whatever still has one, and the host binding a handle's `__gc` calls is by then gone.
///
/// # Safety
/// `l` must be live.
pub(super) unsafe fn detach_metatables(l: *mut lua_State) {
    sys::lua_checkstack(l, 5);
    sys::lua_getfield(l, sys::LUA_REGISTRYINDEX, HANDLES.as_ptr());
    if sys::lua_type(l, -1) == sys::LUA_TTABLE {
        sys::lua_pushnil(l);
        while sys::lua_next(l, -2) != 0 {
            if sys::lua_type(l, -2) == sys::LUA_TUSERDATA {
                sys::lua_pushvalue(l, -2);
                sys::lua_pushnil(l);
                sys::lua_setmetatable(l, -2);
                sys::lua_pop(l, 1);
            }
            sys::lua_pop(l, 1);
        }
    }
    sys::lua_pop(l, 1);
}
