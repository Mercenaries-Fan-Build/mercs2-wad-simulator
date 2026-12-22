//! The exe's statically linked Lua 5.1 (lvm.c, lstate.c, lfunc.c) against the vendored C Lua of this crate.
//!
//! Each test reads the vectors file `mercs2_probe fn-vectors` wrote for one exe function (`tests/fn_vectors/<va>.yaml` ->
//! `<va>.vec`: the exe's machine code run in the emulator on the spec's cases), rebuilds the same Lua-level state on a real
//! `lua_State` of the vendored C (through `sys`), runs the same operation (an API call, or the one-line script whose opcode reaches
//! the function) and compares what Lua can observe: a returned value, a boolean, a number's bits, the type names in an error
//! message. The exe's structures are 32-bit and the vendored ones 64-bit: their memory is never compared.
//!
//! A row where the two differ is not hidden: the test of the function skips the cases listed in its `*_DIFFERS` table, and a second
//! test (`..._known_difference`) asserts that each listed case still differs, with both observations.
//! Regenerate a file with `mercs2_probe fn-vectors tests/fn_vectors/<name>.yaml --image <mercs2_unpacked.exe> [--dump <dump>]
//! --out tests/fn_vectors/<name>.vec` (the specs that name msvcr80 or strcoll need `--dump`).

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

    /// A known difference: the case, the exe's observation, and the vendored observation (`None`: the host decides, it must only
    /// differ).
    pub type Diff = (u32, &'static str, Option<&'static str>);

    /// Run `pair` (the exe's observation, the vendored observation) on every case. A case in `differs` must differ; every other case
    /// must agree. Returns the number of cases that agreed.
    pub fn compare(v: &Vectors, differs: &[Diff], pair: impl Fn(&Case) -> (String, String)) -> usize {
        let mut bad = Vec::new();
        let mut agreed = 0;
        for c in &v.cases {
            let known = differs.iter().any(|d| d.0 == c.index);
            let (exe, port) = pair(c);
            match (exe == port, known) {
                (true, false) => agreed += 1,
                (false, false) => bad.push(format!("case {}: exe {exe}, vendored {port}", c.index)),
                (true, true) => bad.push(format!("case {} is listed as a known difference but agrees", c.index)),
                (false, true) => {}
            }
        }
        assert!(bad.is_empty(), "{} rows differ:\n{}", bad.len(), bad.join("\n"));
        agreed
    }

    /// Each listed case's `(exe, vendored)` observation must be exactly the listed exe value and differ from the vendored one, which
    /// is pinned when the table gives it.
    pub fn differences(v: &Vectors, expected: &[Diff], pair: impl Fn(&Case) -> (String, String)) {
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

    /// The calls a recording stub received in a `calls` capture: per call the stub-index word, the return address, then each argument as
    /// its word (4 bytes) and the `extra` bytes behind it. `layout` is the extra byte count of each argument, in order.
    pub fn calls(output: &[u8], layout: &[usize]) -> Vec<Vec<Vec<u8>>> {
        let count = word_at(output, 0) as usize;
        let mut at = 4;
        let mut out = Vec::new();
        for _ in 0..count {
            at += 8;
            let mut args = Vec::new();
            for extra in layout {
                args.push(output[at..at + 4 + extra].to_vec());
                at += 4 + extra;
            }
            out.push(args);
        }
        assert_eq!(at, output.len(), "the calls output holds exactly its calls");
        out
    }

    /// The exe quiets nothing here: an invalid operation gives 0xFFC00000 on any x86 processor and the machine the vendored C runs on
    /// (arm64) gives 0x7FC00000 for the same operation (BRIEF_LANE.md, "The NaN an invalid operation gives"). The two compare equal;
    /// every other pair of bit patterns must be identical.
    pub fn float_bits_agree(exe: u32, port: u32) -> bool {
        exe == port || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }
}

/// The vendored VM, driven through `sys`.
mod port {
    use mercs2_luac::sys::*;
    use std::os::raw::{c_int, c_void};

    /// One Lua value of the exe's operands, rebuilt on the vendored state.
    #[derive(Clone, Debug)]
    pub enum Slot {
        Nil,
        Bool(bool),
        Light(usize),
        Num(u32),
        Str(Vec<u8>),
        Table,
        Func,
        Userdata,
        Thread,
    }

