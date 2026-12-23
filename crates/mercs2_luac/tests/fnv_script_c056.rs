//! The exe's statically linked Lua 5.1 (the lmem.c and llex.c functions of 0x86BFC0..0x86DCD0) against the vendored C Lua of
//! this crate.
//!
//! Each test reads the vectors file `mercs2_probe fn-vectors` wrote for one exe function (`tests/fn_vectors/<va>.yaml` ->
//! `<va>.vec`: the exe's machine code run in the emulator on the spec's cases) and builds the same Lua-level work on a real
//! `lua_State` of the vendored C, comparing what Lua can observe. The exe's blocks are 32-bit and the vendored objects are
//! 64-bit allocations: their memory is never compared.
//!
//! A callee the exe calls through a recording stub (the allocator, `luaG_runerror`) is compared by the calls it received. A
//! stub that stands for a function that never returns (`luaG_runerror`, `luaX_lexerror`) returns in the harness, so a row that
//! made such a call is compared up to the call: what the exe's code does after it is the stub's, not the exe's.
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
        // Every record is at least its stub index and return address.
        assert!(n <= (block.len() - 4) / 8, "the calls capture claims {n} calls in {} bytes", block.len());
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
use std::os::raw::{c_char, c_int, c_void};
use support::{calls, compare, load, text, word_at};

extern "C" {
    fn realloc(p: *mut c_void, n: usize) -> *mut c_void;
    fn free(p: *mut c_void);
}

extern "C-unwind" {
    /// `vendor/lmem.c:76`.
    fn luaM_realloc_(l: *mut lua_State, block: *mut c_void, osize: usize, nsize: usize) -> *mut c_void;
    /// `vendor/lmem.c:46`.
    fn luaM_growaux_(l: *mut lua_State, block: *mut c_void, size: *mut c_int, size_elems: usize, limit: c_int, errormsg: *const c_char)
        -> *mut c_void;
    /// `vendor/lmem.c:66`.
    fn luaM_toobig(l: *mut lua_State) -> *mut c_void;
}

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

/// The text on top of the stack.
unsafe fn top_text(l: *mut lua_State) -> String {
    text(std::slice::from_raw_parts(lua_tolstring(l, -1, std::ptr::null_mut()).cast::<u8>(), lua_objlen(l, -1) + 1))
}

// ---------------------------------------------------------------------------------------------------------------------
// A vendored state on a recording allocator

/// One request the vendored state's allocator received while armed.
#[derive(Debug, PartialEq, Eq, Clone)]
struct AllocCall {
    ud: usize,
    ptr: usize,
    osize: usize,
    nsize: usize,
}

/// The allocator's side of a test: `armed` makes the next request the only one recorded and answered with the fake block
/// (or NULL when `fail`); every other request goes to the C library.
struct Rec {
    armed: bool,
    fail: bool,
    /// Only a request for this block is taken (a routine that may raise an error first allocates for the message).
    only_ptr: Option<usize>,
    log: Vec<AllocCall>,
}

/// The fake block an armed request is answered with: nothing is ever stored through it.
const FAKE_BLOCK: usize = 0x1000;

unsafe extern "C-unwind" fn rec_alloc(ud: *mut c_void, ptr: *mut c_void, osize: usize, nsize: usize) -> *mut c_void {
    let rec = &mut *(ud as *mut Rec);
    if rec.armed && rec.only_ptr.is_none_or(|p| p == ptr as usize) {
        rec.armed = false;
        rec.log.push(AllocCall { ud: ud as usize, ptr: ptr as usize, osize, nsize });
        return if rec.fail { std::ptr::null_mut() } else { FAKE_BLOCK as *mut c_void };
    }
    if nsize == 0 {
        free(ptr);
        std::ptr::null_mut()
    } else {
        realloc(ptr, nsize)
    }
}

/// A vendored state on `rec_alloc`, closed on drop.
struct RecState {
    l: *mut lua_State,
    rec: Box<Rec>,
}

impl RecState {
    fn new(fail: bool) -> RecState {
        let mut rec = Box::new(Rec { armed: false, fail, only_ptr: None, log: Vec::new() });
        // SAFETY: the box outlives the state (dropped after `lua_close`) and does not move.
        let l = unsafe { lua_newstate(rec_alloc, (&mut *rec as *mut Rec).cast()) };
        assert!(!l.is_null());
        RecState { l, rec }
    }

}

/// `g->totalbytes` modulo 2^42, read through `lua_gc` (kilobytes and the remainder).
unsafe fn total_bytes(l: *mut lua_State) -> u64 {
    (lua_gc(l, LUA_GCCOUNT, 0) as u32 as u64) * 1024 + lua_gc(l, LUA_GCCOUNTB, 0) as u64
}

impl Drop for RecState {
    fn drop(&mut self) {
        // SAFETY: the state is ours and nothing refers to it any more.
        unsafe { lua_close(self.l) }
    }
}

/// What a vendored memory routine did under `lua_cpcall`.
#[derive(Debug, PartialEq, Eq)]
struct MemOutcome {
    /// `lua_cpcall`'s status: 0, or the error the routine raised.
    status: c_int,
    /// The error text when the status is `LUA_ERRRUN`.
    error: String,
    /// The requests the allocator got.
    allocs: Vec<AllocCall>,
    /// Every recorded request carried the state's own `ud`.
    own_ud: bool,
    /// The routine's result.
    result: usize,
    /// `g->totalbytes` after minus before, modulo 2^32.
    total_delta: u32,
    /// The `int` the routine updates (growaux's `*size`).
    size: c_int,
}

