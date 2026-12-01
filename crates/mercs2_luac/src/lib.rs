//! Compile Lua 5.1 source into the **exact** bytecode dialect the Mercenaries 2 VM loads.
//!
//! The game does not run stock Lua 5.1. Its VM was built with `lua_Number = float`
//! (4-byte, not the usual 8-byte double) and reads string lengths as 32-bit. A chunk from
//! a stock `luac` therefore has the wrong header and is rejected. The bytes the game wants
//! start with:
//!
//! ```text
//! 1b 4c 75 61  51 00 01 04  04 04 04 00
//! │           │  │  │  │  │  │  │  └─ integral flag  (0 = floating point)
//! │           │  │  │  │  │  └──────── sizeof(lua_Number) = 4   ← float, not double
//! │           │  │  │  │  └─────────── sizeof(Instruction) = 4
//! │           │  │  │  └────────────── sizeof(size_t)      = 4   ← forced, see build.rs
//! │           │  │  └───────────────── sizeof(int)         = 4
//! │           │  └──────────────────── little-endian
//! │           └─────────────────────── version 5.1, format 0
//! └─────────────────────────────────── "\x1bLua"
//! ```
//!
//! [`compile`] produces exactly that from any host, 32- or 64-bit, and **verifies the
//! header before returning** — so a chunk in the wrong dialect can never reach a WAD.
//!
//! Feed the result to `mercs2_formats::scripts_block::ScriptsBlock::replace_lua`.
//!
//! # More than a compiler
//!
//! [`sys`] exposes the whole vendored VM as raw FFI, because this is the workspace's **single**
//! Lua. Two builds of Lua in one binary export the same unprefixed `lua_*` symbols and put one
//! implementation's `lua_State` through the other's functions — a SIGSEGV, not a link error. So the
//! engine's script host and this compiler share one library rather than each vendoring their own.
//!
//! # `pairs` order: a stated departure from retail
//!
//! Lua leaves the traversal order of `next`/`pairs` unspecified. In stock 5.1 a table, function,
//! full userdata or thread key is placed by `mainposition` (`vendor/ltable.c`) at `hashpointer` of
//! its address, so the order over such keys follows where the allocator put each object and differs
//! between two runs of the same script. Retail ran Lua 5.1.2 (the exe carries
//! `$Lua: Lua 5.1.2 Copyright (C) 1994-2007` and `Lua-5.1.2\src\ltable.c` assert paths) and hashed
//! those keys by its own allocator's 32-bit addresses; that order is not reproducible.
//!
//! This VM (patch 04, see `build.rs`) gives each such object a creation id from a per-state counter
//! and `mainposition` hashes the id, so the order depends only on the order objects were created:
//! the same script visits the keys in the same order in every run, process and machine. Strings,
//! numbers and booleans hash by value as before; light userdata still hashes its pointer value,
//! which for the engine's handles is the handle itself. `lua_topointer`, `tostring` and the
//! bytecode this crate emits are unchanged.

pub mod rt;
pub mod splice;
pub mod sys;

use std::os::raw::{c_char, c_int, c_void};

use sys::lua_State;

/// The 12-byte LuaQ header the game's VM accepts. See the module docs.
pub const MERCS2_LUAQ_HEADER: [u8; 12] = [
    0x1b, 0x4c, 0x75, 0x61, // "\x1bLua"
    0x51, // version 5.1
    0x00, // format 0 (official)
    0x01, // little-endian
    0x04, // sizeof(int)
    0x04, // sizeof(size_t)      — forced to 4 by the vendored lundump.c
    0x04, // sizeof(Instruction)
    0x04, // sizeof(lua_Number)  — float, from the vendored luaconf.h
    0x00, // lua_Number is not integral
];

use sys::{lua_close, lua_dump, lua_settop, lua_tolstring, luaL_loadbuffer, luaL_newstate};