    impl Slot {
        /// The name `lua_typename` gives the value's type.
        pub fn type_name(&self) -> &'static str {
            match self {
                Slot::Nil => "nil",
                Slot::Bool(_) => "boolean",
                Slot::Light(_) | Slot::Userdata => "userdata",
                Slot::Num(_) => "number",
                Slot::Str(_) => "string",
                Slot::Table => "table",
                Slot::Func => "function",
                Slot::Thread => "thread",
            }
        }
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
            Slot::Userdata => {
                lua_newuserdata(l, 0);
            }
            Slot::Thread => {
                lua_pushthread(l);
            }
        }
    }

    /// What a one-line script left.
    #[derive(Debug, PartialEq, Eq)]
    pub enum Outcome {
        Bool(bool),
        Num(u32),
        Err(String),
    }

    /// Compile `src` (a vararg chunk), call it with `args` and report its one result or its error message.
    pub unsafe fn run_chunk(l: *mut lua_State, src: &str, args: &[Slot]) -> Outcome {
        assert_eq!(luaL_loadbuffer(l, src.as_ptr().cast(), src.len(), c"=c".as_ptr()), 0, "the chunk compiles: {src}");
        for a in args {
            push(l, a);
        }
        if lua_pcall(l, args.len() as c_int, 1, 0) != 0 {
            let p = lua_tolstring(l, -1, std::ptr::null_mut());
            return Outcome::Err(std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned());
        }
        match lua_type(l, -1) {
            LUA_TBOOLEAN => Outcome::Bool(lua_toboolean(l, -1) != 0),
            LUA_TNUMBER => Outcome::Num(lua_tonumber(l, -1).to_bits()),
            t => panic!("the chunk returned a value of type {t}"),
        }
    }
}

use mercs2_formats::fn_vectors::Case;
use mercs2_luac::sys::*;
use port::{Outcome, Slot, State};
use support::{compare, differences, load, word_at, Diff};

/// A TString block of the specs: length at +0xC, characters from +0x10 (zero padded past the block when the length is longer).
fn tstring(b: &[u8]) -> Vec<u8> {
    let len = word_at(b, 12) as usize;
    let mut v: Vec<u8> = b[16..].iter().copied().take(len).collect();
    v.resize(len, 0);
    v
}

/// The Lua value of an exe TValue (value word, tag word) whose string, if it is one, is the block `strs`.
fn slot_of(tv: &[u8], strs: &[u8]) -> Slot {
    let (w, t) = (word_at(tv, 0), word_at(tv, 4));
    match t {
        0 => Slot::Nil,
        1 => Slot::Bool(w != 0),
        2 => Slot::Light(w as usize),
        3 => Slot::Num(w),
        4 => Slot::Str(tstring(strs)),
        5 => Slot::Table,
        6 => Slot::Func,
        7 => Slot::Userdata,
        8 => Slot::Thread,
        _ => panic!("tag {t}"),
    }
}

/// The name of the type with tag `t` (`ltm.c` `luaT_typenames`).
fn tag_name(t: u32) -> &'static str {
    ["nil", "boolean", "userdata", "number", "string", "table", "function", "userdata", "thread"][t as usize]
}

// ---------------------------------------------------------------------------------------------------------------------
// 0x8661E0 l_strcmp (lvm.c:203)

/// `(exe, vendored)` observation of `l_strcmp(l, r)`: the three things a script sees of it, `l < r` (`lessthan`), `l <= r`
/// (`lessequal`) and `l == r` (the strings are interned: equal when `l_strcmp` is 0).
fn strcmp_pair(c: &Case) -> (String, String) {
    let (ls, rs) = (tstring(&c.inputs[0]), tstring(&c.inputs[1]));
    let r = c.output_u32(0) as i32;
    let exe = format!("lt:{} le:{} eq:{}", (r < 0) as u8, (r <= 0) as u8, (r == 0) as u8);
    let args = [Slot::Str(ls), Slot::Str(rs)];
    let st = State::new();
    // SAFETY: a live state; every chunk is a well formed one-liner over two strings.
    let got = unsafe {
        let lt = port::run_chunk(st.0, "local a,b=... return a<b", &args);
        let le = port::run_chunk(st.0, "local a,b=... return a<=b", &args);
        let eq = port::run_chunk(st.0, "local a,b=... return a==b", &args);
        let b = |o: Outcome| match o {
            Outcome::Bool(b) => b as u8,
            o => panic!("{o:?}"),
        };
        format!("lt:{} le:{} eq:{}", b(lt), b(le), b(eq))
    };
    (exe, got)
}

