//! The exe's statically linked Lua 5.1 (lauxlib.c, lbaselib.c) against the vendored C Lua of this crate.
//!
//! Each test reads the vectors file `mercs2_probe fn-vectors` wrote for one exe function (`tests/fn_vectors/<name>.yaml` ->
//! `<name>.vec`: the exe's machine code run in the emulator on the spec's cases), builds the same Lua-level state on a real
//! `lua_State` of the vendored C (through `sys` and the declarations below), runs the vendored function and compares what Lua
//! can observe: a returned value, the values a function leaves on the stack, the error it raises. The exe's `lua_State` block is
//! 32-bit and the vendored one a 64-bit allocation: their memory is never compared.
//!
//! The exe functions here call other Lua functions of the exe (`luaL_typerror`, `lua_pushfstring`, `luaH_next`, `luaH_getnum`,
//! the library registration). A callee that raises an error or builds objects in the collector's heap is a recording stub of the
//! spec (`stubs:`): the test reads the calls it received and compares them with what the vendored function does at the same place.
//! A row where the two differ is not hidden: the test of the function skips the case numbers of its `*_DIFFERS` table and a
//! second test asserts that each still differs, with the two values.
//! Regenerate a file with `mercs2_probe fn-vectors tests/fn_vectors/<name>.yaml --image <mercs2_unpacked.exe> [--dump <dump>]
//! --out tests/fn_vectors/<name>.vec` (a spec says if it needs `--dump`).

use mercs2_formats::fn_vectors::{Case, End, Vectors};
use mercs2_luac::sys::*;
use std::cell::Cell;
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_void};

extern "C" {
    /// `luaL_error` is variadic, which an `extern "C-unwind"` block cannot declare; the longjmp it ends in passes no Rust destructor.
    fn luaL_error(l: *mut lua_State, fmt: *const c_char, ...) -> c_int;
}

extern "C-unwind" {
    fn luaL_typerror(l: *mut lua_State, narg: c_int, tname: *const c_char) -> c_int;
    fn luaopen_base(l: *mut lua_State) -> c_int;
    fn luaopen_table(l: *mut lua_State) -> c_int;
    fn luaL_findtable(l: *mut lua_State, idx: c_int, fname: *const c_char, szhint: c_int) -> *const c_char;
    fn lua_getupvalue(l: *mut lua_State, funcindex: c_int, n: c_int) -> *const c_char;
}

mod support {
    use super::*;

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

    /// One call a recording stub received: the stub's name and, per argument, the word and the bytes behind it (empty when
    /// the spec asked for none).
    #[derive(Debug)]
    pub struct Rec {
        pub stub: String,
        pub args: Vec<(u32, Vec<u8>)>,
    }

    impl Rec {
        /// Argument `i` read as a NUL-terminated string out of its recorded bytes.
        pub fn text(&self, i: usize) -> String {
            let b = &self.args[i].1;
            let end = b.iter().position(|x| *x == 0).unwrap_or(b.len());
            String::from_utf8_lossy(&b[..end]).into_owned()
        }
    }

    /// Decode a `calls` capture: `u32 count`, per call `u32 stub index`, `u32 return address`, and per argument of that stub
    /// `u32 word` and, where the stub declared `bytes`, those bytes. The layout is the `# stub:` header lines'
    /// (`<index> <name> at=0x<va> args=<name>:word|<bytes>,...`).
    pub fn calls(v: &Vectors, b: &[u8]) -> Vec<Rec> {
        let stubs: Vec<(u32, String, Vec<usize>)> = v
            .header
            .iter()
            .filter(|(k, _)| k == "stub")
            .map(|(_, line)| {
                let f: Vec<&str> = line.split(' ').collect();
                assert_eq!(f.len(), 4, "stub header line {line:?}");
                let args = f[3]
                    .strip_prefix("args=")
                    .expect("args= in a stub line")
                    .split(',')
                    .filter(|a| !a.is_empty())
                    .map(|a| match a.split_once(':').expect("name:size").1 {
                        "word" => 0,
                        n => n.parse().expect("a byte count"),
                    })
                    .collect();
                (f[0].parse().expect("stub index"), f[1].to_string(), args)
            })
            .collect();
        let mut at = 0usize;
        let mut take = |n: usize| {
            let s = &b[at..at + n];
            at += n;
            s.to_vec()
        };
        let w = |s: &[u8]| u32::from_le_bytes(s[..4].try_into().expect("a word"));
        let count = w(&take(4));
        let mut out = Vec::new();
        for _ in 0..count {
            let idx = w(&take(4));
            let _from = w(&take(4));
            let (_, name, sizes) = stubs.iter().find(|s| s.0 == idx).expect("a declared stub");
            let mut args = Vec::new();
            for n in sizes {
                let word = w(&take(4));
                args.push((word, if *n == 0 { Vec::new() } else { take(*n) }));
            }
            out.push(Rec { stub: name.clone(), args });
        }
        assert_eq!(at, b.len(), "bytes after the last recorded call");
        out
    }

    /// The pieces of `bad argument #<n> to '<name>' (<extra>)`, the message `luaL_argerror` raises.
    pub fn parse_argerror(msg: &str) -> Option<(i32, String)> {
        let rest = msg.strip_prefix("bad argument #")?;
        let (n, rest) = rest.split_once(" to '")?;
        let (_name, extra) = rest.split_once("' (")?;
        Some((n.parse().ok()?, extra.strip_suffix(')')?.to_string()))
    }
}