/// `lua_Writer` — append each dumped block to the `Vec<u8>` behind `ud`.
///
/// Declared safe and coerced to [`sys::lua_Writer`] at the call site, so the `unsafe` block below
/// stays explicit about which operations are the unchecked ones.
extern "C-unwind" fn writer(
    _l: *mut lua_State,
    p: *const c_void,
    sz: usize,
    ud: *mut c_void,
) -> c_int {
    // SAFETY: `ud` is the `&mut Vec<u8>` we hand to `lua_dump`, and `p`/`sz` describe a
    // buffer Lua owns for the duration of this call.
    unsafe {
        let out = &mut *(ud as *mut Vec<u8>);
        out.extend_from_slice(std::slice::from_raw_parts(p as *const u8, sz));
    }
    0 // 0 = ok
}

/// Why [`compile`] produced no bytecode.
///
/// Three different kinds of failure, and a caller treats them differently: a [`Syntax`] error is
/// the author's to fix, a [`Header`] mismatch means this toolchain lost one of its Mercs2 patches,
/// and [`Internal`] means the compiler could not run at all.
///
/// [`Syntax`]: CompileError::Syntax
/// [`Header`]: CompileError::Header
/// [`Internal`]: CompileError::Internal
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompileError {
    /// Lua refused the source. The message is Lua's own, with the chunk name and line number.
    Syntax(String),
    /// The compiled chunk does not start with [`MERCS2_LUAQ_HEADER`]. `got` holds up to the first
    /// 12 bytes that were produced.
    Header { got: Vec<u8>, want: [u8; 12] },
    /// The compiler itself failed: no Lua state, a NUL in the chunk name, or `lua_dump` failing.
    Internal(String),
}

impl std::fmt::Display for CompileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CompileError::Syntax(message) => write!(f, "{message}"),
            CompileError::Header { got, want } => write!(
                f,
                "compiled a chunk the game cannot load: header {got:02x?} != expected {want:02x?} \
                 (the vendored Lua lost one of its Mercs2 patches)"
            ),
            CompileError::Internal(message) => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for CompileError {}

/// Compile a decompiled script to compare with the chunk the game shipped, never to ship.
///
/// The shipped scripts were compiled by Lua 5.1.2, which turns a constant condition (`if false then`)
/// into a plain jump. [`compile`] is Lua 5.1.5, which dropped that because it also miscompiles some
/// boolean expressions: `print(((nil and nil) or false) and true)` prints `nil`. This compiles the
/// 5.1.2 way, so the two chunks of a script that holds such a condition can be the same.
pub fn compile_as_shipped(source: &str, chunk_name: &str) -> Result<Vec<u8>, CompileError> {
    struct Shipped;
    impl Drop for Shipped {
        fn drop(&mut self) {
            // SAFETY: it sets a flag of this thread's.
            unsafe { sys::mercs2_shipped_conditions(0) }
        }
    }
    let _off = Shipped;
    // SAFETY: as above.
    unsafe { sys::mercs2_shipped_conditions(1) };
    compile(source, chunk_name)
}

