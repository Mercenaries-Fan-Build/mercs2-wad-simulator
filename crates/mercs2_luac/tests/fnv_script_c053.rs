//! The exe's statically linked Lua 5.1 (ltable.c, ldo.c, lfunc.c) against the vendored C Lua of this crate.
//!
//! Each test reads the vectors file `mercs2_probe fn-vectors` wrote for one exe function (`tests/fn_vectors/<va>.yaml` ->
//! `<va>.vec`: the exe's machine code run in the emulator on the spec's cases), builds the same Lua-level state on a real
//! `lua_State` of the vendored C and compares what Lua can observe: the traversal position of a key, the error text, the
//! values of the stack. The exe's blocks are 32-bit and the vendored objects are 64-bit allocations: their memory is never
//! compared.
//!
//! A row where the two differ is not hidden: the test of the function skips the case numbers listed in its `*_DIFFERS`
//! table, and a second test (`..._known_difference`) asserts that each listed case still differs.
//! Regenerate a file with `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --out
//! tests/fn_vectors/<va>.vec`.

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

    /// One recorded call: the stub's index and, per argument, its word and the bytes behind it.
    pub type Call = (u32, Vec<(u32, Vec<u8>)>);

    /// The calls a case's `calls` capture holds: per call the stub index, the words of its arguments and the bytes behind
    /// each pointer argument (`layouts[stub][arg]` bytes, 0 for a plain word). Layout (`ws-harness3/HANDOVER_HARNESS_3.md`
    /// section 1): `u32 count`, then per call `u32 stub index, u32 return address`, per argument `u32 word` and its bytes.
    pub fn calls(block: &[u8], layouts: &[&[usize]]) -> Vec<Call> {
        let mut at = 4;
        let n = word_at(block, 0) as usize;
        let mut out = Vec::new();
        for _ in 0..n {
            let stub = word_at(block, at);
            at += 8;
            let mut args = Vec::new();
            for len in layouts[stub as usize] {
                let w = word_at(block, at);
                at += 4;
                args.push((w, block[at..at + len].to_vec()));
                at += len;
            }
            out.push((stub, args));
        }
        assert_eq!(at, block.len(), "the calls capture is read to its end");
        out
    }

    /// The text of a NUL-terminated byte run.
    pub fn text(b: &[u8]) -> String {
        let end = b.iter().position(|x| *x == 0).unwrap_or(b.len());
        String::from_utf8_lossy(&b[..end]).into_owned()
    }
}

use mercs2_formats::fn_vectors::Case;
use mercs2_luac::sys::*;
use std::os::raw::{c_int, c_void};
use support::{calls, compare, load, text, word_at};

/// A fresh vendored state, closed on drop.
struct State(*mut lua_State);

impl State {
    fn new() -> State {
        // SAFETY: a fresh state; no library is opened.
        State(unsafe { luaL_newstate() })
    }
}

