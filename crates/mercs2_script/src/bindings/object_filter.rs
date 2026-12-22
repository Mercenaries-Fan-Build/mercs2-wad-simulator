//! `ObjectFilter` engine binding namespace — luaL_Reg table VA 0x00b98770, 16 cfuncs.
//!
//! `REQUIRED` is the full cfunc surface this namespace must eventually back with
//! real bodies (source: the live Surface-B trace `mods/lua_trace_asi/reference/binding_map.json`;
//! `corpus_calls` = call sites observed in `docs/mercs2-luacd`). The exe is the oracle — do not trim
//! this list; a name leaves the "stubs remaining" tally only when [`install`] gives it a real body.
//!
//! To back this namespace: add real bindings inside [`install`] via `b.real(..)` (or
//! `b.stub(..)` for a deliberate faithful no-op), then `b.install_global("ObjectFilter")`. Nothing else in
//! the crate changes — the coverage harness (see `super`) picks up the delta automatically.

use mercs2_luac::rt::{Lua, MultiValue, Result as LuaResult};

use crate::{Guid, SharedHost};
use super::{Installed, NsBuilder, Required};

/// Stable coverage key (unique per luaL_Reg table; two tables may share a Lua global).
pub const NAMESPACE: &str = "ObjectFilter";
/// The Lua global table this namespace installs as.
pub const GLOBAL: &str = "ObjectFilter";
/// luaL_Reg table VA in the unpacked SecuROM image (`mercs2_unpacked.exe`, base 0x00400000).
pub const TABLE_VA: u32 = 0x00b98770;

pub const REQUIRED: &[Required] = &[
    Required { name: "Create", corpus_calls: 20 },
    Required { name: "Copy", corpus_calls: 2 },
    Required { name: "SetFilter", corpus_calls: 15 },
    Required { name: "ClearFilter", corpus_calls: 0 },
    Required { name: "AddObject", corpus_calls: 7 },
    Required { name: "RemoveObject", corpus_calls: 8 },
    Required { name: "GetObjects", corpus_calls: 12 },
    Required { name: "ClearObjects", corpus_calls: 0 },
    Required { name: "UsePlayers", corpus_calls: 1 },
    Required { name: "SetAssociation", corpus_calls: 0 },
    Required { name: "ClearAssociation", corpus_calls: 0 },
    Required { name: "SetRelation", corpus_calls: 0 },
    Required { name: "ClearRelation", corpus_calls: 0 },
    Required { name: "Eval", corpus_calls: 1 },
    Required { name: "GetCoopPlayerGuid", corpus_calls: 2 },
    Required { name: "_GC", corpus_calls: 0 },
];

/// `0x005F8F90`: the association comparator, `a op b` on two signed ints. `op` is the byte the filter stores at `+0x20`:
/// `0x21`/`0xA1` `!=`, `0x3C` `<`, `0xBC` `<=`, `0x3D`/`0xBD` `==`, `0x3E` `>`, `0xBE` `>=`; any other byte is false.
pub fn compare_int(op: u8, a: i32, b: i32) -> bool {
    match op {
        0x21 | 0xA1 => a != b,
        0x3C => a < b,
        0xBC => a <= b,
        0x3D | 0xBD => a == b,
        0x3E => a > b,
        0xBE => a >= b,
        _ => false,
    }
}

/// `0x005F90B0`: the relation comparator, `a op b` on two floats, with the same operator bytes as [`compare_int`] (the
/// byte the filter stores at `+0x21`). A NaN on either side answers true for `!=` and false for the other five.
pub fn compare_float(op: u8, a: f32, b: f32) -> bool {
    match op {
        0x21 | 0xA1 => a != b,
        0x3C => a < b,
        0xBC => a <= b,
        0x3D | 0xBD => a == b,
        0x3E => a > b,
        0xBE => a >= b,
        _ => false,
    }
}

