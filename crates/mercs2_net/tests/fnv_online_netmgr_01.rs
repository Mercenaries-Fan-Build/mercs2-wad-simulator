//! The network manager methods `0x6C8A20`, `0x6C97xx`..`0x6CC1xx` against the exe's own bytes: each test reads the vectors
//! file that `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the
//! same inputs to the port's own item and compares every captured output.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    pub fn returned(v: &Vectors) -> (Vec<&Case>, usize) {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        let other = v.cases.len() - ok.len();
        (ok, other)
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// One call a recording stub saw (layout: the `mercs2_probe` `fn_vectors` module doc, `calls` output).
    pub struct Call {
        pub stub: u32,
        pub words: Vec<u32>,
        pub bytes: Vec<Vec<u8>>,
    }

    /// Decode a `calls` output. `layout[stub]` lists each argument's byte count (0 = a word only).
    pub fn calls(out: &[u8], layout: &[&[usize]]) -> Vec<Call> {
        let n = word(out, 0) as usize;
        // a call takes at least its stub index and one more word, so the output's length bounds the count
        assert!(n <= (out.len() - 4) / 8, "a calls output of {} bytes cannot hold {n} calls", out.len());
        let mut at = 4;
        let mut v = Vec::with_capacity(n);
        for _ in 0..n {
            let stub = word(out, at);
            at += 8;
            let mut words = Vec::new();
            let mut bytes = Vec::new();
            for &len in layout[stub as usize] {
                words.push(word(out, at));
                at += 4;
                bytes.push(out[at..at + len].to_vec());
                at += len;
            }
            v.push(Call { stub, words, bytes });
        }
        assert_eq!(at, out.len(), "the calls output is decoded to its end");
        v
    }
}

use mercs2_formats::fn_vectors::Case;
use mercs2_net::session::{Connection, NAME_BUFFER_SIZE, NetArg, NetHost, NetHostFill, RECORD_SIZE, Session, TransportFields};
use support::{Call, calls, load, returned, word};

/// An argument a method passed, owned.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Rec {
    Word(u32),
    Manager,
    Transport,
    Inner(u32),
    Bytes(Vec<u8>),
    Record(Vec<(u32, u8, u32)>),
}

impl From<&NetArg<'_>> for Rec {
    fn from(a: &NetArg<'_>) -> Rec {
        match a {
            NetArg::Word(w) => Rec::Word(*w),
            NetArg::Manager => Rec::Manager,
            NetArg::Transport => Rec::Transport,
            NetArg::Inner(o) => Rec::Inner(*o),
            NetArg::Bytes(b) => Rec::Bytes(b.to_vec()),
            NetArg::Record(r) => Rec::Record(r.to_vec()),
        }
    }
}

/// The game as a case gives it: the globals the method loads, what each callee answers, and what it was asked.
#[derive(Default)]
struct Host {
    loads: Vec<(u32, u32)>,
    answers: Vec<(u32, u32)>,
    calls: Vec<(u32, Vec<Rec>)>,
    stores: Vec<(u32, u32)>,
}

impl NetHostFill for Host {
    fn call_fill(&mut self, target: u32, _object: u32, _buffer: &mut [u8; NAME_BUFFER_SIZE]) {
        panic!("no method tested in this file fills a buffer through {target:#x}");
    }
    // the specs of this file replace such a callee with a recording stub, which writes nothing
    fn call_writing(&mut self, target: u32, args: &[NetArg], _connection: &mut Option<Connection>, _transport: &mut TransportFields, _records: &mut Vec<[u8; RECORD_SIZE]>) {
        self.call(target, args);
    }
}

impl NetHost for Host {
    fn load(&mut self, addr: u32, size: u8) -> u32 {
        let v = self.loads.iter().find(|(a, _)| *a == addr).unwrap_or_else(|| panic!("the method loaded {addr:#x}, which the case does not give")).1;
        if size == 1 { v & 0xFF } else { v }
    }
    fn store(&mut self, addr: u32, value: u32) {
        self.stores.push((addr, value));
    }
    fn call(&mut self, target: u32, args: &[NetArg]) -> u32 {
        self.calls.push((target, args.iter().map(Rec::from).collect()));
        self.answers.iter().find(|(t, _)| *t == target).map_or(0, |(_, v)| *v)
    }
}

/// The addresses a case's pointers had.
struct Bases {
    transport: u32,
    inner: u32,
}

/// Compare the port's calls with the stub calls the exe made, in order: the same target, the same number of arguments and
/// each argument equal (a word as the word, an address by what it points at, bytes and records by their contents).
/// `stubs[i]` is the target of stub `i`; `layout[i]` its arguments' recorded byte counts; a stub in `skip` is not a port call.
fn same_calls(case: u32, exe: &[Call], stubs: &[u32], skip: &[u32], mine: &[(u32, Vec<Rec>)], b: &Bases) {
    let exe: Vec<&Call> = exe.iter().filter(|c| !skip.contains(&c.stub)).collect();
    assert_eq!(exe.len(), mine.len(), "case {case}: the number of calls");
    for (e, (target, args)) in exe.iter().zip(mine) {
        assert_eq!(stubs[e.stub as usize], *target, "case {case}: the call's target");
        assert_eq!(e.words.len(), args.len(), "case {case}: {target:#x} argument count");
        for (i, a) in args.iter().enumerate() {
            let (w, bytes) = (e.words[i], &e.bytes[i]);
            match a {
                Rec::Word(v) => assert_eq!(w, *v, "case {case}: {target:#x} argument {i}"),
                Rec::Manager => assert_eq!(w, MANAGER, "case {case}: {target:#x} argument {i} the manager"),
                Rec::Transport => assert_eq!(w, b.transport, "case {case}: {target:#x} argument {i} the transport"),
                Rec::Inner(o) => assert_eq!(w, b.inner + o, "case {case}: {target:#x} argument {i} the inner object + {o:#x}"),
                Rec::Bytes(v) => {
                    let n = v.len().min(bytes.len());
                    assert!(bytes[..n] == v[..n] && (v.len() >= bytes.len() || bytes[v.len()] == 0), "case {case}: {target:#x} argument {i} bytes {v:?} / {bytes:?}")
                }
                Rec::Record(fields) => {
                    for (off, width, val) in fields {
                        let (o, w) = (*off as usize, *width as usize);
                        assert_eq!(bytes[o..o + w], val.to_le_bytes()[..w], "case {case}: {target:#x} argument {i} record at {off:#x}");
                    }
                }
            }
        }
    }
}

