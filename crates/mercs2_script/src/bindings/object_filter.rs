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

use mercs2_luac::rt::{Lua, MultiValue, Result as LuaResult, Value};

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

pub use mercs2_core::object_filter::trim_end;

/// The Lua value of the host filter `handle`, as `Create` (`0x005F6CF0` -> `0x005F7970`, body `0x02476530`) makes
/// one: a full userdata (`0x0085E100`) with the metatable the global `_OFMETATABLE` holds at that moment, so that
/// `type` answers `userdata`, two filters are equal only when they are one, and `f:Eval(g)` finds `ObjectFilter.Eval`.
/// Zero, no filter, is nil. The VM holds the userdata for its whole life ([`Lua::create_handle_userdata`]), so
/// `_OFMETATABLE.__gc` is never run: an event registration keeps only the handle.
fn filter_value(lua: &Lua, handle: u64) -> LuaResult<Value> {
    if handle == 0 {
        return Ok(Value::Nil);
    }
    let handle = u32::try_from(handle)
        .map_err(|_| mercs2_luac::rt::Error::RuntimeError(format!("ObjectFilter handle {handle:#x} is above 32 bits")))?;
    let metatable = match lua.globals().get::<Value>("_OFMETATABLE")? {
        Value::Table(t) => Some(t),
        _ => None,
    };
    lua.create_handle_userdata(handle, metatable.as_ref())
}

/// Argument `i` read as a handle the way `0x0059FF50` accepts one here: a userdata, light or full. Anything else is
/// `None`.
fn handle(args: &MultiValue, i: usize) -> Option<u64> {
    let value = args.get(i);
    matches!(value, Value::LightUserData(_)).then(|| Guid::from_value(&value).raw())
}

/// Argument `i` as the boolean reader `0x0059F6D0` reads it: a boolean, or `false` for an explicit nil; `None` for an
/// absent argument or any other type.
fn flag(args: &MultiValue, i: usize) -> Option<bool> {
    if i >= args.len() {
        return None;
    }
    match args.get(i) {
        Value::Boolean(b) => Some(b),
        Value::Nil => Some(false),
        _ => None,
    }
}

/// `GetObjects` for a selector that lists excluded entries: the host has no query for them.
fn unlisted_entries() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        eprintln!("[unported] 0x005F86A0 ObjectFilter.GetObjects: the excluded entries are not listed (no host query)")
    });
}