/// `0x008661E0` `l_strcmp` against `lvm.c:203`, through the opcodes that call it (OP_LT, OP_LE, and OP_EQ whose answer it must agree
/// with): strcoll of msvcr80 (exe) against the host's strcoll (vendored), over equal strings, prefixes, embedded NULs and a high byte.
#[test]
fn fn_008661e0_strcmp() {
    let v = load(include_str!("fn_vectors/008661e0.vec"), "0x008661e0");
    let n = compare(&v, &[], strcmp_pair);
    assert_eq!(n, v.cases.len());
}

// ---------------------------------------------------------------------------------------------------------------------
// 0x865AE0 luaV_tonumber (lvm.c:35)

/// The cases of `00865ae0_str` where the exe and the vendored C differ: the six strings of c049's `0x869B40` finding (they convert
/// through `luaO_str2d`): "inf", "nan", "0x1p3", the double-rounded decimal, "0xFFFFFFFFF", "-0x10".
const TONUMBER_STR_DIFFERS: &[Diff] = &[
    (7, "fail", Some("num:0x7f800000")),
    (8, "fail", None),
    (10, "fail", Some("num:0x41000000")),
    (11, "num:0x3f800000", Some("num:0x3f800001")),
    (12, "num:0x4f800000", Some("num:0x51800000")),
    (13, "num:0x4f800000", Some("num:0xc1800000")),
];

/// `(exe, vendored)` of `luaV_tonumber` for a number or other tag: whether it converts and the float's bits.
fn tonumber_pair(c: &Case) -> (String, String) {
    let slot = slot_of(&c.inputs[0], &[0u8; 16]);
    tonumber_observe(c, slot)
}

fn tonumber_observe(c: &Case, slot: Slot) -> (String, String) {
    let tag = word_at(&c.inputs[0], 4);
    let eax = c.output_u32(0);
    let exe = if eax == 0 {
        "fail".to_string()
    } else if tag == 3 {
        // the number itself comes back and `n` is untouched
        assert_eq!(c.outputs[1], vec![0xCD; 8], "n is untouched when obj is returned");
        format!("num:{:#010x}", word_at(&c.inputs[0], 0))
    } else {
        assert_eq!(word_at(&c.outputs[1], 4), 3, "n is tagged a number");
        format!("num:{:#010x}", word_at(&c.outputs[1], 0))
    };
    let st = State::new();
    // SAFETY: a live state with one value; `lua_isnumber` and `lua_tonumber` convert through `luaV_tonumber`.
    let got = unsafe {
        port::push(st.0, &slot);
        if lua_isnumber(st.0, 1) != 0 { format!("num:{:#010x}", lua_tonumber(st.0, 1).to_bits()) } else { "fail".to_string() }
    };
    (exe, got)
}

/// `0x00865AE0` `luaV_tonumber` against `lvm.c:35`, for numbers and the tags that are neither numbers nor strings.
#[test]
fn fn_00865ae0_tonumber_number_and_other() {
    let v = load(include_str!("fn_vectors/00865ae0.vec"), "0x00865ae0");
    let n = compare(&v, &[], tonumber_pair);
    assert_eq!(n, v.cases.len());
}

fn tonumber_str_pair(c: &Case) -> (String, String) {
    let slot = slot_of(&c.inputs[0], &c.inputs[2]);
    tonumber_observe(c, slot)
}

/// `0x00865AE0` `luaV_tonumber`, the string branch (`luaO_str2d` runs as exe code).
#[test]
fn fn_00865ae0s_tonumber_string() {
    let v = load(include_str!("fn_vectors/00865ae0s.vec"), "0x00865ae0");
    let differs = TONUMBER_STR_DIFFERS;
    let n = compare(&v, differs, tonumber_str_pair);
    assert_eq!(n, v.cases.len() - differs.len());
}

#[test]
fn fn_00865ae0s_tonumber_string_known_difference() {
    let v = load(include_str!("fn_vectors/00865ae0s.vec"), "0x00865ae0");
    differences(&v, TONUMBER_STR_DIFFERS, tonumber_str_pair);
}

// ---------------------------------------------------------------------------------------------------------------------
// 0x866250 luaV_lessthan, 0x8662C0 lessequal

/// The exe's and the vendored observation of `l OP r` where OP is `<` or `<=`: a boolean, or the type names the order error names.
fn order_pair(c: &Case, src: &str, strs: (usize, usize)) -> (String, String) {
    let (l, r) = (slot_of(&c.inputs[1], &c.inputs[strs.0]), slot_of(&c.inputs[2], &c.inputs[strs.1]));
    order_observe(c, src, &l, &r, true)
}