struct MemJob {
    what: u8,
    block: usize,
    osize: usize,
    nsize: usize,
    size: c_int,
    elems: usize,
    limit: c_int,
    msg: *const c_char,
    result: usize,
    rec: *mut Rec,
    before: u64,
    after: u64,
}

unsafe extern "C-unwind" fn mem_job(l: *mut lua_State) -> c_int {
    let job = &mut *(lua_touserdata(l, 1) as *mut MemJob);
    (*job.rec).armed = job.what != 2;
    (*job.rec).only_ptr = (job.what == 1).then_some(job.block);
    job.before = total_bytes(l);
    match job.what {
        0 => job.result = luaM_realloc_(l, job.block as *mut c_void, job.osize, job.nsize) as usize,
        1 => job.result = luaM_growaux_(l, job.block as *mut c_void, &mut job.size, job.elems, job.limit, job.msg) as usize,
        _ => job.result = luaM_toobig(l) as usize,
    }
    job.after = total_bytes(l);
    0
}

fn run_mem(mut job: MemJob, fail: bool) -> MemOutcome {
    let mut st = RecState::new(fail);
    job.rec = &mut *st.rec;
    // SAFETY: a live state; `job` outlives the call and the C function only touches it through the pointer.
    let status = unsafe { lua_cpcall(st.l, mem_job, (&mut job as *mut MemJob).cast()) };
    if status != 0 {
        // The routine did not come back to `mem_job`: what it left in `g->totalbytes` is read here.
        // SAFETY: a live state.
        job.after = unsafe { total_bytes(st.l) };
    }
    let (before, after) = (job.before, job.after);
    // SAFETY: a live state; the error text is on top after a failed call.
    let error = if status == LUA_ERRRUN { unsafe { top_text(st.l) } } else { String::new() };
    let ud = &*st.rec as *const Rec as usize;
    MemOutcome {
        status,
        error,
        allocs: st.rec.log.clone(),
        own_ud: st.rec.log.iter().all(|a| a.ud == ud),
        result: job.result,
        total_delta: after.wrapping_sub(before) as u32,
        size: job.size,
    }
}