/// Object query filters, backed by the real `mercs2_core::ObjectFilterRegistry` on the host: a label
/// boolean-expression predicate (`"Hero||(China&&Vehicle)"`) + explicit include/exclude object sets +
/// a `UsePlayers` flag. `Create`/`Copy` mint handles; the mutators configure the registry filter;
/// `Eval`/`GetObjects` query it against the host's object label store. The filter-graph association/
/// relation cfuncs (0 shipped calls) remain unbacked (see burn-down).
pub fn install(lua: &Lua, host: &SharedHost) -> LuaResult<Installed> {
    let mut b = NsBuilder::new(lua)?;

    // A filter leaves as a full userdata ([`filter_value`]). Every cfunc reads its handles with `0x0059FF50`: an
    // argument that is not a userdata answers one nil ([`handle`]), and a mutator that ran answers `true`.
    let h = host.clone();
    b.real("Create", lua.create_function(move |lua, _: MultiValue| {
        let filter = h.borrow_mut().object_filter_create();
        filter_value(lua, filter)
    })?)?;
    let h = host.clone();
    b.real("Copy", lua.create_function(move |lua, args: MultiValue| {
        let Some(src) = handle(&args, 0) else { return Ok(Value::Nil) };
        let copy = h.borrow_mut().object_filter_copy(src);
        filter_value(lua, copy)
    })?)?;

    // Configuration mutators → the registry filter.
    let h = host.clone();
    b.real("SetFilter", lua.create_function(move |lua, args: MultiValue| {
        let Some(f) = handle(&args, 0) else { return Ok(Value::Nil) };
        // `0x0059FA40`: a string, or a number as its text.
        let Some(expr) = lua.coerce_string(args.get(1))? else { return Ok(Value::Nil) };
        h.borrow_mut().object_filter_set_expr(f, &expr.to_string_lossy());
        Ok(Value::Boolean(true))
    })?)?;
    let h = host.clone();
    b.real("ClearFilter", lua.create_function(move |_, args: MultiValue| {
        let Some(f) = handle(&args, 0) else { return Ok(Value::Nil) };
        h.borrow_mut().object_filter_set_expr(f, "");
        Ok(Value::Boolean(true))
    })?)?;
    let h = host.clone();
    // Arg 3 is **bExclude**, not bInclude — retail's add primitive clears the include bit when the
    // flag is set (Xbox `0x8247D5AC`: `cmplwi flag,0` → `andc` vs `or`), the PC omitted-arg default
    // is 0, and `mrxtaskobjective.lua` passes `true` from `RemoveTarget` to un-target. The default
    // coincides either way; every explicit argument was inverted before 2026-07-26.
    b.real("AddObject", lua.create_function(move |_, args: MultiValue| {
        let (Some(f), Some(guid)) = (handle(&args, 0), handle(&args, 1)) else { return Ok(Value::Nil) };
        h.borrow_mut().object_filter_add(f, guid, flag(&args, 2) == Some(true));
        Ok(Value::Boolean(true))
    })?)?;
    let h = host.clone();
    b.real("RemoveObject", lua.create_function(move |_, args: MultiValue| {
        let (Some(f), Some(guid)) = (handle(&args, 0), handle(&args, 1)) else { return Ok(Value::Nil) };
        h.borrow_mut().object_filter_remove(f, guid);
        Ok(Value::Boolean(true))
    })?)?;
    let h = host.clone();
    b.real("ClearObjects", lua.create_function(move |_, args: MultiValue| {
        let Some(f) = handle(&args, 0) else { return Ok(Value::Nil) };
        h.borrow_mut().object_filter_clear(f);
        Ok(Value::Boolean(true))
    })?)?;
    let h = host.clone();
    // `0x005F72E0`: "use players" is the any-character sentinel added to the object set; there is no removal. An absent
    // argument, or one that is neither a boolean nor nil, adds it; `false` and an explicit nil do nothing.
    // `mrxtaskobjective.lua:22` passes `tConfig.bTgtPlayers`, which no shipped mission sets.
    b.real("UsePlayers", lua.create_function(move |_, args: MultiValue| {
        let Some(f) = handle(&args, 0) else { return Ok(Value::Nil) };
        if flag(&args, 1) != Some(false) {
            h.borrow_mut().object_filter_add(f, mercs2_player::roster::ANY_CHARACTER_SENTINEL, false);
        }
        Ok(Value::Boolean(true))
    })?)?;

    // Evaluators → query the registry filter.
    let h = host.clone();
    // The sequence this returns is iterated straight into other handle slots and then type-checked:
    // `mrxtaskobjectiveaction.lua:21` feeds each element to `Pg.AddContextAction`, and the same
    // objective's `_TargetActioned`/`_TargetDestroyed` gate on `type(uGuid) == "userdata"` (:31, :40)
    // before calling `RemoveTarget`. Integers made both gates fail closed.
    //
    // `0x005F7130`: `false` (an explicit nil too) lists the included entries, `true` the excluded ones, no argument
    // both. Every shipped call passes `false`.
    b.real("GetObjects", lua.create_function(move |lua, args: MultiValue| {
        let Some(f) = handle(&args, 0) else { return Ok(MultiValue::from_vec(vec![Value::Nil])) };
        let selector = flag(&args, 1);
        if selector == Some(true) {
            unlisted_entries();
            return Ok(MultiValue::new());
        }
        if selector.is_none() {
            unlisted_entries();
        }
        let h = h.borrow();
        let mut objects = h.object_filter_objects(f);
        // The set iterator `0x02474020` goes on past a set that holds a player sentinel with the players' characters.
        if h.object_filter_coop_player_guid(f).is_some() {
            if let Some(world) = h.player_world_ref() {
                objects.extend(mercs2_core::object_filter::player_entries(
                    mercs2_player::roster::REPORTED_MAX_PLAYERS as usize,
                    |i| world.roster.get(i as u32).filter(|p| p.is_joined()).map(|p| p.character),
                ));
            }
        }
        let table = lua.create_sequence_from(objects.into_iter().map(Guid))?;
        Ok(MultiValue::from_vec(vec![Value::Table(table)]))
    })?)?;
    let h = host.clone();
    b.real("Eval", lua.create_function(move |_, args: MultiValue| {
        let (Some(f), Some(guid)) = (handle(&args, 0), handle(&args, 1)) else { return Ok(Value::Nil) };
        Ok(Value::Boolean(h.borrow().object_filter_eval(f, guid)))
    })?)?;
    let h = host.clone();
    // The metamethod signature: no value, except the nil of a bad argument.
    b.real("_GC", lua.create_function(move |_, args: MultiValue| {
        let Some(f) = handle(&args, 0) else { return Ok(MultiValue::from_vec(vec![Value::Nil])) };
        h.borrow_mut().object_filter_gc(f);
        Ok(MultiValue::new())
    })?)?;

    // The player sentinel in the filter's set (`FUN_005F8790`), else the "no such handle" GUID, which surfaces as nil.
    let h = host.clone();
    b.real(
        "GetCoopPlayerGuid",
        lua.create_function(move |_, args: MultiValue| {
            let Some(f) = handle(&args, 0) else { return Ok(Guid::NONE) };
            Ok(h.borrow().object_filter_coop_player_guid(f).map(Guid).unwrap_or(Guid::NONE))
        })?,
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
