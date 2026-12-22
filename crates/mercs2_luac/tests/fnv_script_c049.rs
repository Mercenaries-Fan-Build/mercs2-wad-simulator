//! The exe's statically linked Lua 5.1 (lapi.c, ldebug.c, lobject.c) against the vendored C Lua of this crate.
//!
//! Each test reads the vectors file `mercs2_probe fn-vectors` wrote for one exe function (`tests/fn_vectors/<va>.yaml` ->
//! `<va>.vec`: the exe's machine code run in the emulator on the spec's cases), builds the same Lua-level state on a real
//! `lua_State` of the vendored C (through `sys`), calls the vendored function and compares what Lua can observe: the returned
//! value, the type and value found at an index, the call-frame index of a stack level. The exe's `lua_State` block is 32-bit
//! and the vendored one is a 64-bit allocation: their memory is never compared, only these observations.
//!
//! A row where the two differ is not hidden: the test of the function skips the case numbers listed in its `*_DIFFERS`
//! table, and a second test (`..._known_difference`) asserts that each listed case still differs, with the two values.
//! Regenerate a file with `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> [--dump <dump>]
//! --out tests/fn_vectors/<va>.vec` (the specs say which need `--dump`).

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file, check it is for `function` and for the image above, and that every case returned.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(!v.cases.is_empty(), "the vectors file has cases");
        let other = v.cases.iter().filter(|c| c.end != End::Returned).count();
        assert_eq!(other, 0, "every case must return");
        v
    }

    /// The little-endian word at byte `off` of a captured block.
    pub fn word_at(block: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(block[off..off + 4].try_into().expect("a word is 4 bytes"))
    }

    /// Run `check` on every case. A case in `differs` must fail the check (the known difference); every other case must
    /// pass. Returns the number of cases compared that agreed.
    pub fn compare(v: &Vectors, differs: &[u32], check: impl Fn(&Case) -> Result<(), String>) -> usize {
        let mut bad = Vec::new();
        let mut agreed = 0;
        for c in &v.cases {
            let known = differs.contains(&c.index);
            match (check(c), known) {
                (Ok(()), false) => agreed += 1,
                (Err(e), false) => bad.push(format!("case {}: {e}", c.index)),
                (Ok(()), true) => bad.push(format!("case {} is listed as a known difference but agrees", c.index)),
                (Err(_), true) => {}
            }
        }
        assert!(bad.is_empty(), "{} rows differ:\n{}", bad.len(), bad.join("\n"));
        agreed
    }

    /// The known differences: for each `(case, exe value, vendored value)` the case's `(exe, vendored)` pair must be exactly that
    /// and the two must differ. A vendored value of `None` is one the host's C library or integer width decides: it must
    /// differ from the exe's and is not pinned.
    pub fn differences(v: &Vectors, expected: &[(u32, i64, Option<i64>)], pair: impl Fn(&Case) -> (i64, i64)) {
        for (i, exe, vendored) in expected {
            let c = v.cases.iter().find(|c| c.index == *i).expect("a listed case exists");
            let (e, p) = pair(c);
            assert_eq!(e, *exe, "case {i}: the exe's value");
            assert_ne!(e, p, "case {i} no longer differs");
            if let Some(p_want) = vendored {
                assert_eq!(p, *p_want, "case {i}: the vendored value");
            }
        }
    }

    /// The case numbers of a `differences` table.
    pub fn numbers(expected: &[(u32, i64, Option<i64>)]) -> Vec<u32> {
        expected.iter().map(|e| e.0).collect()
    }
}

/// The vendored VM, driven through `sys`.
mod port {
    use mercs2_luac::sys::*;
    use std::cell::Cell;
    use std::os::raw::{c_int, c_void};

    /// One Lua value of the exe's stack, rebuilt on the vendored state.
    #[derive(Clone, Debug)]
    pub enum Slot {
        Nil,
        Bool(bool),
        Light(usize),
        Num(u32),
        Str(Vec<u8>),
        Table,
        Func,
        Userdata(usize),
        Thread,
    }

