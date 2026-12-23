//! The exe's statically linked Lua 5.1 (lzio.c, llex.c, lgc.c, lmem.c; 0x86ABA0..0x86BF30) against the vendored C Lua of this crate.
//!
//! Each test reads the vectors file `mercs2_probe fn-vectors` wrote for one exe function (`tests/fn_vectors/<va>.yaml` ->
//! `<va>.vec`: the exe's machine code run in the emulator on the spec's cases), builds the same Lua-level state for the vendored C
//! and compares what Lua can observe. The exe's blocks are 32-bit and the vendored objects are 64-bit: their memory is never
//! compared, only values, offsets into a named buffer, counts and text.
//!
//! A row where the two differ is not hidden: the test of the function skips the case numbers listed in its `*_DIFFERS` table, and
//! a second test asserts that each listed case still differs.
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
use std::os::raw::{c_char, c_int, c_void};
use support::{calls, compare, load, text, word_at};

/// A fresh vendored state, closed on drop.
struct State(*mut lua_State);

impl Drop for State {
    fn drop(&mut self) {
        // SAFETY: the state is ours and nothing refers to it any more.
        unsafe { lua_close(self.0) }
    }
}

extern "C" {
    fn realloc(p: *mut c_void, n: usize) -> *mut c_void;
    fn free(p: *mut c_void);
}

/// What the allocator of a vendored state was asked: `(ptr was non-NULL, osize, nsize)`.
type AllocCall = (bool, u64, u64);

/// The allocator of a test state: records every request while `on`, refuses `fail_size`, and never allocates a request over
/// 2 GB (it hands back `DUMMY`, which is never dereferenced or freed).
struct Rec {
    on: bool,
    fail_size: Option<usize>,
    calls: Vec<AllocCall>,
}

const DUMMY: usize = 16;

unsafe extern "C-unwind" fn rec_alloc(ud: *mut c_void, ptr: *mut c_void, osize: usize, nsize: usize) -> *mut c_void {
    let r = &mut *(ud as *mut Rec);
    if r.on {
        r.calls.push((!ptr.is_null(), osize as u64, nsize as u64));
    }
    if nsize == 0 {
        if ptr as usize != DUMMY {
            free(ptr);
        }
        return std::ptr::null_mut();
    }
    if r.on && r.fail_size == Some(nsize) {
        return std::ptr::null_mut();
    }
    if nsize > (1 << 31) {
        return DUMMY as *mut c_void;
    }
    let old = if ptr as usize == DUMMY { std::ptr::null_mut() } else { ptr };
    realloc(old, nsize)
}

impl State {
    /// A fresh state with the library's own allocator; no library is opened.
    fn new() -> State {
        // SAFETY: a fresh state.
        State(unsafe { luaL_newstate() })
    }

    /// A state whose allocator is `rec_alloc` on `rec`.
    fn with_rec(rec: &mut Rec) -> State {
        // SAFETY: `rec` outlives the state in every test (it is declared before it and dropped after).
        let l = unsafe { lua_newstate(rec_alloc, (rec as *mut Rec).cast()) };
        assert!(!l.is_null(), "the vendored state opens");
        State(l)
    }