/// The inputs every spec of this file starts with: 0 `self`, 1 `arg`, 2 the transport, 3 the object at its `+0x3C`, 4 `[0xDFBD74]`,
/// 5 `[0x17C0BC8]`, 6 `[0x17C0BC0]`, 7 `+0x144`, 8 the manager's bytes from `+0x158` (0x60 of them).
fn common(c: &Case) -> (Session, Host, Bases, u32) {
    let (s, host, b) = build(c, &c.inputs[8], c.inputs.get(9).map_or(&[][..], |m| &m[..]), word(&c.inputs[7], 0));
    (s, host, b, word(&c.inputs[1], 0))
}

/// The manager's own fields from its bytes at `+0x158` (`m`, 0x60) and `+0x1B8` (`m2`, 0x10 or none).
fn session_from(m: &[u8], m2: &[u8]) -> Session {
    let mut s = Session::new();
    s.enabled = m[0] != 0;
    s.lobby.flag_159 = m[1];
    s.lobby.flag_15a = m[2];
    s.lobby.flag_15b = m[3];
    s.lobby.flag_15c = m[4];
    s.lobby.field_160 = word(m, 8);
    s.lobby.field_164 = word(m, 0xC);
    s.lobby.field_168 = word(m, 0x10);
    s.lobby.field_16c = word(m, 0x14);
    s.lobby.field_170 = word(m, 0x18);
    s.lobby.field_174 = word(m, 0x1C);
    s.lobby.name_178.copy_from_slice(&m[0x20..0x60]);
    if m2.len() >= 5 {
        s.lobby.field_1b8 = word(m2, 0);
        s.lobby.field_1bc = m2[4];
    }
    s
}

/// The session a case describes, given the manager's bytes from `+0x158` (`m`, 0x60) and `+0x1B8` (`m2`, 0x10 or none) and the
/// transport pointer; the transport, the object at its `+0x3C` and the globals are inputs 2 to 6.
fn build(c: &Case, m: &[u8], m2: &[u8], transport: u32) -> (Session, Host, Bases) {
    let mut s = session_from(m, m2);
    s.net_mode = word(&c.inputs[5], 0);
    if transport != 0 {
        s.connection = Some(Connection { up: c.inputs[2][9] != 0, state: word(&c.inputs[3], 0x24) });
        s.transport.phase = word(&c.inputs[2], 0x1C);
        s.transport.inner_ready = c.inputs[3][8];
    }
    let host = Host {
        loads: vec![(0xDFBD74, c.inputs[4][0] as u32), (0x17C0BC0, word(&c.inputs[6], 0))],
        ..Host::default()
    };
    let inner = c.inputs[2].get(0x3C..0x40).map_or(0, |b| word(b, 0));
    (s, host, Bases { transport, inner })
}

/// The two manager regions (`+0x158..+0x1B8` and `+0x1B8..+0x1C8`) as the case gave them, with the fields the port models
/// replaced by the port's.
fn regions(c: &Case, s: &Session) -> (Vec<u8>, Vec<u8>) {
    regions_from(&c.inputs[8], c.inputs.get(9).map_or(&[][..], |m| &m[..]), s)
}

fn regions_from(m: &[u8], m2: &[u8], s: &Session) -> (Vec<u8>, Vec<u8>) {
    let mut m = m.to_vec();
    m[0] = u8::from(s.enabled);
    m[1] = s.lobby.flag_159;
    m[2] = s.lobby.flag_15a;
    m[3] = s.lobby.flag_15b;
    m[4] = s.lobby.flag_15c;
    m[8..12].copy_from_slice(&s.lobby.field_160.to_le_bytes());
    m[0xC..0x10].copy_from_slice(&s.lobby.field_164.to_le_bytes());
    m[0x10..0x14].copy_from_slice(&s.lobby.field_168.to_le_bytes());
    m[0x14..0x18].copy_from_slice(&s.lobby.field_16c.to_le_bytes());
    m[0x18..0x1C].copy_from_slice(&s.lobby.field_170.to_le_bytes());
    m[0x1C..0x20].copy_from_slice(&s.lobby.field_174.to_le_bytes());
    m[0x20..0x60].copy_from_slice(&s.lobby.name_178);
    let mut m2 = m2.to_vec();
    if m2.len() >= 5 {
        m2[0..4].copy_from_slice(&s.lobby.field_1b8.to_le_bytes());
        m2[4] = s.lobby.field_1bc;
    }
    (m, m2)
}

/// Run a method that only forwards: every case's calls (one stub, `layout` bytes per argument) against the port's.
fn forwarded(text: &str, function: &str, rows: usize, target: u32, layout: &[usize], f: impl Fn(&mut Session, &mut Host, u32)) {
    let v = load(text, function);
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (rows, 0));
    let (mut sent, mut dropped) = (0, 0);
    for c in ok {
        let (mut s, mut host, b, arg) = common(c);
        f(&mut s, &mut host, arg);
        same_calls(c.index, &calls(&c.outputs[0], &[layout]), &[target], &[], &host.calls, &b);
        if host.calls.is_empty() { dropped += 1 } else { sent += 1 }
    }
    assert!(sent > 0 && dropped > 0, "{function}: both branches: {sent} {dropped}");
}

/// `0x6C9780`: with `[0x17C0BC8]` == 1 the event `{0x51}` is posted through `0x4BDDA0`.
#[test]
fn fn_006c9780_post_event_51() {
    let v = load(include_str!("fn_vectors/006c9780.vec"), "0x006c9780");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (34, 0));
    let (mut posted, mut quiet) = (0, 0);
    for c in ok {
        let mode = word(&c.inputs[1], 0);
        let mut s = Session::new();
        s.net_mode = mode;
        let mut host = Host::default();
        s.post_event_51(&mut host);
        same_calls(c.index, &calls(&c.outputs[0], &[&[4]]), &[0x4BDDA0], &[], &host.calls, &Bases { transport: 0, inner: 0 });
        if mode == 1 { posted += 1 } else { quiet += 1 }
    }
    assert!(posted > 0 && quiet > 0, "both branches: {posted} {quiet}");
}