    pub struct State(pub *mut lua_State);

    impl State {
        pub fn new() -> State {
            // SAFETY: a fresh state; no library is opened, no panic function runs in these tests.
            State(unsafe { luaL_newstate() })
        }
    }

    impl Drop for State {
        fn drop(&mut self) {
            // SAFETY: the state is ours and nothing refers to it any more.
            unsafe { lua_close(self.0) }
        }
    }

    unsafe extern "C-unwind" fn noop(_l: *mut lua_State) -> c_int {
        0
    }

    /// Push `s` on `l`'s stack.
    pub unsafe fn push(l: *mut lua_State, s: &Slot) {
        match s {
            Slot::Nil => lua_pushnil(l),
            Slot::Bool(b) => lua_pushboolean(l, *b as c_int),
            Slot::Light(p) => lua_pushlightuserdata(l, *p as *mut c_void),
            Slot::Num(bits) => lua_pushnumber(l, f32::from_bits(*bits)),
            Slot::Str(b) => lua_pushlstring(l, b.as_ptr().cast(), b.len()),
            Slot::Table => lua_createtable(l, 0, 0),
            Slot::Func => lua_pushcclosure(l, noop, 0),
            Slot::Userdata(n) => {
                lua_newuserdata(l, *n);
            }
            Slot::Thread => {
                lua_pushthread(l);
            }
        }
    }

    pub unsafe fn push_all(l: *mut lua_State, slots: &[Slot]) {
        for s in slots {
            push(l, s);
        }
    }

    thread_local! {
        static BODY: Cell<*mut c_void> = const { Cell::new(std::ptr::null_mut()) };
        static DEPTH: Cell<u32> = const { Cell::new(0) };
    }

    /// The C function the frames run: nested `depth` deep, the innermost calls the body with the frame's own stack.
    unsafe extern "C-unwind" fn tramp(l: *mut lua_State) -> c_int {
        let d = DEPTH.with(|c| c.get());
        if d > 1 {
            DEPTH.with(|c| c.set(d - 1));
            lua_pushcclosure(l, tramp, 0);
            lua_call(l, 0, 0);
            return 0;
        }
        let p = BODY.with(|c| c.get()) as *mut &mut dyn FnMut(*mut lua_State);
        (**p)(l);
        0
    }

    /// Run `body` inside a C function frame `depth` calls deep (the outermost has the closure with `ups` as upvalues and an
    /// environment table whose `mark` field is "E"; `args` are its stack). `L->ci - L->base_ci` in the body is `depth`.
    pub unsafe fn run_in_frame(
        l: *mut lua_State,
        depth: u32,
        ups: &[f32],
        args: &[Slot],
        body: &mut dyn FnMut(*mut lua_State),
    ) {
        for u in ups {
            lua_pushnumber(l, *u);
        }
        lua_pushcclosure(l, tramp, ups.len() as c_int);
        lua_createtable(l, 0, 0);
        lua_pushstring(l, c"E".as_ptr());
        lua_setfield(l, -2, c"mark".as_ptr());
        assert_eq!(lua_setfenv(l, -2), 1);
        push_all(l, args);
        let mut b: &mut dyn FnMut(*mut lua_State) = body;
        BODY.with(|c| c.set((&mut b as *mut &mut dyn FnMut(*mut lua_State)).cast()));
        DEPTH.with(|c| c.set(depth));
        assert_eq!(lua_pcall(l, args.len() as c_int, 0, 0), 0, "the frame ran");
        BODY.with(|c| c.set(std::ptr::null_mut()));
    }
}

use mercs2_formats::fn_vectors::Case;
use mercs2_luac::sys::*;
use port::{State, Slot};
use support::{compare, load, word_at};
use std::os::raw::c_int;

/// A TString block of the specs: length at +0xC, characters from +0x10 (zero padded past the block when the length is longer).
fn tstring(b: &[u8]) -> Vec<u8> {
    let len = word_at(b, 12) as usize;
    let mut v: Vec<u8> = b[16..].iter().copied().take(len).collect();
    v.resize(len, 0);
    v
}