fn order_observe(c: &Case, src: &str, l: &Slot, r: &Slot, with_calls: bool) -> (String, String) {
    let recorded = if with_calls { support::calls(&c.outputs[1], &[8, 8, 0]) } else { Vec::new() };
    let exe = match recorded.as_slice() {
        [] => format!("bool:{}", c.output_u32(0)),
        [call] => {
            assert_eq!(c.output_u32(0), 0, "the stub returns 0");
            let (tl, tr) = (word_at(&call[0], 8), word_at(&call[1], 8));
            format!("err:{}/{}", tag_name(tl), tag_name(tr))
        }
        more => panic!("{} order errors in one case", more.len()),
    };
    let st = State::new();
    // SAFETY: a live state; the chunk compares the two values.
    let got = match unsafe { port::run_chunk(st.0, src, &[l.clone(), r.clone()]) } {
        Outcome::Bool(b) => format!("bool:{}", b as u8),
        Outcome::Err(m) => {
            let tail = m.split("attempt to compare ").nth(1).unwrap_or_else(|| panic!("an order error: {m}"));
            if let Some(t) = tail.strip_prefix("two ") {
                let t = t.trim_end_matches(" values");
                format!("err:{t}/{t}")
            } else {
                let (a, b) = tail.split_once(" with ").unwrap_or_else(|| panic!("an order error: {m}"));
                format!("err:{a}/{b}")
            }
        }
        o => panic!("{o:?}"),
    };
    (exe, got)
}

fn lessthan_pair(c: &Case) -> (String, String) {
    order_pair(c, "local a,b=... return a<b", (3, 4))
}

fn lessthan_num_pair(c: &Case) -> (String, String) {
    let (l, r) = (slot_of(&c.inputs[1], &[]), slot_of(&c.inputs[2], &[]));
    order_observe(c, "local a,b=... return a<b", &l, &r, false)
}

/// `0x00866250` `luaV_lessthan` against `lvm.c`, through OP_LT: strings (strcoll), differing tags and same-tag values without an
/// order metamethod (the exe's `luaG_ordererror` call is recorded and its two types compared with the vendored error message).
#[test]
fn fn_00866250_lessthan_strings_and_errors() {
    let v = load(include_str!("fn_vectors/00866250.vec"), "0x00866250");
    let n = compare(&v, &[], lessthan_pair);
    assert_eq!(n, v.cases.len());
}

/// `0x00866250` `luaV_lessthan`, the number branch.
#[test]
fn fn_00866250n_lessthan_numbers() {
    let v = load(include_str!("fn_vectors/00866250n.vec"), "0x00866250");
    let n = compare(&v, &[], lessthan_num_pair);
    assert_eq!(n, v.cases.len());
}

fn lessequal_pair(c: &Case) -> (String, String) {
    order_pair(c, "local a,b=... return a<=b", (3, 4))
}

fn lessequal_num_pair(c: &Case) -> (String, String) {
    let (l, r) = (slot_of(&c.inputs[1], &[]), slot_of(&c.inputs[2], &[]));
    order_observe(c, "local a,b=... return a<=b", &l, &r, false)
}

/// `0x008662C0` `lessequal` against `lvm.c:239`, through OP_LE: strings, differing tags, same-tag values without a metamethod.
#[test]
fn fn_008662c0_lessequal_strings_and_errors() {
    let v = load(include_str!("fn_vectors/008662c0.vec"), "0x008662c0");
    let n = compare(&v, &[], lessequal_pair);
    assert_eq!(n, v.cases.len());
}

/// `0x008662C0` `lessequal`, the number branch.
#[test]
fn fn_008662c0n_lessequal_numbers() {
    let v = load(include_str!("fn_vectors/008662c0n.vec"), "0x008662c0");
    let n = compare(&v, &[], lessequal_num_pair);
    assert_eq!(n, v.cases.len());
}

// ---------------------------------------------------------------------------------------------------------------------
// 0x866350 luaV_equalval