/// `0x6C9DD0`: with `[0x17C0BC8]` == 1, `+0x164` = 0 and `+0x15B` = 1; nothing else is written or called.
#[test]
fn fn_006c9dd0_clear_timer() {
    let v = load(include_str!("fn_vectors/006c9dd0.vec"), "0x006c9dd0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (55, 0));
    let (mut hit, mut miss) = (0, 0);
    for c in ok {
        let (mut s, host, _, _) = common(c);
        s.clear_timer();
        let (m, m2) = regions(c, &s);
        assert_eq!(m, c.outputs[0], "case {} +0x158..+0x1B8", c.index);
        assert_eq!(m2, c.outputs[1], "case {} +0x1B8..", c.index);
        assert!(host.calls.is_empty() && calls(&c.outputs[2], &[]).is_empty(), "case {} no call", c.index);
        if word(&c.inputs[5], 0) == 1 { hit += 1 } else { miss += 1 }
    }
    assert!(hit > 0 && miss > 0, "both branches: {hit} {miss}");
}

/// `0x6C9BB0`, `0x6C9C10`, `0x6C9C40`, `0x6C9D00`: `[0x17C0BC0]` == 1, a transport whose state is not 2: the stack word goes
/// to one callee in `eax`.
#[test]
fn fn_006c9bb0_forward_848520() {
    forwarded(include_str!("fn_vectors/006c9bb0.vec"), "0x006c9bb0", 65, 0x848520, &[0], |s, h, a| s.forward_848520(h, a));
}

#[test]
fn fn_006c9c10_forward_8484d0() {
    forwarded(include_str!("fn_vectors/006c9c10.vec"), "0x006c9c10", 65, 0x8484D0, &[0], |s, h, a| s.forward_8484d0(h, a));
}

#[test]
fn fn_006c9c40_forward_847760() {
    forwarded(include_str!("fn_vectors/006c9c40.vec"), "0x006c9c40", 65, 0x847760, &[0], |s, h, a| s.forward_847760(h, a));
}

#[test]
fn fn_006c9d00_forward_848430() {
    forwarded(include_str!("fn_vectors/006c9d00.vec"), "0x006c9d00", 65, 0x848430, &[0], |s, h, a| s.forward_848430(h, a));
}

/// `0x6C9CD0`: as above with the inner object + `0xC` on the stack and the word in `edi`.
#[test]
fn fn_006c9cd0_forward_8482f0() {
    forwarded(include_str!("fn_vectors/006c9cd0.vec"), "0x006c9cd0", 65, 0x8482F0, &[0, 0], |s, h, a| s.forward_8482f0(h, a));
}

/// `0x6C9C70`: `[0x17C0BC0]` == 1 and a transport: `0x8412E0` with `edi` = the transport.
#[test]
fn fn_006c9c70_forward_8412e0() {
    forwarded(include_str!("fn_vectors/006c9c70.vec"), "0x006c9c70", 55, 0x8412E0, &[0], |s, h, _| s.forward_8412e0(h));
}

/// `0x6C9C90`: `[0x17C0BC0]` == 1, a transport in state 2: `0x74BA90` with `0xBB0030` on the stack, `esi` and `edi`.
#[test]
fn fn_006c9c90_forward_74ba90() {
    forwarded(include_str!("fn_vectors/006c9c90.vec"), "0x006c9c90", 66, 0x74BA90, &[0, 0, 0], |s, h, _| s.forward_74ba90(h));
}

/// `0x6C9750`: with `[0x17C0BC8]` == 1 the event `{0x50}` is posted through `0x4BDDA0`.
#[test]
fn fn_006c9750_post_event_50() {
    let v = load(include_str!("fn_vectors/006c9750.vec"), "0x006c9750");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (34, 0));
    let (mut posted, mut quiet) = (0, 0);
    for c in ok {
        let mode = word(&c.inputs[1], 0);
        let mut s = Session::new();
        s.net_mode = mode;
        let mut host = Host::default();
        s.post_event_50(&mut host);
        same_calls(c.index, &calls(&c.outputs[0], &[&[4]]), &[0x4BDDA0], &[], &host.calls, &Bases { transport: 0, inner: 0 });
        if mode == 1 { posted += 1 } else { quiet += 1 }
    }
    assert!(posted > 0 && quiet > 0, "both branches: {posted} {quiet}");
}

/// `0x6CA390`: the guard `[0xDFBD74]`, `[0x17C0BC8]` == 1, `+0x158`, a transport that is up and in state 2: then `0x846590` gets
/// the inner object + `0x38` and the stack word.
#[test]
fn fn_006ca390_forward_846590() {
    let v = load(include_str!("fn_vectors/006ca390.vec"), "0x006ca390");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (66, 0));
    let (mut sent, mut dropped) = (0, 0);
    for c in ok {
        let (s, mut host, b, arg) = common(c);
        s.forward_846590(&mut host, arg);
        same_calls(c.index, &calls(&c.outputs[0], &[&[0, 0]]), &[0x846590], &[], &host.calls, &b);
        if host.calls.is_empty() { dropped += 1 } else { sent += 1 }
    }
    assert!(sent > 0 && dropped > 0, "both branches: {sent} {dropped}");
}

/// The static network manager object.
const MANAGER: u32 = 0x014C_F228;

/// `0x6C8A20` (`eax` = the manager): `+0x144` (the transport) and `+0xF189` (server online) to 0, `+0x158` to 1, `+0x1C4`
/// (the record count) to 0, and a memset of 0 over player 2's name (`+0xF0E5`, 64 bytes). A manager the port holds with a
/// transport and the server online comes back with neither.
#[test]
fn fn_006c8a20_reset() {
    let v = load(include_str!("fn_vectors/006c8a20.vec"), "0x006c8a20");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (5, 0));
    // inputs: 0 mgr, 1 +0x144, 2 +0x158.. (0x60), 3 +0x1B8.. (0x10), 4 +0xF189, 5 +0xDA64, 6 +0xF125;
    // outputs: 0 +0x144, 1 +0x158.., 2 +0x1B8.., 3 +0xF189, 4 +0xF18A, 5 +0xDA64, 6 +0xF125, 7 calls
    for c in ok {
        let memsets = calls(&c.outputs[7], &[&[0, 0, 0]]);
        for (dst, len) in [(0x78, 0xCC), (0xF0E5, 0x40), (0x178, 0x40), (0xDA65, 0x1680)] {
            let m = memsets.iter().find(|m| m.words[0] == MANAGER + dst).expect("the reset clears the field");
            assert_eq!((m.words[1], m.words[2]), (0, len), "case {} memset at +{dst:#x}", c.index);
        }
        let mut s = session_from(&c.inputs[2], &c.inputs[3]);
        s.player2_name = "x".into();
        s.server_online = c.inputs[4][0] != 0;
        s.lobby.field_da64 = c.inputs[5][0];
        s.lobby.field_f125 = c.inputs[6][0];
        s.lobby.block_da65.fill(0xAA);
        s.lobby.record_78.fill(0xAA);
        if word(&c.inputs[1], 0) != 0 {
            s.connection = Some(Connection { up: true, state: 2 });
        }
        for _ in 0..word(&c.inputs[3], 0xC).min(3) {
            s.records.push([1; RECORD_SIZE]);
        }
        s.reset();
        assert_eq!(s.connection.is_some(), word(&c.outputs[0], 0) != 0, "case {} +0x144", c.index);
        assert_eq!(s.records.len() as u32, word(&c.outputs[2], 0xC), "case {} +0x1C4", c.index);
        assert_eq!(u8::from(s.server_online), c.outputs[3][0], "case {} +0xF189", c.index);
        assert_eq!(s.lobby.field_da64, c.outputs[5][0], "case {} +0xDA64", c.index);
        assert_eq!(s.lobby.field_f125, c.outputs[6][0], "case {} +0xF125", c.index);
        assert!(s.player2_name.is_empty(), "case {} player 2's name", c.index);
        assert!(s.lobby.block_da65.iter().all(|b| *b == 0), "case {} +0xDA65", c.index);
        assert!(s.lobby.record_78.iter().all(|b| *b == 0), "case {} +0x78", c.index);
        assert!(s.lobby.name_178.iter().all(|b| *b == 0), "case {} +0x178", c.index);
        // +0x158..+0x1B8 as the exe leaves it, except the memset'd name (a recording stub in the exe's run)
        let (m, m2) = regions_from(&c.inputs[2], &c.inputs[3], &s);
        assert_eq!(m[..0x20], c.outputs[1][..0x20], "case {} +0x158..+0x178", c.index);
        assert_eq!(m2[..5], c.outputs[2][..5], "case {} +0x1B8, +0x1BC", c.index);
        assert!(!s.online(true), "case {} offline after the reset", c.index);
    }
}

