//! The exe's statically linked Lua 5.1 (ltable.c, lobject.c, ltm.c, lstring.c, lgc.c) against the vendored C Lua of this crate.
//!
//! Each test reads the vectors file `mercs2_probe fn-vectors` wrote for one exe function (`tests/fn_vectors/<va>.yaml` ->
//! `<va>.vec`: the exe's machine code run in the emulator on the spec's cases), builds the same Lua-level state on a real
//! `lua_State` of the vendored C and calls the vendored function: the results are compared as Lua sees them (which value a lookup
//! finds, the border a length search returns, the metamethod found, the strings a formatter builds, the objects an allocator
//! call makes). The exe's blocks are 32-bit and the vendored objects are 64-bit allocations: their memory is never compared.
//!
//! The vendored C functions are declared in the `extern` blocks below (not in `sys.rs`).
//!
//! A row where the two differ is not hidden: the test of the function skips the case numbers listed in its `*_DIFFERS` table,
//! and a second test (`..._known_difference`) asserts that each listed case still differs.
//! Regenerate a file with `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> [--dump <dump>]
//! --out tests/fn_vectors/<va>.vec`.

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

    /// One recorded call: the stub's index and, per argument, its word and the bytes behind it.
    pub type Call = (u32, Vec<(u32, Vec<u8>)>);

    /// The calls a case's `calls` capture holds: per call the stub index, the words of its arguments and the bytes behind
    /// each pointer argument (`layouts[stub][arg]` bytes, 0 for a plain word). Layout (`ws-harness3/HANDOVER_HARNESS_3.md`
    /// section 1): `u32 count`, then per call `u32 stub index, u32 return address`, per argument `u32 word` and its bytes.
    pub fn calls(block: &[u8], layouts: &[&[usize]]) -> Vec<Call> {
        let mut at = 4;
        let n = word_at(block, 0) as usize;
        assert!(n <= 32, "no case records more than 32 calls, the capture says {n}");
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
}

use mercs2_formats::fn_vectors::Case;
use mercs2_luac::sys::*;
use std::collections::HashMap;
use std::os::raw::{c_char, c_int, c_void};
use support::{calls, compare, load, text, word_at};

/// The vendored `TValue` (`lobject.h:59-75`): the 8-byte `Value` union (a `float` number is its low four bytes) and the type tag.
#[repr(C)]
#[derive(Clone, Copy)]
struct Tv {
    v: u64,
    tt: c_int,
}

extern "C" {
    static luaO_nilobject_: Tv;
    fn luaH_getnum(t: *mut c_void, key: c_int) -> *const Tv;
    fn luaH_getstr(t: *mut c_void, key: *mut c_void) -> *const Tv;
    fn luaH_get(t: *mut c_void, key: *const Tv) -> *const Tv;
    fn luaH_getn(t: *mut c_void) -> c_int;
    fn luaO_rawequalObj(a: *const Tv, b: *const Tv) -> c_int;
    fn luaS_newlstr(l: *mut lua_State, s: *const c_char, len: usize) -> *mut c_void;
    fn luaT_gettmbyobj(l: *mut lua_State, o: *const Tv, ev: c_int) -> *const Tv;
}

extern "C-unwind" {
    fn lua_newthread(l: *mut lua_State) -> *mut lua_State;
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

/// `sizeof(Udata)` of the vendored build (`lobject.h:215-224`): the header before the user data.
const UDATA_HEADER: usize = 40;

/// The exe's `luaO_nilobject_`.
const EXE_NILOBJECT: u32 = 0xB9228C;

// ---------------------------------------------------------------------------------------------------------------------
// Building the Lua-level state of a case on the vendored C

/// One node of a spec's table: value word and tag, key word and tag.
struct NodeIn {
    vw: u32,
    vt: u32,
    kw: u32,
    kt: u32,
}

/// The table of a spec: the array slots (word, tag) and the nodes.
struct Content {
    sizearray: u32,
    nrec: u32,
    arr: Vec<(u32, u32)>,
    nodes: Vec<NodeIn>,
}

/// The table the blocks `tab`, `arr`, `nodes` of a case describe; `dummy` is a table whose node vector is the shared dummy node.
fn content(tab: &[u8], arr: &[u8], nodes: &[u8], dummy: bool) -> Content {
    let sizearray = word_at(tab, 0x1c);
    assert!(sizearray <= 128, "a case's array part has at most 128 slots, this one says {sizearray}");
    assert!(dummy || tab[7] <= 6, "a case's node vector has at most 64 nodes, this one says 2^{}", tab[7]);
    let nn = if dummy { 0 } else { 1usize << tab[7] };
    Content {
        sizearray,
        nrec: nn as u32,
        arr: (0..sizearray as usize).map(|i| (word_at(arr, 8 * i), word_at(arr, 8 * i + 4))).collect(),
        nodes: (0..nn)
            .map(|i| NodeIn {
                vw: word_at(nodes, 20 * i),
                vt: word_at(nodes, 20 * i + 4),
                kw: word_at(nodes, 20 * i + 8),
                kt: word_at(nodes, 20 * i + 12),
            })
            .collect(),
    }
}

/// The strings and objects of the case a key or value can name: a string word gives its bytes; an object (tag 5..8) is made
/// once per `(tag, word)` and kept on the stack at the recorded index, so that the same word is the same object.
struct World<'a> {
    strs: &'a dyn Fn(u32) -> Option<Vec<u8>>,
    objs: HashMap<(u32, u32), c_int>,
}