/// Observation of `t1 == t2` through OP_EQ (same tags, so `luaV_equalval` runs); `same` = the two values are one object.
fn equal_pair(c: &Case, strs: Option<(usize, usize)>, same: bool) -> (String, String) {
    let blk = |i: Option<usize>| i.map(|i| c.inputs[i].clone()).unwrap_or_default();
    let (a, b) = (slot_of(&c.inputs[1], &blk(strs.map(|s| s.0))), slot_of(&c.inputs[2], &blk(strs.map(|s| s.1))));
    let exe = format!("eq:{}", c.output_u32(0));
    let st = State::new();
    // SAFETY: a live state; for one object the value is pushed once and copied.
    let got = unsafe {
        let o = if same {
            assert!(matches!(a, Slot::Str(_) | Slot::Table | Slot::Func | Slot::Userdata | Slot::Thread), "a pointer tag");
            let src = "local a=... local b=a return a==b";
            port::run_chunk(st.0, src, &[a])
        } else {
            port::run_chunk(st.0, "local a,b=... return a==b", &[a, b])
        };
        match o {
            Outcome::Bool(b) => format!("eq:{}", b as u8),
            o => panic!("{o:?}"),
        }
    };
    (exe, got)
}

/// `0x00866350` `luaV_equalval` against `lvm.c`, for two different objects of a pointer tag (no `__eq`).
#[test]
fn fn_00866350_equalval_distinct_objects() {
    let v = load(include_str!("fn_vectors/00866350.vec"), "0x00866350");
    let n = compare(&v, &[], |c| equal_pair(c, Some((3, 4)), false));
    assert_eq!(n, v.cases.len());
}

/// `0x00866350` `luaV_equalval`, one object twice.
#[test]
fn fn_00866350s_equalval_same_object() {
    let v = load(include_str!("fn_vectors/00866350s.vec"), "0x00866350");
    let n = compare(&v, &[], |c| equal_pair(c, Some((3, 3)), true));
    assert_eq!(n, v.cases.len());
}

/// `0x00866350` `luaV_equalval`, the tags whose word is a value: nil, boolean, light userdata, number.
#[test]
fn fn_00866350r_equalval_values() {
    let v = load(include_str!("fn_vectors/00866350r.vec"), "0x00866350");
    let n = compare(&v, &[], |c| equal_pair(c, None, false));
    assert_eq!(n, v.cases.len());
}

// ---------------------------------------------------------------------------------------------------------------------
// 0x8666D0 Arith (lvm.c:317)

/// The script that applies TMS `op` (5 ADD .. 11 UNM) to its operands `a`, `b`.
fn arith_src(op: u32) -> &'static str {
    match op {
        5 => "local a,b=... return a+b",
        6 => "local a,b=... return a-b",
        7 => "local a,b=... return a*b",
        8 => "local a,b=... return a/b",
        9 => "local a,b=... return a%b",
        10 => "local a,b=... return a^b",
        11 => "local a=... return -a",
        _ => panic!("op {op}"),
    }
}

/// `(exe, vendored)` observation of `Arith(L, ra, rb, rc, op)`. `strs` are the TString blocks of rb and rc; `calls` says the case
/// has a `luaG_aritherror` recording in output 1.
fn arith_pair(c: &Case, strs: Option<(usize, usize)>) -> (String, String) {
    let blk = |i: Option<usize>| i.map(|i| c.inputs[i].clone()).unwrap_or_default();
    let (rb, rc) = (slot_of(&c.inputs[2], &blk(strs.map(|s| s.0))), slot_of(&c.inputs[3], &blk(strs.map(|s| s.1))));
    let op = c.input_u32(4);
    let recorded = if strs.is_some() { support::calls(&c.outputs[1], &[0, 8, 8]) } else { Vec::new() };
    let called = !recorded.is_empty();
    let exe = match recorded.as_slice() {
        [] => {
            assert_eq!(word_at(&c.outputs[0], 4), 3, "ra is tagged a number");
            format!("num:{:#010x}", word_at(&c.outputs[0], 0))
        }
        [call] => format!("err:{}/{}", tag_name(word_at(&call[1], 8)), tag_name(word_at(&call[2], 8))),
        more => panic!("{} arithmetic errors in one case", more.len()),
    };
    let st = State::new();
    let args: Vec<Slot> = if op == 11 { vec![rb.clone()] } else { vec![rb.clone(), rc.clone()] };
    // SAFETY: a live state; the chunk applies the operator.
    let got = unsafe {
        let o = port::run_chunk(st.0, arith_src(op), &args);
        match o {
            Outcome::Num(bits) => {
                // a NaN the exe produced as 0xFFC00000 and the host as 0x7FC00000 is one invalid operation
                let e = if called { None } else { Some(word_at(&c.outputs[0], 0)) };
                match e {
                    Some(e) if support::float_bits_agree(e, bits) => format!("num:{e:#010x}"),
                    _ => format!("num:{bits:#010x}"),
                }
            }
            Outcome::Err(m) => {
                // the type the vendored message names must be the first operand that does not convert to a number
                let mut want = None;
                for s in &args {
                    push_and_check(st.0, s, &mut want);
                    if want.is_some() {
                        break;
                    }
                }
                let want = want.expect("an operand that does not convert");
                if m.contains("attempt to perform arithmetic on") &&m.contains(&format!("a {want} value")) {
                    format!("err:{}/{}", rb.type_name(), rc.type_name())
                } else {
                    format!("err?{m}")
                }
            }
            o => panic!("{o:?}"),
        }
    };
    (exe, got)
}