/// `0x005F78D0`: the end of `bytes[begin..end]` with trailing C-locale white space (`isspace`: `0x09..=0x0D`, `0x20`)
/// taken off. The scan reads `bytes[end - 1]` downwards and stops at index `begin`, whose byte it never reads; with
/// `end - 1 <= begin` nothing is read and `end` comes back.
pub fn trim_end(bytes: &[u8], begin: usize, end: usize) -> usize {
    let mut end = end;
    let mut i = end.wrapping_sub(1);
    if i <= begin {
        return end;
    }
    while i > begin && matches!(bytes.get(i), Some(0x09..=0x0D | 0x20)) {
        i -= 1;
        end -= 1;
    }
    end
}

/// Object query filters, backed by the real `mercs2_core::ObjectFilterRegistry` on the host: a label
/// boolean-expression predicate (`"Hero||(China&&Vehicle)"`) + explicit include/exclude object sets +
/// a `UsePlayers` flag. `Create`/`Copy` mint handles; the mutators configure the registry filter;
/// `Eval`/`GetObjects` query it against the host's object label store. The filter-graph association/
/// relation cfuncs (0 shipped calls) remain unbacked (see burn-down).
pub fn install(lua: &Lua, host: &SharedHost) -> LuaResult<Installed> {
    let mut b = NsBuilder::new(lua)?;

    // A filter handle is an engine handle like any other, so it leaves as lightuserdata (`crate::guid`)
    // and comes back through `Guid`'s `FromLua`.
    let h = host.clone();
    b.real("Create", lua.create_function(move |_, _: MultiValue| Ok(Guid(h.borrow_mut().object_filter_create())))?)?;
    let h = host.clone();
    b.real("Copy", lua.create_function(move |_, src: Guid| Ok(Guid(h.borrow_mut().object_filter_copy(src.raw()))))?)?;

    // Configuration mutators → the registry filter.
    let h = host.clone();
    b.real("SetFilter", lua.create_function(move |_, (f, expr): (Guid, String)| {
        h.borrow_mut().object_filter_set_expr(f.raw(), &expr);
        Ok(())
    })?)?;
    let h = host.clone();
    b.real("ClearFilter", lua.create_function(move |_, f: Guid| { h.borrow_mut().object_filter_set_expr(f.raw(), ""); Ok(()) })?)?;
    let h = host.clone();
    // Arg 3 is **bExclude**, not bInclude — retail's add primitive clears the include bit when the
    // flag is set (Xbox `0x8247D5AC`: `cmplwi flag,0` → `andc` vs `or`), the PC omitted-arg default
    // is 0, and `mrxtaskobjective.lua` passes `true` from `RemoveTarget` to un-target. The default
    // coincides either way; every explicit argument was inverted before 2026-07-26.
    b.real("AddObject", lua.create_function(move |_, (f, guid, exclude): (Guid, Guid, Option<bool>)| {
        h.borrow_mut().object_filter_add(f.raw(), guid.raw(), exclude.unwrap_or(false));
        Ok(())
    })?)?;
    let h = host.clone();
    b.real("RemoveObject", lua.create_function(move |_, (f, guid): (Guid, Guid)| {
        h.borrow_mut().object_filter_remove(f.raw(), guid.raw());
        Ok(())
    })?)?;
    let h = host.clone();
    b.real("ClearObjects", lua.create_function(move |_, f: Guid| { h.borrow_mut().object_filter_clear(f.raw()); Ok(()) })?)?;
    let h = host.clone();
    b.real("UsePlayers", lua.create_function(move |_, (f, on): (Guid, Option<bool>)| {
        h.borrow_mut().object_filter_use_players(f.raw(), on.unwrap_or(true));
        Ok(())
    })?)?;

    // Evaluators → query the registry filter.
    let h = host.clone();
    // The sequence this returns is iterated straight into other handle slots and then type-checked:
    // `mrxtaskobjectiveaction.lua:21` feeds each element to `Pg.AddContextAction`, and the same
    // objective's `_TargetActioned`/`_TargetDestroyed` gate on `type(uGuid) == "userdata"` (:31, :40)
    // before calling `RemoveTarget`. Integers made both gates fail closed.
    b.real("GetObjects", lua.create_function(move |_, (f, _which): (Guid, Option<bool>)| {
        Ok(h.borrow().object_filter_objects(f.raw()).into_iter().map(Guid).collect::<Vec<_>>())
    })?)?;
    let h = host.clone();
    b.real("Eval", lua.create_function(move |_, (f, guid): (Guid, Guid)| {
        Ok(h.borrow().object_filter_eval(f.raw(), guid.raw()))
    })?)?;
    let h = host.clone();
    b.real("_GC", lua.create_function(move |_, f: Guid| { h.borrow_mut().object_filter_gc(f.raw()); Ok(()) })?)?;

    // The player sentinel in the filter's set (`FUN_005F8790`), else the "no such handle" GUID, which surfaces as nil.
    let h = host.clone();
    b.real(
        "GetCoopPlayerGuid",
        lua.create_function(move |_, f: Guid| Ok(h.borrow().object_filter_coop_player_guid(f.raw()).map(Guid).unwrap_or(Guid::NONE)))?,
    )?;

    // Filter-graph association/relation edges → recorded ObjectFilter commands; nothing reads them.
    super::record_all(&mut b, lua, host, "ObjectFilter", &[
        ("SetAssociation", 0x005F7390), ("ClearAssociation", 0x005F7460), ("SetRelation", 0x005F74E0), ("ClearRelation", 0x005F7650),
    ])?;

    b.install_global(GLOBAL)
}