impl<'a> World<'a> {
    fn new(strs: &'a dyn Fn(u32) -> Option<Vec<u8>>) -> World<'a> {
        World { strs, objs: HashMap::new() }
    }
}

/// The vendored `TValue` of the value at stack index `idx`.
unsafe fn tv_at(l: *mut lua_State, idx: c_int) -> Tv {
    match lua_type(l, idx) {
        LUA_TNIL => Tv { v: 0, tt: 0 },
        LUA_TBOOLEAN => Tv { v: lua_toboolean(l, idx) as u64, tt: 1 },
        LUA_TLIGHTUSERDATA => Tv { v: lua_touserdata(l, idx) as usize as u64, tt: 2 },
        LUA_TNUMBER => Tv { v: lua_tonumber(l, idx).to_bits() as u64, tt: 3 },
        LUA_TSTRING => {
            let mut n = 0usize;
            let p = lua_tolstring(l, idx, &mut n);
            Tv { v: luaS_newlstr(l, p, n) as usize as u64, tt: 4 }
        }
        LUA_TUSERDATA => {
            let hdr = lua_touserdata(l, idx) as usize - UDATA_HEADER;
            assert_eq!(*((hdr + 32) as *const usize), lua_objlen(l, idx), "the Udata header is {UDATA_HEADER} bytes");
            Tv { v: hdr as u64, tt: 7 }
        }
        t => Tv { v: lua_topointer(l, idx) as usize as u64, tt: t },
    }
}

/// Push the Lua value `(tag, word)` of the exe on `l` (tags 0 nil, 1 boolean, 2 light userdata, 3 number, 4 string, 5 table,
/// 6 function, 7 userdata, 8 thread).
unsafe fn push_value(l: *mut lua_State, w: &mut World, tag: u32, word: u32) {
    unsafe extern "C-unwind" fn noop(_l: *mut lua_State) -> c_int {
        0
    }
    match tag {
        0 => lua_pushnil(l),
        1 => lua_pushboolean(l, (word != 0) as c_int),
        2 => lua_pushlightuserdata(l, word as usize as *mut c_void),
        3 => lua_pushnumber(l, f32::from_bits(word)),
        4 => {
            let b = (w.strs)(word).unwrap_or_else(|| panic!("no string for the word {word:#x}"));
            lua_pushlstring(l, b.as_ptr().cast(), b.len());
        }
        5..=8 => {
            if let Some(idx) = w.objs.get(&(tag, word)) {
                lua_pushvalue(l, *idx);
                return;
            }
            match tag {
                5 => lua_createtable(l, 0, 0),
                6 => lua_pushcclosure(l, noop, 0),
                7 => {
                    lua_newuserdata(l, 4);
                }
                _ => {
                    lua_newthread(l);
                }
            }
            // the object stays on the stack at this index; the value pushed for the caller is a copy of it
            let idx = lua_gettop(l);
            w.objs.insert((tag, word), idx);
            lua_pushvalue(l, idx);
        }
        t => panic!("tag {t}"),
    }
}

/// Build the table of `c` on `l` (left on the stack, its `Table*` returned): the array slots with a value, then each node's
/// key with its value; a node with a key and a nil value is a dead key (set, then cleared).
unsafe fn build_table(l: *mut lua_State, c: &Content, w: &mut World) -> *mut c_void {
    lua_createtable(l, c.sizearray as c_int, c.nrec as c_int);
    let t = lua_gettop(l);
    for (i, (word, tag)) in c.arr.iter().enumerate() {
        if *tag != 0 {
            push_value(l, w, *tag, *word);
            lua_rawseti(l, t, i as c_int + 1);
        }
    }
    for n in &c.nodes {
        if n.kt == 0 {
            continue;
        }
        if n.kt == 3 {
            // a hash node whose key is an integer of the array part is shadowed by the array slot
            let f = f32::from_bits(n.kw);
            if f.fract() == 0.0 && f >= 1.0 && f <= c.sizearray as f32 {
                continue;
            }
        }
        push_value(l, w, n.kt, n.kw);
        if n.vt == 0 {
            lua_pushboolean(l, 1);
        } else {
            push_value(l, w, n.vt, n.vw);
        }
        lua_rawset(l, t);
        if n.vt == 0 {
            push_value(l, w, n.kt, n.kw);
            lua_pushnil(l);
            lua_rawset(l, t);
        }
    }
    lua_topointer(l, t) as *mut c_void
}

/// What a lookup found, as Lua sees it: nothing (the shared nil object), or a value slot of tag `.0` holding `.1` (a number's
/// bits; 0 for nil).
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum Found {
    Absent,
    Slot(u32, u32),
}

/// The exe's `(tag, word)` of a value slot as a `Found`.
fn slot_of(word: u32, tag: u32) -> Found {
    match tag {
        0 => Found::Slot(0, 0),
        3 => Found::Slot(3, word),
        t => panic!("a spec's value has tag {t}"),
    }
}

/// The value slot the vendored lookup returned.
unsafe fn port_found(p: *const Tv) -> Found {
    if std::ptr::eq(p, &luaO_nilobject_) {
        return Found::Absent;
    }
    match (*p).tt {
        0 => Found::Slot(0, 0),
        3 => Found::Slot(3, (*p).v as u32),
        t => panic!("the vendored slot has tag {t}"),
    }
}

/// The value slot the exe's lookup returned (`eax`): a slot of the array part (`arr_base`) or of the node vector (`node_base`),
/// or the nil object.
fn exe_found(eax: u32, arr_base: u32, arr: &[u8], node_base: u32, nodes: &[u8]) -> Found {
    if eax == EXE_NILOBJECT {
        return Found::Absent;
    }
    if eax >= arr_base && ((eax - arr_base) as usize) < arr.len() {
        let off = (eax - arr_base) as usize;
        assert_eq!(off % 8, 0, "an array slot");
        return slot_of(word_at(arr, off), word_at(arr, off + 4));
    }
    if eax >= node_base && ((eax - node_base) as usize) < nodes.len() {
        let off = (eax - node_base) as usize;
        assert_eq!(off % 20, 0, "a node's value");
        return slot_of(word_at(nodes, off), word_at(nodes, off + 4));
    }
    panic!("the exe returned {eax:#x}, which is neither a slot of the case nor the nil object");
}

fn verdict<T: PartialEq + std::fmt::Debug>(what: &str, exe: T, port: T) -> Result<(), String> {
    if exe == port { Ok(()) } else { Err(format!("{what}: exe {exe:?}, vendored {port:?}")) }
}

/// A TString block of the specs: length at +0xC, characters from +0x10.
fn tstring(b: &[u8]) -> Vec<u8> {
    let len = word_at(b, 12) as usize;
    assert!(len <= 16, "the specs' strings have at most 16 characters, this block says {len}");
    let mut v: Vec<u8> = b[16..].iter().copied().take(len).collect();
    v.resize(len, 0);
    v
}

// ---------------------------------------------------------------------------------------------------------------------
// 0x8697E0 luaH_getnum (ltable.c, public)

/// `0x008697E0` `luaH_getnum`: the value the vendored `luaH_getnum` finds for an integer key, as the exe's pointer says it:
/// a slot (of the array part or a node, with its value or nil) or the nil object of an absent key.
#[test]
fn fn_008697e0_luah_getnum() {
    let v = load(include_str!("fn_vectors/008697e0.vec"), "0x008697e0");
    let n = compare(&v, &[], |c| {
        let (tab, arr, nodes) = (&c.inputs[1], &c.inputs[2], &c.inputs[3]);
        let key = c.input_u32(0) as i32;
        let want = exe_found(c.output_u32(0), word_at(tab, 0xc), arr, word_at(tab, 0x10), nodes);
        let none = |_: u32| None;
        let st = State::new();
        // SAFETY: a live state; the table lives on its stack while the lookup runs.
        let got = unsafe {
            let mut w = World::new(&none);
            let t = build_table(st.0, &content(tab, arr, nodes, false), &mut w);
            port_found(luaH_getnum(t, key))
        };
        verdict(&format!("key {key}"), want, got)
    });
    assert_eq!(n, v.cases.len());
}

// ---------------------------------------------------------------------------------------------------------------------
// 0x869860 luaH_getstr

/// `0x00869860` `luaH_getstr` (`ltable.c`, public) on the four-node table of the spec (strings "alpha", "delta", "beta", "gamma").
#[test]
fn fn_00869860_luah_getstr() {
    let v = load(include_str!("fn_vectors/00869860.vec"), "0x00869860");
    let n = compare(&v, &[], |c| {
        let (tab, ks, nodes) = (&c.inputs[0], &c.inputs[1], &c.inputs[2]);
        let (sa, sb, sc) = (&c.inputs[3], &c.inputs[4], &c.inputs[5]);
        let words = [word_at(nodes, 8), word_at(nodes, 0x1c), word_at(nodes, 0x30), word_at(nodes, 0x44)];
        let texts = [tstring(sa), tstring(ks), tstring(sb), tstring(sc)];
        let strs = |w: u32| words.iter().position(|x| *x == w).map(|i| texts[i].clone());
        let want = exe_found(c.output_u32(0), 0, &[], word_at(tab, 0x10), nodes);
        let st = State::new();
        // SAFETY: a live state; the table and the looked-up string stay on its stack.
        let got = unsafe {
            let mut w = World::new(&strs);
            let t = build_table(st.0, &content(tab, &[], nodes, false), &mut w);
            let ts = luaS_newlstr(st.0, texts[1].as_ptr().cast(), texts[1].len());
            port_found(luaH_getstr(t, ts))
        };
        verdict(&format!("hash {:#x}", word_at(ks, 8)), want, got)
    });
    assert_eq!(n, v.cases.len());
}

// ---------------------------------------------------------------------------------------------------------------------
// 0x8698A0 luaH_get

/// `0x008698A0` `luaH_get`: every key type against the eight-node table of the spec.
#[test]
fn fn_008698a0_luah_get() {
    let v = load(include_str!("fn_vectors/008698a0.vec"), "0x008698a0");
    let n = compare(&v, &[], |c| {
        let (key, tab, arr, nodes, ks) = (&c.inputs[0], &c.inputs[1], &c.inputs[2], &c.inputs[3], &c.inputs[4]);
        let kstext = tstring(ks);
        let ksword = word_at(nodes, 0x6c);
        let strs = |w: u32| (w == ksword).then(|| kstext.clone());
        let want = exe_found(c.output_u32(0), word_at(tab, 0xc), arr, word_at(tab, 0x10), nodes);
        let (kw, kt) = (word_at(key, 0), word_at(key, 4));
        let st = State::new();
        // SAFETY: a live state; the table and the key's object stay on its stack.
        let got = unsafe {
            let mut w = World::new(&strs);
            let t = build_table(st.0, &content(tab, arr, nodes, false), &mut w);
            let tv = if kt == 0 {
                Tv { v: 0, tt: 0 }
            } else {
                push_value(st.0, &mut w, kt, kw);
                tv_at(st.0, -1)
            };
            port_found(luaH_get(t, &tv))
        };
        verdict(&format!("key tag {kt} word {kw:#x}"), want, got)
    });
    assert_eq!(n, v.cases.len());
}

// ---------------------------------------------------------------------------------------------------------------------
// 0x869AA0 luaH_getn and 0x869A00 unbound_search

/// `0x00869AA0` `luaH_getn` and its tail call `0x00869A00` `unbound_search` (`ltable.c:544-590`; the second is `static`: it is
/// reached through the first). The border the vendored `luaH_getn` gives for the table of the case.
fn getn_check(c: &Case, dummy: bool, tab_i: usize, arr_i: usize, nodes_i: Option<usize>) -> Result<(), String> {
    let tab = &c.inputs[tab_i];
    let arr = &c.inputs[arr_i];
    let nodes: &[u8] = nodes_i.map(|i| c.inputs[i].as_slice()).unwrap_or(&[]);
    let none = |_: u32| None;
    let st = State::new();
    // SAFETY: a live state; the table stays on its stack.
    let got = unsafe {
        let mut w = World::new(&none);
        let content = content(tab, arr, nodes, dummy);
        let t = build_table(st.0, &content, &mut w);
        // the border depends on the layout: the table must be the case's, not one a rehash made
        let made = t as *const VTable;
        assert_eq!(((*made).sizearray as u32, vendored_nodes(st.0, made)), (content.sizearray, content.nrec), "case {}", c.index);
        luaH_getn(t)
    };
    verdict(&format!("sizearray {}", word_at(tab, 0x1c)), c.output_u32(0) as i32, got)
}

#[test]
fn fn_00869aa0_luah_getn_unbound_search() {
    let v = load(include_str!("fn_vectors/00869aa0.vec"), "0x00869aa0");
    let n = compare(&v, &[], |c| getn_check(c, false, 0, 1, Some(2)));
    assert_eq!(n, v.cases.len());
}

#[test]
fn fn_00869aa0_luah_getn_dummy_node_vector() {
    let v = load(include_str!("fn_vectors/00869aa0_dummy.vec"), "0x00869aa0");
    for c in &v.cases {
        assert_eq!(word_at(&c.inputs[0], 0x10), 0xB92294, "the dummy node vector");
    }
    let n = compare(&v, &[], |c| getn_check(c, true, 0, 1, None));
    assert_eq!(n, v.cases.len());
}

#[test]
fn fn_00869aa0_luah_getn_overflow_guard() {
    let v = load(include_str!("fn_vectors/00869aa0_big.vec"), "0x00869aa0");
    let n = compare(&v, &[], |c| getn_check(c, false, 0, 1, Some(2)));
    assert_eq!(n, v.cases.len());
}

// ---------------------------------------------------------------------------------------------------------------------
// 0x869AF0 luaO_rawequalObj

/// `0x00869AF0` `luaO_rawequalObj` (`lobject.c:55`): the two values of the case as `TValue`s of the vendored build (a pointer or
/// a word-sized value in the low bytes, as the exe's word).
#[test]
fn fn_00869af0_luao_rawequalobj() {
    let v = load(include_str!("fn_vectors/00869af0.vec"), "0x00869af0");
    let n = compare(&v, &[], |c| {
        let tv = |b: &[u8]| Tv { v: word_at(b, 0) as u64, tt: word_at(b, 4) as c_int };
        let (a, b) = (tv(&c.inputs[0]), tv(&c.inputs[1]));
        // SAFETY: both are well-formed TValues; the collectable ones are compared by pointer and never followed.
        let got = unsafe { luaO_rawequalObj(&a, &b) };
        verdict("equal", c.output_u32(0), got as u32)
    });
    assert_eq!(n, v.cases.len());
}

// ---------------------------------------------------------------------------------------------------------------------
// 0x86A090 luaT_gettmbyobj

/// `0x0086A090` `luaT_gettmbyobj` (`ltm.c:56`): the metamethod slot the vendored function finds for a table, a userdata, a value
/// with a per-type metatable (numbers, strings) and a value with none.
#[test]
fn fn_0086a090_luat_gettmbyobj() {
    let v = load(include_str!("fn_vectors/0086a090.vec"), "0x0086a090");
    let n = compare(&v, &[], |c| {
        let (o, ev, g, mt, nodes) = (&c.inputs[1], c.input_u32(2), &c.inputs[3], &c.inputs[5], &c.inputs[6]);
        let sb = [&c.inputs[7], &c.inputs[8], &c.inputs[9], &c.inputs[10]];
        let texts: Vec<Vec<u8>> = sb.iter().map(|b| tstring(b)).collect();
        let words: Vec<u32> = (0..4).map(|i| word_at(g, 0xa0 + 4 * i)).collect();
        let strs = |w: u32| words.iter().position(|x| *x == w).map(|i| texts[i].clone());
        let want = exe_found(c.output_u32(0), 0, &[], word_at(mt, 0x10), nodes);
        let tag = word_at(o, 4);
        // the metatable word of the table or userdata
        let has_mt = word_at(&c.inputs[4], 8) != 0;
        let st = State::new();
        // SAFETY: a live state inside the calls; every object stays on its stack.
        let got = unsafe {
            let l = st.0;
            let mut w = World::new(&strs);
            build_table(l, &content(mt, &[], nodes, false), &mut w);
            let mt_idx = lua_gettop(l);
            let obj_idx;
            match tag {
                5 => {
                    lua_createtable(l, 0, 0);
                    obj_idx = lua_gettop(l);
                    if has_mt {
                        lua_pushvalue(l, mt_idx);
                        lua_setmetatable(l, obj_idx);
                    }
                }
                7 => {
                    lua_newuserdata(l, 4);
                    obj_idx = lua_gettop(l);
                    if has_mt {
                        lua_pushvalue(l, mt_idx);
                        lua_setmetatable(l, obj_idx);
                    }
                }
                3 | 4 => {
                    push_value(l, &mut w, tag, if tag == 3 { 0x3f800000 } else { words[0] });
                    obj_idx = lua_gettop(l);
                    lua_pushvalue(l, mt_idx);
                    lua_setmetatable(l, obj_idx);
                }
                t => {
                    push_value(l, &mut w, t, 0x1000);
                    obj_idx = lua_gettop(l);
                }
            }
            let tv = tv_at(l, obj_idx);
            port_found(luaT_gettmbyobj(l, &tv, ev as c_int))
        };
        verdict(&format!("tag {tag} event {ev}"), want, got)
    });
    assert_eq!(n, v.cases.len());
}

// ---------------------------------------------------------------------------------------------------------------------
// 0x86A040 luaT_init

/// `0x0086A040` `luaT_init` (`ltm.c:33`): the exe names, in order, the strings `luaS_newlstr` is asked for (recorded stub), puts the
/// answer of each in `G->tmname[i]` and sets the fixed bit of each string. The vendored state's `tmname[i]` must be the string
/// with that name, which Lua sees as the key `luaT_gettmbyobj` looks up in a metatable for event `i`, and the vendored string of
/// each name must have the `marked` byte the exe leaves.
#[test]
fn fn_0086a040_luat_init() {
    let v = load(include_str!("fn_vectors/0086a040.vec"), "0x0086a040");
    assert_eq!(v.cases.len(), 1);
    for c in &v.cases {
        let rec = calls(&c.outputs[0], &[&[0, 12, 0]]);
        assert_eq!(rec.len(), 17, "one luaS_newlstr per tag-method name");
        assert!(rec.iter().all(|r| r.1[0].0 == rec[0].1[0].0), "every call passes the same L");
        let ts = word_at(&c.inputs[1], 0);
        let g = &c.outputs[1];
        let mut names = Vec::new();
        for (i, (stub, args)) in rec.iter().enumerate() {
            assert_eq!(*stub, 0);
            let len = args[2].0 as usize;
            let name = text(&args[1].1);
            assert_eq!(name.len(), len, "the length the exe passes is the name's");
            assert_eq!(word_at(g, 0xa0 + 4 * i), ts + 0x10 * i as u32, "G->tmname[{i}] holds the string the call answered");
            names.push(name);
        }
        // the 17 strings are white (0x01) on entry; nothing but the fixed bit is added, to their `marked` bytes only
        let mut marked = c.inputs[2].clone();
        for i in 0..17 {
            marked[0x10 * i + 5] |= 0x20;
        }
        assert_eq!(c.outputs[2], marked, "the fixed bit is set on each string's marked byte");
        let st = State::new();
        // SAFETY: a live state; the metatable and the object stay on its stack.
        unsafe {
            let l = st.0;
            let strs = |w: u32| names.get(w as usize).map(|n| n.as_bytes().to_vec());
            let mut w = World::new(&strs);
            lua_createtable(l, 0, 32);
            let mt = lua_gettop(l);
            for i in 0..17u32 {
                push_value(l, &mut w, 4, i);
                lua_pushnumber(l, i as f32);
                lua_rawset(l, mt);
            }
            lua_createtable(l, 0, 0);
            let obj = lua_gettop(l);
            lua_pushvalue(l, mt);
            lua_setmetatable(l, obj);
            let tv = tv_at(l, obj);
            for (i, name) in names.iter().enumerate() {
                let got = port_found(luaT_gettmbyobj(l, &tv, i as c_int));
                assert_eq!(got, Found::Slot(3, (i as f32).to_bits()), "event {i} is looked up under the name {name}");
                let string = luaS_newlstr(l, name.as_ptr().cast(), name.len()).cast::<u8>();
                assert_eq!(*string.add(MARKED), c.outputs[2][0x10 * i + 5], "the marked byte of {name}");
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// The allocator of a vendored state, recorded

/// One allocator call: `(osize, nsize, block in, block out)`.
type Alloc = (usize, usize, usize, usize);

thread_local! {
    static ALLOC_LOG: std::cell::RefCell<Option<Vec<Alloc>>> = const { std::cell::RefCell::new(None) };
}

extern "C" {
    fn realloc(p: *mut c_void, n: usize) -> *mut c_void;
    fn free(p: *mut c_void);
}

/// A `lua_Alloc` that behaves as `realloc`/`free` and, while `ALLOC_LOG` holds a vector, records each call.
unsafe extern "C-unwind" fn logging_alloc(_ud: *mut c_void, ptr: *mut c_void, osize: usize, nsize: usize) -> *mut c_void {
    let block = ptr as usize;
    let out = if nsize == 0 {
        free(ptr);
        std::ptr::null_mut()
    } else {
        realloc(ptr, nsize)
    };
    ALLOC_LOG.with(|l| {
        if let Some(v) = l.borrow_mut().as_mut() {
            v.push((osize, nsize, block, out as usize));
        }
    });
    out
}

/// A vendored state whose allocator is `logging_alloc`.
struct LoggedState(*mut lua_State);

impl LoggedState {
    fn new() -> LoggedState {
        // SAFETY: a fresh state with the recording allocator.
        LoggedState(unsafe { lua_newstate(logging_alloc, std::ptr::null_mut()) })
    }
}

impl Drop for LoggedState {
    fn drop(&mut self) {
        // SAFETY: the state is ours and nothing refers to it any more.
        unsafe { lua_close(self.0) }
    }
}

/// Run `f` with the allocator log on and return what it recorded.
fn record<R>(f: impl FnOnce() -> R) -> (R, Vec<Alloc>) {
    ALLOC_LOG.with(|l| *l.borrow_mut() = Some(Vec::new()));
    let r = f();
    let log = ALLOC_LOG.with(|l| l.borrow_mut().take()).unwrap_or_default();
    (r, log)
}

/// The sizes of the vendored table pieces, measured from the allocator: `(sizeof Node, sizeof TValue, sizeof Table)`.
fn vendored_sizes() -> (usize, usize, usize) {
    let st = LoggedState::new();
    // SAFETY: a live state; the tables are only created.
    unsafe {
        let (_, a) = record(|| lua_createtable(st.0, 0, 0));
        let table = a[0].1;
        let (_, b) = record(|| lua_createtable(st.0, 5, 0));
        let tv = b.iter().filter(|x| x.1 > 0).nth(1).expect("an array allocation after the table").1 / 5;
        let (_, c) = record(|| lua_createtable(st.0, 0, 8));
        let node = c.iter().filter(|x| x.1 > 0).nth(1).expect("a node allocation after the table").1 / 8;
        (node, tv, table)
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// 0x869670 luaH_free

/// Which of a table's blocks a free names.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum Block {
    Nodes,
    Array,
    Table,
}

/// What the vendored `luaH_free` releases for a table of `narr` array slots and `1 << lsize` nodes (or the dummy node vector):
/// per call that frees (`nsize == 0`), in order, which of the table's blocks it names and its `osize / element size`. The
/// table is dropped and a full collection frees it through `luaH_free` (`lgc.c freeobj`).
fn vendored_frees(narr: u32, lsize: u32, dummy: bool) -> Vec<(Block, usize)> {
    let (node, tv, table) = vendored_sizes();
    let st = LoggedState::new();
    // SAFETY: a live state; the table is read while referenced, then dropped and collected.
    let (blocks, log) = unsafe {
        let l = st.0;
        lua_gc(l, LUA_GCCOLLECT, 0);
        lua_createtable(l, narr as c_int, if dummy { 0 } else { 1 << lsize });
        let t = lua_topointer(l, -1) as *const VTable;
        let blocks = [(Block::Nodes, (*t).node as usize, node), (Block::Array, (*t).array as usize, tv), (Block::Table, t as usize, table)];
        lua_settop(l, 0);
        (blocks, record(|| lua_gc(l, LUA_GCCOLLECT, 0)).1)
    };
    log.iter()
        .filter(|x| x.1 == 0)
        .map(|x| {
            // a NULL array (no slots) is still passed to the allocator
            let (what, _, unit) = *blocks.iter().find(|b| b.1 == x.2).unwrap_or_else(|| panic!("a free of another block: {x:?}"));
            assert_eq!(x.0 % unit, 0, "whole elements of {what:?}");
            (what, x.0 / unit)
        })
        .collect()
}

fn free_check(c: &Case, dummy: bool) -> Result<(), String> {
    let rec = calls(&c.outputs[0], &[&[0, 0, 0, 0, 0, 0]]);
    let tab = &c.inputs[1];
    let (lsize, sizearray) = (tab[7] as u32, word_at(tab, 0x1c));
    assert!(lsize <= 6 && sizearray <= 128, "case {}: 2^{lsize} nodes and {sizearray} slots are past the spec's sizes", c.index);
    // the table is the first buffer of the case (ESI; `L` is a plain word), at POOL_BASE + 0x100
    let (table_at, array_at, nodes_at) = (0x0E00_0100, word_at(tab, 0xc), word_at(tab, 0x10));
    let mut want = Vec::new();
    for (i, (_, a)) in rec.iter().enumerate() {
        let (block, osize, nsize) = (a[1].0, a[2].0 as usize, a[3].0);
        assert_eq!(nsize, 0, "call {i} frees");
        assert_eq!(a[0].0, 0x1234, "call {i} passes the case's L");
        // the exe's element sizes: a node 20 bytes, a TValue 8, a table 32
        let (what, unit) = match block {
            b if b == table_at => (Block::Table, 0x20),
            b if b == array_at => (Block::Array, 8),
            b if b == nodes_at => (Block::Nodes, 20),
            b => return Err(format!("call {i} frees {b:#x}, no block of the case")),
        };
        assert_eq!(osize % unit, 0, "call {i}: whole elements");
        want.push((what, osize / unit));
    }
    let n_calls = if dummy { 2 } else { 3 };
    if rec.len() != n_calls {
        return Err(format!("the exe made {} calls, expected {n_calls}", rec.len()));
    }
    verdict(&format!("lsize {lsize} sizearray {sizearray}"), want, vendored_frees(sizearray, lsize, dummy))
}

#[test]
fn fn_00869670_luah_free() {
    let v = load(include_str!("fn_vectors/00869670.vec"), "0x00869670");
    let n = compare(&v, &[], |c| free_check(c, false));
    assert_eq!(n, v.cases.len());
}

#[test]
fn fn_00869670_luah_free_dummy_node_vector() {
    let v = load(include_str!("fn_vectors/00869670_dummy.vec"), "0x00869670");
    for c in &v.cases {
        assert_eq!(word_at(&c.inputs[1], 0x10), 0xB92294, "the dummy node vector");
    }
    let n = compare(&v, &[], |c| free_check(c, true));
    assert_eq!(n, v.cases.len());
}

// ---------------------------------------------------------------------------------------------------------------------
// The vendored table's own layout (`lobject.h:322-352`), to read and to set up the state a case starts from

/// `Node`: the value, the key and the next node of its chain.
#[repr(C)]
struct VNode {
    val: Tv,
    key: Tv,
    next: *mut VNode,
}

/// `Table`.
#[repr(C)]
struct VTable {
    next: *mut c_void,
    tt: u8,
    marked: u8,
    flags: u8,
    lsizenode: u8,
    id: u32,
    metatable: *mut c_void,
    array: *mut Tv,
    node: *mut VNode,
    lastfree: *mut VNode,
    gclist: *mut c_void,
    sizearray: c_int,
}

/// The hash of a `TString` (`lobject.h:199-207`), after `next`, `tt`, `marked` and `reserved`.
const TSTRING_HASH: usize = 12;
/// `marked` of a collectable object, after `next` and `tt`; bit 2 is black (`lgc.h:56`).
const MARKED: usize = 9;
const BLACK: u8 = 4;

extern "C" {
    fn luaH_new(l: *mut lua_State, narray: c_int, nhash: c_int) -> *mut VTable;
    fn luaH_set(l: *mut lua_State, t: *mut VTable, key: *const Tv) -> *mut Tv;
    fn luaH_setnum(l: *mut lua_State, t: *mut VTable, key: c_int) -> *mut Tv;
    fn luaO_chunkid(out: *mut c_char, source: *const c_char, bufflen: usize);
}

extern "C-unwind" {
    fn luaO_pushfstring(l: *mut lua_State, fmt: *const c_char, ...) -> *const c_char;
}

/// The node vector every empty hash part of the vendored build shares (`ltable.c` `dummynode`).
unsafe fn vendored_dummy(l: *mut lua_State) -> *mut VNode {
    lua_createtable(l, 0, 0);
    let d = (*(lua_topointer(l, -1) as *const VTable)).node;
    lua_settop(l, -2);
    d
}

/// The number of nodes of a vendored table (0 for the shared dummy node).
unsafe fn vendored_nodes(l: *mut lua_State, t: *const VTable) -> u32 {
    if (*t).node == vendored_dummy(l) {
        0
    } else {
        1 << (*t).lsizenode
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// 0x869600 luaH_new (the list's row 0x869610 is its code from the table's allocation on)

/// `0x00869600` `luaH_new` (`ltable.c:366`): the allocator calls it makes (in element counts: table, array, nodes) and the
/// table it leaves, against the vendored `luaH_new`.
fn new_check(c: &Case) -> Result<(), String> {
    let (narray, nhash) = (c.input_u32(1), c.input_u32(2));
    assert!(narray <= 64 && nhash <= 64, "case {}: sizes {narray}, {nhash} are past the spec's", c.index);
    let (tb, ab, nb) = (&c.outputs[2], &c.outputs[3], &c.outputs[4]);
    let exe_dummy = word_at(tb, 0x10) == 0xB92294;
    let exe_size = if exe_dummy { 0 } else { 1usize << tb[7] };
    assert!(exe_size <= 128, "case {}: {exe_size} nodes are past the spec's sizes", c.index);
    let rec = calls(&c.outputs[5], &[&[0; 6]]);
    let units: &[usize] = if nhash == 0 { &[0x20, 8] } else { &[0x20, 8, 20] };
    let exe_calls: Vec<(usize, usize)> = rec
        .iter()
        .zip(units)
        .map(|((_, a), u)| {
            let (osize, nsize) = (a[2].0 as usize, a[3].0 as usize);
            assert_eq!(nsize % u, 0, "case {}: whole elements", c.index);
            (osize, nsize / u)
        })
        .collect();
    if rec.len() != units.len() {
        return Err(format!("the exe made {} allocator calls", rec.len()));
    }
    let (node, tv, table) = vendored_sizes();
    let st = LoggedState::new();
    // SAFETY: a live state; the new table is read before anything else runs, and freed with the state.
    unsafe {
        let l = st.0;
        // the shared dummy node (read first: `vendored_dummy` makes a table of its own)
        let dummy = vendored_dummy(l) as usize;
        // the newest collectable object before the call: the head of `rootgc`
        lua_createtable(l, 0, 0);
        let before = lua_topointer(l, -1) as *const VTable;
        let (made, log) = record(|| luaH_new(l, narray as c_int, nhash as c_int));
        let port_calls: Vec<(usize, usize)> = log.iter().zip([table, tv, node]).map(|(x, u)| (x.0, x.1 / u)).collect();
        verdict("allocator calls (table, array, nodes)", exe_calls, port_calls)?;
        let t = &*made;
        // the exe's blocks are the stub's answers: the table first, then the array (NULL for no slots), then the nodes
        let (table_at, array_at, nodes_at) = (0x0E00_03C0, if narray == 0 { 0 } else { 0x0E00_0500 }, 0x0E00_0700);
        verdict("the returned table is the first block", c.output_u32(0), table_at)?;
        verdict("the answer is that block", made as usize, log[0].3)?;
        verdict("rootgc is the table", word_at(&c.outputs[1], 0x1c), table_at)?;
        verdict("next is the old rootgc", (word_at(tb, 0), t.next as usize), (word_at(&c.inputs[3], 0x1c), before as usize))?;
        verdict("array is the second block", (word_at(tb, 0xc), t.array as usize), (array_at, log[1].3))?;
        let port_nodes = if nhash == 0 { dummy } else { log[2].3 };
        verdict("node vector", (word_at(tb, 0x10), t.node as usize), (if nhash == 0 { 0xB92294 } else { nodes_at }, port_nodes))?;
        lua_createtable(l, 0, 0);
        verdict("the next object links to the table", (*(lua_topointer(l, -1) as *const VTable)).next, made.cast::<c_void>())?;
        verdict("type", tb[4], t.tt)?;
        verdict("marked", tb[5], t.marked)?;
        verdict("lsizenode", tb[7], t.lsizenode)?;
        verdict("flags", tb[6], t.flags)?;
        verdict("metatable", word_at(tb, 8) == 0, t.metatable.is_null())?;
        verdict("sizearray", word_at(tb, 0x1c), t.sizearray as u32)?;
        verdict("dummy node vector", exe_dummy, t.node == vendored_dummy(l))?;
        let size = vendored_nodes(l, t) as usize;
        verdict("nodes", exe_size, size)?;
        let exe_free = if exe_dummy {
            (word_at(tb, 0x14) - 0xB92294) as usize / 20
        } else {
            // the node block is the third the stub hands out
            (word_at(tb, 0x14) - word_at(tb, 0x10)) as usize / 20
        };
        verdict("lastfree", exe_free, t.lastfree.offset_from(t.node) as usize)?;
        for i in 0..t.sizearray as usize {
            verdict(&format!("array slot {i} tag"), word_at(ab, 8 * i + 4), (*t.array.add(i)).tt as u32)?;
        }
        for i in 0..size {
            let n = &*t.node.add(i);
            let exe = (word_at(nb, 20 * i + 4), word_at(nb, 20 * i + 12), word_at(nb, 20 * i + 16));
            verdict(&format!("node {i} (value tag, key tag, next)"), exe, (n.val.tt as u32, n.key.tt as u32, n.next as u32))?;
        }
    }
    Ok(())
}

#[test]
fn fn_00869600_luah_new() {
    let v = load(include_str!("fn_vectors/00869600.vec"), "0x00869600");
    let n = compare(&v, &[], new_check);
    assert_eq!(n, v.cases.len());
}

#[test]
fn fn_00869600_zero_luah_new_empty_array_part() {
    let v = load(include_str!("fn_vectors/00869600_zero.vec"), "0x00869600");
    let n = compare(&v, &[], new_check);
    assert_eq!(n, v.cases.len());
}

// ---------------------------------------------------------------------------------------------------------------------
// 0x869EE0 luaO_chunkid

/// `0x00869EE0` `luaO_chunkid` (`lobject.c:182`): the whole 128-byte output block, 0xCD where neither writes.
#[test]
fn fn_00869ee0_luao_chunkid() {
    let v = load(include_str!("fn_vectors/00869ee0.vec"), "0x00869ee0");
    let n = compare(&v, &[], |c| {
        let bufflen = c.input_u32(0) as usize;
        let source = &c.inputs[2];
        assert!((1..=128).contains(&bufflen), "case {}: bufflen {bufflen} is past the output block", c.index);
        assert_eq!(source.last(), Some(&0), "the source is terminated");
        let mut out = [0xCDu8; 128];
        // SAFETY: `source` is NUL-terminated and `out` holds the `bufflen` bytes the function may write.
        unsafe { luaO_chunkid(out.as_mut_ptr().cast(), source.as_ptr().cast(), bufflen) };
        verdict(&format!("bufflen {bufflen} source {:?}", text(source)), c.outputs[0].clone(), out.to_vec())
    });
    assert_eq!(n, v.cases.len());
}

// ---------------------------------------------------------------------------------------------------------------------
// 0x869EC0 luaO_pushfstring -> 0x869C50 luaO_pushvfstring -> 0x869BE0 pushstr

/// The text the specs poke at `address` (0 is a NULL pointer).
fn poked(address: u32) -> &'static str {
    match address {
        0x00BE9E40 => "",
        0x00BE9E50 => "abc",
        0x00BE9E60 => "%s",
        0x00BE9E70 => "a%sb%d",
        0x00BE9E80 => "%c!",
        0x00BE9E90 => "%d%%",
        0x00BE9EA0 => "x%qy",
        0x00BE9EB0 => "%p",
        0x00BE9EC0 => "%d:%s",
        0x00BE9ED0 => "hello",
        a => panic!("no string is poked at {a:#x}"),
    }
}

/// `%p` of the game's C runtime is eight upper-case hex digits; the host's prints `0x` and lower case (cases 14, 15).
const PUSHFSTRING_DIFFERS: [u32; 2] = [14, 15];

/// Run one case's format on the vendored `luaO_pushfstring`: the string it returns and leaves on the stack.
unsafe fn vendored_fstring(l: *mut lua_State, fmt: &str, a1: u32, a2: u32) -> Vec<u8> {
    let f = std::ffi::CString::new(fmt).expect("no NUL in a format");
    let f = f.as_ptr();
    let held = |a: u32| (a != 0).then(|| std::ffi::CString::new(poked(a)).expect("no NUL"));
    let ptr = |s: &Option<std::ffi::CString>| s.as_ref().map_or(std::ptr::null(), |s| s.as_ptr());
    let (i1, i2) = (a1 as c_int, a2 as c_int);
    let p = match fmt {
        "" | "abc" | "x%qy" => luaO_pushfstring(l, f),
        "%s" => {
            let s = held(a1);
            luaO_pushfstring(l, f, ptr(&s))
        }
        "a%sb%d" => {
            let s = held(a1);
            luaO_pushfstring(l, f, ptr(&s), i2)
        }
        "%c!" | "%d%%" => luaO_pushfstring(l, f, i1),
        "%p" => luaO_pushfstring(l, f, a1 as usize as *const c_void),
        "%d:%s" => {
            let s = held(a2);
            luaO_pushfstring(l, f, i1, ptr(&s))
        }
        other => panic!("no call for the format {other}"),
    };
    let mut n = 0usize;
    let top = lua_tolstring(l, -1, &mut n);
    assert_eq!(top, p, "the returned pointer is the chars of the string on top");
    std::slice::from_raw_parts(top.cast::<u8>(), n).to_vec()
}

/// The exe leaves its pieces on the stack and asks `luaV_concat` (stubbed) to join them: the pieces in slot order, a number
/// formatted as the vendored VM formats it, must be the string the vendored function returns. Returns the sizes the exe
/// asked the stack to grow to.
fn fstring_check(c: &Case) -> Result<Vec<u32>, String> {
    let l_in = &c.inputs[0];
    let (fmt, a1, a2) = (poked(c.input_u32(1)), c.input_u32(2), c.input_u32(3));
    let (ret, stk, l_out) = (c.output_u32(0), &c.outputs[2], &c.outputs[3]);
    let rec = calls(&c.outputs[1], &[&[0, 16, 0], &[0, 0, 0], &[0]]);
    let strings: Vec<Vec<u8>> = rec
        .iter()
        .filter(|r| r.0 == 0)
        .map(|(_, a)| {
            let len = a[2].0 as usize;
            assert!(len <= 16, "case {}: a piece of {len} bytes is past the recorded 16", c.index);
            a[1].1[..len].to_vec()
        })
        .collect();
    let concat: Vec<(u32, u32)> = rec.iter().filter(|r| r.0 == 1).map(|(_, a)| (a[1].0, a[2].0)).collect();
    let grows: Vec<u32> = rec.iter().filter(|r| r.0 == 2).map(|(_, a)| a[0].0).collect();
    let slots = (word_at(l_out, 8) - word_at(l_in, 0xc)) / 8;
    let [(total, last)] = concat[..] else { return Err(format!("{} concat calls", concat.len())) };
    assert!(total <= 8, "case {}: {total} pieces are past the spec's", c.index);
    verdict("concat (total, last)", (total, last), (total, total - 1))?;
    let st = State::new();
    // SAFETY: a live state; the strings stay on its stack.
    unsafe {
        let l = st.0;
        let mut joined = Vec::new();
        let mut next_string = 0;
        for i in 0..total as usize {
            let (word, tag) = (word_at(stk, 8 * i), word_at(stk, 8 * i + 4));
            match tag {
                4 => {
                    verdict("a piece is the stub's next string", word, 0x1000 + 0x20 * next_string as u32)?;
                    joined.extend_from_slice(&strings[next_string]);
                    next_string += 1;
                }
                3 => {
                    lua_pushnumber(l, f32::from_bits(word));
                    let mut n = 0usize;
                    let p = lua_tolstring(l, -1, &mut n);
                    joined.extend_from_slice(std::slice::from_raw_parts(p.cast::<u8>(), n));
                    lua_settop(l, -2);
                }
                t => return Err(format!("piece {i} has tag {t}")),
            }
        }
        verdict("every string made is a piece", next_string, strings.len())?;
        let before = lua_gettop(l);
        let got = vendored_fstring(l, fmt, a1, a2);
        verdict("values left on the stack", slots, (lua_gettop(l) - before) as u32)?;
        verdict("the returned chars are those of the first slot", ret, word_at(stk, 0) + 0x10)?;
        verdict(&format!("format {fmt:?}"), joined, got)?;
    }
    Ok(grows)
}

#[test]
fn fn_00869ec0_luao_pushfstring_pushvfstring_pushstr() {
    let v = load(include_str!("fn_vectors/00869ec0.vec"), "0x00869ec0");
    let n = compare(&v, &PUSHFSTRING_DIFFERS, |c| {
        verdict("stack growth", fstring_check(c)?, Vec::new())
    });
    assert_eq!(n, v.cases.len() - PUSHFSTRING_DIFFERS.len());
}

#[test]
fn fn_00869ec0_pointer_format_known_difference() {
    let v = load(include_str!("fn_vectors/00869ec0.vec"), "0x00869ec0");
    for (index, exe) in [(14, "1234ABCD"), (15, "00000000")] {
        let c = &v.cases[index];
        assert_eq!(c.index, index as u32);
        let rec = calls(&c.outputs[1], &[&[0, 16, 0], &[0, 0, 0], &[0]]);
        let pieces: Vec<String> = rec
            .iter()
            .filter(|r| r.0 == 0)
            .map(|(_, a)| {
                let len = a[2].0 as usize;
                assert!(len <= 16, "case {index}: a piece of {len} bytes is past the recorded 16");
                text(&a[1].1[..len])
            })
            .collect();
        assert_eq!(pieces, ["", "", exe, ""], "case {index}: the exe's pieces");
        let st = State::new();
        // SAFETY: a live state.
        let got = unsafe { vendored_fstring(st.0, "%p", c.input_u32(2), 0) };
        assert_ne!(got, exe.as_bytes(), "case {index} is listed as a known difference but agrees");
    }
}

/// The stack check of the same pushes with `stack_last - top == 8`, the boundary: the exe asks for `2 * stacksize` slots
/// (`stacksize + 1` below 1) at every push, the rule of `luaD_growstack` for one slot (`ldo.c`), and the pieces still are
/// the vendored string. At the case of a fresh state's stack size (45) the vendored function is run at the same boundary and
/// its allocator is asked for the stack of as many slots.
#[test]
fn fn_00869ec0_grow_luao_pushvfstring_stack_check() {
    let v = load(include_str!("fn_vectors/00869ec0_grow.vec"), "0x00869ec0");
    let n = compare(&v, &[], |c| {
        let size = word_at(&c.inputs[0], 0x2c);
        assert!(size <= 45, "case {}: stacksize {size} is past the spec's", c.index);
        let grows = fstring_check(c)?;
        let pushes = if poked(c.input_u32(1)) == "abc" { 2 } else { 6 };
        verdict("sizes asked", grows, vec![if size < 1 { size + 1 } else { 2 * size }; pushes])
    });
    assert_eq!(n, v.cases.len());

    // a fresh state's stack: 45 `TValue`s, `stack_last` at slot 39; with 37 values pushed one slot is free
    let fresh = v.cases.iter().find(|c| word_at(&c.inputs[0], 0x2c) == 45).expect("a case with the fresh stack size");
    let asked = fstring_check(fresh).expect("the case agrees")[0] as usize;
    let st = LoggedState::new();
    // SAFETY: a live state; the pushes stay inside the stack.
    let log = unsafe {
        for _ in 0..37 {
            lua_pushnil(st.0);
        }
        record(|| vendored_fstring(st.0, poked(fresh.input_u32(1)), 0, 0)).1
    };
    let tvalue = std::mem::size_of::<Tv>();
    let stacks: Vec<usize> = log.iter().filter(|x| x.0 == 45 * tvalue).map(|x| x.1).collect();
    // `luaD_reallocstack` allocates the slots asked for, one more and EXTRA_STACK (5)
    assert_eq!(stacks, [(asked + 1 + 5) * tvalue], "the vendored function grows the stack to the size the exe asks");
}

// ---------------------------------------------------------------------------------------------------------------------
// 0x8694B0 rehash

/// `0x008694B0` `rehash` (`ltable.c:341`, static): the array and hash sizes the exe passes to `resize`, against the sizes
/// of the vendored table after the insertion of the same key into a table of the same content.
#[test]
fn fn_008694b0_rehash() {
    let v = load(include_str!("fn_vectors/008694b0.vec"), "0x008694b0");
    let n = compare(&v, &[], |c| {
        let (tab, ek, arr, nodes) = (&c.inputs[0], &c.inputs[2], &c.inputs[3], &c.inputs[4]);
        let rec = calls(&c.outputs[0], &[&[0; 4]]);
        let [(_, ref a)] = rec[..] else { return Err(format!("{} resize calls", rec.len())) };
        // the case's table (EAX, its first buffer) and L
        verdict("resize is given the table and L", (a[0].0, a[1].0), (0x0E00_0100, 0x1234))?;
        let (nasize, nhsize) = (a[2].0, a[3].0);
        assert!(nasize <= 64 && nhsize <= 64, "case {}: sizes {nasize}, {nhsize} are past the spec's", c.index);
        let sizearray = word_at(tab, 0x1c);
        assert!(sizearray <= 8, "case {}: {sizearray} array slots are past the spec's", c.index);
        let dummy = word_at(tab, 0x10) == 0xB92294;
        assert!(dummy || tab[7] <= 3, "case {}: 2^{} nodes are past the spec's", c.index, tab[7]);
        let nn = if dummy { 0 } else { 1u32 << tab[7] };
        let none = |_: u32| None;
        let st = State::new();
        // SAFETY: a live state; the table stays on its stack.
        unsafe {
            let l = st.0;
            let mut w = World::new(&none);
            lua_createtable(l, sizearray as c_int, nn as c_int);
            let idx = lua_gettop(l);
            for i in 0..sizearray {
                if word_at(arr, 8 * i as usize + 4) != 0 {
                    lua_pushboolean(l, 1);
                    lua_rawseti(l, idx, i as c_int + 1);
                }
            }
            for i in 0..nn as usize {
                push_value(l, &mut w, word_at(nodes, 20 * i + 12), word_at(nodes, 20 * i + 8));
                lua_pushboolean(l, 1);
                lua_rawset(l, idx);
            }
            for i in 0..nn as usize {
                if word_at(nodes, 20 * i + 4) == 0 {
                    push_value(l, &mut w, word_at(nodes, 20 * i + 12), word_at(nodes, 20 * i + 8));
                    lua_pushnil(l);
                    lua_rawset(l, idx);
                }
            }
            let t = lua_topointer(l, idx) as *const VTable;
            assert_eq!((*t).sizearray as u32, sizearray, "case {}: the table is as built", c.index);
            assert_eq!(vendored_nodes(l, t), nn, "case {}: the table is as built", c.index);
            for i in 0..nn as usize {
                assert!((*(*t).node.add(i)).key.tt != 0, "case {}: every node holds a key", c.index);
            }
            push_value(l, &mut w, word_at(ek, 4), word_at(ek, 0));
            lua_pushboolean(l, 1);
            lua_rawset(l, idx);
            let want = (nasize, if nhsize == 0 { 0 } else { nhsize.next_power_of_two() });
            verdict("(array size, nodes)", want, ((*t).sizearray as u32, vendored_nodes(l, t)))
        }
    });
    assert_eq!(n, v.cases.len());
}

// ---------------------------------------------------------------------------------------------------------------------
// 0x869950 luaH_set, 0x8699B0 luaH_setnum, 0x8696E0 newkey

/// The blocks of an insertion case: the table and its node vector, the array part's first slot, and the string block.
struct Insert<'a> {
    tab: &'a [u8],
    nodes: &'a [u8],
    arr: &'a [u8],
    /// the string block and its address
    ks: Option<(&'a [u8], u32)>,
}

/// A vendored table holding what the case's blocks hold, node for node, and the vendored string that stands for `ks`.
struct Built {
    t: *mut VTable,
    ks: *mut u8,
    dummy: bool,
}

/// The vendored word of an exe key word of tag `tag`.
fn key_word(b: &Built, ks_address: u32, tag: u32, word: u32) -> u64 {
    if tag == 4 {
        assert_eq!(word, ks_address, "a string key is the case's string");
        b.ks as u64
    } else {
        word as u64
    }
}

unsafe fn build_insert(l: *mut lua_State, i: &Insert) -> Built {
    let sizearray = word_at(i.tab, 0x1c);
    assert!(sizearray <= 2, "a case's array part has at most 2 slots, this one says {sizearray}");
    let base = word_at(i.tab, 0x10);
    let dummy = base == 0xB92294;
    assert!(dummy || i.tab[7] == 2, "a case's node vector has 4 nodes, this one says 2^{}", i.tab[7]);
    let mut ks = std::ptr::null_mut();
    let mut ks_address = 0;
    if let Some((block, address)) = i.ks {
        let c = [block[16]];
        ks = luaS_newlstr(l, c.as_ptr().cast(), 1).cast::<u8>();
        ks_address = address;
        assert_eq!(*ks.add(TSTRING_HASH).cast::<u32>(), word_at(block, 8), "the case's string hash is Lua's");
        *ks.add(MARKED) = if block[5] == 0 { 0 } else { *ks.add(MARKED) };
    }
    lua_createtable(l, sizearray as c_int, if dummy { 0 } else { 4 });
    let t = lua_topointer(l, -1) as *mut VTable;
    let b = Built { t, ks, dummy };
    for slot in 0..sizearray as usize {
        *(*t).array.add(slot) = Tv { v: word_at(i.arr, 8 * slot) as u64, tt: word_at(i.arr, 8 * slot + 4) as c_int };
    }
    if !dummy {
        let node = (*t).node;
        let link = |w: u32| {
            if w == 0 {
                return std::ptr::null_mut();
            }
            let off = w.wrapping_sub(base);
            assert!(off.is_multiple_of(20) && off < 80, "a chain link names a node, this one says {w:#x}");
            node.add(off as usize / 20)
        };
        for n in 0..4 {
            let at = 20 * n;
            let (vt, kt) = (word_at(i.nodes, at + 4), word_at(i.nodes, at + 12));
            let out = &mut *node.add(n);
            out.val = Tv { v: word_at(i.nodes, at) as u64, tt: vt as c_int };
            out.key = Tv { v: key_word(&b, ks_address, kt, word_at(i.nodes, at + 8)), tt: kt as c_int };
            out.next = link(word_at(i.nodes, at + 16));
        }
        let free = word_at(i.tab, 0x14).wrapping_sub(base);
        assert!(free.is_multiple_of(20) && free <= 80, "lastfree names a node or the end");
        (*t).lastfree = node.add(free as usize / 20);
    }
    (*t).flags = i.tab[6];
    (*t).marked = i.tab[5];
    b
}

/// A black table that has just had a white string stored in it (the write barrier puts it at the head of `grayagain`), left on
/// the stack. Its `gclist` then names the head before it.
unsafe fn barriered_table(l: *mut lua_State, name: &[u8]) -> *mut VTable {
    lua_createtable(l, 0, 1);
    let t = lua_topointer(l, -1) as *mut VTable;
    (*t).marked = BLACK;
    lua_pushboolean(l, 1);
    lua_pushlstring(l, name.as_ptr().cast(), name.len());
    lua_rawset(l, -3);
    assert_eq!((*t).marked & BLACK, 0, "the barrier ran");
    t
}

/// The write barrier of an insertion: run `insert` on `b` between two barriered tables, so that the chain of `grayagain` shows
/// whether `b` was put on it. The exe's side: on the barrier, `t->gclist` is the old head, `G->grayagain` is the table (at
/// `table_address`) and nothing else of `G` changes; without it, both are as before.
unsafe fn with_barrier_check(
    l: *mut lua_State,
    b: &Built,
    (tab_in, tab_out): (&[u8], &[u8]),
    (g_in, g_out): (&[u8], &[u8]),
    table_address: u32,
    insert: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let exe_barrier = tab_in[5] & BLACK != 0 && tab_out[5] & BLACK == 0;
    let mut g_want = g_in.to_vec();
    let mut gclist_want = word_at(tab_in, 0x18);
    if exe_barrier {
        g_want[0x28..0x2c].copy_from_slice(&table_address.to_le_bytes());
        gclist_want = word_at(g_in, 0x28);
    }
    verdict("G", g_want.as_slice(), g_out)?;
    verdict("gclist", gclist_want, word_at(tab_out, 0x18))?;
    let untouched = std::ptr::without_provenance_mut::<c_void>(8);
    let first = barriered_table(l, b"first");
    (*b.t).gclist = untouched;
    // the helper leaves tables on the stack: keep the insertion's table as it was found
    insert()?;
    let last = barriered_table(l, b"last");
    let (want_gclist, want_head) = if exe_barrier { (first.cast::<c_void>(), b.t) } else { (untouched, first) };
    verdict("vendored gclist", want_gclist, (*b.t).gclist)?;
    verdict("vendored grayagain head", want_head.cast::<c_void>(), (*last).gclist)
}

/// The slot an insertion returned: node `.1` of the node vector or slot `.1` of the array part.
#[derive(Debug, PartialEq, Eq)]
enum Place {
    Node(u32),
    Array(u32),
}

fn exe_place(eax: u32, tab: &[u8]) -> Place {
    let (array, node) = (word_at(tab, 0xc), word_at(tab, 0x10));
    if eax >= node && eax < node + 80 {
        assert_eq!((eax - node) % 20, 0, "a node's value");
        Place::Node((eax - node) / 20)
    } else {
        assert!(eax >= array && eax < array + 16 && (eax - array).is_multiple_of(8), "the exe returned {eax:#x}");
        Place::Array((eax - array) / 8)
    }
}

unsafe fn port_place(p: *const Tv, t: *const VTable) -> Place {
    for i in 0..(1usize << (*t).lsizenode) {
        if std::ptr::eq(p, &(*(*t).node.add(i)).val) {
            return Place::Node(i as u32);
        }
    }
    Place::Array(p.offset_from((*t).array) as u32)
}

/// Compare the node vector, `lastfree` and the black bit the exe left (`tab_out`, `nodes_out`) with the vendored table.
unsafe fn same_table(i: &Insert, b: &Built, tab_out: &[u8], nodes_out: &[u8]) -> Result<(), String> {
    let t = &*b.t;
    let base = word_at(i.tab, 0x10);
    let ks_address = i.ks.map_or(0, |k| k.1);
    verdict("marked", tab_out[5], t.marked)?;
    if b.dummy {
        return Ok(());
    }
    for n in 0..4 {
        let at = 20 * n;
        let (vt, kt) = (word_at(nodes_out, at + 4), word_at(nodes_out, at + 12));
        let got = &*t.node.add(n);
        verdict(&format!("node {n} tags"), (vt, kt), (got.val.tt as u32, got.key.tt as u32))?;
        if vt != 0 {
            verdict(&format!("node {n} value"), word_at(nodes_out, at), got.val.v as u32)?;
        }
        if kt != 0 {
            let want = key_word(b, ks_address, kt, word_at(nodes_out, at + 8));
            // a boolean is the low four bytes of the union, a string the whole pointer
            let have = if kt == 4 { got.key.v } else { got.key.v as u32 as u64 };
            verdict(&format!("node {n} key"), want, have)?;
        }
        let next = word_at(nodes_out, at + 16);
        let want = if next == 0 { None } else { Some(((next - base) / 20) as usize) };
        let have = (!got.next.is_null()).then(|| got.next.offset_from(t.node) as usize);
        verdict(&format!("node {n} next"), want, have)?;
    }
    verdict("lastfree", (word_at(tab_out, 0x14) - base) / 20, t.lastfree.offset_from(t.node) as u32)
}

/// The `TValue` of an insertion case's key block.
unsafe fn insert_key(b: &Built, ks_address: u32, key: &[u8]) -> Tv {
    let (w, tt) = (word_at(key, 0), word_at(key, 4));
    Tv { v: key_word(b, ks_address, tt, w), tt: tt as c_int }
}

/// The message `lua_rawset` raises for the key `(tag, word)` through `luaH_set`.
unsafe fn refused_message(tag: u32, word: u32) -> String {
    unsafe extern "C-unwind" fn set(l: *mut lua_State) -> c_int {
        lua_rawset(l, 1);
        0
    }
    let st = State::new();
    let l = st.0;
    lua_pushcclosure(l, set, 0);
    lua_createtable(l, 0, 4);
    match tag {
        0 => lua_pushnil(l),
        3 => lua_pushnumber(l, f32::from_bits(word)),
        t => panic!("a refused key has tag 0 or 3, not {t}"),
    }
    lua_pushboolean(l, 1);
    assert_ne!(lua_pcall(l, 3, 0, 0), 0, "the key is refused");
    let mut n = 0usize;
    let p = lua_tolstring(l, -1, &mut n);
    String::from_utf8_lossy(std::slice::from_raw_parts(p.cast::<u8>(), n)).into_owned()
}

/// `0x00869950` `luaH_set` (`ltable.c:503`): the slot returned, the flags, the table left behind (every node, `lastfree`,
/// `marked`), the write barrier's `gclist` and `grayagain`, and the two refused keys' messages.
#[test]
fn fn_00869950_luah_set() {
    let v = load(include_str!("fn_vectors/00869950.vec"), "0x00869950");
    let n = compare(&v, &[], |c| {
        let (tab, key, l_block) = (&c.inputs[0], &c.inputs[1], &c.inputs[2]);
        let i = Insert { tab, nodes: &c.inputs[3], arr: &c.inputs[6], ks: Some((&c.inputs[5], word_at(l_block, 0))) };
        let rec = calls(&c.outputs[4], &[&[0, 24]]);
        if let Some((_, a)) = rec.first() {
            // the stub returns where the exe's error would not: only the message is compared
            // SAFETY: a fresh state per call.
            let got = unsafe { refused_message(word_at(key, 4), word_at(key, 0)) };
            return verdict("message", text(&a[1].1), got);
        }
        let st = State::new();
        // SAFETY: a live state; the string and the table stay referenced while the insertion runs.
        unsafe {
            let l = st.0;
            let b = build_insert(l, &i);
            let tv = insert_key(&b, word_at(l_block, 0), key);
            // the table is the case's first buffer (EAX), at POOL_BASE + 0x100
            with_barrier_check(l, &b, (tab, &c.outputs[1]), (&c.inputs[4], &c.outputs[3]), 0x0E00_0100, || {
                let got = luaH_set(l, b.t, &tv);
                verdict("slot", exe_place(c.output_u32(0), tab), port_place(got, b.t))?;
                verdict("flags", c.outputs[1][6], (*b.t).flags)?;
                same_table(&i, &b, &c.outputs[1], &c.outputs[2])
            })
        }
    });
    assert_eq!(n, v.cases.len());
}

/// `0x008699B0` `luaH_setnum` (`ltable.c:517`): the slot returned, the flags and the table left behind.
#[test]
fn fn_008699b0_luah_setnum() {
    let v = load(include_str!("fn_vectors/008699b0.vec"), "0x008699b0");
    let n = compare(&v, &[], |c| {
        let tab = &c.inputs[1];
        let key = c.input_u32(2) as i32;
        let i = Insert { tab, nodes: &c.inputs[3], arr: &c.inputs[5], ks: None };
        let st = State::new();
        // SAFETY: a live state; the table stays on its stack.
        unsafe {
            let l = st.0;
            let b = build_insert(l, &i);
            let got = luaH_setnum(l, b.t, key);
            verdict(&format!("slot of key {key}"), exe_place(c.output_u32(0), tab), port_place(got, b.t))?;
            verdict("flags", c.outputs[1][6], (*b.t).flags)?;
            same_table(&i, &b, &c.outputs[1], &c.outputs[2])
        }
    });
    assert_eq!(n, v.cases.len());
}

/// `0x008696E0` `newkey` (`ltable.c:408`, static), reached through the vendored `luaH_set` of an absent key: the slot and
/// the table left behind. Where no position is free the exe calls `rehash` and then `luaH_set` (both recorded stubs, with
/// this table and key) and returns that answer; the vendored table must be rebuilt at that insertion.
#[test]
fn fn_008696e0_newkey() {
    let v = load(include_str!("fn_vectors/008696e0.vec"), "0x008696e0");
    let n = compare(&v, &[], |c| {
        let (l_block, tab, key) = (&c.inputs[0], &c.inputs[1], &c.inputs[2]);
        let ks_address = word_at(l_block, 0);
        let i = Insert { tab, nodes: &c.inputs[3], arr: &[], ks: Some((&c.inputs[5], ks_address)) };
        let rec = calls(&c.outputs[4], &[&[0; 3], &[0; 3]]);
        let st = State::new();
        // SAFETY: a live state; the string and the table stay referenced while the insertion runs.
        unsafe {
            let l = st.0;
            let b = build_insert(l, &i);
            let tv = insert_key(&b, ks_address, key);
            if rec.is_empty() {
                // the table is the case's second buffer, after L's
                return with_barrier_check(l, &b, (tab, &c.outputs[1]), (&c.inputs[4], &c.outputs[3]), 0x0E00_0220, || {
                    let got = luaH_set(l, b.t, &tv);
                    verdict("slot", exe_place(c.output_u32(0), tab), port_place(got, b.t))?;
                    same_table(&i, &b, &c.outputs[1], &c.outputs[2])
                });
            }
            let stubs: Vec<u32> = rec.iter().map(|r| r.0).collect();
            verdict("calls (rehash, then luaH_set)", stubs, vec![0, 1])?;
            // the case's own L, table and key: its three first buffers
            let (l_at, table_at, key_at) = (0x0E00_0100, 0x0E00_0220, 0x0E00_0340);
            verdict("rehash(t, L, key)", [rec[0].1[0].0, rec[0].1[1].0, rec[0].1[2].0], [table_at, l_at, key_at])?;
            verdict("luaH_set(t, key, L)", [rec[1].1[0].0, rec[1].1[1].0, rec[1].1[2].0], [table_at, key_at, l_at])?;
            verdict("the answer of luaH_set", c.output_u32(0), 0x12345678)?;
            let before = ((*b.t).node, (*b.t).sizearray);
            let got = luaH_set(l, b.t, &tv);
            verdict("the vendored table is rebuilt", true, ((*b.t).node, (*b.t).sizearray) != before)?;
            verdict("the key is in the rebuilt table", true, std::ptr::eq(got, luaH_get(b.t.cast(), &tv)))
        }
    });
    assert_eq!(n, v.cases.len());
}