/// A signalling NaN (exponent all ones, top mantissa bit clear, mantissa not zero).
fn is_snan(bits: u32) -> bool {
    bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 && bits & 0x0040_0000 == 0
}

/// `0x6CA330`: the guard as `0x6CA390`, then `0x846440` gets the inner object + `0x38`, the record and the float at `record+0x40`
/// that the x87 copy (`fld dword; fstp dword`) hands on. The harness's emulator keeps a signalling NaN's bits through `fld`; the
/// processor quiets it, and the port follows the processor. On a row whose input float is a signalling NaN the top mantissa bit of
/// the float word is set on both sides before the comparison (BRIEF_LANE.md, "Signalling NaNs"); every other row is bit for bit.
#[test]
fn fn_006ca330_forward_846440() {
    let v = load(include_str!("fn_vectors/006ca330.vec"), "0x006ca330");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (87, 0));
    let (mut sent, mut dropped, mut snan) = (0, 0, 0);
    for c in ok {
        let (s, mut host, b, _) = common(c);
        let rec = &c.inputs[1];
        s.forward_846440(&mut host, rec);
        let mut exe = calls(&c.outputs[0], &[&[0, 0x44, 0]]);
        if is_snan(word(rec, 0x40)) {
            snan += 1;
            for call in &mut exe {
                call.words[2] |= 0x0040_0000;
            }
            for (_, a) in &mut host.calls {
                if let Rec::Word(w) = &mut a[2] {
                    *w |= 0x0040_0000;
                }
            }
        }
        same_calls(c.index, &exe, &[0x846440], &[], &host.calls, &b);
        if host.calls.is_empty() { dropped += 1 } else { sent += 1 }
    }
    assert!(sent > 0 && dropped > 0 && snan > 0, "both branches and a signalling NaN: {sent} {dropped} {snan}");
}