#[cfg(test)]
mod fn_vectors_script_c037 {
    //! The comparators and the trim against the exe's own bytes: each test reads the vectors file `mercs2_probe
    //! fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`) and compares every row.

    use super::{compare_float, compare_int, trim_end};
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(!v.cases.is_empty());
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} did not return", c.index);
        }
        v
    }

    /// The exe leaves `mov al,dl` / `xor al,al` in the result, so the answer is AL; the upper bytes of EAX are the input's.
    fn al(c: &Case) -> u8 {
        c.output_u32(0).to_le_bytes()[0]
    }

    #[test]
    fn fn_005f8f90_association_comparator() {
        let v = load(include_str!("../../tests/fn_vectors/005f8f90.vec"), "0x005f8f90");
        for c in &v.cases {
            let (a, b, op) = (c.input_u32(0) as i32, c.input_u32(1) as i32, c.input_u32(2) as u8);
            assert_eq!(al(c), u8::from(compare_int(op, a, b)), "case {}: op {op:#x} a {a} b {b}", c.index);
        }
    }

    #[test]
    fn fn_005f90b0_relation_comparator() {
        let v = load(include_str!("../../tests/fn_vectors/005f90b0.vec"), "0x005f90b0");
        for c in &v.cases {
            let (op, a, b) = (c.input_u32(0) as u8, c.input_f32(1), c.input_f32(2));
            assert_eq!(al(c), u8::from(compare_float(op, a, b)), "case {}: op {op:#x} a {a:?} b {b:?}", c.index);
        }
    }

    fn trim_rows(text: &str) -> usize {
        let v = load(text, "0x005f78d0");
        for c in &v.cases {
            let end_in = c.input_u32(0);
            let begin_in = c.input_u32(1);
            let buf = &c.inputs[2];
            // The spec points `end` 16 bytes into the buffer; `begin` is `end_in - begin_in` bytes below it.
            let base = end_in - 16;
            let got = trim_end(buf, (begin_in - base) as usize, 16);
            assert_eq!(c.output_u32(0), base + got as u32, "case {}", c.index);
            assert_eq!(c.outputs[1], *buf, "case {}: the function writes no byte", c.index);
        }
        v.cases.len()
    }

    #[test]
    fn fn_005f78d0_trim_end() {
        assert_eq!(trim_rows(include_str!("../../tests/fn_vectors/005f78d0.vec")), 32);
        assert_eq!(trim_rows(include_str!("../../tests/fn_vectors/005f78d0_empty.vec")), 8);
    }
}