/// The four stack slots of a spec's `stk` block (8 bytes each: value word, tag word) as Lua values. `strs` are the TString
/// blocks slots 2 and 3 point to; `ud_len` is the length word of the userdata block slot 0 may point to.
fn slots_of(stk: &[u8], strs: [&[u8]; 2], ud_len: Option<u32>) -> Vec<Slot> {
    (0..4)
        .map(|k| {
            let (w, t) = (word_at(stk, 8 * k), word_at(stk, 8 * k + 4));
            match t {
                0 => Slot::Nil,
                1 => Slot::Bool(w != 0),
                2 => Slot::Light(w as usize),
                3 => Slot::Num(w),
                4 => Slot::Str(tstring(strs[k.checked_sub(2).expect("a string slot is slot 2 or 3")])),
                5 => Slot::Table,
                6 => Slot::Func,
                7 => Slot::Userdata(ud_len.unwrap_or(0) as usize),
                8 => Slot::Thread,
                _ => panic!("tag {t}"),
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------------------------------
// 0x85D540 index2adr

#[derive(Debug, PartialEq, Eq)]
enum Adr {
    None,
    Stack(u32),
    Upvalue(u32),
    Registry,
    Env,
    Globals,
}

/// What the exe's result address is: a slot of the case's stack, an upvalue of its closure, the nil object, or one of the
/// three pseudo-index tables (the ENVIRON one is the one the function wrote into `L+0x4C`).
fn exe_adr(c: &Case) -> Adr {
    const NILOBJECT: u32 = 0xB9228C;
    let (eax, edx) = (c.output_u32(0), c.output_u32(1));
    let (l_in, l_out) = (&c.inputs[1], &c.outputs[2]);
    let base = word_at(l_in, 12);
    let clo = word_at(&c.inputs[5], 0);
    let g = word_at(l_in, 16);
    if eax == NILOBJECT {
        Adr::None
    } else if (base..base + 0x100).contains(&eax) {
        assert_eq!((eax - base) % 8, 0);
        Adr::Stack((eax - base) / 8)
    } else if (clo + 0x14..clo + 0x40).contains(&eax) {
        assert_eq!((eax - clo - 0x14) % 8, 0);
        Adr::Upvalue((eax - clo - 0x14) / 8 + 1)
    } else if eax == g + 0x5C {
        Adr::Registry
    } else if word_at(l_out, 0x4C) != word_at(l_in, 0x4C) {
        assert_eq!(word_at(l_out, 0x4C), word_at(&c.inputs[6], 12), "L+0x4C holds the closure's env table");
        assert_eq!(word_at(l_out, 0x50), 5, "L+0x4C is tagged a table");
        Adr::Env
    } else {
        assert_eq!(eax, edx + 0x44, "the globals table is L+0x44, case {} idx {}", c.index, c.input_u32(0) as i32);
        Adr::Globals
    }
}

/// What the vendored index2adr reaches for `idx`, seen through the API from inside a C frame whose stack is 10, 20, 30, 40 and
/// whose closure has the upvalues 111 and 222 and an environment marked "E" (globals "G", registry "R").
fn port_adr(l: *mut lua_State, idx: c_int) -> Adr {
    // SAFETY: `l` is a live state inside a frame; the calls below do not raise on valid input.
    unsafe {
        match lua_type(l, idx) {
            -1 => Adr::None,
            3 => match lua_tonumber(l, idx) as i32 {
                10 => Adr::Stack(0),
                20 => Adr::Stack(1),
                30 => Adr::Stack(2),
                40 => Adr::Stack(3),
                111 => Adr::Upvalue(1),
                222 => Adr::Upvalue(2),
                v => panic!("unexpected number {v}"),
            },
            5 => {
                lua_getfield(l, idx, c"mark".as_ptr());
                let m = *lua_tolstring(l, -1, std::ptr::null_mut());
                lua_settop(l, lua_gettop(l) - 1);
                match m as u8 {
                    b'G' => Adr::Globals,
                    b'R' => Adr::Registry,
                    b'E' => Adr::Env,
                    other => panic!("unknown table mark {other}"),
                }
            }
            t => panic!("unexpected type {t}"),
        }
    }
}

/// `0x0085D540`, the exe's `index2adr` (private in `lapi.c:49`): the port reaches it through every API function, here through
/// `lua_type` / `lua_tonumber` / `lua_getfield` at the same index.
#[test]
fn fn_0085d540_index2adr() {
    let v = load(include_str!("fn_vectors/0085d540.vec"), "0x0085d540");
    let st = State::new();
    // SAFETY: the state is live; marks are set through the three pseudo-indices before the frame runs.
    unsafe {
        let l = st.0;
        lua_pushstring(l, c"G".as_ptr());
        lua_setfield(l, LUA_GLOBALSINDEX, c"mark".as_ptr());
        lua_pushstring(l, c"R".as_ptr());
        lua_setfield(l, LUA_REGISTRYINDEX, c"mark".as_ptr());
    }
    let n = compare(&v, &[], |c| {
        let idx = c.input_u32(0) as i32;
        let want = exe_adr(c);
        let mut got = None;
        let slots: Vec<Slot> = [10u32, 20, 30, 40].iter().map(|n| Slot::Num((*n as f32).to_bits())).collect();
        // SAFETY: as above.
        unsafe {
            port::run_in_frame(st.0, 1, &[111.0, 222.0], &slots, &mut |l| got = Some(port_adr(l, idx)));
        }
        let got = got.expect("the frame ran");
        if got == want { Ok(()) } else { Err(format!("idx {idx}: exe {want:?}, vendored {got:?}")) }
    });
    assert_eq!(n, v.cases.len());
}

// ---------------------------------------------------------------------------------------------------------------------
// 0x85D5D0 lua_checkstack

/// The cases where the exe refuses (`(top-base)/8 + n > 0x800`, 0x85D5E0) and the vendored `lapi.c:98` accepts
/// (`LUAI_MAXCSTACK` is 8000, `vendor/luaconf.h:446`): the stack of the case has 4 values, so n = 2045 up to 7996 (cases 8, 9,
/// 10: n = 2045, 2046, 7996). `(case, exe's answer, vendored answer)`.
const CHECKSTACK_DIFFERS: &[(u32, i64, Option<i64>)] = &[(8, 0, Some(1)), (9, 0, Some(1)), (10, 0, Some(1))];

/// `(exe's answer, vendored answer)` of `lua_checkstack(L, n)` with 4 values on the stack.
fn checkstack_pair(c: &Case) -> (i64, i64) {
    let n = c.input_u32(0) as i32;
    let st = State::new();
    let slots: Vec<Slot> = (0..4).map(|_| Slot::Nil).collect();
    let mut got = 0;
    // SAFETY: a live state inside a frame with 4 stack values.
    unsafe {
        port::run_in_frame(st.0, 1, &[], &slots, &mut |l| got = lua_checkstack(l, n));
    }
    (c.output_u32(0) as i64, got as i64)
}

fn checkstack_check(c: &Case) -> Result<(), String> {
    let (exe, got) = checkstack_pair(c);
    if exe == got { Ok(()) } else { Err(format!("n {}: exe {exe}, vendored {got}", c.input_u32(0) as i32)) }
}

/// `0x0085D5D0` `lua_checkstack` against `lapi.c:95`, over every n whose answer the two give alike (the growth the exe does
/// through its stubbed `0x868160` is not compared).
#[test]
fn fn_0085d5d0_checkstack() {
    let v = load(include_str!("fn_vectors/0085d5d0.vec"), "0x0085d5d0");
    let differs = support::numbers(CHECKSTACK_DIFFERS);
    let n = compare(&v, &differs, checkstack_check);
    assert_eq!(n, v.cases.len() - differs.len());
}

/// The known Lua difference: with 4 values on the stack the exe's `lua_checkstack` refuses n = 2045 (4 + n > 0x800 at
/// 0x85D5E0) and the vendored one grants it (limit 8000, `lapi.c:98`).
#[test]
fn fn_0085d5d0_checkstack_known_difference() {
    let v = load(include_str!("fn_vectors/0085d5d0.vec"), "0x0085d5d0");
    for (i, n) in [(8, 2045), (9, 2046), (10, 7996)] {
        let c = v.cases.iter().find(|c| c.index == i).expect("the case exists");
        assert_eq!(c.input_u32(0), n, "case {i} is n = {n}");
    }
    support::differences(&v, CHECKSTACK_DIFFERS, checkstack_pair);
}

// ---------------------------------------------------------------------------------------------------------------------
// the stack readers: 0x85D780 lua_tonumber, 0x85D7E0 lua_tointeger, 0x85D840 lua_toboolean, 0x85D8D0 lua_objlen

/// A stack case of 0085d780 / 0085d7e0 / 0085d840 (inputs idx, L, stk, sa, sb): the port's stack and the index.
fn reader_case(c: &Case) -> (i32, Vec<Slot>) {
    (c.input_u32(0) as i32, slots_of(&c.inputs[2], [&c.inputs[3], &c.inputs[4]], None))
}

/// The cases of 0085d780 (`lua_tonumber`) where the exe and the vendored C differ, found by running both: the same six strings
/// as `STR2D_DIFFERS` ("inf", "nan", "0x1p3", the double-rounding decimal, "0xFFFFFFFFF", "-0x10"), because `lua_tonumber`
/// converts a string through `luaO_str2d`. `(case, exe's float bits, vendored float bits)`.
const TONUMBER_DIFFERS: &[(u32, i64, Option<i64>)] = &[
    (29, 0x0000_0000, Some(0x7f80_0000)),
    (30, 0x0000_0000, Some(0x7fc0_0000)),
    (33, 0x0000_0000, Some(0x4100_0000)),
    (34, 0x3f80_0000, Some(0x3f80_0001)),
    (35, 0x4f80_0000, Some(0x5180_0000)),
    (36, 0x4f80_0000, Some(0xc180_0000)),
];

/// `(exe's float bits, vendored float bits)` of `lua_tonumber(L, idx)` on the case's four values.
fn tonumber_pair(c: &Case) -> (i64, i64) {
    let (idx, slots) = reader_case(c);
    let st = State::new();
    // SAFETY: a live state with the case's four values.
    let got = unsafe {
        port::push_all(st.0, &slots);
        lua_tonumber(st.0, idx)
    };
    (c.output_u32(1) as i64, got.to_bits() as i64)
}

fn tonumber_check(c: &Case) -> Result<(), String> {
    let (exe, got) = tonumber_pair(c);
    if exe == got {
        Ok(())
    } else {
        Err(format!("idx {} {:?}: exe {exe:#010x}, vendored {got:#010x}", reader_case(c).0, reader_case(c).1))
    }
}

/// `0x0085D780` `lua_tonumber` against `lapi.c:313`.
#[test]
fn fn_0085d780_tonumber() {
    let v = load(include_str!("fn_vectors/0085d780.vec"), "0x0085d780");
    let differs = support::numbers(TONUMBER_DIFFERS);
    let n = compare(&v, &differs, tonumber_check);
    assert_eq!(n, v.cases.len() - differs.len());
}

#[test]
fn fn_0085d780_tonumber_known_difference() {
    let v = load(include_str!("fn_vectors/0085d780.vec"), "0x0085d780");
    support::differences(&v, TONUMBER_DIFFERS, tonumber_pair);
}

/// The cases of 0085d7e0 (`lua_tointeger`) where the results differ: floats outside the 32-bit range (2^31, 3e9, 1e10, +inf,
/// -inf, NaN, and the string "1e400" that converts to +inf). The exe's `lua_Integer` is 32 bits (`cvttss2si eax`, 0x80000000 for
/// all of them); the vendored one is `ptrdiff_t` (`vendor/luaconf.h:143`), 64 bits on this host, so it returns the wide value
/// (`(lua_Integer)f`, `luaconf.h:581`). For +inf, -inf and NaN the wide value is the host's float-to-integer rule (saturate
/// on arm64, the minimum on x86-64): it is not pinned. `(case, exe's value, vendored value)`.
const TOINTEGER_DIFFERS: &[(u32, i64, Option<i64>)] = &[
    (7, i32::MIN as i64, Some(2_147_483_648)),
    (8, i32::MIN as i64, Some(3_000_000_000)),
    (9, i32::MIN as i64, Some(10_000_000_000)),
    (10, i32::MIN as i64, None),
    (11, i32::MIN as i64, None),
    (12, i32::MIN as i64, None),
    (22, i32::MIN as i64, None),
];

/// `(exe's value, vendored value)` of `lua_tointeger(L, idx)` on the case's four values.
fn tointeger_pair(c: &Case) -> (i64, i64) {
    let (idx, slots) = reader_case(c);
    let st = State::new();
    // SAFETY: a live state with the case's four values.
    let got = unsafe {
        port::push_all(st.0, &slots);
        lua_tointeger(st.0, idx)
    };
    (c.output_u32(0) as i32 as i64, got as i64)
}

fn tointeger_check(c: &Case) -> Result<(), String> {
    let (exe, got) = tointeger_pair(c);
    if exe == got { Ok(()) } else { Err(format!("idx {} {:?}: exe {exe}, vendored {got}", reader_case(c).0, reader_case(c).1)) }
}

/// `0x0085D7E0` `lua_tointeger` against `lapi.c:323`.
#[test]
fn fn_0085d7e0_tointeger() {
    let v = load(include_str!("fn_vectors/0085d7e0.vec"), "0x0085d7e0");
    let differs = support::numbers(TOINTEGER_DIFFERS);
    let n = compare(&v, &differs, tointeger_check);
    assert_eq!(n, v.cases.len() - differs.len());
}

#[test]
fn fn_0085d7e0_tointeger_known_difference() {
    let v = load(include_str!("fn_vectors/0085d7e0.vec"), "0x0085d7e0");
    support::differences(&v, TOINTEGER_DIFFERS, tointeger_pair);
}

/// `0x0085D840` `lua_toboolean` against `lapi.c:337`.
#[test]
fn fn_0085d840_toboolean() {
    let v = load(include_str!("fn_vectors/0085d840.vec"), "0x0085d840");
    let n = compare(&v, &[], |c| {
        let (idx, slots) = reader_case(c);
        let st = State::new();
        // SAFETY: a live state with the case's four values.
        let got = unsafe {
            port::push_all(st.0, &slots);
            lua_toboolean(st.0, idx)
        };
        let exe = c.output_u32(0);
        // The exe answers 0 or 1; the vendored C answers 0 or 1 as well (`!l_isfalse`).
        if got as u32 == exe { Ok(()) } else { Err(format!("idx {idx} {slots:?}: exe {exe}, vendored {got}")) }
    });
    assert_eq!(n, v.cases.len());
}

/// `0x0085D8D0` `lua_objlen` against `lapi.c:361`, over strings and userdata (inputs idx, L, stk, ud, sa, sb); a table and a
/// number are not in the vectors (see the spec).
#[test]
fn fn_0085d8d0_objlen_string_userdata_other() {
    let v = load(include_str!("fn_vectors/0085d8d0.vec"), "0x0085d8d0");
    let n = compare(&v, &[], |c| {
        let idx = c.input_u32(0) as i32;
        let slots = slots_of(&c.inputs[2], [&c.inputs[4], &c.inputs[5]], Some(word_at(&c.inputs[3], 0x10)));
        let st = State::new();
        // SAFETY: a live state with the case's four values.
        let got = unsafe {
            port::push_all(st.0, &slots);
            lua_objlen(st.0, idx)
        };
        let exe = c.output_u32(0) as usize;
        if got == exe { Ok(()) } else { Err(format!("idx {idx} {slots:?}: exe {exe}, vendored {got}")) }
    });
    assert_eq!(n, v.cases.len());
}

// ---------------------------------------------------------------------------------------------------------------------
// 0x85DFC0 the switch of lua_gc

/// `0x0085DFC0` the switch of `lua_gc` against `lapi.c:899`, over `LUA_GCSETPAUSE` and `LUA_GCSETSTEPMUL` (inputs what, data, g,
/// L, res0; outputs eax, g): the old value comes back and the new one is stored, which the port shows by setting the case's
/// old value first and reading the stored one back with a third call. The other `what`s are not in the vectors (see the spec).
#[test]
fn fn_0085dfc0_gc_setpause_setstepmul() {
    let v = load(include_str!("fn_vectors/0085dfc0.vec"), "0x0085dfc0");
    let n = compare(&v, &[], |c| {
        let what = c.input_u32(0) as c_int;
        let data = c.input_u32(1) as c_int;
        let off = match what {
            LUA_GCSETPAUSE => 0x50,
            LUA_GCSETSTEPMUL => 0x54,
            _ => panic!("what {what}"),
        };
        let old = word_at(&c.inputs[2], off) as c_int;
        let (exe_ret, exe_stored) = (c.output_u32(0) as c_int, word_at(&c.outputs[1], off) as c_int);
        let st = State::new();
        // SAFETY: a live state; `lua_gc` with these two selectors only reads and writes the collector's two parameters.
        let (ret, stored) = unsafe {
            lua_gc(st.0, what, old);
            let ret = lua_gc(st.0, what, data);
            (ret, lua_gc(st.0, what, 0))
        };
        if (ret, stored) == (exe_ret, exe_stored) {
            Ok(())
        } else {
            Err(format!("what {what} data {data} old {old}: exe ({exe_ret}, stored {exe_stored}), vendored ({ret}, stored {stored})"))
        }
    });
    assert_eq!(n, v.cases.len());
}

// ---------------------------------------------------------------------------------------------------------------------
// 0x869B40 luaO_str2d

/// Cases of 00869b40 (`luaO_str2d`) where the results differ. The exe parses with msvcr80's `strtod` (double, rounded to float
/// afterwards; no `inf` / `nan` / hex-float syntax; `strtoul` 32-bit) and the vendored C with the host's `strtof`
/// (`vendor/luaconf.h:525`): "inf", "nan" and "0x1p3" parse here and not in the exe; "1.000000059604644775390626" rounds twice in
/// the exe (to double, to float: 1.0) and once here (1.0000001); "0xFFFFFFFFF" saturates a 32-bit `strtoul` in the exe and is a
/// hex float here; "-0x10" is `strtoul` wrapped (2^32 - 16) in the exe and -16 here.
/// `(case, exe's result, vendored result)`, a result being the float's bits on success and -1 when the string does not convert.
const STR2D_DIFFERS: &[(u32, i64, Option<i64>)] = &[
    (7, -1, Some(0x7f80_0000)),
    (8, -1, Some(0x7fc0_0000)),
    (10, -1, Some(0x4100_0000)),
    (11, 0x3f80_0000, Some(0x3f80_0001)),
    (12, 0x4f80_0000, Some(0x5180_0000)),
    (13, 0x4f80_0000, Some(0xc180_0000)),
];

/// `(exe's result, vendored result)` of `luaO_str2d` on the case's string; a result is the float's bits on success, -1 on
/// failure (on failure the exe has still stored whatever strtod gave, so the float is not part of a failed result).
fn str2d_pair(c: &Case) -> (i64, i64) {
    let s = &c.inputs[0];
    let end = s.iter().position(|b| *b == 0).expect("the spec's strings end in NUL");
    let cs = std::ffi::CString::new(s[..end].to_vec()).expect("no interior NUL");
    let mut out = f32::from_bits(0xDEAD_BEEF);
    // SAFETY: a NUL-terminated string and a float to write.
    let ok = unsafe { luaO_str2d(cs.as_ptr(), &mut out) };
    let exe = if c.output_u32(0) == 1 { word_at(&c.outputs[1], 0) as i64 } else { -1 };
    (exe, if ok == 1 { out.to_bits() as i64 } else { -1 })
}

fn str2d_check(c: &Case) -> Result<(), String> {
    let (exe, got) = str2d_pair(c);
    if exe == got {
        Ok(())
    } else {
        let s = &c.inputs[0];
        let text = String::from_utf8_lossy(&s[..s.iter().position(|b| *b == 0).unwrap_or(s.len())]).into_owned();
        Err(format!("{text:?}: exe {exe:#x}, vendored {got:#x}"))
    }
}

/// `0x00869B40` `luaO_str2d` against `lobject.c:90`, called directly.
#[test]
fn fn_00869b40_str2d() {
    let v = load(include_str!("fn_vectors/00869b40.vec"), "0x00869b40");
    let differs = support::numbers(STR2D_DIFFERS);
    let n = compare(&v, &differs, str2d_check);
    assert_eq!(n, v.cases.len() - differs.len());
}

#[test]
fn fn_00869b40_str2d_known_difference() {
    let v = load(include_str!("fn_vectors/00869b40.vec"), "0x00869b40");
    support::differences(&v, STR2D_DIFFERS, str2d_pair);
}

// ---------------------------------------------------------------------------------------------------------------------
// 0x85E600 luaG_checkopenop, 0x85E1F0 lua_getstack

/// `0x0085E600` `luaG_checkopenop` against `ldebug.c:290`, called directly.
#[test]
fn fn_0085e600_checkopenop() {
    let v = load(include_str!("fn_vectors/0085e600.vec"), "0x0085e600");
    let n = compare(&v, &[], |c| {
        let i = c.input_u32(0);
        // SAFETY: a pure function of the word.
        let got = unsafe { luaG_checkopenop(i) } as u32;
        let exe = c.output_u32(0);
        if got == exe { Ok(()) } else { Err(format!("i {i:#010x}: exe {exe}, vendored {got}")) }
    });
    assert_eq!(n, v.cases.len());
}

/// `0x0085E1F0` `lua_getstack` against `ldebug.c:84`, over three nested C frames (no Lua frame: the tail-call subtraction is
/// not reached): the return value, and `ar->i_ci` (the frame's index from the base frame) when the level exists.
#[test]
fn fn_0085e1f0_getstack_c_frames() {
    let v = load(include_str!("fn_vectors/0085e1f0.vec"), "0x0085e1f0");
    let n = compare(&v, &[], |c| {
        let level = c.input_u32(0) as i32;
        let exe_ret = c.output_u32(0);
        let exe_ici = word_at(&c.outputs[1], 0x60);
        let st = State::new();
        let mut got = None;
        // SAFETY: a live state three frames deep; `ar` is zeroed storage of the right type.
        unsafe {
            port::run_in_frame(st.0, 3, &[], &[], &mut |l| {
                let mut ar = std::mem::MaybeUninit::<lua_Debug>::zeroed();
                let r = lua_getstack(l, level, ar.as_mut_ptr());
                // `i_ci` is the last field of `lua_Debug` (a private one): the last four bytes.
                let bytes = std::slice::from_raw_parts(ar.as_ptr().cast::<u8>(), std::mem::size_of::<lua_Debug>());
                let off = std::mem::size_of::<lua_Debug>() - 4;
                let ici = u32::from_le_bytes(bytes[off..off + 4].try_into().expect("four bytes"));
                got = Some((r as u32, ici));
            });
        }
        let (r, ici) = got.expect("the frame ran");
        if r != exe_ret {
            return Err(format!("level {level}: exe returns {exe_ret}, vendored {r}"));
        }
        if r == 1 && ici != exe_ici {
            return Err(format!("level {level}: exe i_ci {exe_ici}, vendored {ici}"));
        }
        Ok(())
    });
    assert_eq!(n, v.cases.len());
}
