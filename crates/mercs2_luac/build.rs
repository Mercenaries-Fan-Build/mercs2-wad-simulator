//! Compile the vendored Mercenaries-2 flavour of Lua 5.1.5 into this crate.
//!
//! `vendor/` is upstream Lua 5.1.5 with these patches already applied, the first three from
//! `tools/lua51-mercs2/patches/`:
//!
//! 1. `luaconf.h`  — `lua_Number` is `float` (4-byte single precision), not `double`.
//! 2. `ldump.c`    — string lengths are dumped as `uint32_t`, not native `size_t`.
//! 3. `lundump.c`  — string lengths are read as 4 bytes, and the chunk header hard-codes
//!                   `sizeof(size_t) = 4`.
//! 4. `lobject.h`, `lstate.h`, `ltable.c`, `lfunc.c`, `lstring.c`, `lstate.c` — every table,
//!    closure, full userdata and thread gets a creation id from a per-state counter, and
//!    `mainposition` (`ltable.c`) hashes those keys by the id instead of by their address, so
//!    `pairs`/`next` order is the same in every run. VM-only: the compiler and the dump format
//!    are untouched.
//! 5. `lcode.c`    — a thread can ask for Lua 5.1.2's code for a constant condition, which the shipped
//!                   scripts were compiled with (`compile_as_shipped`). Off unless asked for.
//!
//! (2) and (3) are what let a **64-bit** host emit bytecode the 32-bit game accepts. The
//! shipped `tools/lua51-mercs2` build sidesteps them by compiling with a 32-bit mingw gcc;
//! we cannot, because the Rust host is x86_64 — so the patches are load-bearing here.
//!
//! (4) is a stated departure from retail. Retail ran Lua 5.1.2 and hashed these keys by
//! `IntPoint` of the object's address (`hashpointer` in `ltable.c`), so its `pairs` order over
//! table/function/userdata/thread keys followed where its allocator placed each object. That
//! order cannot be reproduced and the language leaves it unspecified; this VM's order follows
//! object creation order instead, which is what makes two runs of one script trace alike.
//!
//! Target header: `1b 4c 75 61 51 00 01 04 04 04 04 00`.

fn main() {
    // Every core/lib translation unit except the three that carry a `main()`
    // (`lua.c`, `luac.c`, `print.c`) — we want the library, not the CLIs.
    const UNITS: &[&str] = &[
        "lapi", "lauxlib", "lbaselib", "lcode", "ldblib", "ldebug", "ldo", "ldump", "lfunc",
        "lgc", "linit", "liolib", "llex", "lmathlib", "lmem", "loadlib", "lobject", "lopcodes",
        "loslib", "lparser", "lstate", "lstring", "lstrlib", "ltable", "ltablib", "ltm",
        "lundump", "lvm", "lzio",
    ];

    let mut build = cc::Build::new();
    build.include("vendor").warnings(false);

    for unit in UNITS {
        build.file(format!("vendor/{unit}.c"));
        println!("cargo:rerun-if-changed=vendor/{unit}.c");
    }
    // Not Lua: reports where patch 04's creation ids sit, for the layout test in `src/sys.rs`.
    build.file("src/object_layout.c");
    println!("cargo:rerun-if-changed=src/object_layout.c");
    for header in ["luaconf.h", "lobject.h", "lstate.h"] {
        println!("cargo:rerun-if-changed=vendor/{header}");
    }
    println!("cargo:rerun-if-changed=build.rs");

    // Lua's own recommended platform defines. Without LUA_USE_* it still builds (ANSI C),
    // which is all we need — we only ever parse + dump, never run a script.
    #[cfg(unix)]
    build.define("LUA_USE_POSIX", None);

    build.compile("mercs2lua");
}
