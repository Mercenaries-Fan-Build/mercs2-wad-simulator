//! Tests for the safe layer.
//!
//! Weighted toward what fails *silently*: the `longjmp`/panic boundary, stack balance, ref
//! lifetimes, and the f32 numeric model. A binding layer that leaks a stack slot per call works
//! fine in a unit test and dies after an hour of gameplay.

use super::*;
use crate::sys;

/// Stack depth, for the balance assertions. A layer that returns the right answer while growing
/// the stack every call is broken in the way that takes longest to find.
fn top(lua: &Lua) -> i32 {
    unsafe { sys::lua_gettop(lua.state()) }
}

/// The balance guard must actually fire. Every entry point carries one, and 38 passing tests
/// prove nothing if the assertion can't trip — so unbalance the stack deliberately and check.
#[test]
#[cfg(debug_assertions)]
#[should_panic(expected = "left the Lua stack")]
fn the_balance_guard_detects_a_leaked_slot() {
    let lua = Lua::new().unwrap();
    let _balance = Balance::new(&lua, "deliberate leak");
    // SAFETY: pushing one value; the guard is expected to catch that we never pop it.
    unsafe {
        lua.reserve(1);
        sys::lua_pushnil(lua.state());
    }
}

/// A handle userdata is a userdata to Lua and its tagged bits to Rust, and pushing the bits gives the same userdata.
#[test]
fn a_handle_userdata_reads_as_its_bits_and_pushes_as_itself() {
    let lua = Lua::new().unwrap();
    let mt: Table = lua.load("return { __index = { name = function() return 'n' end } }").eval().unwrap();
    let made = lua.create_handle_userdata(7, Some(&mt)).unwrap();
    let Value::LightUserData(bits) = made else { panic!("{made:?}") };
    assert_eq!(bits.0 as usize as u64, HANDLE_TAG | 7);
    assert_eq!(handle_of(bits), Some(7));
    lua.globals().set("a", made.clone()).unwrap();
    lua.globals().set("again", made).unwrap();
    lua.globals().set("b", lua.create_handle_userdata(8, None).unwrap()).unwrap();
    let ok: bool = lua
        .load("return type(a) == 'userdata' and a == again and a ~= b and a:name() == 'n' and getmetatable(b) == nil")
        .eval()
        .unwrap();
    assert!(ok);
    // Read from the VM it is the bits again, directly and out of a table.
    for src in ["return a", "return ({ a })[1]"] {
        let v: Value = lua.load(src).eval().unwrap();
        assert!(matches!(v, Value::LightUserData(u) if u == bits), "{src}: {v:?}");
    }
    assert_eq!(top(&lua), 0);
}

/// Only the handle userdata read as handles: another userdata stays unmodelled, and a light userdata with the tag but
/// no userdata behind it stays light.
#[test]
fn other_userdata_and_untracked_bits_are_untouched() {
    let lua = Lua::new().unwrap();
    lua.create_handle_userdata(1, None).unwrap();
    let other: Value = lua.load("return newproxy()").eval().unwrap();
    assert!(matches!(other, Value::Other(_, "userdata")), "{other:?}");
    let bits = LightUserData((HANDLE_TAG | 99) as usize as *mut std::ffi::c_void);
    lua.globals().set("g", bits).unwrap();
    let same: Value = lua.globals().get("g").unwrap();
    assert!(matches!(same, Value::LightUserData(u) if u == bits), "{same:?}");
    let light: LightUserData = lua.globals().get("g").unwrap();
    assert_eq!(light, bits);
    assert_eq!(handle_of(LightUserData(99 as *mut std::ffi::c_void)), None);
}

/// A handle userdata is never collected, and closing the state runs no `__gc` of one, while it does run that of any
/// other userdata.
#[test]
fn a_handle_userdata_is_never_finalised() {
    let file = std::env::temp_dir().join(format!("mercs2-handle-gc-{}", std::process::id()));
    let _ = std::fs::remove_file(&file);
    let path = file.to_str().unwrap().replace('\\', "/");
    let lua = Lua::new().unwrap();
    lua.globals().set("PATH", path.as_str()).unwrap();
    let mt: Table = lua
        .load("return { __gc = function() local f = io.open(PATH, 'a') f:write('handle ') f:close() end }")
        .eval()
        .unwrap();
    lua.create_handle_userdata(3, Some(&mt)).unwrap();
    lua.load("collectgarbage('collect') collectgarbage('collect')").exec().unwrap();
    assert!(!file.exists(), "collected while the state lived");
    lua.load(
        "keep = newproxy(true) \
         getmetatable(keep).__gc = function() local f = io.open(PATH, 'a') f:write('other ') f:close() end",
    )
    .exec()
    .unwrap();
    drop(mt);
    drop(lua);
    let ran = std::fs::read_to_string(&file).unwrap_or_default();
    let _ = std::fs::remove_file(&file);
    assert_eq!(ran, "other ");
}