fn new_job(what: u8) -> MemJob {
    MemJob {
        what,
        block: 0,
        osize: 0,
        nsize: 0,
        size: 0,
        elems: 0,
        limit: 0,
        msg: std::ptr::null(),
        result: 0,
        rec: std::ptr::null_mut(),
        before: 0,
        after: 0,
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// 0x86D390 luaM_realloc_ (lmem.c:76)

/// The word the exe's allocator stub answers when it does not refuse (`0086d390.yaml`, `0086d2e0.yaml`).
const EXE_BLOCK: u32 = 0x0E00_F000;

/// The allocator requests (block, old size, new size), the thrown status, the result, the change of `g->totalbytes`.
type ExeRealloc = (Vec<(u32, u32, u32)>, Option<u32>, u32, u32);

/// What the exe's `luaM_realloc_` did for a case, in the terms of `MemOutcome`: the allocator request (its `ud` is the
/// state's, `ptr`, `osize`, `nsize` the arguments), the throw of `LUA_ERRMEM` (status 4 when the stub recorded
/// `luaD_throw(L, 4)`), the result and the change of `g->totalbytes` (neither compared on a throwing row: the stub
/// returns, the real `luaD_throw` does not).
fn exe_realloc(c: &Case) -> ExeRealloc {
    let rec = calls(&c.outputs[2], &[&[0, 0, 0, 0, 0, 0], &[0, 0]]);
    for r in rec.iter().filter(|r| r.0 == 1) {
        assert_eq!(r.1[0].0, word_at(&c.inputs[0], 0x70), "the error is raised on L");
    }
    let alloc: Vec<_> = rec.iter().filter(|r| r.0 == 0).map(|r| (r.1[1].0, r.1[2].0, r.1[3].0)).collect();
    for r in rec.iter().filter(|r| r.0 == 0) {
        assert_eq!(r.1[0].0, word_at(&c.inputs[6], 0x10), "the allocator gets the state's ud");
        assert_eq!(r.1[4].0, c.input_u32(4), "the exe passes its file name through");
        assert_eq!(r.1[5].0, c.input_u32(5), "the exe passes its line through");
    }
    let throw = rec.iter().find(|r| r.0 == 1).map(|r| r.1[1].0);
    assert_eq!(rec.iter().filter(|r| r.0 == 1).count() as u32, throw.is_some() as u32, "at most one throw");
    (alloc, throw, c.output_u32(0), word_at(&c.outputs[1], 0x44).wrapping_sub(word_at(&c.inputs[6], 0x44)))
}

fn realloc_check(c: &Case, fail: bool) -> Result<(), String> {
    let (alloc, throw, result, delta) = exe_realloc(c);
    let mut job = new_job(0);
    job.block = c.input_u32(1) as usize;
    job.osize = c.input_u32(2) as usize;
    job.nsize = c.input_u32(3) as usize;
    let out = run_mem(job, fail);
    let want_allocs: Vec<_> = out.allocs.iter().map(|a| (a.ptr as u32, a.osize as u32, a.nsize as u32)).collect();
    if !out.own_ud {
        return Err("the vendored allocator did not get the state's ud".into());
    }
    if alloc != want_allocs {
        return Err(format!("allocator requests: exe {alloc:?}, vendored {want_allocs:?}"));
    }
    let vendored_throw = (out.status != 0).then_some(out.status as u32);
    if throw != vendored_throw {
        return Err(format!("throw: exe {throw:?}, vendored {vendored_throw:?}"));
    }
    if throw.is_none() {
        // Each side hands back what its allocator answered.
        let want = if fail { (0, 0) } else { (EXE_BLOCK, FAKE_BLOCK) };
        if (result, out.result) != want {
            return Err(format!("result: exe {result:#x}, vendored {:#x}, the allocators answered {want:x?}", out.result));
        }
        if delta != out.total_delta {
            return Err(format!("totalbytes change: exe {delta:#x}, vendored {:#x}", out.total_delta));
        }
    }
    // The exe throws (0x86D3CE) before it adds to `totalbytes` (0x86D3D5): a refused request leaves the count. The
    // stub returns, so the exe's own word on a throwing row is not the game's.
    if throw.is_some() && out.total_delta != 0 {
        return Err(format!("a refused request moved totalbytes by {:#x}", out.total_delta));
    }
    Ok(())
}

/// `0x0086D390` `luaM_realloc_` against `lmem.c:76` through the vendored function on a state whose allocator records: the
/// request the allocator gets (block, old and new size), `LUA_ERRMEM` when it answers NULL for a non-zero request, the result
/// and `g->totalbytes`. The exe's extra `file` and `line` arguments cannot be seen from a script.
#[test]
fn fn_0086d390_realloc_succeeds() {
    let v = load(include_str!("fn_vectors/0086d390.vec"), "0x0086d390");
    let n = compare(&v, &[], |c| realloc_check(c, false));
    assert_eq!(n, 9);
}

#[test]
fn fn_0086d390f_realloc_fails() {
    let v = load(include_str!("fn_vectors/0086d390f.vec"), "0x0086d390");
    let n = compare(&v, &[], |c| realloc_check(c, true));
    assert_eq!(n, 9);
}

// ---------------------------------------------------------------------------------------------------------------------
// 0x86D370 luaM_toobig (lmem.c:66), 0x86D2E0 luaM_growaux_ (lmem.c:46)

/// The first call of the `runerror` stub (stub index `idx`): the message the exe passes, as text.
fn exe_error(rec: &[support::Call], idx: u32) -> Option<String> {
    rec.iter().find(|r| r.0 == idx).map(|r| text(&r.1[1].1))
}

/// `0x0086D370` `luaM_toobig`: raises `memory allocation error: block too big` (`lmem.c:66`); the exe's code returns 0 after the
/// call, which the real `luaG_runerror` never lets it do.
#[test]
fn fn_0086d370_toobig() {
    let v = load(include_str!("fn_vectors/0086d370.vec"), "0x0086d370");
    let n = compare(&v, &[], |c| {
        let rec = calls(&c.outputs[1], &[&[0, 40]]);
        let out = run_mem(new_job(2), false);
        if rec.len() != 1 || rec[0].1[0].0 != c.input_u32(0) {
            return Err(format!("the exe makes one call with its L: {rec:?}"));
        }
        let want = exe_error(&rec, 0).expect("one call");
        if out.status != LUA_ERRRUN || out.error != want {
            return Err(format!("exe raises {want:?}, vendored status {} {:?}", out.status, out.error));
        }
        if c.output_u32(0) != 0 {
            return Err("the exe returns 0".into());
        }
        Ok(())
    });
    assert_eq!(n, 3);
}

/// Rows where the exe's 32-bit `size_t` makes `luaM_growaux_` raise "block too big" and the vendored 64-bit one allocates: the
/// exe's limit is `0xfffffffd / size_elems`, the vendored `MAX_SIZET` is 64-bit. Row 14 (newsize `INT_MAX`) agrees only because
/// `lmem.h:19` computes `(n)+1` in `int`, which wraps to `INT_MIN` (undefined behaviour in C, taken as wrapping by this host's
/// compiler): both raise the same error there.
const GROWAUX_DIFFERS: [u32; 1] = [13];

fn growaux_check(c: &Case) -> Result<(), String> {
    let rec = calls(&c.outputs[2], &[&[0, 0, 0, 0, 0, 0], &[0, 40]]);
    let mut job = new_job(1);
    job.block = c.input_u32(3) as usize;
    job.size = word_at(&c.inputs[1], 0) as c_int;
    job.elems = c.input_u32(4) as usize;
    job.limit = c.input_u32(0) as c_int;
    let msg = std::ffi::CString::new(text(&c.inputs[5])).expect("no NUL inside");
    job.msg = msg.as_ptr();
    let out = run_mem(job, false);
    // Both callees are called on the caller's L.
    if rec.iter().any(|r| r.1[0].0 != c.input_u32(2)) {
        return Err(format!("a call on another L: {rec:?}"));
    }
    if !out.own_ud {
        return Err("the vendored allocator did not get the state's ud".into());
    }
    let exe_err = exe_error(&rec, 1);
    match exe_err {
        Some(e) => {
            if out.status != LUA_ERRRUN || out.error != e {
                return Err(format!("exe raises {e:?}, vendored status {} {:?}", out.status, out.error));
            }
            if !out.allocs.is_empty() {
                return Err("the vendored routine allocated before raising".into());
            }
            Ok(())
        }
        None => {
            if out.status != 0 {
                return Err(format!("vendored raised {:?}", out.error));
            }
            let alloc: Vec<_> = rec.iter().filter(|r| r.0 == 0).map(|r| (r.1[1].0, r.1[2].0, r.1[3].0)).collect();
            let want: Vec<_> = out.allocs.iter().map(|a| (a.ptr as u32, a.osize as u32, a.nsize as u32)).collect();
            if alloc != want {
                return Err(format!("allocator requests: exe {alloc:?}, vendored {want:?}"));
            }
            let exe_size = word_at(&c.outputs[1], 0) as c_int;
            if exe_size != out.size {
                return Err(format!("*size: exe {exe_size}, vendored {}", out.size));
            }
            if (c.output_u32(0), out.result) != (EXE_BLOCK, FAKE_BLOCK) {
                return Err(format!("result: exe {:#x}, vendored {:#x}", c.output_u32(0), out.result));
            }
            Ok(())
        }
    }
}

/// `0x0086D2E0` `luaM_growaux_` against `lmem.c:46` through the vendored function: the new size, the allocator request
/// (old and new size in bytes), the error raised when the size cannot grow (the caller's message).
#[test]
fn fn_0086d2e0_growaux() {
    let v = load(include_str!("fn_vectors/0086d2e0.vec"), "0x0086d2e0");
    let n = compare(&v, &GROWAUX_DIFFERS, growaux_check);
    assert_eq!(n, 17);
}

/// The rows of `GROWAUX_DIFFERS`: the exe raises "block too big" (`0xfffffffd / size_elems` is 32-bit), the vendored routine
/// asks the allocator for `newsize * size_elems` bytes in 64 bits. A script reaches it only by growing an array past 4 GiB,
/// which the exe's 32-bit memory cannot hold, and no shipped script compiles source: not reachable.
#[test]
fn fn_0086d2e0_growaux_known_difference() {
    let v = load(include_str!("fn_vectors/0086d2e0.vec"), "0x0086d2e0");
    for i in GROWAUX_DIFFERS {
        let c = &v.cases[i as usize];
        let rec = calls(&c.outputs[2], &[&[0, 0, 0, 0, 0, 0], &[0, 40]]);
        assert_eq!(exe_error(&rec, 1).as_deref(), Some("memory allocation error: block too big"));
        let mut job = new_job(1);
        job.block = c.input_u32(3) as usize;
        job.size = word_at(&c.inputs[1], 0) as c_int;
        job.elems = c.input_u32(4) as usize;
        job.limit = c.input_u32(0) as c_int;
        let msg = std::ffi::CString::new("array too big").expect("no NUL");
        job.msg = msg.as_ptr();
        let out = run_mem(job, false);
        assert_eq!(out.status, 0, "case {i}: the vendored routine does not raise");
        let asked: Vec<_> = out.allocs.iter().map(|a| (a.ptr, a.osize, a.nsize)).collect();
        assert_eq!(asked, [(c.input_u32(3) as usize, 0, 0x1_0000_0000)], "case {i}: it asks the allocator for 4 GiB");
        assert!(rec.iter().all(|r| r.0 != 0), "case {i}: the exe asks for nothing");
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// A vendored lexer on a text: the objects of `llex.h` and `lzio.h`, laid out as the vendored C lays them out

#[repr(C)]
struct Zio {
    n: usize,
    p: *const u8,
    reader: lua_Reader,
    data: *mut c_void,
    l: *mut lua_State,
}

#[repr(C)]
struct Mbuffer {
    buffer: *mut c_char,
    n: usize,
    buffsize: usize,
}

/// `Token`: the token and its `SemInfo` union (`lua_Number` is `f32`: its bits are the low four bytes of the word).
#[repr(C)]
#[derive(Clone, Copy)]
struct Token {
    token: c_int,
    seminfo: u64,
}

#[repr(C)]
struct LexState {
    current: c_int,
    linenumber: c_int,
    lastline: c_int,
    t: Token,
    lookahead: Token,
    fs: *mut c_void,
    l: *mut lua_State,
    z: *mut Zio,
    buff: *mut Mbuffer,
    source: *mut c_void,
    decpoint: c_char,
}

extern "C-unwind" {
    /// `vendor/lzio.c`.
    fn luaZ_init(l: *mut lua_State, z: *mut Zio, reader: lua_Reader, data: *mut c_void);
    /// `vendor/llex.c:140`.
    fn luaX_setinput(l: *mut lua_State, ls: *mut LexState, z: *mut Zio, source: *mut c_void);
    /// `vendor/llex.c:448`.
    fn luaX_next(ls: *mut LexState);
}

/// The text a vendored lexer reads: given once, then end of stream.
struct Src {
    text: Vec<u8>,
    given: bool,
    /// The `L` and `ud` of every call that found the text used up.
    at_end: Vec<(usize, usize)>,
}

unsafe extern "C-unwind" fn src_reader(l: *mut lua_State, ud: *mut c_void, sz: *mut usize) -> *const c_char {
    let src = &mut *(ud as *mut Src);
    if src.given || src.text.is_empty() {
        src.at_end.push((l as usize, ud as usize));
        *sz = 0;
        return std::ptr::null();
    }
    src.given = true;
    *sz = src.text.len();
    src.text.as_ptr().cast()
}

/// A vendored state with a `LexState` over `text`, set up by `luaX_setinput` (the first character read).
struct Lex {
    _st: State,
    ls: Box<LexState>,
    _z: Box<Zio>,
    _buff: Box<Mbuffer>,
    _src: Box<Src>,
    _fs: Box<[usize; 64]>,
}

/// The size of `TString` in the vendored build: the characters follow the header (`lobject.h:210` `getstr(ts)` is `ts + 1`).
const TSTRING_HEADER: usize = 24;

impl Lex {
    fn new(text: &[u8]) -> Lex {
        let st = State::new();
        let mut src = Box::new(Src { text: text.to_vec(), given: false, at_end: Vec::new() });
        let mut z = Box::new(Zio { n: 0, p: std::ptr::null(), reader: src_reader, data: std::ptr::null_mut(), l: std::ptr::null_mut() });
        let mut buff = Box::new(Mbuffer { buffer: std::ptr::null_mut(), n: 0, buffsize: 0 });
        let mut fs = Box::new([0usize; 64]);
        let mut ls = Box::new(LexState {
            current: 0,
            linenumber: 0,
            lastline: 0,
            t: Token { token: 0, seminfo: 0 },
            lookahead: Token { token: 0, seminfo: 0 },
            fs: std::ptr::null_mut(),
            l: std::ptr::null_mut(),
            z: std::ptr::null_mut(),
            buff: &mut *buff,
            source: std::ptr::null_mut(),
            decpoint: 0,
        });
        // SAFETY: a live state; the boxes outlive the calls and do not move; the source name is the TString of a string the
        // state holds on its stack for as long as `st` lives.
        unsafe {
            lua_pushstring(st.0, c"=lex".as_ptr());
            let name = lua_tolstring(st.0, -1, std::ptr::null_mut());
            let source = name.cast::<u8>().sub(TSTRING_HEADER).cast::<c_void>().cast_mut();
            luaZ_init(st.0, &mut *z, src_reader, (&mut *src as *mut Src).cast());
            luaX_setinput(st.0, &mut *ls, &mut *z, source);
            // `luaX_newstring` anchors a string in `ls->fs->h` (`FuncState`: `f` then `h`): a block whose second word is a table.
            lua_createtable(st.0, 0, 0);
            fs[1] = lua_topointer(st.0, -1) as usize;
            ls.fs = fs.as_mut_ptr().cast();
        }
        Lex { _st: st, ls, _z: z, _buff: buff, _src: src, _fs: fs }
    }
}

/// What one `luaX_next` on a text did, as the vendored lexer left it.
#[derive(Debug)]
struct LexOut {
    /// `lua_cpcall`'s status: 0, or `LUA_ERRSYNTAX` for a lexical error.
    status: c_int,
    /// The message of the error.
    error: String,
    token: c_int,
    current: c_int,
    linenumber: c_int,
    /// The token buffer, `buff->n` bytes.
    buf: Vec<u8>,
    /// The characters of the `TString` of a name or string token.
    ts: Option<Vec<u8>>,
    /// The words of the semantic value of a number token.
    num: u32,
    /// The reader calls made after the text was used up.
    at_end: usize,
    /// Every one of those calls got the state and the data `luaZ_init` was given.
    reader_args_ok: bool,
    /// `z->n`, the bytes the stream still holds (the low word: `-1` once the lexer read past the end).
    zn: u32,
}

unsafe extern "C-unwind" fn lex_job(l: *mut lua_State) -> c_int {
    luaX_next(lua_touserdata(l, 1) as *mut LexState);
    0
}

/// `luaX_next` on a fresh lexer over `text` (the first token), under `lua_cpcall`.
fn lex_one(text: &[u8]) -> LexOut {
    let mut lex = Lex::new(text);
    let ls: *mut LexState = &mut *lex.ls;
    // SAFETY: a live lexer; the call is protected, so a lexical error comes back as a status; the buffer and the `TString` of
    // a token are read inside the bounds the lexer recorded for them.
    unsafe {
        let status = lua_cpcall(lex._st.0, lex_job, ls.cast());
        let error = if status != 0 { top_text(lex._st.0) } else { String::new() };
        let ls = &*ls;
        let buf = std::slice::from_raw_parts((*ls.buff).buffer.cast::<u8>(), (*ls.buff).n).to_vec();
        let ts = if status == 0 && (ls.t.token == 0x11d || ls.t.token == 0x11e) {
            let p = ls.t.seminfo as usize as *const u8;
            let len = *(p.add(16) as *const usize);
            Some(std::slice::from_raw_parts(p.add(TSTRING_HEADER), len).to_vec())
        } else {
            None
        };
        let want = (lex._st.0 as usize, &*lex._src as *const Src as usize);
        LexOut {
            status,
            error,
            token: ls.t.token,
            current: ls.current,
            linenumber: ls.linenumber,
            buf,
            ts,
            num: ls.t.seminfo as u32,
            at_end: lex._src.at_end.len(),
            reader_args_ok: lex._src.at_end.iter().all(|a| *a == want),
            zn: (*ls.z).n as u32,
        }
    }
}

/// The text a lexer case reads: the `n` bytes of the exe case's text block.
fn case_text(c: &Case, zio: usize, txt: usize) -> Vec<u8> {
    let n = word_at(&c.inputs[zio], 0) as usize;
    c.inputs[txt][..n].to_vec()
}

/// What the exe's `skip_sep` left in the token buffer: `n` bytes of the buffer block.
fn exe_buffer(c: &Case, mb: usize, buf: usize) -> Vec<u8> {
    let n = word_at(&c.outputs[mb], 4) as usize;
    c.outputs[buf][..n].to_vec()
}

/// `luaX_next` (`llex.c:448`) on the `LexState` an exe case describes by its first 0x20 bytes (`current`, `linenumber`,
/// `lastline`, `t`, `lookahead`): what the lexer state holds afterwards, as the exe's words, and `current` (which tells
/// whether the stream was read: it starts at the `+`) and `linenumber`.
fn vendored_next(inb: &[u8]) -> ([u32; 5], i32, u32) {
    let mut lex = Lex::new(b"+");
    lex.ls.linenumber = word_at(inb, 4) as i32;
    lex.ls.lastline = word_at(inb, 8) as i32;
    lex.ls.t = Token { token: word_at(inb, 0xc) as i32, seminfo: word_at(inb, 0x10) as u64 };
    lex.ls.lookahead = Token { token: word_at(inb, 0x14) as i32, seminfo: word_at(inb, 0x18) as u64 };
    // SAFETY: a live lexer; the text "+" is one token, so the call cannot raise.
    unsafe { luaX_next(&mut *lex.ls) };
    let words =
        [lex.ls.lastline as u32, lex.ls.t.token as u32, lex.ls.t.seminfo as u32, lex.ls.lookahead.token as u32, lex.ls.lookahead.seminfo as u32];
    (words, lex.ls.current, lex.ls.linenumber as u32)
}

fn next_check(c: &Case, returns_one: bool) -> Result<(), String> {
    let (inb, out) = (&c.inputs[0], &c.outputs[1]);
    let rec = calls(&c.outputs[2], &[&[0, 0]]);
    let lat = word_at(inb, 0x14);
    if rec.len() != (lat == 0x11f) as usize {
        return Err(format!("the exe reads a token from the stream exactly when there is no look-ahead: {rec:?}"));
    }
    // `llex(ls, &ls->t.seminfo)`: the second argument is the first plus 0x10.
    if rec.iter().any(|r| r.1[1].0.wrapping_sub(r.1[0].0) != 0x10) {
        return Err(format!("the exe asks for the token's value elsewhere than in t.seminfo: {rec:?}"));
    }
    // `self` (+0x38) holds ls's own address.
    if rec.iter().any(|r| r.1[0].0 != word_at(inb, 0x38)) {
        return Err(format!("the exe asks another lexer for the token: {rec:?}"));
    }
    if returns_one && c.output_u32(0) != 1 {
        return Err(format!("the exe returns {:#x}, not 1", c.output_u32(0)));
    }
    let want = [word_at(out, 8), word_at(out, 0xc), word_at(out, 0x10), word_at(out, 0x14), word_at(out, 0x18)];
    let (got, current, line) = vendored_next(inb);
    // The exe writes neither `current` nor `linenumber` (the lexer it calls is the stub).
    if (word_at(out, 0), word_at(out, 4)) != (word_at(inb, 0), word_at(inb, 4)) || line != word_at(inb, 4) {
        return Err(format!("current or linenumber moved: exe {:x?}, vendored line {line:#x}", &out[..8]));
    }
    // With a look-ahead the vendored lexer leaves the stream alone; without one it reads the `+` to its end.
    if current != if lat == 0x11f { -1 } else { i32::from(b'+') } {
        return Err(format!("look-ahead {lat:#x}, vendored current {current}"));
    }
    if want == got {
        Ok(())
    } else {
        Err(format!("lastline, token, seminfo, look-ahead token, seminfo: exe {want:x?}, vendored {got:x?}"))
    }
}

/// `0x0086D2A0` `luaX_next` (the list row `0x0086D2AC` is its tail, entered after the splice jump) against `llex.c:448`: the
/// line of the last token, the new token and its semantic value, and the look-ahead slot, for each look-ahead token class; when
/// there is none the exe asks the lexer (a stub that answers `+`) and the vendored lexer reads the text `+`.
#[test]
fn fn_0086d2a0_luax_next() {
    let v = load(include_str!("fn_vectors/0086d2a0.vec"), "0x0086d2a0");
    let n = compare(&v, &[], |c| next_check(c, false));
    assert_eq!(n, 8);
    // Where the vendored lexer puts the value of a token it reads: in `t.seminfo`.
    let number = lex_one(b"5");
    assert_eq!((number.status, number.token, number.num), (0, 0x11c, 5.0f32.to_bits()));
    let name = lex_one(b"ab");
    assert_eq!((name.status, name.token, name.ts.as_deref()), (0, 0x11d, Some(b"ab".as_slice())));
}

/// `0x0086D480`: `luaX_next(ls); return 1`, the taken branch of the parser's `testnext`.
#[test]
fn fn_0086d480_next_returning_one() {
    let v = load(include_str!("fn_vectors/0086d480.vec"), "0x0086d480");
    let n = compare(&v, &[], |c| next_check(c, true));
    assert_eq!(n, 8);
}

// ---------------------------------------------------------------------------------------------------------------------
// 0x86C150 skip_sep (llex.c:210)

fn eq_signs(n: i32) -> Vec<u8> {
    vec![b'='; n.max(0) as usize]
}

/// The long-string delimiter `skip_sep` measures is seen by Lua in two places: after `[` (the opening: a count, the token
/// `[`, or "invalid long string delimiter") and after `]` inside a long string (closing only when the count equals the opening
/// level). The vendored function is `static`; both are observed through `luaX_next` on a text built from the exe case.
fn skip_sep_check(c: &Case) -> Result<(), String> {
    let s = word_at(&c.inputs[0], 0) as u8;
    let rest = case_text(c, 1, 4);
    let eax = c.output_u32(0) as i32;
    // The token buffer is 64 bytes, so no count of saved `=` signs can be larger.
    assert!((-64..=64).contains(&eax), "case {}: a count of {eax}", c.index);
    let count = if eax >= 0 { eax } else { -eax - 1 };
    // The exe's reader gets `z->L` and `z->data`.
    let asked = calls(&c.outputs[5], &[&[0, 0, 0]]);
    let zio = (word_at(&c.inputs[1], 0x10), word_at(&c.inputs[1], 0xc));
    if asked.iter().any(|r| (r.1[0].0, r.1[1].0) != zio) {
        return Err(format!("the exe's reader got other arguments than z->L and z->data: {asked:?}"));
    }
    let mut want_buf = vec![s];
    want_buf.extend(eq_signs(count));
    let exe_buf = exe_buffer(c, 3, 4);
    if exe_buf != want_buf {
        return Err(format!("the exe saved {exe_buf:?}, not {want_buf:?}"));
    }
    // The count's `=` signs and the character after them are consumed: `z->n`, `z->p` and `ls->current` of the exe.
    let used = count as usize + 1;
    let want_current = rest.get(count as usize).map_or(-1, |b| i32::from(*b));
    let exe_current = word_at(&c.outputs[1], 0) as i32;
    let left = (rest.len() as u32).wrapping_sub(used as u32);
    let advanced = word_at(&c.outputs[2], 4).wrapping_sub(word_at(&c.inputs[1], 4)) as usize;
    if (exe_current, word_at(&c.outputs[2], 0), advanced) != (want_current, left, used.min(rest.len())) {
        return Err(format!("the exe's stream: current {exe_current}, n {:#x}, advanced {advanced}", word_at(&c.outputs[2], 0)));
    }
    if s == b'[' {
        let mut text = vec![b'['];
        text.extend(&rest);
        if eax >= 0 {
            text.push(b']');
            text.extend(eq_signs(eax));
            text.push(b']');
        }
        let out = lex_one(&text);
        // Below zero the two read the same text to the same place: as many calls at its end. At zero and above the
        // text holds a closing bracket the exe case does not, so the exe case never reaches its end.
        let want_at_end = if eax < 0 { out.at_end } else { 0 };
        if !out.reader_args_ok || asked.len() != want_at_end {
            return Err(format!("reader calls: exe {}, vendored {out:?}", asked.len()));
        }
        // Below zero nothing is read after `skip_sep`, so the stream is where the exe's is.
        if eax < 0 && (out.current, out.zn) != (exe_current, left) {
            return Err(format!("stream: exe current {exe_current}, n {left:#x}; vendored {out:?}"));
        }
        match eax {
            0.. => {
                let leftover = rest[eax as usize + 1..].to_vec();
                if out.status != 0 || out.token != 0x11e || out.ts.as_deref() != Some(&leftover[..]) {
                    return Err(format!("exe: level {eax}; vendored {out:?}, expected the string {leftover:?}"));
                }
            }
            -1 => {
                if out.status != 0 || out.token != b'[' as c_int || out.buf != exe_buf {
                    return Err(format!("exe: a lone `[`; vendored {out:?}"));
                }
            }
            _ => {
                let want = format!("invalid long string delimiter near '{}'", String::from_utf8_lossy(&exe_buf));
                if out.status != LUA_ERRSYNTAX || !out.error.ends_with(&want) {
                    return Err(format!("exe: count {eax}; vendored {out:?}, expected the error ending {want:?}"));
                }
            }
        }
    } else {
        // `]` inside a long string of level `sep`: closes when the count equals the level.
        if !asked.is_empty() {
            return Err(format!("no `]` case ends its text, but the exe called the reader: {asked:?}"));
        }
        for sep in 0..=3 {
            let mut text = vec![b'['];
            text.extend(eq_signs(sep));
            text.extend(b"[A]");
            text.extend(&rest);
            text.push(b'B');
            text.push(b']');
            text.extend(eq_signs(sep));
            text.push(b']');
            let out = lex_one(&text);
            let closed = out.ts.as_deref() == Some(b"A".as_slice());
            if out.status != 0 || out.token != 0x11e {
                return Err(format!("level {sep}: vendored {out:?}"));
            }
            if closed != (eax == sep) {
                return Err(format!("level {sep}: exe count {eax}, the vendored string closed: {closed}"));
            }
            if !closed {
                let mut whole = b"A]".to_vec();
                whole.extend(&rest);
                whole.push(b'B');
                if out.ts.as_deref() != Some(&whole[..]) {
                    return Err(format!("level {sep}: the vendored string is {:?}", out.ts));
                }
            }
        }
    }
    Ok(())
}

/// `0x0086C150` `skip_sep`: the returned count (a long-string opening of level n, or the negative of one more than the
/// number of `=` signs read) and the characters it saved in the token buffer, observed through the vendored lexer.
#[test]
fn fn_0086c150_skip_sep() {
    let v = load(include_str!("fn_vectors/0086c150.vec"), "0x0086c150");
    let n = compare(&v, &[], skip_sep_check);
    assert_eq!(n, 17);
}

// ---------------------------------------------------------------------------------------------------------------------
// 0x86C250 read_long_string (llex.c:223)

/// The long string or long comment of an exe case, read by the vendored lexer from a text made of the case's opening
/// (`sep` `=` signs) and the bytes the exe had left to read.
fn read_long_check(c: &Case) -> Result<(), String> {
    let comment = c.inputs[1].is_empty();
    let sep = c.input_u32(2) as usize;
    assert!(sep <= 8, "case {}: level {sep}", c.index);
    let n = word_at(&c.inputs[3], 0) as usize;
    let rest = &c.inputs[6][..n];

    let rec = calls(&c.outputs[5], &[&[0, 0, 0], &[0, 32, 0], &[0, 40, 0]]);
    if rec.iter().any(|r| r.0 == 2) {
        return Err(format!("the exe raised a lexical error: {rec:?}"));
    }
    let zio = (word_at(&c.inputs[3], 0x10), word_at(&c.inputs[3], 0xc));
    let asked: Vec<_> = rec.iter().filter(|r| r.0 == 0).map(|r| (r.1[0].0, r.1[1].0)).collect();
    if asked.iter().any(|a| *a != zio) {
        return Err(format!("the exe's reader got other arguments than z->L and z->data: {asked:x?}"));
    }
    let made: Vec<_> = rec.iter().filter(|r| r.0 == 1).collect();
    if made.len() != usize::from(!comment) {
        return Err(format!("a string makes one TString and a comment none: {rec:?}"));
    }

    // `self` (+0x38) holds ls's own address.
    if made.iter().any(|r| r.1[0].0 != word_at(&c.inputs[0], 0x38)) {
        return Err(format!("the exe makes the string on another lexer: {rec:?}"));
    }
    let mut text = if comment { b"--[".to_vec() } else { b"[".to_vec() };
    text.extend(eq_signs(sep as i32));
    text.push(b'[');
    text.extend(rest);
    let out = lex_one(&text);
    if out.status != 0 || !out.reader_args_ok {
        return Err(format!("vendored {out:?}"));
    }
    let line = word_at(&c.outputs[0], 4) as i32;
    let current = word_at(&c.outputs[0], 0) as i32;
    let left = word_at(&c.outputs[2], 0);
    if (out.linenumber, out.current, out.at_end, out.zn) != (line, current, asked.len(), left) {
        return Err(format!(
            "exe: line {line}, current {current}, {} reader calls, n {left:#x}; vendored {out:?}",
            asked.len()
        ));
    }
    if comment {
        // A comment leaves no token of its own: one put after it must be the next one.
        text.push(b'+');
        let after = lex_one(&text);
        return match after.token {
            t if t == b'+' as c_int && after.status == 0 => Ok(()),
            _ => Err(format!("the token after the comment: {after:?}")),
        };
    }
    let len = made[0].1[2].0 as usize;
    assert!(len <= 32, "case {}: a string of {len} bytes", c.index);
    let string = &made[0].1[1].1[..len];
    if out.token != 0x11e || out.ts.as_deref() != Some(string) {
        return Err(format!("exe makes the string {string:?}; vendored {out:?}"));
    }
    if word_at(&c.outputs[1], 0) != made_string_answer() {
        return Err(format!("the exe stores {:#x} in seminfo, not the new string", word_at(&c.outputs[1], 0)));
    }
    let held = word_at(&c.outputs[3], 4) as usize;
    assert!(held <= 64, "case {}: {held} bytes in a buffer of 64", c.index);
    if out.buf != c.outputs[4][..held] {
        return Err(format!("token buffer: exe {:?}, vendored {:?}", &c.outputs[4][..held], out.buf));
    }
    Ok(())
}

/// The word the `newstring` stub of `0086c250.yaml` answers.
fn made_string_answer() -> u32 {
    EXE_BLOCK
}

/// `0x0086C250` `read_long_string`: the string's bytes (or that a comment makes none), the line number, the token buffer,
/// the character after the closing bracket and the reader calls. One instruction of the exe's dispatch is a poke that
/// stands for a SecuROM VM entry, and the end-of-stream and level-0 nesting errors cannot be run (see the spec).
#[test]
fn fn_0086c250_read_long_string() {
    let v = load(include_str!("fn_vectors/0086c250.vec"), "0x0086c250");
    let n = compare(&v, &[], read_long_check);
    assert_eq!(n, 17);
}