/// Set `want` to the type name of `s` when it is not a number and does not convert to one.
fn push_and_check(l: *mut lua_State, s: &Slot, want: &mut Option<&'static str>) {
    // SAFETY: a live state; the value is pushed and popped.
    unsafe {
        port::push(l, s);
        if lua_isnumber(l, -1) == 0 {
            *want = Some(s.type_name());
        }
        lua_settop(l, lua_gettop(l) - 1);
    }
}

fn arith_num_pair(c: &Case) -> (String, String) {
    arith_pair(c, None)
}

fn arith_str_pair(c: &Case) -> (String, String) {
    arith_pair(c, Some((5, 6)))
}

/// Cases of `008666d0` (number x number) where the exe and the vendored C differ, found by running both.
const ARITH_NUM_DIFFERS: &[Diff] = &[(41, "num:0x7fc00000", Some("num:0xffc00000"))];

/// `0x008666D0` `Arith` against `lvm.c:317`, number x number: the exe's `Arith` and the inline `luai_num*` of the OP_ADD .. OP_UNM
/// opcodes that the script reaches, over every operator and the edge values of each.
#[test]
fn fn_008666d0_arith_numbers() {
    let v = load(include_str!("fn_vectors/008666d0.vec"), "0x008666d0");
    let n = compare(&v, ARITH_NUM_DIFFERS, arith_num_pair);
    assert_eq!(n, v.cases.len() - ARITH_NUM_DIFFERS.len());
}

#[test]
fn fn_008666d0_arith_numbers_known_difference() {
    let v = load(include_str!("fn_vectors/008666d0.vec"), "0x008666d0");
    differences(&v, ARITH_NUM_DIFFERS, arith_num_pair);
}

/// Cases of `008666d0_str` where the exe and the vendored C differ.
const ARITH_STR_DIFFERS: &[Diff] = &[(12, "err:string/string", Some("num:0x41100000")), (13, "err:string/string", Some("num:0x7f800000"))];

/// `0x008666D0` `Arith`, string operands (the vendored `Arith` itself) and the `luaG_aritherror` path.
#[test]
fn fn_008666d0s_arith_strings_and_errors() {
    let v = load(include_str!("fn_vectors/008666d0s.vec"), "0x008666d0");
    let n = compare(&v, ARITH_STR_DIFFERS, arith_str_pair);
    assert_eq!(n, v.cases.len() - ARITH_STR_DIFFERS.len());
}

#[test]
fn fn_008666d0s_arith_strings_known_difference() {
    let v = load(include_str!("fn_vectors/008666d0s.vec"), "0x008666d0");
    differences(&v, ARITH_STR_DIFFERS, arith_str_pair);
}

// ---------------------------------------------------------------------------------------------------------------------
// lfunc.c: 0x8679E0 luaF_newCclosure, 0x867A60 luaF_newLclosure, 0x867B10 luaF_newupval, 0x867B70 luaF_findupval

/// The vendored objects' headers (`vendor/lobject.h:43`, `:292`, `:275`) as the C compiler lays them out on this host, to read the
/// fields a script observes (a function's kind, its upvalue count, its environment; an upvalue's place and value).
mod objects {
    use std::os::raw::{c_int, c_void};

    #[repr(C)]
    pub struct Closure {
        pub next: *mut c_void,
        pub tt: u8,
        pub marked: u8,
        pub is_c: u8,
        pub nupvalues: u8,
        pub id: u32,
        pub gclist: *mut c_void,
        pub env: *mut c_void,
        pub f_or_p: *mut c_void,
        pub upvals: [*mut c_void; 1],
    }