/// `0x6CA3F0`: the guard as `0x6CA390`, then `+0x1BC` = 0, the `0x1680` bytes at `+0xDA65` cleared (the exe's memset, recorded), and
/// `0x846760` gets (inner + `0x38`, the word, 1).
#[test]
fn fn_006ca3f0_lobby_select() {
    let v = load(include_str!("fn_vectors/006ca3f0.vec"), "0x006ca3f0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (67, 0));
    let (mut sent, mut dropped) = (0, 0);
    for c in ok {
        let (mut s, mut host, b, arg) = common(c);
        s.lobby.block_da65.fill(0xAA);
        s.leaderboard_ranked_stats(&mut host, arg);
        let exe = calls(&c.outputs[2], &[&[0, 0, 0], &[0, 0, 0]]);
        same_calls(c.index, &exe, &[0x9EE8D8, 0x846760], &[0], &host.calls, &b);
        let memsets: Vec<&Call> = exe.iter().filter(|x| x.stub == 0).collect();
        let cleared = s.lobby.block_da65.iter().all(|x| *x == 0);
        assert_eq!(memsets.len(), usize::from(cleared), "case {} the memset call", c.index);
        for m in memsets {
            assert_eq!(m.words, [MANAGER + 0xDA65, 0, 0x1680], "case {} the memset", c.index);
        }
        let (m, m2) = regions(c, &s);
        assert_eq!(m, c.outputs[0], "case {} +0x158..+0x1B8", c.index);
        assert_eq!(m2, c.outputs[1], "case {} +0x1B8..", c.index);
        if host.calls.is_empty() { dropped += 1 } else { sent += 1 }
    }
    assert!(sent > 0 && dropped > 0, "both branches: {sent} {dropped}");
}

/// `0x6C97B0`: see the spec; `ask` is what `0x615680` answers in the vectors (`AL`).
fn join_by_name_rows(text: &str, rows: usize, ask: u32) {
    const TARGETS: [u32; 4] = [0x4BDDA0, 0x844B60, 0xB052EC, 0x615680];
    let v = load(text, "0x006c97b0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (rows, 0));
    let (mut posted, mut joined, mut told, mut idle) = (0, 0, 0, 0);
    for c in ok {
        let (mut s, mut host, b, _) = common(c);
        host.loads.push((0xB977CC, 0x4170_0000));
        host.answers.push((0x615680, ask));
        let name = c.inputs[1].clone();
        s.join_by_name(&mut host, &name);
        let exe = calls(&c.outputs[3], &[&[12], &[0, 0x40], &[0, 0x40, 0], &[0; 9]]);
        same_calls(c.index, &exe, &TARGETS, &[2], &host.calls, &b);
        // strncpy(+0xF0E5, name, 0x3F) through the stubbed import: its arguments, and the port's field
        let copies: Vec<&Call> = exe.iter().filter(|x| x.stub == 2).collect();
        let want: String = name[..0x3F].iter().take_while(|x| **x != 0).map(|x| *x as char).collect();
        match copies.as_slice() {
            [cp] => {
                assert_eq!((cp.words[0], cp.words[2]), (MANAGER + 0xF0E5, 0x3F), "case {} strncpy", c.index);
                assert_eq!(cp.bytes[1][..], name[..0x40], "case {} strncpy source", c.index);
                assert_eq!(s.player2_name, want, "case {} player 2's name", c.index);
            }
            [] => assert!(s.player2_name.is_empty(), "case {} no copy", c.index),
            _ => panic!("case {}: more than one strncpy", c.index),
        }
        let (m, _) = regions(c, &s);
        assert_eq!(m, c.outputs[0], "case {} +0x158..+0x1B8", c.index);
        assert!(host.stores.iter().all(|(a, _)| *a == 0x1175FE4), "case {} a store elsewhere: {:x?}", c.index, host.stores);
        let res = host.stores.last().map_or(word(&c.inputs[10], 0), |(_, v)| *v);
        assert_eq!(res, word(&c.outputs[1], 0), "case {} [0x1175FE4]", c.index);
        if b.transport != 0 {
            assert_eq!(s.transport.phase, word(&c.outputs[2], 0x1C), "case {} transport +0x1C", c.index);
        }
        if exe.iter().any(|x| x.stub == 0) { posted += 1 }
        if exe.iter().any(|x| x.stub == 1) { joined += 1 }
        if exe.iter().any(|x| x.stub == 3) { told += 1 }
        if exe.is_empty() { idle += 1 }
    }
    assert!(posted > 0 && joined > 0 && told > 0 && idle > 0, "every branch: {posted} {joined} {told} {idle}");
}

#[test]
fn fn_006c97b0_join_by_name_ask_1() {
    join_by_name_rows(include_str!("fn_vectors/006c97b0_ask1.vec"), 67, 1);
}

#[test]
fn fn_006c97b0_join_by_name_ask_0() {
    join_by_name_rows(include_str!("fn_vectors/006c97b0_ask0.vec"), 67, 0);
}

/// `0x6CA470`: the manager is a buffer (`mgr`, input 9, `this` = mgr + 0x14); the exe's strncpy and memset are the harness's.
fn lobby_name_select_rows(text: &str, rows: usize, world: u32) {
    let v = load(text, "0x006ca470");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (rows, 0));
    let (mut told, mut asked, mut idle) = (0, 0, 0);
    for c in ok {
        let mgr = &c.inputs[9];
        let mgr_at = word(&c.inputs[0], 0) - 0x14;
        let (mut s, mut host, b) = build(c, &mgr[0x158..0x1B8], &mgr[0x1B8..0x1C8], word(mgr, 0x144));
        host.loads.push((0x1175FB0, word(&c.inputs[7], 0)));
        host.loads.push((0x14D8000 + 0x1E8, word(&c.inputs[8], 0)));
        host.answers.push((0x609940, world));
        s.lobby.block_da65.fill(0xAA);
        let name = c.inputs[1].clone();
        s.leaderboard_ranked_stats_by_name(&mut host, &name);
        let exe = calls(&c.outputs[1], &[&[0, 0, 0], &[0, 0x40, 0], &[0], &[0; 5]]);
        same_calls(c.index, &exe, &[0x9EE8D8, 0x846760, 0x609940, 0x61C550], &[0], &host.calls, &b);
        let cleared = s.lobby.block_da65.iter().all(|x| *x == 0);
        let memsets: Vec<&Call> = exe.iter().filter(|x| x.stub == 0).collect();
        assert_eq!(memsets.len(), usize::from(cleared), "case {} the memset call", c.index);
        for m in memsets {
            assert_eq!(m.words, [mgr_at + 0xDA65, 0, 0x1680], "case {} the memset", c.index);
        }
        let (m, m2) = regions_from(&mgr[0x158..0x1B8], &mgr[0x1B8..0x1C8], &s);
        let mut want = mgr.clone();
        want[0x158..0x1B8].copy_from_slice(&m);
        want[0x1B8..0x1C8].copy_from_slice(&m2);
        assert_eq!(want, c.outputs[0], "case {} the manager after", c.index);
        if exe.iter().any(|x| x.stub == 3) { told += 1 }
        if exe.iter().any(|x| x.stub == 2) { asked += 1 }
        if exe.is_empty() { idle += 1 }
    }
    assert!(asked > 0 && idle > 0 && (told > 0) == (world != 0), "branches: {told} {asked} {idle}");
}

#[test]
fn fn_006ca470_lobby_name_select_world_found() {
    lobby_name_select_rows(include_str!("fn_vectors/006ca470_obj.vec"), 71, 0x014D_8000);
}

#[test]
fn fn_006ca470_lobby_name_select_world_missing() {
    lobby_name_select_rows(include_str!("fn_vectors/006ca470_nil.vec"), 48, 0);
}

/// `0x6CA560` and `0x6CA640`: the guard as `0x6CA390`; the writes to `+0x1BC`, `+0x1B8`, `+0x170`, `+0x174`, the memset of `+0xDA65`,
/// and (for `0x6CA560`) the call `0x8468F0` with (inner + `0x38`, the word, `0x1E`, `edi` = 1), then `0x609940` and `0x61C550`. Inputs 10 and 11
/// are `[0x1175FB0]` and the dword at `0x14D81E8`; `world` is what `0x609940` answers.
fn lobby_select_rows(text: &str, function: &str, rows: usize, world: u32, has_select: bool) {
    let v = load(text, function);
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (rows, 0));
    let (mut sent, mut dropped, mut pinged) = (0, 0, 0);
    for c in ok {
        let (mut s, mut host, b, arg) = common(c);
        host.loads.push((0x1175FB0, word(&c.inputs[10], 0)));
        host.loads.push((0x14D8000 + 0x1E8, word(&c.inputs[11], 0)));
        host.answers.push((0x609940, world));
        s.lobby.block_da65.fill(0xAA);
        if has_select { s.leaderboard_top(&mut host, arg) } else { s.lobby_select_local(&mut host) }
        let (exe, targets, skip): (Vec<Call>, &[u32], &[u32]) = if has_select {
            (calls(&c.outputs[2], &[&[0, 0, 0], &[0, 0, 0, 0], &[0], &[0; 5]]), &[0x9EE8D8, 0x8468F0, 0x609940, 0x61C550], &[0])
        } else {
            (calls(&c.outputs[2], &[&[0, 0, 0], &[0], &[0; 5]]), &[0x9EE8D8, 0x609940, 0x61C550], &[0])
        };
        same_calls(c.index, &exe, targets, skip, &host.calls, &b);
        let cleared = s.lobby.block_da65.iter().all(|x| *x == 0);
        let memsets: Vec<&Call> = exe.iter().filter(|x| x.stub == 0).collect();
        assert_eq!(memsets.len(), usize::from(cleared), "case {} the memset call", c.index);
        for m in memsets {
            assert_eq!(m.words, [MANAGER + 0xDA65, 0, 0x1680], "case {} the memset", c.index);
        }
        let (m, m2) = regions(c, &s);
        assert_eq!(m, c.outputs[0], "case {} +0x158..+0x1B8", c.index);
        assert_eq!(m2, c.outputs[1], "case {} +0x1B8..", c.index);
        if host.calls.is_empty() { dropped += 1 } else { sent += 1 }
        if exe.iter().any(|x| x.stub as usize == targets.len() - 1) { pinged += 1 }
    }
    assert!(sent > 0 && dropped > 0 && (pinged > 0) == (world != 0), "{function}: branches {sent} {dropped} {pinged}");
}