/// Compile Lua 5.1 source to Mercenaries 2 LuaQ bytecode.
///
/// `chunk_name` is what the VM reports in a runtime traceback — pass the script's name
/// (e.g. `"wifpmcinterior"`) so an error in a mod's Lua points somewhere useful.
///
/// A syntax error returns [`CompileError::Syntax`] with Lua's own message (including a line
/// number), which is exactly what we want to surface to a mod author.
pub fn compile(source: &str, chunk_name: &str) -> Result<Vec<u8>, CompileError> {
    // Lua expects a NUL-terminated chunk name; the source is passed with an explicit length.
    let name = std::ffi::CString::new(chunk_name)
        .map_err(|_| CompileError::Internal("chunk name contains a NUL byte".to_string()))?;

    // SAFETY: single-threaded use of a state we create and close here. Every raw pointer
    // is derived from a live local, and we check each return code before proceeding.
    unsafe {
        let l = luaL_newstate();
        if l.is_null() {
            return Err(CompileError::Internal(
                "could not create a Lua state (out of memory)".into(),
            ));
        }

        // Guard so an early return still closes the state.
        struct State(*mut lua_State);
        impl Drop for State {
            fn drop(&mut self) {
                unsafe { lua_close(self.0) }
            }
        }
        let guard = State(l);

        // Parse. Non-zero = failure, with the message pushed on the stack.
        if luaL_loadbuffer(
            l,
            source.as_ptr() as *const c_char,
            source.len(),
            name.as_ptr(),
        ) != 0
        {
            let mut len: usize = 0;
            let msg = lua_tolstring(l, -1, &mut len);
            let text = if msg.is_null() {
                "unknown Lua syntax error".to_string()
            } else {
                String::from_utf8_lossy(std::slice::from_raw_parts(msg as *const u8, len))
                    .into_owned()
            };
            lua_settop(l, -2);
            return Err(CompileError::Syntax(text));
        }

        // Dump the compiled function at the top of the stack.
        let mut out: Vec<u8> = Vec::new();
        let rc = lua_dump(l, writer, &mut out as *mut Vec<u8> as *mut c_void);
        drop(guard);

        if rc != 0 {
            return Err(CompileError::Internal(format!("lua_dump failed (code {rc})")));
        }

        // Never hand back a chunk in the wrong dialect. If this ever trips, the vendored
        // sources lost a patch and the bytecode would be silently unloadable in-game.
        check_header(&out)?;

        Ok(out)
    }
}

/// Load a binary chunk on the game's VM, which runs Lua's bytecode verifier over it, without running
/// it. [`splice::append_chunk`] checks every chunk it makes with this.
pub fn check_loads(chunk: &[u8]) -> Result<(), CompileError> {
    // SAFETY: a state of our own, closed before returning; `chunk` outlives the call.
    unsafe {
        let l = luaL_newstate();
        if l.is_null() {
            return Err(CompileError::Internal("could not create a Lua state (out of memory)".into()));
        }
        let status = luaL_loadbuffer(l, chunk.as_ptr() as *const c_char, chunk.len(), c"chunk".as_ptr());
        let message = if status == 0 {
            None
        } else {
            let mut len: usize = 0;
            let msg = lua_tolstring(l, -1, &mut len);
            Some(if msg.is_null() {
                format!("status {status}")
            } else {
                String::from_utf8_lossy(std::slice::from_raw_parts(msg as *const u8, len)).into_owned()
            })
        };
        lua_close(l);
        message.map_or(Ok(()), |m| Err(CompileError::Internal(format!("the VM refused a chunk: {m}"))))
    }
}