    #[repr(C)]
    pub struct UpVal {
        pub next: *mut c_void,
        pub tt: u8,
        pub marked: u8,
        pub v: *mut c_void,
        pub value_v: u64,
        pub value_tt: c_int,
    }
}

extern "C-unwind" {
    fn luaF_newCclosure(l: *mut lua_State, nelems: std::os::raw::c_int, e: *mut std::os::raw::c_void) -> *mut objects::Closure;
    fn luaF_newLclosure(l: *mut lua_State, nelems: std::os::raw::c_int, e: *mut std::os::raw::c_void) -> *mut objects::Closure;
    fn luaF_newupval(l: *mut lua_State) -> *mut objects::UpVal;
    fn luaF_findupval(l: *mut lua_State, level: *mut std::os::raw::c_void) -> *mut objects::UpVal;
}

/// Observation of a new function: its type tag, kind, upvalue count, whether its environment is the table it was given and whether the
/// first (up to 19: the captured block) upvalue slots of a Lua closure are empty.
fn closure_pair(c: &Case, lua: bool) -> (String, String) {
    let (n, e) = (c.input_u32(1), c.input_u32(2));
    assert_ne!(e, 0, "the environment pointer is set");
    let mem = &c.outputs[2];
    let slots = (n as usize).min(19);
    let zero = mem[0x14..0x14 + 4 * slots].iter().all(|b| *b == 0);
    // the new object heads the collector's list: its `next` is the list's old head and the list's head is the object
    let linked = word_at(mem, 0) == word_at(&c.inputs[3], 0x1c) && word_at(&c.outputs[1], 0x1c) == c.output_u32(0) && c.output_u32(0) != 0;
    let exe = format!(
        "tt:{} isC:{} n:{} env:{} ups:{} head:{linked}",
        mem[4],
        mem[6],
        mem[7],
        if word_at(mem, 0xc) == e { "e" } else { "other" },
        if lua && zero { "empty" } else { "-" }
    );
    let st = State::new();
    // SAFETY: a live state; `e` is a table of it and the new closure is owned by the state's collector.
    let got = unsafe {
        lua_createtable(st.0, 0, 0);
        let env = lua_topointer(st.0, -1) as *mut std::os::raw::c_void;
        let make = |l: *mut lua_State| if lua { luaF_newLclosure(l, n as i32, env) } else { luaF_newCclosure(l, n as i32, env) };
        let first = make(st.0);
        let cl = make(st.0);
        let ups_empty = if lua {
            let ups = std::ptr::addr_of!((*cl).upvals).cast::<*mut std::os::raw::c_void>();
            (0..slots).all(|i| (*ups.add(i)).is_null())
        } else {
            true
        };
        format!(
            "tt:{} isC:{} n:{} env:{} ups:{} head:{}",
            (*cl).tt,
            (*cl).is_c,
            (*cl).nupvalues,
            if (*cl).env == env { "e" } else { "other" },
            if lua && ups_empty { "empty" } else { "-" },
            (*cl).next == first.cast::<std::os::raw::c_void>()
        )
    };
    (exe, got)
}

/// `0x008679E0` `luaF_newCclosure` against `lfunc.c:19`: the new function is a C function of the asked upvalue count with the given
/// environment, and it heads the collector's list. (The collector colour and the byte size charged are not read: the vendored sizes
/// are 64-bit and the colour is not reachable from Lua.)
#[test]
fn fn_008679e0_new_c_closure() {
    let v = load(include_str!("fn_vectors/008679e0.vec"), "0x008679e0");
    let n = compare(&v, &[], |c| closure_pair(c, false));
    assert_eq!(n, v.cases.len());
}

/// `0x00867A60` `luaF_newLclosure` against `lfunc.c:30`: a Lua function of the asked upvalue count, with the given environment and empty
/// upvalue slots.
#[test]
fn fn_00867a60_new_l_closure() {
    let v = load(include_str!("fn_vectors/00867a60.vec"), "0x00867a60");
    let n = compare(&v, &[], |c| closure_pair(c, true));
    assert_eq!(n, v.cases.len());
}