#[test]
fn evaluates_and_returns_a_number() {
    let lua = Lua::new().unwrap();
    let n: f32 = lua.load("return 6 * 7").eval().unwrap();
    assert_eq!(n, 42.0);
    assert_eq!(top(&lua), 0, "stack must be balanced");
}

#[test]
fn globals_round_trip() {
    let lua = Lua::new().unwrap();
    lua.globals().set("greeting", "hola").unwrap();
    let s: String = lua.load("return greeting").eval().unwrap();
    assert_eq!(s, "hola");
    let via_get: String = lua.globals().get("greeting").unwrap();
    assert_eq!(via_get, "hola");
    assert_eq!(top(&lua), 0);
}

#[test]
fn rust_function_is_callable_from_lua() {
    let lua = Lua::new().unwrap();
    let f = lua.create_function(|_, (a, b): (f32, f32)| Ok(a + b)).unwrap();
    lua.globals().set("add", f).unwrap();
    let n: f32 = lua.load("return add(2, 3)").eval().unwrap();
    assert_eq!(n, 5.0);
    assert_eq!(top(&lua), 0);
}

/// Trailing arguments the caller omitted must arrive as `None`, because the game's Lua calls
/// engine functions with optional tails constantly.
#[test]
fn missing_trailing_arguments_decode_as_none() {
    let lua = Lua::new().unwrap();
    let f = lua
        .create_function(|_, (a, b): (String, Option<String>)| {
            Ok(format!("{a}/{}", b.unwrap_or_else(|| "default".into())))
        })
        .unwrap();
    lua.globals().set("j", f).unwrap();
    assert_eq!(
        lua.load("return j('x')").eval::<String>().unwrap(),
        "x/default"
    );
    assert_eq!(
        lua.load("return j('x', 'y')").eval::<String>().unwrap(),
        "x/y"
    );
}

/// A binding returning `Err` must surface as a catchable Lua error, not a process abort.
#[test]
fn binding_error_becomes_a_lua_error() {
    let lua = Lua::new().unwrap();
    let f = lua
        .create_function(|_, ()| -> Result<()> { Err(Error::RuntimeError("nope".into())) })
        .unwrap();
    lua.globals().set("boom", f).unwrap();

    let (ok, msg): (bool, String) = lua.load("return pcall(boom)").call(()).unwrap();
    assert!(!ok, "pcall must report failure");
    assert!(msg.contains("nope"), "message must survive: {msg}");
    assert_eq!(top(&lua), 0);
}

/// The hazard the trampoline exists for: a Rust `panic!` must be converted at the boundary, never
/// unwound into C. If this regresses the process aborts rather than failing the test.
#[test]
fn panic_in_a_binding_is_converted_not_unwound() {
    let lua = Lua::new().unwrap();
    let f = lua
        .create_function(|_, ()| -> Result<()> { panic!("deliberate") })
        .unwrap();
    lua.globals().set("panicky", f).unwrap();

    let (ok, msg): (bool, String) = lua.load("return pcall(panicky)").call(()).unwrap();
    assert!(!ok);
    assert!(msg.contains("deliberate"), "panic payload must reach Lua: {msg}");
    // The VM must still be usable afterwards.
    assert_eq!(lua.load("return 1 + 1").eval::<f32>().unwrap(), 2.0);
}

/// An error raised *by Lua* and caught by our `pcall` wrapper must not leave the stack dirty —
/// this is the leak that only shows up after thousands of failed calls.
#[test]
fn repeated_errors_do_not_grow_the_stack() {
    let lua = Lua::new().unwrap();
    let base = top(&lua);
    for _ in 0..200 {
        let e = lua.load("error('x')").exec().unwrap_err();
        assert!(matches!(e, Error::RuntimeError(_)));
    }
    assert_eq!(top(&lua), base, "each failed call must clean up after itself");
}

#[test]
fn repeated_successful_calls_do_not_grow_the_stack() {
    let lua = Lua::new().unwrap();
    let f = lua.create_function(|_, n: f32| Ok(n * 2.0)).unwrap();
    lua.globals().set("dbl", f).unwrap();
    let base = top(&lua);
    for i in 0..200 {
        let n: f32 = lua.load("return dbl(21)").eval().unwrap();
        assert_eq!(n, 42.0, "iteration {i}");
    }
    assert_eq!(top(&lua), base);
}