#[test]
fn fn_006ca560_lobby_select_default_world_found() {
    lobby_select_rows(include_str!("fn_vectors/006ca560_obj.vec"), "0x006ca560", 77, 0x014D_8000, true);
}

#[test]
fn fn_006ca560_lobby_select_default_world_missing() {
    lobby_select_rows(include_str!("fn_vectors/006ca560_nil.vec"), "0x006ca560", 77, 0, true);
}

#[test]
fn fn_006ca640_lobby_select_local_world_found() {
    lobby_select_rows(include_str!("fn_vectors/006ca640_obj.vec"), "0x006ca640", 76, 0x014D_8000, false);
}

#[test]
fn fn_006ca640_lobby_select_local_world_missing() {
    lobby_select_rows(include_str!("fn_vectors/006ca640_nil.vec"), "0x006ca640", 76, 0, false);
}

/// `0x6C9E00`: the guard as `0x6CA390`, then `0x841330` with `esi` = the transport, `+0x159` = 0 and, for `[[0x1175C7C]+4]` ==
/// `0x51BFF7B1`, `+0x15A` = 0.
#[test]
fn fn_006c9e00_after_sign_in() {
    let v = load(include_str!("fn_vectors/006c9e00.vec"), "0x006c9e00");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (74, 0));
    let (mut sent, mut dropped, mut tagged) = (0, 0, 0);
    for c in ok {
        let (mut s, mut host, b, _) = common(c);
        let p = word(&c.inputs[10], 0);
        host.loads.push((0x1175C7C, p));
        if p != 0 {
            host.loads.push((p + 4, word(&c.inputs[11], 4)));
        }
        s.after_sign_in(&mut host);
        same_calls(c.index, &calls(&c.outputs[2], &[&[0]]), &[0x841330], &[], &host.calls, &b);
        let (m, m2) = regions(c, &s);
        assert_eq!(m, c.outputs[0], "case {} +0x158..+0x1B8", c.index);
        assert_eq!(m2, c.outputs[1], "case {} +0x1B8..", c.index);
        if host.calls.is_empty() { dropped += 1 } else { sent += 1 }
        if c.outputs[0][2] == 0 && c.inputs[8][2] != 0 { tagged += 1 }
    }
    assert!(sent > 0 && dropped > 0 && tagged > 0, "branches {sent} {dropped} {tagged}");
}

/// `0x6C9B00`: see the spec. Inputs 10 to 13: `[0x1175A6C]`, `[0x1176018]` (a pointer to the language index), the index, `[0x17C0DF4]`.
#[test]
fn fn_006c9b00_lobby_tick() {
    const TEXTS: [u32; 9] = [0xBBCAE4, 0xBE13CC, 0xBE13C4, 0xBE13BC, 0xBE13B4, 0xBE13A8, 0xBE139C, 0xBE1394, 0xBE138C];
    let v = load(include_str!("fn_vectors/006c9b00.vec"), "0x006c9b00");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (96, 0));
    let (mut hooked, mut texted, mut flagged, mut idle) = (0, 0, 0, 0);
    for c in ok {
        let (mut s, mut host, b, _) = common(c);
        let table = word(&c.inputs[11], 0);
        host.loads.push((0x1175A6C, word(&c.inputs[10], 0)));
        host.loads.push((0x1176018, table));
        host.loads.push((table, word(&c.inputs[12], 0)));
        host.loads.push((0x17C0DF4, word(&c.inputs[13], 0)));
        for (i, t) in TEXTS.iter().enumerate() {
            host.loads.push((0xCF281C + 4 * i as u32, *t));
        }
        s.lobby_tick(&mut host);
        let exe = calls(&c.outputs[2], &[&[0], &[0, 0, 0]]);
        same_calls(c.index, &exe, &[0x6C8EE0, 0x847550], &[], &host.calls, &b);
        let (m, m2) = regions(c, &s);
        assert_eq!(m, c.outputs[0], "case {} +0x158..+0x1B8", c.index);
        assert_eq!(m2, c.inputs[9], "case {} +0x1B8..", c.index);
        if word(&c.inputs[7], 0) != 0 {
            assert_eq!(s.transport.phase, word(&c.outputs[1], 0x1C), "case {} transport +0x1C", c.index);
        }
        if exe.iter().any(|x| x.stub == 0) { hooked += 1 }
        if exe.iter().any(|x| x.stub == 1) { texted += 1 }
        if c.outputs[0][1] != c.inputs[8][1] { flagged += 1 }
        if exe.is_empty() { idle += 1 }
    }
    assert!(hooked > 0 && texted > 0 && flagged > 0 && idle > 0, "branches {hooked} {texted} {flagged} {idle}");
}

/// `0x6CBA70`: `+0xF189` = 0 and the event `{4}` through `0x4BDE40`.
#[test]
fn fn_006cba70_server_offline() {
    let v = load(include_str!("fn_vectors/006cba70.vec"), "0x006cba70");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (20, 0));
    for c in ok {
        let mut s = Session::new();
        s.server_online = c.inputs[2][0] != 0;
        let mut host = Host::default();
        s.server_offline(&mut host);
        same_calls(c.index, &calls(&c.outputs[1], &[&[4]]), &[0x4BDE40], &[], &host.calls, &Bases { transport: 0, inner: 0 });
        assert_eq!(u8::from(s.server_online), c.outputs[0][0], "case {} +0xF189", c.index);
    }
}

