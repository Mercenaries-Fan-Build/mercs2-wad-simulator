//! Guards on the vendored Lua tree that read `vendor/` alone.
//!
//! `tools/lua51-mercs2/README.md` declares the patches to be the single source of truth, and
//! `vendor/` to be upstream `tools/lua51-src/src` with those patches applied. Nothing enforced
//! that, so the two could drift silently — and a drifted VM is the kind of failure that shows up
//! as a mod that builds fine and crashes the game.
//!
//! Rather than shell out to `patch` (absent on a stock Windows box), these assert the *invariant*
//! the patches exist to produce:
//!
//! * the files they touch carry each documented change;
//! * `LUA_COMPAT_VARARG` is on.
//!
//! The other half — every file the patches do NOT touch is byte-identical to upstream, modulo line
//! endings — needs the upstream tree, so it lives in `vendor_upstream_retail.rs` (`retail` feature).
//!
//! `LUA_COMPAT_VARARG` is not from a patch — it is stock 5.1 config — but two corpus scripts depend
//! on it and it is exactly the sort of compat define a future tidy-up would switch off. See
//! `sys::tests::implicit_vararg_arg_table_exists`, which proves the runtime behaviour; this proves
//! the intent is written down.

use std::path::{Path, PathBuf};

fn vendor_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("vendor")
}

#[test]
fn patch_01_makes_lua_number_a_float() {
    let src = std::fs::read_to_string(vendor_dir().join("luaconf.h")).expect("read luaconf.h");
    assert!(
        src.contains("#define LUA_NUMBER\tfloat"),
        "lua_Number must be float — this is the header byte the game's VM checks, and mlua-sys's \
         hardcoded c_double is why this crate exists"
    );
    assert!(src.contains("#define LUAI_UACNUMBER\tfloat"));
    // Without the -f variants the C library silently promotes through double, which defeats the
    // point of a single-precision VM.
    assert!(src.contains("strtof"), "lua_str2number must use strtof, not strtod");
    assert!(src.contains("floorf"), "luai_nummod must use floorf");
    assert!(src.contains("powf"), "luai_numpow must use powf");
}

#[test]
fn patch_02_dumps_32_bit_string_lengths() {
    let src = std::fs::read_to_string(vendor_dir().join("ldump.c")).expect("read ldump.c");
    assert!(src.contains("uint32_t size"), "DumpString must size strings as uint32_t");
    assert!(
        !src.contains("size_t size=s->tsv.len+1"),
        "the native-size_t DumpString is back — 64-bit hosts would emit 8-byte lengths"
    );
}

#[test]
fn patch_03_undumps_32_bit_string_lengths_and_forces_size_t_4() {
    let src = std::fs::read_to_string(vendor_dir().join("lundump.c")).expect("read lundump.c");
    assert!(src.contains("uint32_t size32"), "LoadString must read 4-byte lengths");
    assert!(
        src.contains("*h++=(char)4;"),
        "luaU_header must force sizeof(size_t)=4; without it a 64-bit host writes 8 and the \
         game rejects the chunk"
    );
    assert!(
        !src.contains("*h++=(char)sizeof(size_t);"),
        "the native sizeof(size_t) header byte is back"
    );
}

/// A vendored file with its line endings normalised, so the multi-line pins below read the same on a
/// CRLF checkout.
fn read_vendor(name: &str) -> String {
    std::fs::read_to_string(vendor_dir().join(name))
        .unwrap_or_else(|e| panic!("read {name}: {e}"))
        .replace("\r\n", "\n")
}

fn count(src: &str, needle: &str) -> usize {
    src.matches(needle).count()
}