/// `set_environment` is the module system's primitive — a chunk's bare `function Foo()` must land
/// in the supplied table and NOT in globals. This is `lua_setfenv`, native in 5.1.
#[test]
fn set_environment_scopes_a_chunks_globals() {
    let lua = Lua::new().unwrap();
    let env = lua.create_table().unwrap();
    // Fall through to the real globals, exactly as the module loader does.
    let mt = lua.create_table().unwrap();
    mt.set("__index", lua.globals()).unwrap();
    env.set_metatable(Some(mt)).unwrap();

    lua.load("function Init() return 7 end  MODULE_LOCAL = 1")
        .set_environment(env.clone())
        .exec()
        .unwrap();

    assert!(env.get::<Function>("Init").is_ok(), "Init lands in the module env");
    assert!(
        matches!(lua.globals().get::<Value>("MODULE_LOCAL").unwrap(), Value::Nil),
        "the module must not leak into globals"
    );
    let seven: f32 = env.get::<Function>("Init").unwrap().call(()).unwrap();
    assert_eq!(seven, 7.0);
}

/// `__index` fallthrough must actually resolve, and clearing the metatable must undo it. This is
/// the mechanism behind both `import` (env → `_G`) and `inherit(base)` (module → base module).
#[test]
fn metatable_index_chains_and_clears() {
    let lua = Lua::new().unwrap();
    let base = lua.create_table().unwrap();
    base.set("Shared", "from-base").unwrap();

    let derived = lua.create_table().unwrap();
    let mt = lua.create_table().unwrap();
    mt.set("__index", base).unwrap();
    derived.set_metatable(Some(mt)).unwrap();

    assert_eq!(derived.get::<String>("Shared").unwrap(), "from-base");
    // `raw_get` must NOT see through the chain — that distinction is why both exist.
    assert!(matches!(derived.raw_get::<Value>("Shared").unwrap(), Value::Nil));
    assert!(derived.get_metatable().is_some());

    derived.set_metatable(None).unwrap();
    assert!(derived.get_metatable().is_none());
    assert!(matches!(derived.get::<Value>("Shared").unwrap(), Value::Nil));
    assert_eq!(top(&lua), 0);
}

#[test]
fn create_string_interns_bytes() {
    let lua = Lua::new().unwrap();
    let s = lua.create_string("pmc_hum_mattias").unwrap();
    assert_eq!(s.to_string_lossy(), "pmc_hum_mattias");
    // Non-UTF-8 must survive: Lua strings are byte strings.
    let raw = lua.create_string([0xffu8, 0x00, 0x41]).unwrap();
    assert_eq!(raw.as_bytes(), vec![0xff, 0x00, 0x41]);
    assert_eq!(top(&lua), 0);
}

/// Handles must cross losslessly at full pointer width — the reason GUIDs are lightuserdata and
/// not numbers.
#[test]
fn lightuserdata_survives_a_round_trip_through_lua() {
    let lua = Lua::new().unwrap();
    let p = LightUserData(0xDEAD_BEEF_1234_5678u64 as usize as *mut std::ffi::c_void);
    let f = lua.create_function(move |_, h: LightUserData| Ok(h)).unwrap();
    lua.globals().set("echo", f).unwrap();
    lua.globals().set("handle", p).unwrap();
    let back: LightUserData = lua.load("return echo(handle)").eval().unwrap();
    assert_eq!(back, p);
}

/// The f32 model, pinned. Retail's `lua_Number` was float, so this loss IS the game's arithmetic —
/// the test exists so nobody "fixes" it to f64 later.
#[test]
fn numbers_are_single_precision_by_design() {
    let lua = Lua::new().unwrap();
    // 2^24+1 is the first integer f32 cannot represent.
    let n: f64 = lua.load("return 16777217").eval().unwrap();
    assert_eq!(n, 16777216.0, "f32 rounds 2^24+1 down — this is retail behaviour");

    // The ~1e9 cash clamp the script host mentions: representable, but not to the unit.
    let cash: f64 = lua.load("return 1000000001").eval().unwrap();
    assert_ne!(cash, 1000000001.0, "beyond 2^24 the unit digit is not preserved");
}