/// `0x6CBAA0`: with `[0xDFBD77]` set `+0xDA64` = 1 and `0x615580` (`esi` 0, `edi` 1 for kind 5 or 6, else 2).
#[test]
fn fn_006cbaa0_lobby_result() {
    let v = load(include_str!("fn_vectors/006cbaa0.vec"), "0x006cbaa0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (26, 0));
    let (mut sent, mut dropped) = (0, 0);
    for c in ok {
        let mut s = Session::new();
        s.lobby.field_da64 = c.inputs[3][0];
        let mut host = Host { loads: vec![(0xDFBD77, c.inputs[2][0] as u32)], ..Host::default() };
        s.lobby_result(&mut host, word(&c.inputs[1], 0));
        same_calls(c.index, &calls(&c.outputs[1], &[&[0, 0]]), &[0x615580], &[], &host.calls, &Bases { transport: 0, inner: 0 });
        assert_eq!(s.lobby.field_da64, c.outputs[0][0], "case {} +0xDA64", c.index);
        if host.calls.is_empty() { dropped += 1 } else { sent += 1 }
    }
    assert!(sent > 0 && dropped > 0, "branches {sent} {dropped}");
}

/// `0x6CBE80`: `+0x1BC` = 0, then `0x609940` and `0x61C550`; `world` is what `0x609940` answers.
fn lobby_clear_selection_rows(text: &str, rows: usize, world: u32) {
    let v = load(text, "0x006cbe80");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (rows, 0));
    let mut pinged = 0;
    for c in ok {
        let mut s = Session::new();
        s.lobby.field_1bc = c.inputs[2][4];
        let mut host = Host {
            loads: vec![(0x1175FB0, word(&c.inputs[3], 0)), (0x14D8000 + 0x1E8, word(&c.inputs[4], 0))],
            answers: vec![(0x609940, world)],
            ..Host::default()
        };
        s.lobby_clear_selection(&mut host);
        let exe = calls(&c.outputs[1], &[&[0], &[0; 5]]);
        same_calls(c.index, &exe, &[0x609940, 0x61C550], &[], &host.calls, &Bases { transport: 0, inner: 0 });
        assert_eq!(s.lobby.field_1bc, c.outputs[0][4], "case {} +0x1BC", c.index);
        if exe.iter().any(|x| x.stub == 1) { pinged += 1 }
    }
    assert!((pinged > 0) == (world != 0), "branches {pinged}");
}

#[test]
fn fn_006cbe80_lobby_clear_selection_world_found() {
    lobby_clear_selection_rows(include_str!("fn_vectors/006cbe80_obj.vec"), 32, 0x014D_8000);
}

#[test]
fn fn_006cbe80_lobby_clear_selection_world_missing() {
    lobby_clear_selection_rows(include_str!("fn_vectors/006cbe80_nil.vec"), 32, 0);
}

/// `0x6CC080`: `+0x15C` != 1 posts `{0x56, 1 at +8, 0 at +0xC}`; else `0x841330` (with a transport) and `+0x15C` = 0.
#[test]
fn fn_006cc080_lobby_ack() {
    let v = load(include_str!("fn_vectors/006cc080.vec"), "0x006cc080");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (29, 0));
    let (mut posted, mut forwarded, mut quiet) = (0, 0, 0);
    for c in ok {
        let transport = word(&c.inputs[3], 0);
        let mut s = Session::new();
        s.lobby.flag_15c = c.inputs[4][4];
        if transport != 0 {
            s.connection = Some(Connection { up: true, state: 2 });
        }
        let mut host = Host::default();
        s.lobby_ack(&mut host);
        let exe = calls(&c.outputs[1], &[&[16], &[0]]);
        same_calls(c.index, &exe, &[0x4BDDA0, 0x841330], &[], &host.calls, &Bases { transport, inner: 0 });
        assert_eq!(s.lobby.flag_15c, c.outputs[0][4], "case {} +0x15C", c.index);
        if exe.iter().any(|x| x.stub == 0) { posted += 1 } else if exe.is_empty() { quiet += 1 } else { forwarded += 1 }
    }
    assert!(posted > 0 && forwarded > 0 && quiet > 0, "branches {posted} {forwarded} {quiet}");
}

/// `0x6CC0E0`: the event `{0x58}` through `0x4BDDA0`.
#[test]
fn fn_006cc0e0_post_event_58() {
    let v = load(include_str!("fn_vectors/006cc0e0.vec"), "0x006cc0e0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (1, 0));
    let mut host = Host::default();
    Session::post_event_58(&mut host);
    same_calls(0, &calls(&ok[0].outputs[0], &[&[4]]), &[0x4BDDA0], &[], &host.calls, &Bases { transport: 0, inner: 0 });
    assert_eq!(host.calls.len(), 1);
}

/// `0x6CC110`: the event `{0x56, byte 0 at +8, arg at +0xC}` through `0x4BDDA0`.
#[test]
fn fn_006cc110_post_event_56() {
    let v = load(include_str!("fn_vectors/006cc110.vec"), "0x006cc110");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (12, 0));
    for c in ok {
        let mut host = Host::default();
        Session::post_event_56(&mut host, word(&c.inputs[0], 0));
        same_calls(c.index, &calls(&c.outputs[0], &[&[16]]), &[0x4BDDA0], &[], &host.calls, &Bases { transport: 0, inner: 0 });
        assert_eq!(host.calls.len(), 1);
    }
}