/// Patch 04: tables, closures, full userdata and threads hash as table keys by a creation id, not
/// by address, so `pairs` order does not follow the allocator. Pins every piece of it: the id field
/// in each of the five structs, the per-state counter, its seeding, the six construction sites, and
/// the four `mainposition` arms — and that light userdata still hashes its pointer value.
#[test]
fn patch_04_hashes_collectable_keys_by_creation_id() {
    const ID_FIELD: &str = "unsigned int id;  /* creation id: the hash of this object as a table key */";

    let lobject = read_vendor("lobject.h");
    assert_eq!(count(&lobject, ID_FIELD), 3, "lobject.h: id in Udata, ClosureHeader and Table");
    assert!(lobject.contains("lu_byte lsizenode;  /* log2 of size of `node' array */\n  unsigned int id;"));
    assert!(lobject.contains("CommonHeader; lu_byte isC; lu_byte nupvalues; \\\n\tunsigned int id;"));
    assert!(lobject.contains("    CommonHeader;\n    unsigned int id;"), "Udata: id right after the header");

    let lstate_h = read_vendor("lstate.h");
    assert!(lstate_h.contains(&format!("lu_byte status;\n  {ID_FIELD}")), "lua_State: id after status");
    assert!(lstate_h.contains("unsigned int nextid;  /* creation id of the next table/closure/udata/thread */"));

    let lstate_c = read_vendor("lstate.c");
    assert!(lstate_c.contains("L->id = 0;\n  g->nextid = 1;"), "the main thread is id 0, the counter starts at 1");
    assert!(lstate_c.contains("luaC_link(L, obj2gco(L1), LUA_TTHREAD);\n  L1->id = G(L)->nextid++;"));

    let ltable = read_vendor("ltable.c");
    assert!(ltable.contains("luaC_link(L, obj2gco(t), LUA_TTABLE);\n  t->id = G(L)->nextid++;"));
    for arm in [
        "case LUA_TLIGHTUSERDATA:\n      return hashpointer(t, pvalue(key));",
        "case LUA_TTABLE:\n      return hashmod(t, hvalue(key)->id);",
        "case LUA_TFUNCTION:\n      return hashmod(t, clvalue(key)->c.id);",
        "case LUA_TUSERDATA:\n      return hashmod(t, rawuvalue(key)->uv.id);",
        "default:  /* LUA_TTHREAD, the one type a key can still have */\n      return hashmod(t, thvalue(key)->id);",
    ] {
        assert!(ltable.contains(arm), "ltable.c mainposition must contain {arm:?}");
    }
    assert!(
        !ltable.contains("return hashpointer(t, gcvalue(key));"),
        "the address hash for collectable keys is back — pairs order would follow the allocator"
    );

    let lfunc = read_vendor("lfunc.c");
    assert!(lfunc.contains("c->c.isC = 1;\n  c->c.id = G(L)->nextid++;"), "C closures get an id");
    assert!(lfunc.contains("c->l.isC = 0;\n  c->l.id = G(L)->nextid++;"), "Lua closures get an id");

    let lstring = read_vendor("lstring.c");
    assert!(
        lstring.contains("u->uv.tt = LUA_TUSERDATA;\n  u->uv.id = G(L)->nextid++;"),
        "full userdata gets an id (luaS_newudata does not pass through luaC_link)"
    );

    // Exactly the six construction sites draw from the counter.
    let draws: usize = [&lstate_c, &ltable, &lfunc, &lstring].iter().map(|s| count(s, "G(L)->nextid++")).sum();
    assert_eq!(draws, 5, "luaE_newthread, luaH_new, both closures, luaS_newudata (+ the main thread's literal 0)");
}

#[test]
fn patch_05_jumps_on_a_constant_condition_only_when_asked() {
    let src = std::fs::read_to_string(vendor_dir().join("lcode.c")).expect("read lcode.c");
    assert!(src.contains("int shippedconditions = 0;"), "patch 05 must be off until a thread asks for it");
    assert_eq!(src.matches("if (shippedconditions) {").count(), 2, "both conditions, and nothing else, ask");
}

/// Not a patch — stock 5.1 config we must not lose.
///
/// `resident/mrxtaskjobdestroyset.lua` and `resident/mrxtaskjobverifyset.lua` both write
/// `function _AddTarget(self, ...)` then `arg[1]` / `unpack(arg)`. `arg` is a hidden local the VM
/// materialises per call (`lparser.c` sets `VARARG_NEEDSARG`, `ldo.c` builds the table), so it
/// cannot be shimmed from Lua. Turning this define off breaks those two scripts at runtime only.
#[test]
fn lua_compat_vararg_is_enabled() {
    let src = std::fs::read_to_string(vendor_dir().join("luaconf.h")).expect("read luaconf.h");
    let enabled = src
        .lines()
        .any(|l| l.trim_start().starts_with("#define LUA_COMPAT_VARARG"));
    assert!(
        enabled,
        "LUA_COMPAT_VARARG must stay defined — two corpus scripts use the implicit `arg` table, \
         and no Lua-level shim can replace a hidden local"
    );
}