    /// The bytes the collector counts, `lua_gc(COUNT) * 1024 + lua_gc(COUNTB)`.
    fn total_bytes(&self) -> u64 {
        // SAFETY: a live state.
        unsafe { (lua_gc(self.0, LUA_GCCOUNT, 0) as u64) * 1024 + lua_gc(self.0, LUA_GCCOUNTB, 0) as u64 }
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// lzio.c: luaZ_fill 0x86B380, luaZ_lookahead 0x86B3C0, luaZ_read 0x86B420

/// `struct Zio` (`vendor/lzio.h:138`), the vendored layout.
#[repr(C)]
struct Zio {
    n: usize,
    p: *const u8,
    reader: Option<lua_Reader>,
    data: *mut c_void,
    l: *mut lua_State,
}

extern "C-unwind" {
    // `LUAI_FUNC` (hidden visibility) symbols of the vendored C: they link into this test binary.
    fn luaZ_fill(z: *mut Zio) -> c_int;
    fn luaZ_lookahead(z: *mut Zio) -> c_int;
    fn luaZ_read(z: *mut Zio, b: *mut c_void, n: usize) -> usize;
}

/// The chunk source of the reader: `getS` of `luaL_loadbuffer` (the exe's 0x860220, `lauxlib.c`), one chunk then NULL.
#[repr(C)]
struct LoadS {
    s: *const u8,
    size: usize,
}

unsafe extern "C-unwind" fn get_s(_l: *mut lua_State, ud: *mut c_void, size: *mut usize) -> *const c_char {
    let ls = &mut *(ud as *mut LoadS);
    if ls.size == 0 {
        return std::ptr::null();
    }
    *size = ls.size;
    ls.size = 0;
    ls.s.cast()
}

/// The reader words of the specs: the exe's `getS`, and the two addresses that carry a recording stub (one returns NULL,
/// one a buffer without writing `size`).
const READER_GETS: u32 = 0x860220;
const READER_NULL: u32 = 0x860240;
const READER_EMPTY: u32 = 0x863200;
/// Poked code (not a stub, so it records no call): writes size 0 and returns a buffer.
const READER_ZERO: u32 = 0x860270;

/// The vendored side of the recording stubs: what the reader was called with.
struct RecReader {
    empty_buffer: bool,
    calls: Vec<(*mut lua_State, *mut c_void)>,
}

unsafe extern "C-unwind" fn rec_reader(l: *mut lua_State, ud: *mut c_void, size: *mut usize) -> *const c_char {
    let r = &mut *(ud as *mut RecReader);
    r.calls.push((l, ud));
    if r.empty_buffer {
        *size = 0;
        c"".as_ptr()
    } else {
        std::ptr::null()
    }
}

/// The reader calls a case recorded, each as "got the ZIO's L" and "got the ZIO's data". `stubs` are the capture's argument
/// layouts; `first` is the index of the first reader stub.
fn exe_reader_calls(c: &Case, zio: usize, out: usize, stubs: &[&[usize]], first: u32) -> Vec<(bool, bool)> {
    calls(&c.outputs[out], stubs)
        .iter()
        .filter(|(stub, _)| *stub >= first)
        .map(|(_, a)| (a[0].0 == word_at(&c.inputs[zio], 0x10), a[1].0 == word_at(&c.inputs[zio], 0xc)))
        .collect()
}

/// The exe's blocks of a zio case, as the spec lays them out: the ZIO (n +0, p +4), `ud` (buff +0, size +4), two buffers.
struct ZioCase {
    n: u32,
    reader: u32,
    ud_size: u32,
    buf1: Vec<u8>,
    buf2: Vec<u8>,
    buf1_addr: u32,
    buf2_addr: u32,
}

fn zio_case(c: &Case, zio: usize, ud: usize, buf1: usize, buf2: usize) -> ZioCase {
    ZioCase {
        n: word_at(&c.inputs[zio], 0),
        reader: word_at(&c.inputs[zio], 8),
        ud_size: word_at(&c.inputs[ud], 4),
        buf1: c.inputs[buf1].clone(),
        buf2: c.inputs[buf2].clone(),
        buf1_addr: word_at(&c.inputs[zio], 4),
        buf2_addr: word_at(&c.inputs[ud], 0),
    }
}

/// Where a ZIO's `p` points: which buffer (1 or 2) and the offset into it.
type Pos = (u8, i64);

/// The sizes of the specs' two buffers.
const BUF1_LEN: usize = 0x20;
const BUF2_LEN: usize = 0x40;

fn pos_of(p: i64, b1: i64, b2: i64) -> Pos {
    if (b2..=b2 + BUF2_LEN as i64).contains(&p) {
        (2, p - b2)
    } else {
        assert!((b1..=b1 + BUF1_LEN as i64).contains(&p), "p points into one of the two buffers");
        (1, p - b1)
    }
}

/// A vendored copy of a case's buffer with one spare byte behind the data. `p` may stand one past the data, and `pos_of`
/// takes that address as the buffer's own: without the spare byte the allocator may start the other buffer there.
fn spaced(data: &[u8], len: usize) -> Vec<u8> {
    assert_eq!(data.len(), len, "the buffer has the size `pos_of` looks for");
    let mut v = data.to_vec();
    v.push(0);
    v
}

/// What a zio function leaves: the result, `n`, where `p` points, the reader's `size` word after the call and the calls of
/// the recording reader.
#[derive(Debug, PartialEq, Eq)]
struct ZioOut {
    ret: i64,
    n: u64,
    pos: Pos,
    ud_size: u64,
    reader_calls: Vec<(bool, bool)>,
}

fn exe_zio(c: &Case, zc: &ZioCase, zio_out: usize, ud_out: usize, ret: i64, reader_calls: Vec<(bool, bool)>) -> ZioOut {
    ZioOut {
        reader_calls,
        ret,
        n: word_at(&c.outputs[zio_out], 0) as u64,
        pos: pos_of(word_at(&c.outputs[zio_out], 4) as i64, zc.buf1_addr as i64, zc.buf2_addr as i64),
        ud_size: word_at(&c.outputs[ud_out], 4) as u64,
    }
}

/// The vendored ZIO function on the same state: the zio starts in `buf1` with `n` bytes left and reads from a `LoadS` of `buf2`.
fn port_zio(zc: &ZioCase, call: impl FnOnce(&mut Zio) -> i64) -> ZioOut {
    let buf1 = spaced(&zc.buf1, BUF1_LEN);
    let buf2 = spaced(&zc.buf2, BUF2_LEN);
    let mut ls = LoadS { s: buf2.as_ptr(), size: zc.ud_size as usize };
    let mut rr = RecReader { empty_buffer: zc.reader == READER_EMPTY || zc.reader == READER_ZERO, calls: Vec::new() };
    let (reader, data): (lua_Reader, *mut c_void) = match zc.reader {
        READER_GETS => (get_s, (&mut ls as *mut LoadS).cast()),
        READER_NULL | READER_EMPTY | READER_ZERO => (rec_reader, (&mut rr as *mut RecReader).cast()),
        other => panic!("unknown reader {other:#x}"),
    };
    // Neither reader looks at `L`; the recording one notes which it got.
    let l = 0x1234 as *mut lua_State;
    let mut z = Zio { n: zc.n as usize, p: buf1.as_ptr(), reader: Some(reader), data, l };
    let ret = call(&mut z);
    if zc.reader == READER_ZERO {
        assert_eq!(rr.calls.len(), 1, "the reader was asked once");
        rr.calls.clear();
    }
    ZioOut {
        reader_calls: rr.calls.iter().map(|(got_l, got_data)| (*got_l == l, *got_data == data)).collect(),
        ret,
        n: size32(z.n),
        pos: pos_of(z.p as i64, buf1.as_ptr() as i64, buf2.as_ptr() as i64),
        ud_size: ls.size as u64,
    }
}

/// A vendored `size_t` as the exe's 32-bit word: `z->n--` on an empty stream leaves `(size_t)-1`, which is 0xFFFFFFFF in the exe
/// and 2^64 - 1 here (the same value at the other width; every other `n` in the vectors is far below 2^32).
fn size32(n: usize) -> u64 {
    n as u32 as u64
}

fn check_eq(want: ZioOut, got: ZioOut) -> Result<(), String> {
    if want == got { Ok(()) } else { Err(format!("exe {want:?}, vendored {got:?}")) }
}

#[test]
fn fn_0086b380_luaz_fill() {
    let v = load(include_str!("fn_vectors/0086b380.vec"), "0x0086b380");
    let n = compare(&v, &[], |c| {
        let zc = zio_case(c, 0, 1, 2, 3);
        let read = exe_reader_calls(c, 0, 3, &[&[0, 0, 0], &[0, 0, 0]], 0);
        let want = exe_zio(c, &zc, 1, 2, c.output_u32(0) as i32 as i64, read);
        // SAFETY: `z` reads from `ls` / `buf2`, which `port_zio` keeps alive for the call.
        let got = port_zio(&zc, |z| unsafe { luaZ_fill(z) } as i64);
        check_eq(want, got)
    });
    assert_eq!(n, v.cases.len());
}

#[test]
fn fn_0086b3c0_luaz_lookahead() {
    let v = load(include_str!("fn_vectors/0086b3c0.vec"), "0x0086b3c0");
    let n = compare(&v, &[], |c| {
        let zc = zio_case(c, 0, 1, 2, 3);
        let read = exe_reader_calls(c, 0, 3, &[&[0, 0, 0], &[0, 0, 0]], 0);
        let want = exe_zio(c, &zc, 1, 2, c.output_u32(0) as i32 as i64, read);
        // SAFETY: as above.
        let got = port_zio(&zc, |z| unsafe { luaZ_lookahead(z) } as i64);
        check_eq(want, got)
    });
    assert_eq!(n, v.cases.len());
}

#[test]
fn fn_0086b420_luaz_read() {
    let v = load(include_str!("fn_vectors/0086b420.vec"), "0x0086b420");
    let n = compare(&v, &[], |c| {
        // inputs: zio, b (out, empty), n, ud, buf1, buf2
        let zc = zio_case(c, 0, 3, 4, 5);
        let want_n = word_at(&c.inputs[2], 0) as usize;
        let want = exe_zio(c, &zc, 1, 3, c.output_u32(0) as i64, exe_reader_calls(c, 0, 4, &[&[0, 0, 0]], 0));
        let want_b = c.outputs[2].clone();
        let mut dest = vec![0xCDu8; want_b.len()];
        assert!(want_n <= dest.len(), "n fits the destination block");
        // SAFETY: `dest` holds `want_n` bytes (asserted above).
        let got = port_zio(&zc, |z| unsafe { luaZ_read(z, dest.as_mut_ptr().cast(), want_n) } as i64);
        check_eq(want, got)?;
        if dest == want_b { Ok(()) } else { Err(format!("destination bytes: exe {want_b:02x?}, vendored {dest:02x?}")) }
    });
    assert_eq!(n, v.cases.len());
}

// ---------------------------------------------------------------------------------------------------------------------
// lzio.c: luaZ_openspace 0x86B4B0 (with luaZ_resizebuffer / luaM_reallocvector inlined)

/// `Mbuffer` (`vendor/lzio.h:106`), the vendored layout.
#[repr(C)]
struct Mbuffer {
    buffer: *mut c_char,
    n: usize,
    buffsize: usize,
}

extern "C-unwind" {
    fn luaZ_openspace(l: *mut lua_State, buff: *mut Mbuffer, n: usize) -> *mut c_char;
}

/// The buffer `luaZ_openspace` hands back; it is always the buffer record's `buffer` field (`realloc` may keep the address of
/// the old block, so "old" and "new" are told apart by the allocator requests, not by the pointer).
#[derive(Debug, PartialEq, Eq)]
enum Ret {
    Null,
    Buffer,
}

/// What `luaZ_openspace` did, as Lua observes it: which buffer came back, the size the buffer record holds, every allocator
/// request, the change of the collector's byte count (modulo 2^32: the exe's word) and whether it raised "block too big".
#[derive(Debug, PartialEq, Eq)]
struct Opened {
    ret: Ret,
    buffsize: u64,
    calls: Vec<AllocCall>,
    delta: u32,
    toobig: bool,
}

fn exe_open(c: &Case) -> Opened {
    let old = word_at(&c.inputs[2], 0);
    let eax = c.output_u32(0);
    let recorded = calls(&c.outputs[3], &[&[0, 0, 0, 0, 0, 0], &[0, 40]]);
    let new_buffer = word_at(&c.outputs[1], 0);
    assert_eq!(word_at(&c.outputs[1], 4), word_at(&c.inputs[2], 4), "the buffer record's n is not written");
    assert!(eax == new_buffer || eax == 0, "the result is the buffer record's buffer (or 0 after 'block too big')");
    let mut out = Opened {
        ret: if eax == 0 { Ret::Null } else { Ret::Buffer },
        buffsize: word_at(&c.outputs[1], 8) as u64,
        calls: Vec::new(),
        delta: word_at(&c.outputs[2], 0x44).wrapping_sub(word_at(&c.inputs[3], 0x44)),
        toobig: false,
    };
    for (stub, args) in &recorded {
        match stub {
            0 => {
                assert_eq!(args[0].0, word_at(&c.inputs[3], 0x10), "the allocator gets G's ud word");
                assert_eq!(args[1].0, old, "the allocator gets the old buffer");
                out.calls.push((args[1].0 != 0, args[2].0 as u64, args[3].0 as u64));
            }
            _ => {
                assert_eq!(args[0].0, word_at(&c.inputs[1], 0x14), "the error is raised on L");
                assert_eq!(text(&args[1].1), "memory allocation error: block too big");
                out.toobig = true;
            }
        }
    }
    out
}

/// The vendored `luaZ_openspace` on a state with the recording allocator: a buffer of `buffsize` bytes (allocated through the
/// allocator before the recording starts) asked for `n`.
fn port_open(n: u32, buffer_set: bool, buffsize: u32) -> Opened {
    let mut rec = Rec { on: false, fail_size: None, calls: Vec::new() };
    let st = State::with_rec(&mut rec);
    // `n` = 7, the spec's value: the function leaves it alone.
    let mut mb = Mbuffer { buffer: std::ptr::null_mut(), n: 7, buffsize: 0 };
    // SAFETY: a live state; the buffer comes from the state's own allocator and is released the same way below.
    unsafe {
        if buffset_ok(buffer_set, buffsize) {
            mb.buffer = rec_alloc((&mut rec as *mut Rec).cast(), std::ptr::null_mut(), 0, buffsize as usize).cast();
            mb.buffsize = buffsize as usize;
        }
        let before = st.total_bytes();
        rec.on = true;
        let ret = luaZ_openspace(st.0, &mut mb, n as usize);
        rec.on = false;
        let after = st.total_bytes();
        assert_eq!(ret, mb.buffer, "the result is the buffer record's buffer");
        assert_eq!(mb.n, 7, "the buffer record's n is not written");
        let out = Opened {
            ret: if ret.is_null() { Ret::Null } else { Ret::Buffer },
            buffsize: mb.buffsize as u64,
            calls: std::mem::take(&mut rec.calls),
            delta: (after as u32).wrapping_sub(before as u32),
            toobig: false,
        };
        if !mb.buffer.is_null() {
            rec_alloc((&mut rec as *mut Rec).cast(), mb.buffer.cast(), mb.buffsize, 0);
        }
        out
    }
}

/// The spec's cases give a buffer pointer exactly when `buffsize` is not 0.
fn buffset_ok(buffer_set: bool, buffsize: u32) -> bool {
    assert_eq!(buffer_set, buffsize != 0, "the spec's buffer pointer is set exactly when its size is");
    buffsize != 0
}

/// Cases where the exe raises "block too big" (`n + 1 > 0xFFFFFFFD`, `cmp eax,-3; ja` at 0x86B4DB) and the vendored function,
/// whose `MAX_SIZET` is 2^64 - 3 (`vendor/llimits.h:30`), asks the allocator for the 4 GB instead.
const OPENSPACE_DIFFERS: &[u32] = &[10];

fn open_check(c: &Case) -> Result<(), String> {
    let want = exe_open(c);
    let got = port_open(word_at(&c.inputs[0], 0), word_at(&c.inputs[2], 0) != 0, word_at(&c.inputs[2], 8));
    if want == got { Ok(()) } else { Err(format!("exe {want:?}, vendored {got:?}")) }
}

#[test]
fn fn_0086b4b0_luaz_openspace() {
    let v = load(include_str!("fn_vectors/0086b4b0.vec"), "0x0086b4b0");
    let n = compare(&v, OPENSPACE_DIFFERS, open_check);
    assert_eq!(n, v.cases.len() - OPENSPACE_DIFFERS.len());
}

#[test]
fn fn_0086b4b0_luaz_openspace_known_difference() {
    let v = load(include_str!("fn_vectors/0086b4b0.vec"), "0x0086b4b0");
    for case in OPENSPACE_DIFFERS {
        let c = &v.cases[*case as usize];
        let want = exe_open(c);
        assert!(want.toobig && want.ret == Ret::Null && want.calls.is_empty(), "the exe raises 'block too big' and allocates nothing");
        assert_eq!(word_at(&c.inputs[0], 0), 0xFFFF_FFFD);
        let got = port_open(0xFFFF_FFFD, false, 0);
        assert!(!got.toobig);
        assert_eq!(got.calls, vec![(false, 0, 0xFFFF_FFFD)], "the vendored function asks the allocator for the 4 GB");
    }
}

/// The job of `lua_cpcall`: `luaZ_openspace(L, mb, n)`.
struct OpenJob {
    mb: *mut Mbuffer,
    n: usize,
    rec: *mut Rec,
}

unsafe extern "C-unwind" fn open_job(l: *mut lua_State) -> c_int {
    let j = &mut *(lua_touserdata(l, 1) as *mut OpenJob);
    // `lua_cpcall` itself allocates its closure: the allocator is armed only here.
    (*j.rec).on = true;
    luaZ_openspace(l, j.mb, j.n);
    0
}

/// The vendored function with the allocator refusing the new size: the allocator requests and the status the protected call
/// ends with.
fn port_open_nomem(n: u32, buffsize: u32) -> (Vec<AllocCall>, c_int) {
    let mut rec = Rec { on: false, fail_size: Some((n as usize).max(32)), calls: Vec::new() };
    let st = State::with_rec(&mut rec);
    let mut mb = Mbuffer { buffer: std::ptr::null_mut(), n: 0, buffsize: 0 };
    let mut job = OpenJob { mb: &mut mb, n: n as usize, rec: &mut rec };
    // SAFETY: a live state; `job` and `mb` outlive the call; the old buffer is released through the allocator.
    unsafe {
        if buffsize != 0 {
            mb.buffer = rec_alloc((&mut rec as *mut Rec).cast(), std::ptr::null_mut(), 0, buffsize as usize).cast();
            mb.buffsize = buffsize as usize;
        }
        let status = lua_cpcall(st.0, open_job, (&mut job as *mut OpenJob).cast());
        rec.on = false;
        let calls = std::mem::take(&mut rec.calls);
        if !mb.buffer.is_null() {
            rec_alloc((&mut rec as *mut Rec).cast(), mb.buffer.cast(), mb.buffsize, 0);
        }
        (calls, status)
    }
}

#[test]
fn fn_0086b4b0_luaz_openspace_allocator_refuses() {
    let v = load(include_str!("fn_vectors/0086b4b0_nomem.vec"), "0x0086b4b0");
    let n = compare(&v, &[], |c| {
        let old = word_at(&c.inputs[2], 0);
        let recorded = calls(&c.outputs[3], &[&[0, 0, 0, 0, 0, 0], &[0, 0]]);
        assert_eq!(recorded.len(), 2, "one allocator request, then the throw");
        assert_eq!(recorded[1].0, 1);
        assert_eq!(recorded[1].1[0].0, word_at(&c.inputs[1], 0x14), "the error is raised on L");
        let want_calls = vec![(old != 0, recorded[0].1[2].0 as u64, recorded[0].1[3].0 as u64)];
        let want_status = recorded[1].1[1].0 as c_int;
        let (got_calls, got_status) = port_open_nomem(word_at(&c.inputs[0], 0), word_at(&c.inputs[2], 8));
        if (want_calls.clone(), want_status) == (got_calls.clone(), got_status) {
            Ok(())
        } else {
            Err(format!("exe {want_calls:?} throw {want_status}, vendored {got_calls:?} status {got_status}"))
        }
    });
    assert_eq!(n, v.cases.len());
}

// ---------------------------------------------------------------------------------------------------------------------
// llex.c: luaX_setinput 0x86BDB0

/// `Token` and `LexState` (`vendor/llex.h:49`, `:55`), the vendored layout.
#[repr(C)]
struct Token {
    token: c_int,
    seminfo: usize,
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
    fn luaX_setinput(l: *mut lua_State, ls: *mut LexState, z: *mut Zio, source: *mut c_void);
}

/// What `luaX_setinput` leaves, as Lua observes it.
#[derive(Debug, PartialEq, Eq)]
struct SetInput {
    current: i32,
    linenumber: i32,
    lastline: i32,
    lookahead_token: i32,
    fs_null: bool,
    l_is_arg: bool,
    z_is_arg: bool,
    source_is_arg: bool,
    decpoint: u8,
    buffer_set: bool,
    buffsize: u64,
    alloc_calls: Vec<AllocCall>,
    delta: u32,
    zio: ZioOut,
}

fn exe_setinput(c: &Case) -> SetInput {
    // inputs: ls, zio, source, L, mbuf, g, ud, buf1, buf2; outputs: eax, ls, zio, mbuf, g, ud, calls
    let zc = zio_case(c, 1, 6, 7, 8);
    let ls = &c.outputs[1];
    let stubs: &[&[usize]] = &[&[0, 0, 0, 0, 0, 0], &[0, 0, 0]];
    let recorded = calls(&c.outputs[6], stubs);
    let old = word_at(&c.inputs[4], 0);
    SetInput {
        current: word_at(ls, 0) as i32,
        linenumber: word_at(ls, 4) as i32,
        lastline: word_at(ls, 8) as i32,
        lookahead_token: word_at(ls, 0x14) as i32,
        fs_null: word_at(ls, 0x1c) == 0,
        l_is_arg: word_at(ls, 0x20) == word_at(&c.inputs[3], 0x14),
        z_is_arg: word_at(ls, 0x24) == word_at(&c.inputs[1], 0x14),
        source_is_arg: word_at(ls, 0x2c) == word_at(&c.inputs[2], 0),
        decpoint: ls[0x30],
        buffer_set: word_at(&c.outputs[3], 0) != 0,
        buffsize: word_at(&c.outputs[3], 8) as u64,
        alloc_calls: recorded
            .iter()
            .filter(|(stub, _)| *stub == 0)
            .map(|(_, a)| {
                assert_eq!(a[0].0, word_at(&c.inputs[5], 0x10), "the allocator gets G's ud word");
                assert_eq!(a[1].0, old, "the allocator gets the old buffer");
                (a[1].0 != 0, a[2].0 as u64, a[3].0 as u64)
            })
            .collect(),
        delta: word_at(&c.outputs[4], 0x44).wrapping_sub(word_at(&c.inputs[5], 0x44)),
        zio: exe_zio(c, &zc, 2, 5, 0, exe_reader_calls(c, 1, 6, stubs, 1)),
    }
}

fn port_setinput(c: &Case) -> SetInput {
    let zc = zio_case(c, 1, 6, 7, 8);
    let buffsize = word_at(&c.inputs[4], 8);
    let mut rec = Rec { on: false, fail_size: None, calls: Vec::new() };
    let st = State::with_rec(&mut rec);
    let buf1 = spaced(&zc.buf1, BUF1_LEN);
    let buf2 = spaced(&zc.buf2, BUF2_LEN);
    let mut load = LoadS { s: buf2.as_ptr(), size: zc.ud_size as usize };
    let mut rr = RecReader { empty_buffer: zc.reader == READER_ZERO, calls: Vec::new() };
    let (reader, data): (lua_Reader, *mut c_void) = match zc.reader {
        READER_GETS => (get_s, (&mut load as *mut LoadS).cast()),
        READER_NULL | READER_ZERO => (rec_reader, (&mut rr as *mut RecReader).cast()),
        other => panic!("unknown reader {other:#x}"),
    };
    let mut z = Zio { n: zc.n as usize, p: buf1.as_ptr(), reader: Some(reader), data, l: st.0 };
    let mut mb = Mbuffer { buffer: std::ptr::null_mut(), n: 0, buffsize: 0 };
    // SAFETY: a zeroed `LexState` is all-null pointers and integers; the state, the zio, the reader's data and the buffers outlive the call.
    unsafe {
        let mut ls: LexState = std::mem::zeroed();
        ls.buff = &mut mb;
        ls.current = -77;
        ls.linenumber = -77;
        ls.lastline = -77;
        ls.lookahead.token = -77;
        ls.fs = 0x99 as *mut c_void;
        ls.decpoint = b'A' as c_char;
        if buffsize != 0 {
            mb.buffer = rec_alloc((&mut rec as *mut Rec).cast(), std::ptr::null_mut(), 0, buffsize as usize).cast();
            mb.buffsize = buffsize as usize;
        }
        let source = 0x7777 as *mut c_void;
        let before = st.total_bytes();
        rec.on = true;
        luaX_setinput(st.0, &mut ls, &mut z, source);
        rec.on = false;
        let after = st.total_bytes();
        if zc.reader == READER_ZERO {
            assert_eq!(rr.calls.len(), 1, "the reader was asked once");
            rr.calls.clear();
        }
        let out = SetInput {
            current: ls.current,
            linenumber: ls.linenumber,
            lastline: ls.lastline,
            lookahead_token: ls.lookahead.token,
            fs_null: ls.fs.is_null(),
            l_is_arg: ls.l == st.0,
            z_is_arg: std::ptr::eq(ls.z, &z),
            source_is_arg: ls.source == source,
            decpoint: ls.decpoint as u8,
            buffer_set: !mb.buffer.is_null(),
            buffsize: mb.buffsize as u64,
            alloc_calls: std::mem::take(&mut rec.calls),
            delta: (after as u32).wrapping_sub(before as u32),
            zio: ZioOut {
                reader_calls: rr.calls.iter().map(|(got_l, got_data)| (*got_l == st.0, *got_data == data)).collect(),
                ret: 0,
                n: size32(z.n),
                pos: pos_of(z.p as i64, buf1.as_ptr() as i64, buf2.as_ptr() as i64),
                ud_size: load.size as u64,
            },
        };
        assert_eq!(source as usize, word_at(&c.inputs[2], 0) as usize, "the spec's source word is the one the test passes");
        rec_alloc((&mut rec as *mut Rec).cast(), mb.buffer.cast(), mb.buffsize, 0);
        out
    }
}

#[test]
fn fn_0086bdb0_luax_setinput() {
    let v = load(include_str!("fn_vectors/0086bdb0.vec"), "0x0086bdb0");
    let n = compare(&v, &[], |c| {
        let (want, got) = (exe_setinput(c), port_setinput(c));
        if want == got { Ok(()) } else { Err(format!("exe {want:?}, vendored {got:?}")) }
    });
    assert_eq!(n, v.cases.len());
}

/// The job of `lua_cpcall`: `luaX_setinput(L, ls, z, source)` with the allocator armed.
struct SetInputJob {
    ls: *mut LexState,
    z: *mut Zio,
    source: *mut c_void,
    rec: *mut Rec,
}

unsafe extern "C-unwind" fn setinput_job(l: *mut lua_State) -> c_int {
    let j = &mut *(lua_touserdata(l, 1) as *mut SetInputJob);
    (*j.rec).on = true;
    luaX_setinput(l, j.ls, j.z, j.source);
    0
}

/// What `luaX_setinput` wrote before the token buffer's allocation failed, the request and the error's status.
#[derive(Debug, PartialEq, Eq)]
struct SetInputNoMem {
    linenumber: i32,
    lastline: i32,
    lookahead_token: i32,
    fs_null: bool,
    l_is_arg: bool,
    z_is_arg: bool,
    source_is_arg: bool,
    decpoint: u8,
    alloc_calls: Vec<AllocCall>,
    status: c_int,
}

#[test]
fn fn_0086bdb0_luax_setinput_allocator_refuses() {
    let v = load(include_str!("fn_vectors/0086bdb0_nomem.vec"), "0x0086bdb0");
    let n = compare(&v, &[], |c| {
        // inputs: ls, zio, source, L, mbuf, g, buf1; outputs: eax, ls, calls
        let ls = &c.outputs[1];
        let recorded = calls(&c.outputs[2], &[&[0, 0, 0, 0, 0, 0], &[0, 0]]);
        assert_eq!(recorded.len(), 2, "one allocator request, then the throw");
        assert_eq!((recorded[0].0, recorded[1].0), (0, 1));
        assert_eq!(recorded[1].1[0].0, word_at(&c.inputs[3], 0x14), "the error is raised on L");
        let old = word_at(&c.inputs[4], 0);
        let buffsize = word_at(&c.inputs[4], 8);
        let want = SetInputNoMem {
            linenumber: word_at(ls, 4) as i32,
            lastline: word_at(ls, 8) as i32,
            lookahead_token: word_at(ls, 0x14) as i32,
            fs_null: word_at(ls, 0x1c) == 0,
            l_is_arg: word_at(ls, 0x20) == word_at(&c.inputs[3], 0x14),
            z_is_arg: word_at(ls, 0x24) == word_at(&c.inputs[1], 0x14),
            source_is_arg: word_at(ls, 0x2c) == word_at(&c.inputs[2], 0),
            decpoint: ls[0x30],
            alloc_calls: vec![(old != 0, recorded[0].1[2].0 as u64, recorded[0].1[3].0 as u64)],
            status: recorded[1].1[1].0 as c_int,
        };
        assert!(buffsize <= 0x40, "the spec's old buffer is small");
        let mut rec = Rec { on: false, fail_size: Some(32), calls: Vec::new() };
        let st = State::with_rec(&mut rec);
        let mut z = Zio { n: 0, p: std::ptr::null(), reader: None, data: std::ptr::null_mut(), l: st.0 };
        let mut mb = Mbuffer { buffer: std::ptr::null_mut(), n: 0, buffsize: 0 };
        let source = 0x7777 as *mut c_void;
        // SAFETY: a zeroed `LexState` is all-null pointers and integers; the function throws before it reads the zio; the
        // old buffer is released through the allocator.
        let got = unsafe {
            let mut ls: LexState = std::mem::zeroed();
            ls.buff = &mut mb;
            ls.fs = 0x99 as *mut c_void;
            if buffsize != 0 {
                mb.buffer = rec_alloc((&mut rec as *mut Rec).cast(), std::ptr::null_mut(), 0, buffsize as usize).cast();
                mb.buffsize = buffsize as usize;
            }
            let mut job = SetInputJob { ls: &mut ls, z: &mut z, source, rec: &mut rec };
            let status = lua_cpcall(st.0, setinput_job, (&mut job as *mut SetInputJob).cast());
            rec.on = false;
            let out = SetInputNoMem {
                linenumber: ls.linenumber,
                lastline: ls.lastline,
                lookahead_token: ls.lookahead.token,
                fs_null: ls.fs.is_null(),
                // `lua_cpcall` runs the job on the same lua_State.
                l_is_arg: ls.l == st.0,
                z_is_arg: std::ptr::eq(ls.z, &z),
                source_is_arg: ls.source == source,
                decpoint: ls.decpoint as u8,
                alloc_calls: std::mem::take(&mut rec.calls),
                status,
            };
            if !mb.buffer.is_null() {
                rec_alloc((&mut rec as *mut Rec).cast(), mb.buffer.cast(), mb.buffsize, 0);
            }
            out
        };
        if want == got { Ok(()) } else { Err(format!("exe {want:?}, vendored {got:?}")) }
    });
    assert_eq!(n, v.cases.len());
}

// ---------------------------------------------------------------------------------------------------------------------
// llex.c: luaX_init 0x86BB10

extern "C-unwind" {
    fn luaX_init(l: *mut lua_State);
}

/// The header of a vendored `TString` (`vendor/lobject.h`, `TString`): the chars follow the 24-byte header. Only the bytes
/// the tests read are named: `marked` at +9, `reserved` at +10, `len` at +16.
const TSTRING_HEADER: usize = 24;
const TS_MARKED: usize = 9;
const TS_RESERVED: usize = 10;
const TS_LEN: usize = 16;
/// `FIXEDBIT` of `lgc.h` (`luaS_fix` sets `bit2mask(FIXEDBIT)`), the exe's `or byte ptr [eax+5],0x20`.
const FIXED: u8 = 0x20;

/// The header bytes of the interned string `s`: `(marked, reserved)`; `set` overwrites them first.
unsafe fn string_header(l: *mut lua_State, s: &str, set: Option<(u8, u8)>) -> (u8, u8) {
    lua_pushlstring(l, s.as_ptr().cast(), s.len());
    let chars = lua_tolstring(l, -1, std::ptr::null_mut()).cast::<u8>().cast_mut();
    let hdr = chars.sub(TSTRING_HEADER);
    assert_eq!(*(hdr.add(TS_LEN).cast::<usize>()), s.len(), "the header sits where the test reads it");
    if let Some((m, r)) = set {
        *hdr.add(TS_MARKED) = m;
        *hdr.add(TS_RESERVED) = r;
    }
    let out = (*hdr.add(TS_MARKED), *hdr.add(TS_RESERVED));
    lua_settop(l, -2);
    out
}

/// What one reserved word's string is after `luaX_init`: its text, its length, its `marked` byte, its `reserved` byte.
type Reserved = (String, u32, u8, u8);

/// A new string's `marked` byte, the spec's value in every exe entry.
const NEW_MARKED: u8 = 1;

#[test]
fn fn_0086bb10_luax_init() {
    let v = load(include_str!("fn_vectors/0086bb10.vec"), "0x0086bb10");
    let n = compare(&v, &[], |c| {
        let recorded = calls(&c.outputs[0], &[&[0, 9, 0]]);
        assert_eq!(recorded.len(), 21, "one luaS_newlstr per reserved word");
        let want: Vec<Reserved> = recorded
            .iter()
            .enumerate()
            .map(|(i, (_, a))| {
                assert_eq!(a[0].0, word_at(&c.inputs[0], 0), "the exe's L is the case's L");
                let ts = &c.outputs[1][16 * i..16 * i + 16];
                assert_eq!(ts[5], NEW_MARKED | FIXED, "the exe or's FIXEDBIT into marked");
                (text(&a[1].1), a[2].0, ts[5], ts[6])
            })
            .collect();
        let st = State::new();
        // SAFETY: a live state; the strings are looked up by text and left in the table.
        let got: Vec<Reserved> = unsafe {
            for (t, ..) in &want {
                string_header(st.0, t, Some((NEW_MARKED, 0)));
            }
            luaX_init(st.0);
            want.iter()
                .map(|(t, ..)| {
                    let (m, r) = string_header(st.0, t, None);
                    (t.clone(), t.len() as u32, m, r)
                })
                .collect()
        };
        if want == got { Ok(()) } else { Err(format!("exe {want:?}, vendored {got:?}")) }
    });
    assert_eq!(n, v.cases.len());
}