/// `0x6C9BE0`: `[0x17C0BC0]` == 1, a transport whose state is not 2: `0x96DAD0` answers an object (here `0x14D8100`) and its
/// vtable slot `+0x3C` (here the harness stub at `0xD200010`) is called with `ecx` = the object.
#[test]
fn fn_006c9be0_call_sdk_slot_3c() {
    let v = load(include_str!("fn_vectors/006c9be0.vec"), "0x006c9be0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (57, 0));
    let (mut sent, mut dropped) = (0, 0);
    for c in ok {
        let (s, mut host, b, _) = common(c);
        host.loads.push((0x14D8100, 0x14D8200));
        host.loads.push((0x14D8200 + 0x3C, 0xD20_0010));
        host.answers.push((0x96DAD0, 0x14D8100));
        s.call_sdk_slot_3c(&mut host);
        same_calls(c.index, &calls(&c.outputs[0], &[&[], &[0]]), &[0x96DAD0, 0xD20_0010], &[], &host.calls, &b);
        if host.calls.is_empty() { dropped += 1 } else { sent += 1 }
    }
    assert!(sent > 0 && dropped > 0, "branches {sent} {dropped}");
}

/// `0x6CA2A0`: see the spec; `slot` is what the vtable slot `+0x40` answers.
fn lobby_flag_sync_rows(text: &str, rows: usize, slot: u32) {
    let v = load(text, "0x006ca2a0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (rows, 0));
    let (mut sent, mut asked, mut dropped) = (0, 0, 0);
    for c in ok {
        let (mut s, mut host, b, first) = common(c);
        host.loads.push((0x14D8100, 0x14D8200));
        host.loads.push((0x14D8200 + 0x40, 0xD20_0010));
        host.answers.push((0x96DAC0, 0x14D8100));
        host.answers.push((0xD20_0010, slot));
        s.lobby.field_f125 = c.inputs[10][0];
        s.lobby_flag_sync(&mut host, first);
        let exe = calls(&c.outputs[2], &[&[], &[0], &[0, 0]]);
        same_calls(c.index, &exe, &[0x96DAC0, 0xD20_0010, 0x846D00], &[], &host.calls, &b);
        let (m, m2) = regions(c, &s);
        assert_eq!(m, c.outputs[0], "case {} +0x158..+0x1B8", c.index);
        assert_eq!(m2, c.inputs[9], "case {} +0x1B8..", c.index);
        assert_eq!(s.lobby.field_f125, c.outputs[1][0], "case {} +0xF125", c.index);
        if exe.iter().any(|x| x.stub == 2) { sent += 1 }
        if exe.iter().any(|x| x.stub == 1) { asked += 1 }
        if exe.is_empty() { dropped += 1 }
    }
    assert!(asked > 0 && dropped > 0 && (sent > 0) == (slot != 0), "branches {sent} {asked} {dropped}");
}

#[test]
fn fn_006ca2a0_lobby_flag_sync_slot_yes() {
    lobby_flag_sync_rows(include_str!("fn_vectors/006ca2a0_yes.vec"), 61, 1);
}

#[test]
fn fn_006ca2a0_lobby_flag_sync_slot_no() {
    lobby_flag_sync_rows(include_str!("fn_vectors/006ca2a0_no.vec"), 61, 0);
}

/// `0x6C9E70`: see the spec; `ask` is what `0x615680` answers.
fn quick_match_rows(text: &str, rows: usize, ask: u32) {
    let v = load(text, "0x006c9e70");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (rows, 0));
    let (mut asked, mut matched, mut told) = (0, 0, 0);
    for c in ok {
        let (mut s, mut host, b, _) = common(c);
        host.answers.push((0x615680, ask));
        s.quick_match(&mut host);
        let exe = calls(&c.outputs[3], &[&[0; 9], &[0], &[0]]);
        same_calls(c.index, &exe, &[0x615680, 0x6C9640, 0x844F60], &[], &host.calls, &b);
        let (m, m2) = regions(c, &s);
        assert_eq!(m, c.outputs[0], "case {} +0x158..+0x1B8", c.index);
        assert_eq!(m2, c.inputs[9], "case {} +0x1B8..", c.index);
        assert!(host.stores.iter().all(|(a, _)| *a == 0x1175FE4), "case {} a store elsewhere: {:x?}", c.index, host.stores);
        let res = host.stores.last().map_or(word(&c.inputs[10], 0), |(_, v)| *v);
        assert_eq!(res, word(&c.outputs[1], 0), "case {} [0x1175FE4]", c.index);
        if b.transport != 0 {
            assert_eq!(s.transport.phase, word(&c.outputs[2], 0x1C), "case {} transport +0x1C", c.index);
        }
        if exe.iter().any(|x| x.stub == 0) { asked += 1 }
        if exe.iter().any(|x| x.stub == 1) { matched += 1 }
        if exe.iter().any(|x| x.stub == 2) { told += 1 }
    }
    assert!(asked > 0 && matched > 0 && told > 0, "branches {asked} {matched} {told}");
}

#[test]
fn fn_006c9e70_quick_match_ask_1() {
    quick_match_rows(include_str!("fn_vectors/006c9e70_ask1.vec"), 63, 1);
}

#[test]
fn fn_006c9e70_quick_match_ask_0() {
    quick_match_rows(include_str!("fn_vectors/006c9e70_ask0.vec"), 63, 0);
}

/// `0x6CBAE0`: see the spec. Inputs: 1 the row, 2 the transport, 3 its inner object, 4 `+0x144`, 5 `+0x158..`, 6 `[0x1176054]`,
/// 7 the 8 bytes at `0x14DC590` (`[0x1176054]` + `0x3590`); the floats are all edge values, so NaNs and out-of-range values occur.
#[test]
fn fn_006cbae0_lobby_player_row() {
    let v = load(include_str!("fn_vectors/006cbae0.vec"), "0x006cbae0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (104, 0));
    let (mut equal, mut other_name, mut special, mut plain) = (0, 0, 0, 0);
    for c in ok {
        let mut s = session_from(&c.inputs[5], &[]);
        let transport = word(&c.inputs[4], 0);
        s.connection = Some(Connection { up: true, state: 2 });
        let mut host = Host { loads: vec![(0x1176054, word(&c.inputs[6], 0))], ..Host::default() };
        let row = &c.inputs[1];
        let named = s.lobby.name_178[0] != 0;
        s.leaderboard_player_row(&mut host, row);
        let exe = calls(&c.outputs[2], &[&[0, 0, 0], &[0, 0x40, 0, 0]]);
        same_calls(c.index, &exe, &[0x9EE8D8, 0x8468F0], &[0], &host.calls, &Bases { transport, inner: word(&c.inputs[2], 0x3C) });
        let memsets: Vec<&Call> = exe.iter().filter(|x| x.stub == 0).collect();
        assert_eq!(memsets.len(), usize::from(named), "case {} the name's memset", c.index);
        for m in &memsets {
            assert_eq!(m.words, [MANAGER + 0x178, 0, 0x40], "case {} the memset", c.index);
        }
        assert_eq!(s.lobby.name_178.iter().all(|b| *b == 0), named || c.inputs[5][0x20..0x60].iter().all(|b| *b == 0), "case {} the name", c.index);
        let (m, _) = regions_from(&c.inputs[5], &[], &s);
        assert_eq!(m[..0x20], c.outputs[0][..0x20], "case {} +0x158..+0x178", c.index);
        // without a name the exe leaves the 64 bytes at +0x178 alone (with one, its memset is the recording stub above)
        if !named {
            assert_eq!(m[0x20..], c.outputs[0][0x20..], "case {} +0x178..+0x1B8", c.index);
        }
        let mut rec = c.inputs[7].clone();
        for (addr, val) in &host.stores {
            let at = (addr - 0x14D_C590) as usize;
            rec[at..at + 4].copy_from_slice(&val.to_le_bytes());
        }
        assert_eq!(rec, c.outputs[1], "case {} the game record", c.index);
        match (named, f32::from_bits(word(row, 4)) == 0.0, !host.stores.is_empty()) {
            (true, true, _) => equal += 1,
            (true, false, _) => other_name += 1,
            (false, _, true) if &row[8..11] == b"BC\0" => special += 1,
            _ => plain += 1,
        }
    }
    assert!(equal > 0 && other_name > 0 && special > 0 && plain > 0, "branches {equal} {other_name} {special} {plain}");
}