/// The vendored VM, driven through `sys`.
mod port {
    use super::*;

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
        Userdata,
        Thread,
    }

    /// The value the exe's `(word, tag)` pair stands for.
    pub fn slot_of(tag: u32, w: u32) -> Slot {
        match tag {
            0 => Slot::Nil,
            1 => Slot::Bool(w != 0),
            2 => Slot::Light(w as usize),
            3 => Slot::Num(w),
            4 => Slot::Str(b"x".to_vec()),
            5 => Slot::Table,
            6 => Slot::Func,
            7 => Slot::Userdata,
            8 => Slot::Thread,
            _ => panic!("tag {tag}"),
        }
    }

    pub struct State(pub *mut lua_State);

    impl State {
        pub fn new() -> State {
            // SAFETY: a fresh state; no panic function runs in these tests.
            State(unsafe { luaL_newstate() })
        }
        /// A state with the standard library, so `pairs`, `ipairs`, `next` are globals.
        pub fn with_libs() -> State {
            let s = State::new();
            // SAFETY: a fresh state.
            unsafe { luaL_openlibs(s.0) };
            s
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

    pub unsafe fn push_all(l: *mut lua_State, slots: &[Slot]) {
        for s in slots {
            push(l, s);
        }
    }

    thread_local! {
        static BODY: Cell<*mut c_void> = const { Cell::new(std::ptr::null_mut()) };
    }

    /// The C function the frame runs: it calls the body with the frame's own stack.
    unsafe extern "C-unwind" fn tramp(l: *mut lua_State) -> c_int {
        let p = BODY.with(|c| c.get()) as *mut &mut dyn FnMut(*mut lua_State);
        (**p)(l);
        0
    }

    /// The text on top of the stack, when it is a string.
    pub unsafe fn top_text(l: *mut lua_State) -> String {
        let p = lua_tolstring(l, -1, std::ptr::null_mut());
        if p.is_null() { String::new() } else { CStr::from_ptr(p).to_string_lossy().into_owned() }
    }

    /// Run `body` inside a C function frame whose stack is `args`; an error the body raises is caught by the `lua_pcall` that
    /// started the frame. Returns the status and, on an error, the message.
    pub unsafe fn run_catch(l: *mut lua_State, args: &[Slot], body: &mut dyn FnMut(*mut lua_State)) -> (c_int, String) {
        lua_pushcclosure(l, tramp, 0);
        push_all(l, args);
        let mut b: &mut dyn FnMut(*mut lua_State) = body;
        BODY.with(|c| c.set((&mut b as *mut &mut dyn FnMut(*mut lua_State)).cast()));
        let st = lua_pcall(l, args.len() as c_int, 0, 0);
        BODY.with(|c| c.set(std::ptr::null_mut()));
        let msg = if st != 0 { top_text(l) } else { String::new() };
        (st, msg)
    }
}

use port::{slot_of, State};
use support::{compare, load, parse_argerror, word_at, Rec};

/// What a result of `pairs` / `ipairs` is, as Lua shows it: its type, whether it is the function in the closure's upvalue /
/// the argument itself, and the bits of a number.
type Obs = (i32, bool, bool, Option<u32>);

/// The exe's `typerror` call of a row that reached `luaL_typerror`: `(narg, type name)`.
fn typerror_of(r: &Rec) -> (i32, String) {
    assert_eq!(r.stub, "typerror");
    (r.args[1].0 as i32, r.text(2))
}

// ---------------------------------------------------------------------------------------------------------------------
// 0x860220 getS

/// Run a chunk text: `(load status, numbers it returns as f32 bits)`.
fn chunk_result(l: *mut lua_State, status: c_int) -> (c_int, Vec<u32>) {
    // SAFETY: a live state with the loader's answer on the stack.
    unsafe {
        if status != 0 {
            return (status, Vec::new());
        }
        let st = lua_pcall(l, 0, LUA_MULTRET, 0);
        if st != 0 {
            return (100 + st, Vec::new());
        }
        let n = lua_gettop(l);
        (0, (1..=n).map(|i| lua_tonumber(l, i).to_bits()).collect())
    }
}

/// The reader state of `lua_load` that hands out the chunk once and then NULL (what the exe's `getS` does on two calls).
struct Once {
    text: Vec<u8>,
    done: bool,
}

unsafe extern "C-unwind" fn once_reader(_l: *mut lua_State, ud: *mut c_void, sz: *mut usize) -> *const c_char {
    let o = &mut *(ud as *mut Once);
    if o.done || o.text.is_empty() {
        *sz = 0;
        return std::ptr::null();
    }
    o.done = true;
    *sz = o.text.len();
    o.text.as_ptr().cast()
}

/// `0x00860220` `getS`, the reader of `luaL_loadbuffer` (`vendor/lauxlib.c:599`, `static`): the exe hands out `(buff, size)` on
/// the first call (and zeroes `ud->size`) and NULL when `size` is 0. The vendored one is reached through `luaL_loadbuffer`: the
/// chunk it loads from `buf[..size]` must be the chunk `lua_load` makes from exactly the bytes the exe's `getS` returned.
#[test]
fn fn_00860220_gets_through_loadbuffer() {
    let v = load(include_str!("fn_vectors/00860220.vec"), "0x00860220");
    let n = compare(&v, &[], |c| {
        let (buff, size) = (word_at(&c.inputs[1], 0), word_at(&c.inputs[1], 4));
        let buf = &c.inputs[3];
        let ret = c.output_u32(0);
        let (ud_size_after, size_out) = (word_at(&c.outputs[1], 4), word_at(&c.outputs[2], 0));
        if size == 0 {
            if ret != 0 {
                return Err(format!("size 0: exe returned {ret:#x}"));
            }
        } else if ret != buff || size_out != size || ud_size_after != 0 {
            return Err(format!("size {size}: exe returned {ret:#x} (buff {buff:#x}), wrote size {size_out}, left ud.size {ud_size_after}"));
        }
        let exe_text: Vec<u8> = if ret == 0 { Vec::new() } else { buf[(ret - buff) as usize..][..size_out as usize].to_vec() };
        let want = {
            let st = State::new();
            let mut o = Once { text: exe_text, done: false };
            // SAFETY: a live state; `o` outlives the load.
            let status = unsafe { lua_load(st.0, once_reader, (&mut o as *mut Once).cast(), c"=chunk".as_ptr()) };
            chunk_result(st.0, status)
        };
        let got = {
            let st = State::new();
            // SAFETY: a live state; the buffer holds `size` bytes.
            let status = unsafe { luaL_loadbuffer(st.0, buf.as_ptr().cast(), size as usize, c"=chunk".as_ptr()) };
            chunk_result(st.0, status)
        };
        if want == got { Ok(()) } else { Err(format!("size {size}: exe text loads to {want:?}, luaL_loadbuffer to {got:?}")) }
    });
    assert_eq!(n, v.cases.len());
}

// ---------------------------------------------------------------------------------------------------------------------
// 0x85F3A0 luaL_checkinteger

/// Cases of 0085f3a0 where the answers differ: the exe's `lua_Integer` is 32 bits (`cvttss2si`, 0x80000000 for a float out of
/// range, +inf and NaN, which is not 0, so no error), the vendored one `ptrdiff_t` (`vendor/luaconf.h:143`): 2^31 and 3e9 come
/// back wide; +inf and NaN come back as the host's float-to-integer rule decides (not pinned).
/// `(case, exe's value, vendored value)`.
const CHECKINT_DIFFERS: &[(u32, i64, Option<i64>)] = &[
    (3, i32::MIN as i64, Some(2_147_483_648)),
    (4, i32::MIN as i64, Some(3_000_000_000)),
    (5, i32::MIN as i64, None),
    (6, i32::MIN as i64, None),
];

/// An answer that stands for "raised an error", with the argument number and a flag for "not a number-expected message".
fn error_value(narg: i32, number_expected: bool) -> i64 {
    i64::MIN + narg as i64 + if number_expected { 0 } else { 1000 }
}

/// `(exe's value, vendored value)` of `luaL_checkinteger(L, narg)` on the case's four values; an error is `error_value`.
fn checkint_pair(v: &Vectors, c: &Case) -> (i64, i64) {
    let narg = c.input_u32(1) as i32;
    let tag = |k: usize| word_at(&c.inputs[2], 8 * k + 4);
    let val = |k: usize| word_at(&c.inputs[2], 8 * k);
    let slots: Vec<port::Slot> = (0..4)
        .map(|k| match tag(k) {
            4 => port::Slot::Str(string_of(&c.inputs[3 + (k - 2)])),
            t => slot_of(t, val(k)),
        })
        .collect();
    let calls = support::calls(v, &c.outputs[1]);
    let exe = match calls.first() {
        None => c.output_u32(0) as i32 as i64,
        Some(r) => {
            let (n, t) = typerror_of(r);
            assert_eq!(calls.len(), 1, "one typerror call");
            error_value(n, t == "number")
        }
    };
    let st = State::new();
    let out = Cell::new(None);
    // SAFETY: a live state; an error the body raises is caught by the frame's `lua_pcall`.
    let (status, msg) = unsafe { port::run_catch(st.0, &slots, &mut |l| out.set(Some(luaL_checkinteger(l, narg)))) };
    let got = if status == 0 {
        out.get().expect("the body ran") as i64
    } else {
        let (n, extra) = parse_argerror(&msg).expect("an argument error");
        error_value(n, extra.starts_with("number expected"))
    };
    (exe, got)
}

/// The characters of a TString block of the specs (length at +0xC, characters from +0x10).
fn string_of(b: &[u8]) -> Vec<u8> {
    let len = word_at(b, 12) as usize;
    let mut v: Vec<u8> = b[16..].iter().copied().take(len).collect();
    v.resize(len, 0);
    v
}

fn checkint_check(v: &Vectors, c: &Case) -> Result<(), String> {
    let (exe, got) = checkint_pair(v, c);
    if exe == got { Ok(()) } else { Err(format!("narg {}: exe {exe}, vendored {got}", c.input_u32(1) as i32)) }
}

/// `0x0085F3A0` `luaL_checkinteger` against `vendor/lauxlib.c:189`: the value returned, or the `luaL_typerror` the exe calls
/// (argument number and type name "number") against the error the vendored function raises ("bad argument #n ... (number
/// expected, ...)").
#[test]
fn fn_0085f3a0_checkinteger() {
    let v = load(include_str!("fn_vectors/0085f3a0.vec"), "0x0085f3a0");
    let differs = support::numbers(CHECKINT_DIFFERS);
    let n = compare(&v, &differs, |c| checkint_check(&v, c));
    assert_eq!(n, v.cases.len() - differs.len());
}

#[test]
fn fn_0085f3a0_checkinteger_known_difference() {
    let v = load(include_str!("fn_vectors/0085f3a0.vec"), "0x0085f3a0");
    support::differences(&v, CHECKINT_DIFFERS, |c| checkint_pair(&v, c));
    // The same out-of-range numbers do not raise in the exe (0x80000000 is not 0), unlike a nil (case 7, narg 1) and a string that
    // is no number (case 12, narg 3), which call luaL_typerror(narg, "number") in the exe and raise the same error in the vendored C.
    for (case, narg) in [(7, 1), (12, 3)] {
        let c = v.cases.iter().find(|c| c.index == case).expect("the case exists");
        let (exe, got) = checkint_pair(&v, c);
        assert_eq!((exe, got), (error_value(narg, true), error_value(narg, true)), "case {case}");
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// 0x85F050 luaL_typerror

/// `0x0085F050` `luaL_typerror` against `vendor/lauxlib.c:61`: the exe calls `lua_pushfstring("%s expected, got %s", tname,
/// typename)` and then `luaL_argerror(L, narg, msg)`; the vendored function raises `bad argument #narg to '?' (<that text>)`.
#[test]
fn fn_0085f050_typerror() {
    let v = load(include_str!("fn_vectors/0085f050.vec"), "0x0085f050");
    let n = compare(&v, &[], |c| {
        let narg = c.input_u32(1) as i32;
        let tname = {
            let b = &c.inputs[2];
            String::from_utf8_lossy(&b[..b.iter().position(|x| *x == 0).unwrap_or(b.len())]).into_owned()
        };
        let calls = support::calls(&v, &c.outputs[0]);
        if calls.len() != 2 || calls[0].stub != "pushfstring" || calls[1].stub != "argerror" {
            return Err(format!("calls {calls:?}"));
        }
        let (fmt, a, b) = (calls[0].text(0), calls[0].text(1), calls[0].text(2));
        if a != tname {
            return Err(format!("the exe passes {a:?} as the expected type, the case gave {tname:?}"));
        }
        if calls[1].args[1].0 as i32 != narg || calls[1].args[2].0 != 0x1234 {
            return Err(format!("argerror called with {:?}", calls[1].args));
        }
        let exe_extra = fmt.replacen("%s", &a, 1).replacen("%s", &b, 1);
        let slots: Vec<port::Slot> = (0..4).map(|k| slot_of(word_at(&c.inputs[3], 8 * k + 4), word_at(&c.inputs[3], 8 * k))).collect();
        let cname = CString::new(tname.clone()).expect("no NUL");
        let st = State::new();
        // SAFETY: a live state; `luaL_typerror` always raises, the frame's `lua_pcall` catches it.
        let (status, msg) = unsafe {
            port::run_catch(st.0, &slots, &mut |l| {
                luaL_typerror(l, narg, cname.as_ptr());
            })
        };
        if status == 0 {
            return Err("the vendored typerror returned".into());
        }
        let (n, extra) = parse_argerror(&msg).ok_or(format!("message {msg:?}"))?;
        if n == narg && extra == exe_extra { Ok(()) } else { Err(format!("narg {narg}: exe {exe_extra:?}, vendored #{n} {extra:?}")) }
    });
    assert_eq!(n, v.cases.len());
}

// ---------------------------------------------------------------------------------------------------------------------
// 0x860D90 luaB_pairs, 0x860ED0 luaB_ipairs

/// The exe's result `k` (0..3) of a `pairs` / `ipairs` row as an `Obs`: slots `1 + k` of the captured stack (the argument is
/// slot 0 and `top` starts at slot 1).
fn exe_obs(c: &Case, k: usize) -> Obs {
    let (stk_in, stk_out) = (&c.inputs[4], &c.outputs[2]);
    let (w, t) = (word_at(stk_out, 8 * (1 + k)), word_at(stk_out, 8 * (1 + k) + 4));
    let (up0, up0tag) = (word_at(&c.inputs[3], 0x14), word_at(&c.inputs[3], 0x18));
    let (v0, t0) = (word_at(stk_in, 0), word_at(stk_in, 4));
    (t as i32, t == up0tag && w == up0, t == t0 && w == v0 && k == 1, if t == 3 { Some(w) } else { None })
}

/// The vendored result `i` (1-based) of a call of the global `fname` as an `Obs`; the argument is the global `A`, the closure's
/// upvalue function the global `U`.
unsafe fn port_obs(l: *mut lua_State, i: c_int) -> Obs {
    let ty = lua_type(l, i);
    lua_getglobal(l, c"U".as_ptr());
    // `base_open` pushes a fresh closure of the function for the upvalue, so the result is that function, not the global's closure.
    let is_up = lua_tocfunction(l, i).is_some() && lua_tocfunction(l, i).map(|f| f as usize) == lua_tocfunction(l, -1).map(|f| f as usize);
    lua_settop(l, lua_gettop(l) - 1);
    lua_getglobal(l, c"A".as_ptr());
    let is_arg = lua_rawequal(l, i, -1) == 1 && !lua_isnil(l, -1);
    lua_settop(l, lua_gettop(l) - 1);
    (ty, is_up, is_arg, if ty == 3 { Some(lua_tonumber(l, i).to_bits()) } else { None })
}

/// `pairs` / `ipairs` on the vendored side: `(error (narg, expected) | the three results)`.
fn port_pairs(fname: &CStr, arg: Option<port::Slot>) -> Result<Vec<Obs>, (i32, String)> {
    let st = State::with_libs();
    // SAFETY: a live state with the standard library.
    unsafe {
        let l = st.0;
        // The closure's upvalue: `next` for `pairs`; for `ipairs` its auxiliary function, the first result of a call on a table.
        if fname.to_bytes() == b"pairs" {
            lua_getglobal(l, c"next".as_ptr());
        } else {
            lua_getglobal(l, fname.as_ptr());
            lua_createtable(l, 0, 0);
            assert_eq!(lua_pcall(l, 1, 1, 0), 0, "ipairs on a table");
        }
        lua_setglobal(l, c"U".as_ptr());
        if let Some(a) = &arg {
            port::push(l, a);
            lua_setglobal(l, c"A".as_ptr());
        }
        lua_getglobal(l, fname.as_ptr());
        let n_args = match &arg {
            Some(_) => {
                lua_getglobal(l, c"A".as_ptr());
                1
            }
            None => 0,
        };
        let status = lua_pcall(l, n_args, LUA_MULTRET, 0);
        if status != 0 {
            let msg = port::top_text(l);
            let (n, extra) = parse_argerror(&msg).unwrap_or((-999, msg));
            return Err((n, extra));
        }
        let n = lua_gettop(l);
        Ok((1..=n).map(|i| port_obs(l, i)).collect())
    }
}

/// Shared by the `pairs` and `ipairs` tests: the exe's rows (`with arg`) and its no-argument row against the vendored
/// global `fname`; the vendored third result of `ipairs` is the number 0 (the exe's `mov [..],0; mov [..+4],3`), of `pairs` nil.
fn run_pairs_vectors(vec: &str, vec_noarg: &str, function: &str, fname: &CStr) {
    let v = load(vec, function);
    let v_noarg = load(vec_noarg, function);
    let one = |v: &Vectors, c: &Case, noarg: bool| -> Result<(), String> {
        let calls = support::calls(v, c.outputs.last().expect("calls output"));
        let arg = if noarg { None } else { Some(slot_of(word_at(&c.inputs[4], 4), word_at(&c.inputs[4], 0))) };
        let got = port_pairs(fname, arg);
        match (calls.is_empty(), got) {
            (false, Err((n, extra))) => {
                let (en, et) = typerror_of(&calls[0]);
                if calls.len() == 1 && en == n && et == "table" && extra.starts_with("table expected") {
                    Ok(())
                } else {
                    Err(format!("exe {calls:?}, vendored #{n} {extra:?}"))
                }
            }
            (true, Ok(res)) => {
                let eax = c.output_u32(0);
                let moved = word_at(&c.outputs[1], 8).wrapping_sub(word_at(&c.inputs[0], 8));
                let exe: Vec<Obs> = (0..3).map(|k| exe_obs(c, k)).collect();
                if eax == 3 && moved == 24 && res == exe { Ok(()) } else { Err(format!("exe ({eax}, +{moved}) {exe:?}, vendored {res:?}")) }
            }
            (e, g) => Err(format!("exe errored {}, vendored {g:?}", !e)),
        }
    };
    let n = compare(&v, &[], |c| one(&v, c, false));
    assert_eq!(n, v.cases.len());
    let n = compare(&v_noarg, &[], |c| one(&v_noarg, c, true));
    assert_eq!(n, v_noarg.cases.len());
}

/// `0x00860D90` `luaB_pairs` (`vendor/lbaselib.c:238`, `static`) against the global `pairs`: three results (the upvalue `next`, the
/// table, nil), or the `luaL_typerror` (argument 1, "table") the exe calls against the vendored "bad argument #1 ... (table
/// expected, ...)".
#[test]
fn fn_00860d90_pairs() {
    run_pairs_vectors(include_str!("fn_vectors/00860d90.vec"), include_str!("fn_vectors/00860d90_noarg.vec"), "0x00860d90", c"pairs");
}

/// `0x00860ED0` `luaB_ipairs` (`vendor/lbaselib.c:257`, `static`) against the global `ipairs`: the upvalue `ipairsaux`, the table,
/// the number 0; the same errors.
#[test]
fn fn_00860ed0_ipairs() {
    run_pairs_vectors(include_str!("fn_vectors/00860ed0.vec"), include_str!("fn_vectors/00860ed0_noarg.vec"), "0x00860ed0", c"ipairs");
}

// ---------------------------------------------------------------------------------------------------------------------
// 0x860CE0 luaB_next

/// `0x00860CE0` `luaB_next` (`vendor/lbaselib.c:226`, `static`) against the global `next`, on the four files of the function: the
/// exe's `luaH_next` is a stub that answers 0 (`_end`, `_short`, `_long`) or 1 (`_more`); the vendored side gets a table that has no
/// entry in the first three and one entry in `_more`, and the key nil. The count returned, and the nil the exe pushes when the
/// stub answers 0, are compared; what `luaH_next` writes into the key and value slots is not (it is a stub).
#[test]
fn fn_00860ce0_next() {
    let files = [
        ("end", include_str!("fn_vectors/00860ce0_end.vec")),
        ("more", include_str!("fn_vectors/00860ce0_more.vec")),
        ("short", include_str!("fn_vectors/00860ce0_short.vec")),
        ("long", include_str!("fn_vectors/00860ce0_long.vec")),
    ];
    for (kind, text) in files {
        let v = load(text, "0x00860ce0");
        let n = compare(&v, &[], |c| {
            let (top_in, base_in) = (word_at(&c.inputs[0], 8), word_at(&c.inputs[0], 12));
            let nargs = (top_in - base_in) / 8;
            let (tag0, v0) = (word_at(&c.inputs[1], 4), word_at(&c.inputs[1], 0));
            let calls = support::calls(&v, &c.outputs[3]);
            let st = State::with_libs();
            // SAFETY: a live state with the standard library.
            let got = unsafe {
                let l = st.0;
                lua_getglobal(l, c"next".as_ptr());
                if tag0 == 5 {
                    lua_createtable(l, 0, 0);
                    if kind == "more" {
                        lua_pushnumber(l, 1.0);
                        lua_setfield(l, -2, c"a".as_ptr());
                    }
                } else {
                    port::push(l, &slot_of(tag0, v0));
                }
                for k in 1..nargs {
                    port::push(l, &if k == 1 { port::Slot::Nil } else { port::Slot::Num(word_at(&c.inputs[1], 8 * k as usize)) });
                }
                if lua_pcall(l, nargs as c_int, LUA_MULTRET, 0) != 0 {
                    let (n, extra) = parse_argerror(&port::top_text(l)).ok_or("an argument error".to_string())?;
                    Err((n, extra))
                } else {
                    let n = lua_gettop(l);
                    Ok((n, lua_type(l, n)))
                }
            };
            match got {
                Err((n, extra)) => {
                    let (en, et) = typerror_of(calls.first().ok_or("the exe raised no typerror")?);
                    if en == n && et == "table" && extra.starts_with("table expected") {
                        Ok(())
                    } else {
                        Err(format!("exe typerror #{en} {et:?}, vendored #{n} {extra:?}"))
                    }
                }
                Ok((n, last_type)) => {
                    if calls.len() != 1 || calls[0].stub != "next" {
                        return Err(format!("exe made the calls {calls:?}"));
                    }
                    let eax = c.output_u32(0);
                    let top_out = word_at(&c.outputs[1], 8);
                    let top_tag = word_at(&c.outputs[2], 8 * ((top_out - base_in) / 8 - 1) as usize + 4);
                    // The exe's last value is a nil when it returns 1.
                    let exe_last = if eax == 1 { 0 } else { 99 };
                    let port_last = if n == 1 { last_type } else { 99 };
                    if eax as i32 == n && exe_last == port_last && (eax != 1 || top_tag == 0) {
                        Ok(())
                    } else {
                        Err(format!("{kind}: exe returns {eax}, vendored {n} results (last type {last_type})"))
                    }
                }
            }
        });
        assert_eq!(n, v.cases.len(), "{kind}");
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// 0x860E20 ipairsaux

/// `0x00860E20` `ipairsaux` (`vendor/lbaselib.c:247`, `static`; the second result of `ipairs`) against the function `ipairs`
/// returns, on the three files of the function. The exe's `luaH_getnum` is a stub that answers nil (`_nil`: the function
/// returns 0) or a number (`_val`: returns 2); the vendored table holds the number at the key the exe's stub received, so a
/// disagreement on the key (`i + 1`) shows as a nil here. Compared: the count, the number pushed (`i + 1`, as a float), the value;
/// or the first `luaL_typerror` the exe calls (argument number and type name) against the vendored error.
#[test]
fn fn_00860e20_ipairsaux() {
    let files = [
        ("nil", include_str!("fn_vectors/00860e20_nil.vec")),
        ("val", include_str!("fn_vectors/00860e20_val.vec")),
        ("noarg", include_str!("fn_vectors/00860e20_noarg.vec")),
    ];
    for (kind, text) in files {
        let v = load(text, "0x00860e20");
        let differs = if kind == "val" { IPAIRSAUX_VAL_DIFFERS } else { &[] };
        let n = compare(&v, differs, |c| ipairsaux_row(&v, kind, c));
        assert_eq!(n, v.cases.len() - differs.len(), "{kind}");
    }
}

/// The case of `00860e20_val` that differs: the argument 3e9 (`0x4f32d05e`) is beyond 32 bits, the exe's `lua_Integer` gives
/// 0x80000000 (`cvttss2si`) and the key it looks up is `INT_MIN + 1` (the stub received -2147483647); the vendored `lua_Integer` is
/// 64-bit and `luaL_checkint` truncates it (`vendor/lauxlib.h`), so its key is another and the table has no value there: the exe
/// returns 2, the vendored function 0. A script reaches it only with an `ipairs` index above 2^31.
const IPAIRSAUX_VAL_DIFFERS: &[u32] = &[5];

#[test]
fn fn_00860e20_ipairsaux_known_difference() {
    let v = load(include_str!("fn_vectors/00860e20_val.vec"), "0x00860e20");
    let c = v.cases.iter().find(|c| c.index == 5).expect("case 5");
    assert_eq!(word_at(&c.inputs[1], 8), 0x4f32_d05e, "case 5 is the argument 3e9");
    let e = ipairsaux_row(&v, "val", c).expect_err("the two still differ");
    assert!(e.starts_with("exe returns 2, vendored 0 (key Some(-2147483647))"), "{e}");
}

fn ipairsaux_row(v: &Vectors, kind: &str, c: &Case) -> Result<(), String> {
    {
        {
            let (top_in, base_in) = (word_at(&c.inputs[0], 8), word_at(&c.inputs[0], 12));
            let nargs = (top_in - base_in) / 8;
            let calls = support::calls(v, c.outputs.last().expect("calls output"));
            let typeerrs: Vec<&Rec> = calls.iter().filter(|r| r.stub == "typerror").collect();
            let key = calls.iter().find(|r| r.stub == "getnum").map(|r| r.args[0].0 as i32);
            let st = State::with_libs();
            // SAFETY: a live state with the standard library.
            let got = unsafe {
                let l = st.0;
                lua_getglobal(l, c"ipairs".as_ptr());
                lua_createtable(l, 0, 0);
                assert_eq!(lua_pcall(l, 1, 1, 0), 0, "ipairs on a table");
                lua_setglobal(l, c"AUX".as_ptr());
                lua_createtable(l, 0, 0);
                if kind == "val" {
                    if let Some(k) = key {
                        lua_pushnumber(l, 5.0);
                        lua_rawseti(l, -2, k);
                    }
                }
                lua_setglobal(l, c"T".as_ptr());
                lua_getglobal(l, c"AUX".as_ptr());
                for k in 0..nargs as usize {
                    let (w, t) = if kind == "noarg" { (0, 0) } else { (word_at(&c.inputs[1], 8 * k), word_at(&c.inputs[1], 8 * k + 4)) };
                    if k == 0 && t == 5 {
                        lua_getglobal(l, c"T".as_ptr());
                    } else {
                        port::push(l, &slot_of(t, w));
                    }
                }
                if lua_pcall(l, nargs as c_int, LUA_MULTRET, 0) != 0 {
                    let (n, extra) = parse_argerror(&port::top_text(l)).ok_or("an argument error".to_string())?;
                    Err((n, extra))
                } else {
                    let n = lua_gettop(l);
                    Ok((n, if n == 2 { (lua_tonumber(l, 1).to_bits(), lua_tonumber(l, 2).to_bits()) } else { (0, 0) }))
                }
            };
            match got {
                Err((n, extra)) => {
                    let (en, et) = typerror_of(typeerrs.first().ok_or("the exe raised no typerror")?);
                    if en == n && extra.starts_with(&format!("{et} expected")) {
                        Ok(())
                    } else {
                        Err(format!("exe typerror #{en} {et:?}, vendored #{n} {extra:?}"))
                    }
                }
                Ok((n, (r1, r2))) => {
                    if !typeerrs.is_empty() {
                        return Err(format!("the exe raised {typeerrs:?}, the vendored function did not"));
                    }
                    let eax = c.output_u32(0);
                    if eax as i32 != n {
                        return Err(format!("exe returns {eax}, vendored {n} (key {key:?})"));
                    }
                    if n == 2 {
                        let out = &c.outputs[2];
                        let top_in_off = (top_in - base_in) as usize;
                        let (e1, e2) = (word_at(out, top_in_off), word_at(out, top_in_off + 8));
                        if (e1, e2) != (r1, r2) {
                            return Err(format!("exe pushed {e1:#x}, {e2:#x}; vendored {r1:#x}, {r2:#x}"));
                        }
                    }
                    Ok(())
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// 0x863200 luaopen_table, 0x862100 luaopen_base, 0x861F60 base_open

/// The image ranges a vectors file captured with `mem:<address>:<size>`, with the bytes of case 0.
fn mem_regions(v: &Vectors) -> Vec<(u32, Vec<u8>)> {
    let caps = v.header("captures").expect("captures header");
    let c = &v.cases[0];
    caps.split(',')
        .enumerate()
        .filter_map(|(i, name)| {
            let rest = name.strip_prefix("mem:0x")?;
            let (addr, _size) = rest.split_once(":0x")?;
            Some((u32::from_str_radix(addr, 16).expect("an address"), c.outputs[i].clone()))
        })
        .collect()
}

/// The NUL-terminated string at exe address `p`, out of the captured ranges.
fn string_at(regions: &[(u32, Vec<u8>)], p: u32) -> String {
    let (base, bytes) = regions.iter().find(|(b, d)| p >= *b && ((p - *b) as usize) < d.len()).unwrap_or_else(|| panic!("{p:#x} is in no captured range"));
    let tail = &bytes[(p - base) as usize..];
    String::from_utf8_lossy(&tail[..tail.iter().position(|x| *x == 0).expect("a NUL inside the range")]).into_owned()
}

/// The rows `{name, function}` of a recorded `luaL_Reg` array (the bytes behind the stub's last argument), up to its NUL row:
/// `(name, exe function address)`.
fn reg_rows(regions: &[(u32, Vec<u8>)], bytes: &[u8]) -> Vec<(String, u32)> {
    let mut rows = Vec::new();
    for pair in bytes.chunks(8) {
        let (name, f) = (word_at(pair, 0), word_at(pair, 4));
        if name == 0 {
            assert_eq!(f, 0, "the terminating row");
            return rows;
        }
        rows.push((string_at(regions, name), f));
    }
    panic!("no terminating row in {} recorded bytes", bytes.len());
}

/// The string keys of the table at stack index `idx` of the vendored state.
fn table_keys(l: *mut lua_State, idx: c_int) -> std::collections::BTreeSet<String> {
    let mut keys = std::collections::BTreeSet::new();
    // SAFETY: a live state; `idx` is an absolute index of a table; the loop leaves the stack as it found it.
    unsafe {
        lua_pushnil(l);
        while lua_next(l, idx) != 0 {
            lua_settop(l, lua_gettop(l) - 1);
            keys.insert(CStr::from_ptr(lua_tolstring(l, -1, std::ptr::null_mut())).to_string_lossy().into_owned());
        }
    }
    keys
}

/// `0x00863200` `luaopen_table` against `vendor/ltablib.c:283`: it registers the library "table" with the same function names and
/// returns 1. (Which function stands behind each name is the business of the table-library functions, not compared here.)
#[test]
fn fn_00863200_luaopen_table_names() {
    let v = load(include_str!("fn_vectors/00863200.vec"), "0x00863200");
    let c = &v.cases[0];
    let regions = mem_regions(&v);
    let calls = support::calls(&v, &c.outputs[1]);
    assert_eq!(calls.len(), 1);
    assert_eq!((calls[0].stub.as_str(), calls[0].text(0).as_str()), ("register", "table"));
    let exe: std::collections::BTreeSet<String> = reg_rows(&regions, &calls[0].args[2].1).into_iter().map(|r| r.0).collect();
    let st = State::new();
    // SAFETY: a live state.
    let (n, got) = unsafe {
        let n = luaopen_table(st.0);
        lua_getglobal(st.0, c"table".as_ptr());
        (n, table_keys(st.0, lua_gettop(st.0)))
    };
    assert_eq!(c.output_u32(0), 1, "the exe returns 1");
    assert_eq!(n, 1, "the vendored function returns 1");
    assert_eq!(exe, got);
    assert_eq!(exe.len(), 9);
}

/// `0x00862100` `luaopen_base` against `vendor/lbaselib.c:648`: `base_open` first, then the library "coroutine" with the same
/// function names, and 2 returned.
#[test]
fn fn_00862100_luaopen_base_coroutine_names() {
    let v = load(include_str!("fn_vectors/00862100.vec"), "0x00862100");
    let c = &v.cases[0];
    let regions = mem_regions(&v);
    let calls = support::calls(&v, &c.outputs[1]);
    assert_eq!(calls.iter().map(|r| r.stub.as_str()).collect::<Vec<_>>(), ["base_open", "register"], "base_open runs before the registration");
    assert_eq!(calls[1].text(0), "coroutine");
    let exe: std::collections::BTreeSet<String> = reg_rows(&regions, &calls[1].args[2].1).into_iter().map(|r| r.0).collect();
    let st = State::new();
    // SAFETY: a live state.
    let (n, got) = unsafe {
        let n = luaopen_base(st.0);
        lua_getglobal(st.0, c"coroutine".as_ptr());
        (n, table_keys(st.0, lua_gettop(st.0)))
    };
    assert_eq!(c.output_u32(0), 2, "the exe returns 2");
    assert_eq!(n, 2, "the vendored function returns 2");
    assert_eq!(exe, got);
    assert_eq!(exe.len(), 6);
}

/// `0x00861F60` `base_open` (`vendor/lbaselib.c:626`, `static`) through `luaopen_base`: the exe's recorded calls say which globals it
/// creates (`_G`, `_VERSION`, the `base_funcs` rows, `ipairs`, `pairs`, `newproxy`), what `_VERSION` holds, how many upvalues the
/// three closures get, and that `newproxy`'s upvalue is a table that is its own metatable with `__mode` = "kv"; the vendored state
/// after `luaopen_base` must show the same.
#[test]
fn fn_00861f60_base_open() {
    let v = load(include_str!("fn_vectors/00861f60.vec"), "0x00861f60");
    let c = &v.cases[0];
    let regions = mem_regions(&v);
    let calls = support::calls(&v, &c.outputs[0]);
    let mut globals = std::collections::BTreeSet::new();
    let mut version = String::new();
    let mut upvalues = std::collections::BTreeMap::new();
    let (mut last_n, mut last_str, mut mode, mut meta_idx) = (0u32, String::new(), String::new(), 0i32);
    for r in &calls {
        match r.stub.as_str() {
            "register" => {
                assert_eq!(r.text(0), "_G");
                globals.extend(reg_rows(&regions, &r.args[2].1).into_iter().map(|row| row.0));
            }
            "newlstr" => last_str = string_at_bytes(&r.args[1].1),
            "pushcclosure" => last_n = r.args[0].0,
            "setmetatable" => meta_idx = r.args[0].0 as i32,
            "setfield" => {
                let (idx, name) = (r.args[0].0 as i32, r.text(1));
                match (idx, name.as_str()) {
                    (-10002, "_VERSION") => version = last_str.clone(),
                    (-2, "__mode") => mode = last_str.clone(),
                    (-2, "ipairs" | "pairs") | (-10002, "newproxy") => {
                        upvalues.insert(name.clone(), last_n);
                    }
                    (-10002, "_G") => {}
                    other => panic!("an unexpected setfield {other:?}"),
                }
                if idx == -10002 || name == "ipairs" || name == "pairs" {
                    globals.insert(name);
                }
            }
            _ => {}
        }
    }
    assert_eq!(meta_idx, -2, "the table is its own metatable: setmetatable(L, -2) after pushvalue(L, -1)");
    let st = State::new();
    // SAFETY: a live state.
    unsafe {
        let l = st.0;
        luaopen_base(l);
        lua_pushvalue(l, LUA_GLOBALSINDEX);
        let mut got = table_keys(l, lua_gettop(l));
        got.remove("coroutine");
        assert_eq!(globals, got, "the globals base_open creates");
        lua_getglobal(l, c"_VERSION".as_ptr());
        assert_eq!(CStr::from_ptr(lua_tolstring(l, -1, std::ptr::null_mut())).to_str().expect("utf8"), version);
        for name in ["ipairs", "pairs", "newproxy"] {
            let cname = CString::new(name).expect("no NUL");
            lua_getglobal(l, cname.as_ptr());
            let f = lua_gettop(l);
            let n = (1..).take_while(|k| !lua_getupvalue(l, f, *k).is_null()).count();
            lua_settop(l, f);
            assert_eq!(n as u32, upvalues[name], "upvalues of {name}");
        }
        lua_getglobal(l, c"newproxy".as_ptr());
        assert!(!lua_getupvalue(l, lua_gettop(l), 1).is_null());
        let w = lua_gettop(l);
        assert_eq!(lua_type(l, w), LUA_TTABLE);
        assert_eq!(lua_getmetatable(l, w), 1);
        assert_eq!(lua_rawequal(l, w, w + 1), 1, "the weak table is its own metatable");
        lua_getfield(l, w, c"__mode".as_ptr());
        assert_eq!(CStr::from_ptr(lua_tolstring(l, -1, std::ptr::null_mut())).to_str().expect("utf8"), mode);
    }
    assert_eq!((version.as_str(), mode.as_str()), ("Lua 5.1", "kv"));
    assert_eq!(upvalues.values().copied().collect::<Vec<_>>(), [1, 1, 1]);
}

/// `0x0085EF70` `luaL_argerror` against `vendor/lauxlib.c:43`, from inside a C function frame (the exe's `lua_getstack` finds
/// the frame, its `lua_getinfo` finds no name, so the name is "?"): the exe calls `luaL_error` with the format `bad argument #%d to
/// '%s' (%s)` and `(narg, "?", extramsg)`; the text it makes must be the message the vendored function raises. The no-frame
/// branch and the "method" branches are not reached (see the spec).
#[test]
fn fn_0085ef70_argerror_in_a_c_frame() {
    let v = load(include_str!("fn_vectors/0085ef70.vec"), "0x0085ef70");
    let n = compare(&v, &[], |c| {
        let narg = c.input_u32(1) as i32;
        let extra = string_at_bytes(&c.inputs[2]);
        let calls = support::calls(&v, &c.outputs[0]);
        if calls.len() != 1 || calls[0].stub != "error" {
            return Err(format!("calls {calls:?}"));
        }
        let r = &calls[0];
        let exe_msg = r.text(0).replacen("%d", &(r.args[1].0 as i32).to_string(), 1).replacen("%s", &r.text(2), 1).replacen("%s", &r.text(3), 1);
        let cextra = CString::new(extra).expect("no NUL");
        let st = State::new();
        // SAFETY: a live state; `luaL_argerror` always raises, the frame's `lua_pcall` catches it.
        let (status, msg) = unsafe {
            port::run_catch(st.0, &[], &mut |l| {
                luaL_argerror(l, narg, cextra.as_ptr());
            })
        };
        if status != 0 && msg == exe_msg { Ok(()) } else { Err(format!("exe {exe_msg:?}, vendored {msg:?} (status {status})")) }
    });
    assert_eq!(n, v.cases.len());
}

/// `0x0085F0A0` `luaL_where` against `vendor/lauxlib.c:73`, from inside a C function frame: level 0 is that frame (a C function,
/// `currentline` -1) and levels 1 and 5 do not exist, so every case pushes the empty string; the exe does it through `luaS_newlstr`
/// (L, "", 0) and moves `top` by one slot (tag 4). A frame with a line (`file:line:`) needs a Lua function and is not reached.
#[test]
fn fn_0085f0a0_where_in_a_c_frame() {
    let v = load(include_str!("fn_vectors/0085f0a0.vec"), "0x0085f0a0");
    let n = compare(&v, &[], |c| {
        let level = c.input_u32(1) as i32;
        let calls = support::calls(&v, &c.outputs[0]);
        if calls.len() != 1 || calls[0].stub != "newlstr" || calls[0].args[2].0 != 0 {
            return Err(format!("calls {calls:?}"));
        }
        let (top_in, top_out) = (word_at(&c.inputs[0], 8), word_at(&c.outputs[1], 8));
        let tag_at_top = word_at(&c.outputs[2], (top_in - word_at(&c.inputs[0], 12)) as usize + 4);
        if top_out - top_in != 8 || tag_at_top != 4 {
            return Err(format!("exe: top moved {} bytes, tag {tag_at_top}", top_out - top_in));
        }
        let st = State::new();
        let mut seen = None;
        // SAFETY: a live state inside a C frame.
        let (status, _) = unsafe {
            port::run_catch(st.0, &[], &mut |l| {
                let before = lua_gettop(l);
                luaL_where(l, level);
                seen = Some((lua_gettop(l) - before, lua_type(l, -1), port::top_text(l)));
            })
        };
        match (status, seen) {
            (0, Some((1, LUA_TSTRING, text))) if text.is_empty() => Ok(()),
            other => Err(format!("level {level}: vendored {other:?}")),
        }
    });
    assert_eq!(n, v.cases.len());
}

/// `0x0085F135` `luaL_error` (its entry `0x85F130` jumps through `0x4A35BD`, which loads ECX = 1 from `[0x0245D69C]`) against
/// `vendor/lauxlib.c:86`, from inside a C function frame: the exe calls `luaL_where(L, 1)`, `lua_pushvfstring(L, fmt, argp)`,
/// `lua_concat(L, 2)` (last = top - base - 1) and `lua_error`; the message the vendored function raises must be the format
/// applied to the same arguments (the formats here use `%d` only, whose words are the 16 bytes recorded behind `argp`).
#[test]
fn fn_0085f135_lual_error_in_a_c_frame() {
    let v = load(include_str!("fn_vectors/0085f135.vec"), "0x0085f135");
    let n = compare(&v, &[], |c| {
        let calls = support::calls(&v, &c.outputs[1]);
        let names: Vec<&str> = calls.iter().map(|r| r.stub.as_str()).collect();
        if c.output_u32(0) != 0 || names != ["where", "pushvfstring", "concat", "errormsg"] {
            return Err(format!("eax {}, calls {names:?}", c.output_u32(0)));
        }
        let (top, base) = (word_at(&c.inputs[0], 8), word_at(&c.inputs[0], 12));
        let (where_, pv, concat) = (&calls[0], &calls[1], &calls[2]);
        if where_.args[1].0 != 1 || concat.args[1].0 != 2 || concat.args[2].0 != (top - base) / 8 - 1 {
            return Err(format!("where level {}, concat {:?}", where_.args[1].0, concat.args));
        }
        let fmt = pv.text(0);
        let words: Vec<i32> = pv.args[2].1.chunks(4).map(|w| word_at(w, 0) as i32).collect();
        let mut exe_msg = fmt.clone();
        for w in &words {
            if exe_msg.contains("%d") {
                exe_msg = exe_msg.replacen("%d", &w.to_string(), 1);
            }
        }
        let cfmt = CString::new(fmt).expect("no NUL");
        let (a1, a2) = (word_at(&c.inputs[3], 0) as c_int, word_at(&c.inputs[4], 0) as c_int);
        let st = State::new();
        // SAFETY: a live state inside a C frame; the call always raises and the frame's `lua_pcall` catches it.
        let (status, msg) = unsafe {
            port::run_catch(st.0, &[], &mut |l| {
                luaL_error(l, cfmt.as_ptr(), a1, a2);
            })
        };
        if status != 0 && msg == exe_msg { Ok(()) } else { Err(format!("exe {exe_msg:?}, vendored {msg:?} (status {status})")) }
    });
    assert_eq!(n, v.cases.len());
}

/// `0x0085F9E0` `luaL_findtable` against `vendor/lauxlib.c:357`, on the three files of the function (the exe's table lookups are
/// stubs that answer nil in `_create`, a table in `_existing`, a table then a number in `_blocked`): the names the exe looks up and
/// creates, in order, with the size hint it gives the last table; what it returns (NULL, or the rest of the name from the component
/// that is not a table) against the vendored function run on a root table built to the same state.
#[test]
fn fn_0085f9e0_findtable() {
    let files = [
        ("create", include_str!("fn_vectors/0085f9e0_create.vec")),
        ("existing", include_str!("fn_vectors/0085f9e0_existing.vec")),
        ("blocked", include_str!("fn_vectors/0085f9e0_blocked.vec")),
    ];
    for (kind, text) in files {
        let v = load(text, "0x0085f9e0");
        let n = compare(&v, &[], |c| findtable_row(&v, kind, c));
        assert_eq!(n, v.cases.len(), "{kind}");
    }
}

fn findtable_row(v: &Vectors, kind: &str, c: &Case) -> Result<(), String> {
    let (fname_ptr, hint) = (c.input_u32(2), c.input_u32(3) as i32);
    let fname = string_at_bytes(&c.inputs[4]);
    let comps: Vec<&str> = fname.split('.').collect();
    let calls = support::calls(v, &c.outputs[1]);
    let names: Vec<&str> = calls.iter().map(|r| r.stub.as_str()).collect();
    let eax = c.output_u32(0);
    // What the exe did, as a list of expected calls.
    let mut want: Vec<(&str, String)> = Vec::new();
    let last = comps.len() - 1;
    let blocked_at = if kind == "blocked" { Some(1) } else { None };
    for (i, comp) in comps.iter().enumerate() {
        want.push(("newlstr", comp.to_string()));
        want.push(("getstr", String::new()));
        if blocked_at == Some(i) {
            break;
        }
        if kind == "create" {
            want.push(("newtable", if i == last { hint } else { 1 }.to_string()));
            want.push(("newlstr", comp.to_string()));
            want.push(("settable", String::new()));
        }
    }
    let got: Vec<(&str, String)> = calls
        .iter()
        .map(|r| match r.stub.as_str() {
            // `luaS_newlstr(L, s, len)` takes the first `len` characters of `s`, which points into the whole name.
            "newlstr" => ("newlstr", r.text(1).chars().take(r.args[2].0 as usize).collect()),
            "newtable" => ("newtable", (r.args[2].0 as i32).to_string()),
            other => (if other == "getstr" { "getstr" } else { "settable" }, String::new()),
        })
        .collect();
    if got != want || names.contains(&"step") {
        return Err(format!("exe calls {got:?}, expected {want:?}"));
    }
    let cname = CString::new(fname.clone()).expect("no NUL");
    let st = State::new();
    // SAFETY: a live state; the root table is at index 1.
    let (ret_offset, ok) = unsafe {
        let l = st.0;
        lua_createtable(l, 0, 0);
        let root = lua_gettop(l);
        if kind != "create" {
            // The nested tables the lookups found: all of them (`existing`), or all but the last, which is the number 5 (`blocked`).
            let mut parent = root;
            for (i, comp) in comps.iter().enumerate() {
                let ccomp = CString::new(*comp).expect("no NUL");
                let is_number = kind == "blocked" && i == 1;
                if is_number {
                    lua_pushnumber(l, 5.0);
                } else {
                    lua_createtable(l, 0, 0);
                }
                lua_pushvalue(l, -1);
                lua_setfield(l, parent, ccomp.as_ptr());
                parent = lua_gettop(l);
                if is_number {
                    break;
                }
            }
            lua_settop(l, root);
        }
        let top_before = lua_gettop(l);
        let ret = luaL_findtable(l, root, cname.as_ptr(), hint);
        let ret_offset = if ret.is_null() { None } else { Some(ret as usize - cname.as_ptr() as usize) };
        // The chain below the root must be tables down to the last component (all kinds but `blocked`).
        let mut ok = true;
        if kind != "blocked" {
            ok &= lua_gettop(l) == top_before + 1 && lua_type(l, -1) == LUA_TTABLE;
            let last_table = lua_topointer(l, -1);
            lua_pushvalue(l, root);
            for comp in &comps {
                let ccomp = CString::new(*comp).expect("no NUL");
                lua_getfield(l, -1, ccomp.as_ptr());
                ok &= lua_type(l, -1) == LUA_TTABLE;
            }
            ok &= lua_topointer(l, -1) == last_table;
        } else {
            ok &= lua_gettop(l) == top_before;
        }
        (ret_offset, ok)
    };
    let exe_offset = if eax == 0 { None } else { Some((eax - fname_ptr) as usize) };
    let want_offset = if kind == "blocked" { Some(comps[0].len() + 1) } else { None };
    if ok && ret_offset == exe_offset && exe_offset == want_offset {
        Ok(())
    } else {
        Err(format!("{kind} {fname:?}: exe returns offset {exe_offset:?}, vendored {ret_offset:?} (chain ok {ok})"))
    }
}

/// The message `luaL_loadbuffer` gives for the one-character chunk "(" under chunk name `name` (NULL: no name): it starts with the
/// chunk label `lua_load` made from the name.
fn loadbuffer_label(name: Option<&CStr>) -> (c_int, String) {
    let st = State::new();
    // SAFETY: a live state; the buffer holds one byte.
    unsafe {
        let status = luaL_loadbuffer(st.0, c"(".as_ptr(), 1, name.map_or(std::ptr::null(), |n| n.as_ptr()));
        (status, port::top_text(st.0))
    }
}

/// `0x00860240` `luaL_loadbuffer` (with `lua_load` inlined) against `vendor/lauxlib.c:609` and `vendor/lapi.c:862`: the exe hands
/// `luaD_protectedparser` a zio whose reader is `getS` (`0x860220`, the function of the test above) and whose first two words are 0,
/// the state it was given, and the chunk name (NULL becomes "?"), and returns its status. The vendored function must label a
/// chunk with the exe's name exactly as it labels one with the name the case gave.
#[test]
fn fn_00860240_loadbuffer_name_and_reader() {
    let v = load(include_str!("fn_vectors/00860240.vec"), "0x00860240");
    let n = compare(&v, &[], |c| {
        let calls = support::calls(&v, &c.outputs[1]);
        if calls.len() != 1 || calls[0].stub != "parser" || c.output_u32(0) != 3 {
            return Err(format!("eax {}, calls {calls:?}", c.output_u32(0)));
        }
        let r = &calls[0];
        let z = &r.args[0].1;
        let words: Vec<u32> = z.chunks(4).map(|w| word_at(w, 0)).collect();
        if words[0] != 0 || words[1] != 0 || words[2] != 0x0086_0220 || words[4] != r.args[2].0 {
            return Err(format!("zio {words:x?}, L {:#x}", r.args[2].0));
        }
        let exe_name = r.text(1);
        let case_name = c.inputs[0].as_slice();
        let case_name = if case_name.is_empty() { None } else { Some(CString::new(string_at_bytes(case_name)).expect("no NUL")) };
        let want = loadbuffer_label(case_name.as_deref());
        let got = loadbuffer_label(Some(CString::new(exe_name.clone()).expect("no NUL")).as_deref());
        if want == got && want.0 == LUA_ERRSYNTAX && want.1.contains(':') {
            Ok(())
        } else {
            Err(format!("exe passes {exe_name:?}: the vendored loader labels {got:?}, with the case's name {want:?}"))
        }
    });
    assert_eq!(n, v.cases.len());
}

/// The NUL-terminated string at the start of recorded bytes.
fn string_at_bytes(b: &[u8]) -> String {
    String::from_utf8_lossy(&b[..b.iter().position(|x| *x == 0).unwrap_or(b.len())]).into_owned()
}