/// Check that `chunk` starts with [`MERCS2_LUAQ_HEADER`].
///
/// [`compile`] runs this on every chunk it returns. It is public so that a caller that writes the
/// bytecode out and reads it back (`qm compile-lua --out-dir`) checks the bytes on disk with the
/// same rule.
pub fn check_header(chunk: &[u8]) -> Result<(), CompileError> {
    if chunk.len() < MERCS2_LUAQ_HEADER.len() || chunk[..12] != MERCS2_LUAQ_HEADER {
        return Err(CompileError::Header {
            got: chunk[..chunk.len().min(12)].to_vec(),
            want: MERCS2_LUAQ_HEADER,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 5.1.2's `if false` is one jump where 5.1.5 loads the constant and tests it.
    #[test]
    fn a_constant_condition_compiles_as_shipped_only_when_asked() {
        let src = "if false then a() else b() end";
        let fixed = compile(src, "t").unwrap();
        let shipped = compile_as_shipped(src, "t").unwrap();
        assert_eq!(fixed.len(), shipped.len() + 2 * 8, "two instructions and their lines");
        assert_eq!(compile(src, "t").unwrap(), fixed, "a compile after it is not as shipped");
        assert!(compile_as_shipped("if false then", "t").is_err());
        assert_eq!(compile(src, "t").unwrap(), fixed, "nor is one after a compile that failed");
    }

    /// The expression 5.1.2 gets wrong.
    #[test]
    fn a_script_we_ship_keeps_the_fixed_code() {
        let src = "return ((nil and nil) or false) and true";
        assert_ne!(compile(src, "t").unwrap(), compile_as_shipped(src, "t").unwrap());
        let lua = rt::Lua::new().unwrap();
        let v: rt::Value = lua.load(compile(src, "t").unwrap()).eval().unwrap();
        assert!(matches!(v, rt::Value::Boolean(false)), "{v:?}");
    }

    /// Each failure comes back as its own variant, so a caller can tell an author's syntax error
    /// from a toolchain defect without matching on message text.
    #[test]
    fn compile_error_is_typed() {
        match compile("function oops(\nreturn 1", "t") {
            Err(CompileError::Syntax(m)) => assert!(m.contains(":2:"), "line number: {m}"),
            other => panic!("expected a Syntax error, got {other:?}"),
        }
        match compile("return 1", "has\0nul") {
            Err(CompileError::Internal(m)) => assert!(m.contains("NUL"), "{m}"),
            other => panic!("expected an Internal error, got {other:?}"),
        }
        let stock = [0x1b, 0x4c, 0x75, 0x61, 0x51, 0x00, 0x01, 0x04, 0x08, 0x04, 0x08, 0x00];
        assert_eq!(
            check_header(&stock),
            Err(CompileError::Header {
                got: stock.to_vec(),
                want: MERCS2_LUAQ_HEADER
            })
        );
        assert_eq!(
            check_header(b"\x1bLua"),
            Err(CompileError::Header {
                got: b"\x1bLua".to_vec(),
                want: MERCS2_LUAQ_HEADER
            }),
            "a short chunk reports what it has"
        );
        let good = compile("return 1", "t").expect("compile");
        assert_eq!(check_header(&good), Ok(()));
    }

    /// The whole point of the crate: the header must match the game's, from THIS host.
    #[test]
    fn emits_the_mercs2_luaq_header() {
        let bytes = compile("return 1", "t").expect("compile");
        assert_eq!(&bytes[..12], &MERCS2_LUAQ_HEADER);
        // Spell out the two a stock 64-bit luac would get wrong. Byte order is
        // [7]=int [8]=size_t [9]=Instruction [10]=lua_Number [11]=integral-flag.
        assert_eq!(bytes[8], 4, "sizeof(size_t) must be 4, not the host's 8");
        assert_eq!(bytes[10], 4, "sizeof(lua_Number) must be 4 (float), not 8 (double)");
        assert_eq!(bytes[11], 0, "lua_Number is floating point, not integral");
    }

    /// A mod author's typo must come back as a message with a line number, not a panic.
    #[test]
    fn syntax_errors_are_reported_with_a_line_number() {
        let err = compile("function oops(\nreturn 1", "wifpmcinterior")
            .unwrap_err()
            .to_string();
        assert!(err.contains("wifpmcinterior"), "names the chunk: {err}");
    }

    /// The real shape of a wardrobe edit: append to a global table, redefine a global fn.
    #[test]
    fn compiles_a_wardrobe_append() {
        let src = r#"
_tOutfits = _tOutfits or {}
_tOutfits.mattias = _tOutfits.mattias or {}
table.insert(_tOutfits.mattias, {
  Name = "Mechanic",
  Model = "pmc_hum_mechanic",
  PlayerVisibleName = "Mechanic",
})
function GetAvailableCostumes() return 99 end
"#;
        let bytes = compile(src, "wifpmcinterior").expect("compile");
        assert_eq!(&bytes[..4], b"\x1bLua");
        assert!(bytes.len() > 12);
    }

    /// Float `lua_Number` is not cosmetic — constants must round-trip through 4 bytes.
    #[test]
    fn number_constants_are_single_precision() {
        // 0.1 is not representable in binary; as f32 it differs from f64. If the build
        // ever reverted to double, the dumped constant would be 8 bytes and the header
        // assertion above would already have caught it — this pins the intent.
        let bytes = compile("return 0.1", "t").expect("compile");
        assert_eq!(bytes[10], 4);
    }
}