#[test]
fn tables_read_write_and_enumerate() {
    let lua = Lua::new().unwrap();
    let t: Table = lua.load("return {10, 20, 30, name = 'kit'}").eval().unwrap();
    assert_eq!(t.len(), 3);
    assert_eq!(t.get::<String>("name").unwrap(), "kit");

    let seq: Vec<f32> = t.sequence_values::<f32>().collect::<Result<_>>().unwrap();
    assert_eq!(seq, vec![10.0, 20.0, 30.0]);

    t.set("added", true).unwrap();
    assert!(t.get::<bool>("added").unwrap());

    let pairs = t.pairs::<Value, Value>().collect::<Result<Vec<_>>>().unwrap();
    assert_eq!(pairs.len(), 5, "3 array + name + added");
    assert_eq!(top(&lua), 0);
}

/// `Variadic` forwards an argument vector plus a trailing value — the `dynamic_import` shape,
/// `fCallback(unpack(tArgs), mModule)`.
#[test]
fn variadic_forwards_arguments_in_order() {
    let lua = Lua::new().unwrap();
    let f: Function = lua
        .load("return function(...) local t = {...} return #t, t[1], t[3] end")
        .eval()
        .unwrap();
    let vals: Vec<Value> = vec![Value::Number(1.0), Value::Number(2.0), Value::Number(3.0)];
    let (count, first, third): (f32, f32, f32) =
        f.call(Variadic::from_iter(vals)).unwrap();
    assert_eq!((count, first, third), (3.0, 1.0, 3.0));
}

/// A handle must keep the VM alive on its own, or a `Table` outliving its `Lua` dangles.
#[test]
fn a_table_outlives_the_lua_handle_it_came_from() {
    let t = {
        let lua = Lua::new().unwrap();
        lua.load("return {v = 99}").eval::<Table>().unwrap()
    };
    assert_eq!(t.get::<f32>("v").unwrap(), 99.0);
}

/// Registry refs must be released, or every value ever seen leaks for the VM's lifetime.
#[test]
fn dropped_handles_release_their_registry_slots() {
    let lua = Lua::new().unwrap();
    let before = registry_len(&lua);
    for _ in 0..500 {
        let t: Table = lua.load("return {}").eval().unwrap();
        let _ = t.len();
    }
    let after = registry_len(&lua);
    assert!(
        after <= before + 8,
        "registry grew {before} → {after}; refs are not being unref'd"
    );
}

/// Count the registry's array part — a proxy for outstanding `luaL_ref` slots.
fn registry_len(lua: &Lua) -> usize {
    unsafe {
        sys::lua_checkstack(lua.state(), 1);
        sys::lua_pushvalue(lua.state(), sys::LUA_REGISTRYINDEX);
        let n = sys::lua_objlen(lua.state(), -1);
        sys::lua_pop(lua.state(), 1);
        n
    }
}

/// Errors from a syntactically invalid chunk must be classified, and must name the chunk.
#[test]
fn syntax_errors_are_reported_with_the_chunk_name() {
    let lua = Lua::new().unwrap();
    let e = lua
        .load("function oops(")
        .set_name("@wifpmcinterior")
        .exec()
        .unwrap_err();
    match e {
        Error::SyntaxError(m) => assert!(m.contains("wifpmcinterior"), "{m}"),
        other => panic!("expected a syntax error, got {other:?}"),
    }
}

/// The 5.1 natives that replace the 5.4 compat prelude, exercised through the safe layer.
#[test]
fn lua_51_natives_the_corpus_uses_are_reachable() {
    let lua = Lua::new().unwrap();
    let n: f32 = lua.load("return table.getn({1,2,3,4})").eval().unwrap();
    assert_eq!(n, 4.0, "table.getn — 112 corpus uses");

    let (a, b): (f32, f32) = lua.load("return unpack({8, 9})").call(()).unwrap();
    assert_eq!((a, b), (8.0, 9.0), "unpack — 76 corpus uses");

    // getfenv/setfenv (18 uses) and the implicit `arg` table, together.
    let v: f32 = lua
        .load("local function f(...) return arg.n end return f(1,2,3)")
        .eval()
        .unwrap();
    assert_eq!(v, 3.0, "implicit vararg `arg` table");
}