impl Drop for State {
    fn drop(&mut self) {
        // SAFETY: the state is ours and nothing refers to it any more.
        unsafe { lua_close(self.0) }
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// 0x868E50 findindex (ltable.c:145, static: reached through lua_next)

/// A key of a spec's table: the exe's value word and tag word.
type Key = (u32, u32);

/// What the exe or the vendored `lua_next` does with a key: the key's position in the traversal (-1 for the start), or the
/// error text.
#[derive(Debug, PartialEq, Eq)]
enum Next {
    Rank(i64),
    Error(String),
}

/// Work of one `lua_cpcall`: the table to build and the key to ask `lua_next` about.
struct NextJob {
    sizearray: u32,
    nodes: [Key; 4],
    key: Key,
    out: Option<Next>,
    layout_ok: bool,
}

/// Push the Lua value of an exe key (tag 0 nil, 1 boolean, 2 light userdata, 3 number).
unsafe fn push_key(l: *mut lua_State, k: Key) {
    match k.1 {
        0 => lua_pushnil(l),
        1 => lua_pushboolean(l, (k.0 != 0) as c_int),
        2 => lua_pushlightuserdata(l, k.0 as usize as *mut c_void),
        3 => lua_pushnumber(l, f32::from_bits(k.0)),
        t => panic!("tag {t}"),
    }
}

/// The key at stack index `idx` as an exe key.
unsafe fn read_key(l: *mut lua_State, idx: c_int) -> Key {
    match lua_type(l, idx) {
        LUA_TBOOLEAN => (lua_toboolean(l, idx) as u32, 1),
        LUA_TLIGHTUSERDATA => (lua_touserdata(l, idx) as usize as u32, 2),
        LUA_TNUMBER => (lua_tonumber(l, idx).to_bits(), 3),
        t => panic!("type {t}"),
    }
}

/// The C function of the job: builds `lua_createtable(sizearray, 4)` with the array keys 1..sizearray and the node keys
/// (nodes 0..2 first, node 3 last, as a collision takes the free position at the end), checks that `lua_next` lists them
/// in the order of the spec's layout, then asks `lua_next` for the key after the case's key.
unsafe extern "C-unwind" fn next_job(l: *mut lua_State) -> c_int {
    let job = &mut *(lua_touserdata(l, 1) as *mut NextJob);
    lua_settop(l, 0);
    lua_createtable(l, job.sizearray as c_int, 4);
    for i in 1..=job.sizearray {
        lua_pushboolean(l, 1);
        lua_rawseti(l, 1, i as c_int);
    }
    for n in job.nodes.iter().filter(|n| n.1 != 0) {
        push_key(l, *n);
        lua_pushboolean(l, 1);
        lua_rawset(l, 1);
    }
    let mut order = Vec::new();
    lua_pushnil(l);
    while lua_next(l, 1) != 0 {
        lua_settop(l, 3);
        order.push(read_key(l, 2));
        lua_settop(l, 2);
    }
    let mut want: Vec<Key> = (1..=job.sizearray).map(|i| ((i as f32).to_bits(), 3)).collect();
    want.extend(job.nodes.iter().filter(|n| n.1 != 0).copied());
    job.layout_ok = order == want;
    lua_settop(l, 1);
    push_key(l, job.key);
    if lua_next(l, 1) == 0 {
        job.out = Some(Next::Rank(order.len() as i64 - 1));
    } else {
        let next = read_key(l, 2);
        let pos = order.iter().position(|k| *k == next).expect("the next key is in the traversal");
        job.out = Some(Next::Rank(pos as i64 - 1));
    }
    0
}

/// The vendored `lua_next` on the table of the case: `findindex` is reached through it (`ltable.c:170`).
fn port_next(sizearray: u32, nodes: [Key; 4], key: Key) -> Next {
    let st = State::new();
    let mut job = NextJob { sizearray, nodes, key, out: None, layout_ok: false };
    // SAFETY: a live state; `job` outlives the call and the C function only touches it through the pointer.
    unsafe {
        let status = lua_cpcall(st.0, next_job, (&mut job as *mut NextJob).cast());
        if status != 0 {
            assert!(job.layout_ok, "the vendored table lists its keys in the layout order of the spec (status {status})");
            assert_eq!(status, LUA_ERRRUN);
            return Next::Error(text(std::slice::from_raw_parts(
                lua_tolstring(st.0, -1, std::ptr::null_mut()).cast::<u8>(),
                lua_objlen(st.0, -1) + 1,
            )));
        }
    }
    assert!(job.layout_ok, "the vendored table lists its keys in the layout order of the spec");
    job.out.expect("the job ran")
}

/// What the exe's `findindex` did for a case: its result, or the `invalid key to 'next'` call it made.
fn exe_next(c: &Case) -> Next {
    let recorded = calls(&c.outputs[1], &[&[0, 22]]);
    if recorded.is_empty() {
        return Next::Rank(c.output_u32(0) as i32 as i64);
    }
    assert_eq!(recorded.len(), 1, "one error call");
    assert_eq!(c.output_u32(0), 0, "the exe returns 0 after the call");
    assert_eq!(recorded[0].1[0].0, 0x1234, "the call's L is the case's L");
    Next::Error(text(&recorded[0].1[1].1))
}

fn next_check(c: &Case) -> Result<(), String> {
    let (key, nodes) = (&c.inputs[0], &c.inputs[3]);
    let node = |i: usize| (word_at(nodes, 0x14 * i + 8), word_at(nodes, 0x14 * i + 12));
    let got = port_next(word_at(&c.inputs[2], 0x1c), [node(0), node(1), node(2), node(3)], (word_at(key, 0), word_at(key, 4)));
    let want = exe_next(c);
    if got == want { Ok(()) } else { Err(format!("exe {want:?}, vendored {got:?}")) }
}

// ---------------------------------------------------------------------------------------------------------------------
// 0x8688D0 luaD_call (ldo.c:370): the C-call depth limits

/// What the depth limits of the vendored `luaD_call` are, measured through the API.
struct DepthLimits {
    /// `L->nCcalls` after the increment at which `luaD_call` raises "C stack overflow".
    overflow_at: u32,
    /// The first `L->nCcalls` after the increment at which `luaD_call` throws `LUA_ERRERR`.
    throw_from: u32,
    /// The message the overflow raises.
    message: String,
    /// The status the throw ends the protected call with.
    throw_status: c_int,
    /// The error object the protected call leaves after that status.
    err_message: String,
}

#[derive(Default)]
struct DepthJob {
    rec_calls: u32,
    handler_calls: u32,
    status: c_int,
    message: String,
}

static DEPTH: std::sync::Mutex<DepthJob> = std::sync::Mutex::new(DepthJob { rec_calls: 0, handler_calls: 0, status: 0, message: String::new() });

/// Calls itself through `lua_call` until `luaD_call` stops it.
unsafe extern "C-unwind" fn rec(l: *mut lua_State) -> c_int {
    DEPTH.lock().expect("lock").rec_calls += 1;
    lua_pushcclosure(l, rec, 0);
    lua_call(l, 0, 0);
    0
}

/// The error function: calls itself through `lua_call` until `luaD_call` throws `LUA_ERRERR`.
unsafe extern "C-unwind" fn handler(l: *mut lua_State) -> c_int {
    DEPTH.lock().expect("lock").handler_calls += 1;
    lua_pushcclosure(l, handler, 0);
    lua_call(l, 0, 0);
    0
}

/// `lua_cpcall` body 1: `rec` run from the C function the call protects (`L->nCcalls` is 1 in it: `lua_cpcall` -> `luaD_pcall`
/// -> `f_Ccall` -> `luaD_call` is one increment; the `rec` run is the first invocation).
unsafe extern "C-unwind" fn depth_overflow(l: *mut lua_State) -> c_int {
    rec(l)
}

/// `lua_cpcall` body 2: `rec` under an error function that recurses.
unsafe extern "C-unwind" fn depth_throw(l: *mut lua_State) -> c_int {
    lua_settop(l, 0);
    lua_pushcclosure(l, handler, 0);
    lua_pushcclosure(l, rec, 0);
    let status = lua_pcall(l, 0, 0, 1);
    let mut d = DEPTH.lock().expect("lock");
    d.status = status;
    d.message = text(std::slice::from_raw_parts(
        lua_tolstring(l, -1, std::ptr::null_mut()).cast::<u8>(),
        lua_objlen(l, -1) + 1,
    ));
    0
}

/// Held for a whole measurement: the C functions above share the `DEPTH` statics, and tests run on parallel threads.
static MEASURE: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn vendored_depth_limits() -> DepthLimits {
    let _one_at_a_time = MEASURE.lock().expect("lock");
    let reset = || *DEPTH.lock().expect("lock") = DepthJob::default();
    let st = State::new();
    reset();
    // SAFETY: a live state; the C functions above only touch the `DEPTH` statics and the stack they were given.
    unsafe {
        assert_eq!(lua_cpcall(st.0, depth_overflow, std::ptr::null_mut()), LUA_ERRRUN, "the recursion ends in an error");
        let message = text(std::slice::from_raw_parts(
            lua_tolstring(st.0, -1, std::ptr::null_mut()).cast::<u8>(),
            lua_objlen(st.0, -1) + 1,
        ));
        let rec_calls = DEPTH.lock().expect("lock").rec_calls;
        // `rec` number k runs with nCcalls == k and its `lua_call` raises when the increment reaches the limit: k + 1.
        let overflow_at = rec_calls + 1;
        reset();
        assert_eq!(lua_cpcall(st.0, depth_throw, std::ptr::null_mut()), 0);
        let d = DEPTH.lock().expect("lock");
        // the error function is first called from nCcalls == overflow_at (the increment of that call is overflow_at + 1);
        // handler number i runs with nCcalls == overflow_at + i and its `lua_call` throws when that increment is the limit.
        let throw_from = overflow_at + 1 + d.handler_calls;
        DepthLimits { overflow_at, throw_from, message, throw_status: d.status, err_message: d.message.clone() }
    }
}

/// What the exe's `luaD_call` did before calling `luaD_precall` for a case: nothing, the "C stack overflow" error, or
/// `luaD_throw(L, code)`; and the `nCcalls` it left.
#[derive(Debug, PartialEq, Eq)]
enum DepthEvent {
    Normal,
    Overflow(String),
    Throw(u32),
}

/// The stubs of `008688d0.yaml`: 0 runerror(L, fmt: 16 bytes), 1 throw(L, code), 2 precall(nresults, L, func), 3 execute(L, 1),
/// 4 step(L).
const DEPTH_STUBS: &[&[usize]] = &[&[0, 16], &[0, 0], &[0, 0, 0], &[0, 0], &[0]];

/// What the exe's `luaD_call` did about the limits in a case, and the rest of its calls checked against `ldo.c:377-380`:
/// `luaD_precall(L, func, nResults)` once; `luaV_execute(L, 1)` only when it returned 0 (`pcrc` is the file where it returns 1);
/// `luaC_step(L)` only when `totalbytes >= GCthreshold`; `nCcalls` back to the value it started with.
fn exe_depth_event(c: &Case, pcrc: bool) -> DepthEvent {
    let recorded = calls(&c.outputs[0], DEPTH_STUBS);
    let (l, func, nres, g) = (&c.inputs[0], word_at(&c.inputs[1], 0), word_at(&c.inputs[2], 0), &c.inputs[3]);
    let mut rest = &recorded[..];
    let event = match recorded.first() {
        Some((0, a)) => {
            let e = DepthEvent::Overflow(text(&a[1].1));
            rest = &recorded[1..];
            e
        }
        Some((1, a)) => {
            let e = DepthEvent::Throw(a[1].0);
            rest = &recorded[1..];
            e
        }
        _ => DepthEvent::Normal,
    };
    let mut want: Vec<u32> = vec![2];
    if !pcrc {
        want.push(3);
    }
    if word_at(g, 0x44) >= word_at(g, 0x40) {
        want.push(4);
    }
    assert_eq!(rest.iter().map(|r| r.0).collect::<Vec<_>>(), want, "the calls after the limit test");
    assert_eq!((rest[0].1[0].0, rest[0].1[2].0), (nres, func), "luaD_precall gets nResults and func");
    assert_eq!(word_at(&c.outputs[1], 0x34) & 0xFFFF, word_at(l, 0x34) & 0xFFFF, "nCcalls is restored");
    event
}

/// `0x008688D0` `luaD_call` against `ldo.c:370`: the depth limits. The vendored side runs C frames nested through `lua_call` until
/// the limit stops them; the exe side is the row of each starting `nCcalls`: normal below 200 and between 201 and 224, the
/// "C stack overflow" error at exactly 200, `luaD_throw(L, 5)` from 225, and the u16 wrap.
#[test]
fn fn_008688d0_luad_call_depth_limits() {
    let lim = vendored_depth_limits();
    assert_eq!(lim.throw_status, LUA_ERRERR, "the throw ends the protected call with LUA_ERRERR");
    for (file, pcrc) in [(include_str!("fn_vectors/008688d0.vec"), false), (include_str!("fn_vectors/008688d0_pcrc.vec"), true)] {
        let v = load(file, "0x008688d0");
        let n = compare(&v, &[], |c| {
            let n0 = word_at(&c.inputs[0], 0x34) & 0xFFFF;
            let after = (n0 + 1) & 0xFFFF;
            let want = if after == lim.overflow_at {
                DepthEvent::Overflow(lim.message.clone())
            } else if after >= lim.throw_from {
                DepthEvent::Throw(lim.throw_status as u32)
            } else {
                DepthEvent::Normal
            };
            let got = exe_depth_event(c, pcrc);
            if got == want { Ok(()) } else { Err(format!("nCcalls {n0}: exe {got:?}, vendored {want:?}")) }
        });
        assert_eq!(n, v.cases.len());
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// 0x867F30 luaD_seterrorobj (ldo.c:46)

/// What `luaD_seterrorobj` leaves in the slot at `oldtop`.
#[derive(Debug, PartialEq, Eq)]
enum ErrObj {
    /// The object that was on top (error codes 2 and 3).
    Copy,
    /// A new string with this text (4 and 5).
    Literal(String),
    /// Untouched (any other code: only `L->top` is set).
    Unchanged,
}

/// A failing allocator: `fail` makes every request for memory fail (a free or a zero-size request goes through).
static FAIL_ALLOC: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

unsafe extern "C-unwind" fn flaky_alloc(_ud: *mut c_void, ptr: *mut c_void, _osize: usize, nsize: usize) -> *mut c_void {
    extern "C" {
        fn realloc(p: *mut c_void, n: usize) -> *mut c_void;
        fn free(p: *mut c_void);
    }
    if nsize == 0 {
        free(ptr);
        std::ptr::null_mut()
    } else if FAIL_ALLOC.load(std::sync::atomic::Ordering::SeqCst) {
        std::ptr::null_mut()
    } else {
        realloc(ptr, nsize)
    }
}

unsafe extern "C-unwind" fn alloc_table(l: *mut lua_State) -> c_int {
    lua_createtable(l, 0, 0);
    0
}

/// The error message `lua_pcall` leaves after a failed allocation (status `LUA_ERRMEM`).
fn vendored_memerr_message() -> String {
    // SAFETY: a state on the test allocator; the flag is raised only around the protected call and lowered before the close.
    unsafe {
        let l = lua_newstate(flaky_alloc, std::ptr::null_mut());
        lua_pushcclosure(l, alloc_table, 0);
        FAIL_ALLOC.store(true, std::sync::atomic::Ordering::SeqCst);
        let status = lua_pcall(l, 0, 0, 0);
        FAIL_ALLOC.store(false, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(status, LUA_ERRMEM);
        assert_eq!(lua_gettop(l), 1);
        let m = text(std::slice::from_raw_parts(lua_tolstring(l, -1, std::ptr::null_mut()).cast::<u8>(), lua_objlen(l, -1) + 1));
        lua_close(l);
        m
    }
}

unsafe extern "C-unwind" fn throw_value(l: *mut lua_State) -> c_int {
    lua_error(l)
}

/// Throw the exe object `(word, tag)` with `lua_error` under `lua_pcall`: the status must be `LUA_ERRRUN` and the object left
/// in the slot the one thrown.
fn vendored_error_value_copied(word: u32, tag: u32) -> bool {
    let st = State::new();
    // SAFETY: a live state; the function pushed is a C function that throws its argument.
    unsafe {
        let l = st.0;
        lua_pushcclosure(l, throw_value, 0);
        match tag {
            0 => lua_pushnil(l),
            1 => lua_pushboolean(l, (word != 0) as c_int),
            3 => lua_pushnumber(l, f32::from_bits(word)),
            4 => lua_pushstring(l, c"boom".as_ptr()),
            t => panic!("tag {t}"),
        }
        let status = lua_pcall(l, 1, 0, 0);
        status == LUA_ERRRUN
            && lua_gettop(l) == 1
            && match tag {
                0 => lua_type(l, -1) == LUA_TNIL,
                1 => lua_type(l, -1) == LUA_TBOOLEAN && (lua_toboolean(l, -1) != 0) == (word != 0),
                3 => lua_type(l, -1) == LUA_TNUMBER && lua_tonumber(l, -1).to_bits() == word,
                _ => lua_type(l, -1) == LUA_TSTRING && *lua_tolstring(l, -1, std::ptr::null_mut()) as u8 == b'b',
            }
    }
}

/// A syntax error ends `luaD_protectedparser` with `LUA_ERRSYNTAX` and the parser's message on top.
fn vendored_syntax_error_copied() -> bool {
    let st = State::new();
    // SAFETY: a live state; the chunk does not parse.
    unsafe {
        let status = luaL_loadstring(st.0, c"x = = 1".as_ptr());
        status == LUA_ERRSYNTAX && lua_gettop(st.0) == 1 && lua_type(st.0, -1) == LUA_TSTRING
    }
}

fn port_errobj(code: u32, slot2: (u32, u32), lim: &DepthLimits) -> ErrObj {
    match code {
        2 if vendored_error_value_copied(slot2.0, slot2.1) => ErrObj::Copy,
        3 if vendored_syntax_error_copied() => ErrObj::Copy,
        2 | 3 => ErrObj::Literal("the vendored error object is not the thrown one".into()),
        4 => ErrObj::Literal(vendored_memerr_message()),
        5 => ErrObj::Literal(lim.err_message.clone()),
        // ldo.c:46 has no other case: the slot is not written and only `L->top = oldtop + 1` runs.
        _ => ErrObj::Unchanged,
    }
}

/// `0x00867F30` `luaD_seterrorobj` against `ldo.c:46`, observed through `lua_pcall` and `luaL_loadstring`: the object left for
/// a thrown value (2), a syntax error (3), an allocation failure (4, "not enough memory") and an error while handling an error
/// (5, "error in error handling"), and the new top. The default branch (no write) has no entry point through the API and is
/// checked against the source only.
#[test]
fn fn_00867f30_seterrorobj() {
    let v = load(include_str!("fn_vectors/00867f30.vec"), "0x00867f30");
    let lim = vendored_depth_limits();
    let n = compare(&v, &[], |c| {
        let code = c.input_u32(0);
        let (stk_out, l_out) = (&c.outputs[0], &c.outputs[1]);
        let stk_base = word_at(&c.inputs[2], 8).wrapping_sub(0x18);
        let slot1 = (word_at(stk_out, 8), word_at(stk_out, 12));
        let slot2 = (word_at(&c.inputs[3], 16), word_at(&c.inputs[3], 20));
        if word_at(l_out, 8) != stk_base + 0x10 {
            return Err(format!("code {code}: the exe's new top is not oldtop + 8"));
        }
        let recorded = calls(&c.outputs[2], &[&[0, 24, 0]]);
        let exe = if let Some(call) = recorded.first() {
            assert_eq!(recorded.len(), 1);
            let s = text(&call.1[1].1);
            assert_eq!(call.1[2].0 as usize, s.len(), "the length argument is the literal's length");
            assert_eq!(slot1, (0x0E00F000, 4), "the new string is stored with tag 4");
            ErrObj::Literal(s)
        } else if slot1 == slot2 {
            ErrObj::Copy
        } else if slot1 == (0xAAAAAAAA, 0xBBBBBBBB) {
            ErrObj::Unchanged
        } else {
            return Err(format!("code {code}: slot {slot1:x?}"));
        };
        let got = port_errobj(code, slot2, &lim);
        if exe == got { Ok(()) } else { Err(format!("code {code}: exe {exe:?}, vendored {got:?}")) }
    });
    assert_eq!(n, v.cases.len());
}

// ---------------------------------------------------------------------------------------------------------------------
// 0x868240 growCI (ldo.c:157)

/// The value `LUAI_MAXCALLS` has in the vendored `luaconf.h` (`vendor/luaconf.h:435`), read from the file.
fn vendored_maxcalls() -> i64 {
    let conf = include_str!("../vendor/luaconf.h");
    let line = conf.lines().find(|l| l.starts_with("#define LUAI_MAXCALLS")).expect("LUAI_MAXCALLS is defined");
    line.split_whitespace().nth(2).expect("a value").parse().expect("a number")
}

/// Run `src` (a chunk returning values) on a state with the base library; returns the values as numbers (`f64`) or strings.
fn run_chunk(src: &std::ffi::CStr, nres: c_int) -> Vec<String> {
    let st = State::new();
    // SAFETY: a live state with the libraries; the chunk is valid Lua and ends normally.
    unsafe {
        let l = st.0;
        luaL_openlibs(l);
        assert_eq!(luaL_loadstring(l, src.as_ptr()), 0);
        assert_eq!(lua_pcall(l, 0, nres, 0), 0);
        (1..=nres)
            .map(|i| {
                let s = lua_tolstring(l, i - nres - 1, std::ptr::null_mut());
                if s.is_null() { format!("<{}>", lua_type(l, i - nres - 1)) } else { std::ffi::CStr::from_ptr(s).to_string_lossy().into_owned() }
            })
            .collect()
    }
}

/// What the vendored C does when the call-info array outgrows its limit, seen from Lua: the number of Lua calls a runaway
/// recursion makes before "stack overflow", and what a handler that recurses deeper than the room left ends with.
fn vendored_ci_overflow() -> (u32, String, String) {
    let a = run_chunk(
        c"local n = 0 local function f() n = n + 1 return 1 + f() end local ok, msg = pcall(f) return n, msg",
        2,
    );
    let b = run_chunk(
        c"local function f() return 1 + f() end local function h(m) local function g(d) if d == 0 then return 0 end return 1 + g(d - 1) end return g(30000) end local ok, msg = xpcall(f, h) return tostring(ok), msg",
        2,
    );
    assert_eq!(b[0], "false");
    (a[0].parse().expect("a count"), a[1].clone(), b[1].clone())
}

/// A second runaway recursion on the same state after the first overflow was caught: `restore_stack_limit` (ldo.c:70) has
/// cut `size_ci` from 32768 back to `LUAI_MAXCALLS` (20000), so this run starts from the row `size_ci == 20000` and its
/// doubling (to 40000) is the "stack overflow" of `growCI`. Returns the depth reached and the message.
fn vendored_ci_overflow_from_restored_limit() -> (u32, String) {
    let r = run_chunk(
        c"local n = 0 local function f() n = n + 1 return 1 + f() end pcall(f) n = 0 local ok, msg = pcall(f) return n, msg",
        2,
    );
    (r[0].parse().expect("a count"), r[1].clone())
}

#[derive(Debug, PartialEq, Eq)]
enum GrowEvent {
    Normal,
    Overflow(String),
    Throw(u32),
}

/// What the exe's `growCI` did for a case. Stubs: 0 throw(L, code), 1 allocator, 2 runerror(L, fmt).
fn exe_grow_event(c: &Case) -> GrowEvent {
    let recorded = calls(&c.outputs[2], &[&[0, 0], &[0, 0, 0, 0, 0, 0], &[0, 16]]);
    match recorded.first() {
        Some((0, a)) => GrowEvent::Throw(a[1].0),
        _ => match recorded.iter().find(|r| r.0 == 2) {
            Some((_, a)) => GrowEvent::Overflow(text(&a[1].1)),
            None => GrowEvent::Normal,
        },
    }
}

/// `0x00868240` `growCI` against `ldo.c:157`. The limit is `LUAI_MAXCALLS` read from `vendor/luaconf.h`; the rule of the source
/// (above the limit: `LUA_ERRERR`; doubling past it: "stack overflow") is checked against the vendored VM on the sizes it can
/// reach (the doubling chain from 8: the runaway recursion overflows when 16384 would double to 32768, a handler that recurses
/// further ends with "error in error handling" from 32768), and the exe rows off that chain (10000, 10001, 20000, 20001, huge) are
/// compared with the same rule.
#[test]
fn fn_00868240_growci_limit() {
    let v = load(include_str!("fn_vectors/00868240.vec"), "0x00868240");
    let limit = vendored_maxcalls();
    let (depth, message, err) = vendored_ci_overflow();
    assert!((8193..=16384).contains(&depth), "the recursion used the 16384-entry array: {depth}");
    let overflow_size = depth.next_power_of_two() as i64;
    assert_eq!(overflow_size, 16384);
    assert!(message.ends_with("stack overflow"), "{message}");
    assert_eq!(err, "error in error handling");
    let chain_first_over = (3..).map(|k| 8i64 << k).find(|s| 2 * s > limit).expect("a size");
    assert_eq!(chain_first_over, overflow_size, "the size whose doubling passes the limit is the one the runaway recursion overflows at");
    let (restored_depth, restored_message) = vendored_ci_overflow_from_restored_limit();
    assert!(restored_message.ends_with("stack overflow"), "{restored_message}");
    assert!(
        (16385..=limit as u32).contains(&restored_depth),
        "the second recursion started at size_ci == {limit} and overflowed without a throw: {restored_depth}"
    );
    let n = compare(&v, &[], |c| {
        let size = word_at(&c.inputs[0], 0x30) as i32 as i64;
        let want = if size == limit {
            // measured on the vendored VM (restored limit), not derived
            GrowEvent::Overflow("stack overflow".into())
        } else if size > limit {
            GrowEvent::Throw(LUA_ERRERR as u32)
        } else if 2 * size > limit {
            GrowEvent::Overflow("stack overflow".into())
        } else {
            GrowEvent::Normal
        };
        let got = exe_grow_event(c);
        if got == want { Ok(()) } else { Err(format!("size_ci {size}: exe {got:?}, vendored rule {want:?}")) }
    });
    assert_eq!(n, v.cases.len());
}

// ---------------------------------------------------------------------------------------------------------------------
// 0x868F30 luaH_next (ltable.c:170) with the hash-part loop the exe keeps at 0x868F69

/// What `luaH_next` produced: the traversal ended, an entry `(key, value)` (values are numbers), or the invalid-key error.
#[derive(Debug, PartialEq, Eq)]
enum Entry {
    End,
    At(Key, u32),
    Error(String),
}

struct EntryJob {
    array: Vec<Option<u32>>,
    nodes: [(Key, Option<u32>); 4],
    key: Key,
    out: Option<Entry>,
    layout_ok: bool,
}

unsafe extern "C-unwind" fn entry_job(l: *mut lua_State) -> c_int {
    let job = &mut *(lua_touserdata(l, 1) as *mut EntryJob);
    lua_settop(l, 0);
    lua_createtable(l, job.array.len() as c_int, 4);
    for (i, v) in job.array.iter().enumerate() {
        if let Some(w) = v {
            lua_pushnumber(l, f32::from_bits(*w));
            lua_rawseti(l, 1, i as c_int + 1);
        }
    }
    for (k, v) in job.nodes.iter().filter(|n| (n.0).1 != 0) {
        push_key(l, *k);
        lua_pushnumber(l, f32::from_bits(v.unwrap_or(0)));
        lua_rawset(l, 1);
    }
    // a key whose value is nil is a dead entry: set after every insertion (a nil-valued node counts as free for a later insert)
    for (k, _) in job.nodes.iter().filter(|n| (n.0).1 != 0 && n.1.is_none()) {
        push_key(l, *k);
        lua_pushnil(l);
        lua_rawset(l, 1);
    }
    let mut order = Vec::new();
    lua_pushnil(l);
    while lua_next(l, 1) != 0 {
        lua_settop(l, 3);
        order.push((read_key(l, 2), lua_tonumber(l, 3).to_bits()));
        lua_settop(l, 2);
    }
    let mut want: Vec<(Key, u32)> =
        job.array.iter().enumerate().filter_map(|(i, v)| v.map(|w| ((((i + 1) as f32).to_bits(), 3), w))).collect();
    want.extend(job.nodes.iter().filter_map(|(k, v)| v.map(|w| (*k, w))));
    job.layout_ok = order == want;
    lua_settop(l, 1);
    push_key(l, job.key);
    job.out = Some(if lua_next(l, 1) == 0 {
        Entry::End
    } else {
        Entry::At(read_key(l, 2), lua_tonumber(l, 3).to_bits())
    });
    0
}

fn port_entry(array: Vec<Option<u32>>, nodes: [(Key, Option<u32>); 4], key: Key) -> Entry {
    let st = State::new();
    let mut job = EntryJob { array, nodes, key, out: None, layout_ok: false };
    // SAFETY: a live state; `job` outlives the call and the C function only touches it through the pointer.
    unsafe {
        let status = lua_cpcall(st.0, entry_job, (&mut job as *mut EntryJob).cast());
        if status != 0 {
            assert!(job.layout_ok, "the vendored table lists its entries in the layout order of the spec (status {status})");
            assert_eq!(status, LUA_ERRRUN);
            return Entry::Error(text(std::slice::from_raw_parts(
                lua_tolstring(st.0, -1, std::ptr::null_mut()).cast::<u8>(),
                lua_objlen(st.0, -1) + 1,
            )));
        }
    }
    assert!(job.layout_ok, "the vendored table lists its entries in the layout order of the spec");
    job.out.expect("the job ran")
}

fn exe_entry(c: &Case) -> Entry {
    let recorded = calls(&c.outputs[2], &[&[0, 22]]);
    if !recorded.is_empty() {
        return Entry::Error(text(&recorded[0].1[1].1));
    }
    if c.output_u32(0) == 0 {
        // the key slot is untouched
        assert_eq!(c.outputs[1], c.inputs[1], "an ended traversal leaves the key slot as it was");
        return Entry::End;
    }
    let k = &c.outputs[1];
    assert_eq!(word_at(k, 12), 3, "the value is a number in every case");
    Entry::At((word_at(k, 0), word_at(k, 4)), word_at(k, 8))
}

/// `0x00868F30` `luaH_next` (and its moved hash-part loop `0x00868F69`) against `ltable.c:170`, through `lua_next`: the entry
/// after a key with nil array slots and nil node values skipped, from the array part into the hash part, the last entry, a dead
/// key (nil value, still in its node), the start (nil), the error text for a key that is nowhere.
#[test]
fn fn_00868f30_luah_next() {
    let v = load(include_str!("fn_vectors/00868f30.vec"), "0x00868f30");
    let n = compare(&v, &[], |c| {
        let (key, tab, arr, nodes) = (&c.inputs[1], &c.inputs[2], &c.inputs[3], &c.inputs[4]);
        let sizearray = word_at(tab, 0x1c) as usize;
        let slot = |b: &[u8], off: usize| if word_at(b, off + 4) == 0 { None } else { Some(word_at(b, off)) };
        let array: Vec<Option<u32>> = (0..sizearray).map(|i| slot(arr, 8 * i)).collect();
        let node = |i: usize| {
            let key = (word_at(nodes, 0x14 * i + 8), word_at(nodes, 0x14 * i + 12));
            (key, slot(nodes, 0x14 * i))
        };
        let got = port_entry(array, [node(0), node(1), node(2), node(3)], (word_at(key, 0), word_at(key, 4)));
        let want = exe_entry(c);
        if got == want { Ok(()) } else { Err(format!("exe {want:?}, vendored {got:?}")) }
    });
    assert_eq!(n, v.cases.len());
}

/// `0x00868E50` `findindex` against `ltable.c:145`, through `lua_next`: the position of every key of four layouts (array part,
/// hash part at the main position, one chain hop, boolean, light userdata, -0.0 against 0.0), the start of the traversal
/// (nil), and the error text of an absent key. Keys by string, table or function (hashed by address in the exe, by creation
/// id in the vendored `mainposition`) and the dead-key branch are not in the cases.
#[test]
fn fn_00868e50_findindex_through_next() {
    let v = load(include_str!("fn_vectors/00868e50.vec"), "0x00868e50");
    let n = compare(&v, &[], next_check);
    assert_eq!(n, v.cases.len());
}