/// `0x00867B10` `luaF_newupval` against `lfunc.c:47`: a closed upvalue holding nil (`v` points at its own value).
#[test]
fn fn_00867b10_new_upval() {
    let v = load(include_str!("fn_vectors/00867b10.vec"), "0x00867b10");
    let n = compare(&v, &[], |c| {
        let (eax, mem) = (c.output_u32(0), &c.outputs[2]);
        let exe = format!("tt:{} closed:{} nil:{}", mem[4], word_at(mem, 8) == eax + 0xc, word_at(mem, 0x10) == 0);
        let st = State::new();
        // SAFETY: a live state; the upvalue is owned by the state's collector.
        let got = unsafe {
            let uv = luaF_newupval(st.0);
            format!(
                "tt:{} closed:{} nil:{}",
                (*uv).tt,
                (*uv).v == std::ptr::addr_of_mut!((*uv).value_v).cast(),
                (*uv).value_tt == 0
            )
        };
        (exe, got)
    });
    assert_eq!(n, v.cases.len());
}

/// The two white bits swapped: the vendored state's current white is 0x21 (white 0) and a case whose `currentwhite` is 0x22 (white 1)
/// is the same situation with the two white bits of every node swapped.
fn swap_whites(marked: u8) -> u8 {
    (marked & !3) | ((marked & 1) << 1) | ((marked >> 1) & 1)
}

/// The open-upvalue list after `luaF_findupval(level)` on the list n0 -> n1 -> n2: which node came back (`found<i>` or `new`), its colour
/// after the call, and the `v` of every node in list order. Normalised to the case's `currentwhite`.
fn findupval_pair(c: &Case) -> (String, String) {
    let cw = word_at(&c.inputs[5], 0x14) as u8;
    let norm = |m: u8| if cw & 3 == 2 { swap_whites(m) } else { m };
    let level = c.input_u32(1);
    let (a0, a1, a2) = (word_at(&c.inputs[0], 0x54), word_at(&c.inputs[2], 0), word_at(&c.inputs[3], 0));
    let eax = c.output_u32(0);
    let new_node = ![a0, a1, a2].contains(&eax);
    let mut bytes: Vec<(u32, &[u8])> = vec![(a0, &c.outputs[2]), (a1, &c.outputs[3]), (a2, &c.outputs[4])];
    if new_node {
        bytes.push((eax, &c.outputs[6][..0x14]));
    }
    let node = |a: u32| bytes.iter().find(|b| b.0 == a).unwrap_or_else(|| panic!("node {a:#x}")).1;
    let mut chain = Vec::new();
    let mut at = word_at(&c.outputs[1], 0x54);
    while at != 0 {
        chain.push(word_at(node(at), 8));
        at = word_at(node(at), 0);
    }
    let which = if new_node { "new".to_string() } else { format!("found{}", [a0, a1, a2].iter().position(|a| *a == eax).unwrap_or(9)) };
    let exe = format!("{which} marked:{:#04x} chain:{chain:x?}", norm(node(eax)[5]));

    let st = State::new();
    // SAFETY: a live state; the levels are only compared and stored by `luaF_findupval`, never dereferenced.
    let got = unsafe {
        let made: Vec<*mut objects::UpVal> = [2usize, 3, 4]
            .iter()
            .map(|i| {
                let uv = luaF_findupval(st.0, word_at(&c.inputs[*i], 8) as usize as *mut std::os::raw::c_void);
                (*uv).marked = norm((word_at(&c.inputs[*i], 4) >> 8) as u8);
                uv
            })
            .collect();
        let ret = luaF_findupval(st.0, level as usize as *mut std::os::raw::c_void);
        let which = match made.iter().position(|p| *p == ret) {
            Some(i) => format!("found{i}"),
            None => "new".to_string(),
        };
        let mut all: Vec<*mut objects::UpVal> = made.clone();
        if which == "new" {
            all.push(ret);
        }
        // the head of the list is the node of the highest level; `next` chains the rest
        let mut at = *all.iter().max_by_key(|p| (***p).v as usize).expect("a node");
        let mut chain = Vec::new();
        while !at.is_null() {
            chain.push((*at).v as usize as u32);
            at = (*at).next.cast();
        }
        format!("{which} marked:{:#04x} chain:{chain:x?}", (*ret).marked)
    };
    (exe, got)
}

/// `0x00867B70` `luaF_findupval` against `lfunc.c:56`: the list of open upvalues is searched in descending level order, a node found for
/// the level is returned (a dead one is brought back by flipping its white), a missing one is inserted in order.
#[test]
fn fn_00867b70_findupval() {
    let v = load(include_str!("fn_vectors/00867b70.vec"), "0x00867b70");
    let n = compare(&v, &[], findupval_pair);
    assert_eq!(n, v.cases.len());
}