/// One script, run in a fresh state, that keys a table by every object type Lua hashes by
/// identity (tables, Lua closures, C closures, coroutines, full userdata) and returns the `pairs`
/// order as the creation indices of the keys. Before every key it calls `churn(i)`, which the
/// caller binds to a host allocator pattern: the script itself is identical in every state.
const OBJECT_KEY_ORDER: &str = r#"
    local t = {}
    for i = 1, 96 do
        churn(i)
        local kind, k = i % 5
        if kind == 0 then k = {}
        elseif kind == 1 then k = function() return i end
        elseif kind == 2 then k = string.gmatch("", "")
        elseif kind == 3 then k = coroutine.create(function() end)
        else k = newproxy(false) end
        t[k] = i
    end
    local out = {}
    for _, i in pairs(t) do out[#out + 1] = i end
    return table.concat(out, ",")
"#;

/// Run [`OBJECT_KEY_ORDER`] with `churn(i)` holding `pattern(i)` freshly malloc'd blocks alive, so
/// the system allocator hands the VM different addresses for the same objects in each run.
fn object_key_order(pattern: fn(u32) -> Vec<usize>) -> String {
    let lua = Lua::new().unwrap();
    let held: std::rc::Rc<std::cell::RefCell<Vec<Vec<u8>>>> = Default::default();
    let sink = held.clone();
    let churn = lua
        .create_function(move |_, i: f32| {
            for size in pattern(i as u32) {
                sink.borrow_mut().push(vec![0xA5u8; size]);
            }
            Ok(())
        })
        .unwrap();
    lua.globals().set("churn", churn).unwrap();
    let order: String = lua.load(OBJECT_KEY_ORDER).eval().unwrap();
    assert_eq!(order.split(',').count(), 96, "every key must be visited once: {order}");
    order
}

/// `pairs` over keys hashed by object identity visits them in the same order whatever addresses
/// the allocator returned: `mainposition` (`vendor/ltable.c`) hashes those keys by the creation
/// id each object gets from its state's counter, not by `IntPoint` of the address. Three states,
/// three different host allocation patterns interleaved with the script's own allocations, one
/// order. Under address hashing this test fails: the order follows where malloc put each object.
#[test]
fn pairs_order_over_object_keys_does_not_depend_on_allocation_addresses() {
    fn quiet(_: u32) -> Vec<usize> {
        Vec::new()
    }
    fn small_blocks(i: u32) -> Vec<usize> {
        vec![16 + 16 * (i as usize * 7 % 5); 1 + (i as usize % 3)]
    }
    fn mixed_blocks(i: u32) -> Vec<usize> {
        (0..(i as usize * 5 % 4)).map(|j| 24 + 40 * j + (i as usize % 7) * 8).collect()
    }

    let reference = object_key_order(quiet);
    // A different heap state before the second VM exists, too.
    let _ballast: Vec<Vec<u8>> = (0..257).map(|n| vec![0u8; 8 + n % 96]).collect();
    let small = object_key_order(small_blocks);
    let mixed = object_key_order(mixed_blocks);
    assert_eq!(small, reference, "host allocation pattern changed the pairs order");
    assert_eq!(mixed, reference, "host allocation pattern changed the pairs order");
}

/// Values this layer does not model must still round-trip untouched rather than becoming nil.
#[test]
fn unmodelled_values_round_trip_losslessly() {
    let lua = Lua::new().unwrap();
    let f = lua.create_function(|_, v: Value| Ok(v)).unwrap();
    lua.globals().set("echo", f).unwrap();
    let same: bool = lua
        .load("local co = coroutine.create(function() end) return echo(co) == co")
        .eval()
        .unwrap();
    assert!(same, "a thread must survive a Rust binding unchanged");
}

fn limited(n: u32) -> Lua {
    let lua = Lua::new().unwrap();
    lua.limit_instructions(std::num::NonZeroU32::new(n).unwrap());
    lua
}

#[test]
fn a_script_under_its_instruction_limit_runs() {
    let n: f32 = limited(10_000).load("local n = 0 for i = 1, 100 do n = n + i end return n").eval().unwrap();
    assert_eq!(n, 5050.0);
}

#[test]
fn a_script_that_never_ends_stops_at_its_instruction_limit() {
    let lua = limited(10_000);
    let e = lua.load("while true do end").exec().unwrap_err();
    assert!(e.to_string().contains("instruction limit"), "{e}");
    assert_eq!(top(&lua), 0, "stack must be balanced");
}

/// Both calls count against the one limit.
#[test]
fn the_instruction_limit_is_for_everything_the_vm_runs() {
    let lua = limited(10_000);
    let f = lua.load("for i = 1, 3000 do end").into_function().unwrap();
    f.call::<()>(()).unwrap();
    f.call::<()>(()).unwrap();
    f.call::<()>(()).unwrap();
    assert!(f.call::<()>(()).is_err());
}

#[test]
fn a_script_cannot_catch_its_way_past_the_instruction_limit() {
    let e = limited(10_000).load("while true do pcall(function() while true do end end) end").exec().unwrap_err();
    assert!(e.to_string().contains("instruction limit"), "{e}");
}
