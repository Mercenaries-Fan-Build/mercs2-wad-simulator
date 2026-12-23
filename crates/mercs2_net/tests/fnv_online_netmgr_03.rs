//! Network-manager methods against the exe's own bytes (`tests/fn_vectors/<va>[_variant].yaml` -> `.vec`, written by
//! `mercs2_probe fn-vectors`): each test feeds a row's inputs to the port's own item and compares every captured output and
//! every call the exe made into its recording stubs.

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

    /// Every case of the file returned, and there are `rows` of them.
    pub fn all_returned(v: &Vectors, rows: usize) -> &[Case] {
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "a row did not return");
        assert_eq!(v.cases.len(), rows, "rows of the vectors file");
        &v.cases
    }

    /// The position of the argument `name` in the vectors file's `# args:` line.
    pub fn arg(v: &Vectors, name: &str) -> usize {
        let args = v.header("args").expect("args header");
        args.split(',').position(|a| a.split(':').next() == Some(name)).expect("argument is in the spec")
    }

    pub fn input<'a>(v: &Vectors, c: &'a Case, name: &str) -> &'a [u8] {
        &c.inputs[arg(v, name)]
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// The first word of argument `name`; 0 for a null pointer (an argument with no bytes).
    pub fn value(v: &Vectors, c: &Case, name: &str) -> u32 {
        let b = input(v, c, name);
        match b.len() {
            0 => 0,
            1 => u32::from(b[0]),
            _ => word(b, 0),
        }
    }

    /// One call a recording stub saw.
    pub struct Call {
        pub stub: u32,
        pub words: Vec<u32>,
        pub bytes: Vec<Vec<u8>>,
    }

    /// Decode a `calls` output by the header's `# stub:` lines (each argument a word, followed by its recorded bytes).
    pub fn calls(v: &Vectors, out: &[u8]) -> Vec<(u32, Call)> {
        // per stub: the address it replaces and each argument's recorded byte count
        let stubs: Vec<(u32, Vec<usize>)> = v
            .header
            .iter()
            .filter(|(k, _)| k == "stub")
            .map(|(_, line)| {
                let at = line.split_whitespace().find_map(|w| w.strip_prefix("at=0x")).expect("stub address");
                let args = line.split_whitespace().find_map(|w| w.strip_prefix("args=")).expect("stub args");
                let layout = args
                    .split(',')
                    .map(|a| match a.split_once(':').expect("name:layout").1 {
                        "word" => 0,
                        n => n.parse().expect("a byte count"),
                    })
                    .collect();
                (u32::from_str_radix(at, 16).expect("hex address"), layout)
            })
            .collect();
        let n = word(out, 0) as usize;
        // a call takes at least its stub index and return address, so the output's length bounds the count
        assert!(n <= (out.len() - 4) / 8, "a calls output of {} bytes cannot hold {n} calls", out.len());
        let mut at = 4;
        let mut list = Vec::with_capacity(n);
        for _ in 0..n {
            let stub = word(out, at);
            at += 8;
            let (target, layout) = &stubs[stub as usize];
            let (mut words, mut bytes) = (Vec::new(), Vec::new());
            for &len in layout {
                words.push(word(out, at));
                at += 4;
                bytes.push(out[at..at + len].to_vec());
                at += len;
            }
            list.push((*target, Call { stub, words, bytes }));
        }
        assert_eq!(at, out.len(), "the calls output is decoded to its end");
        list
    }
}

use mercs2_formats::fn_vectors::{Case, Vectors};
use mercs2_net::session::{Connection, NetArg, NetHost, RECORD_SIZE, Session};
use support::{Call, all_returned, calls, input, load, value, word};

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

/// What an argument that is not a plain word has to equal in the exe's call.
#[derive(Default)]
struct Bases {
    transport: u32,
    inner: u32,
}

/// The port's calls against the exe's, in order: the same target, argument count and arguments. A record is compared as the
/// whole buffer the exe recorded: the bytes the port writes, and zero everywhere else (the exe's stack is zero where it
/// writes nothing). A record the exe's stub did not dereference (no recorded bytes) is left to the caller.
fn same_calls(case: u32, exe: &[(u32, Call)], mine: &[(u32, Vec<Rec>)], b: &Bases) {
    let targets: Vec<u32> = exe.iter().map(|c| c.0).collect();
    let ported: Vec<u32> = mine.iter().map(|c| c.0).collect();
    assert_eq!(ported, targets, "case {case}: the calls, in order");
    for ((target, e), (_, args)) in exe.iter().zip(mine) {
        assert_eq!(args.len(), e.words.len(), "case {case}: {target:#x} (stub {}) argument count", e.stub);
        for (i, a) in args.iter().enumerate() {
            let (w, bytes) = (e.words[i], &e.bytes[i]);
            match a {
                Rec::Word(v) => assert_eq!(*v, w, "case {case}: {target:#x} argument {i}"),
                Rec::Manager => panic!("case {case}: no method here passes the manager"),
                Rec::Transport => assert_eq!(w, b.transport, "case {case}: {target:#x} argument {i} the transport"),
                Rec::Inner(o) => assert_eq!(w, b.inner + o, "case {case}: {target:#x} argument {i} the inner object + {o:#x}"),
                Rec::Bytes(v) => {
                    assert!(v.len() < bytes.len(), "case {case}: {target:#x} argument {i} is longer than the stub recorded");
                    assert_eq!(&bytes[..v.len()], &v[..], "case {case}: {target:#x} argument {i} string");
                    assert_eq!(bytes[v.len()], 0, "case {case}: {target:#x} argument {i} NUL");
                }
                Rec::Record(fields) => {
                    if bytes.is_empty() {
                        continue;
                    }
                    let mut whole = vec![0u8; bytes.len()];
                    for (off, width, val) in fields {
                        let (o, w) = (*off as usize, *width as usize);
                        whole[o..o + w].copy_from_slice(&val.to_le_bytes()[..w]);
                    }
                    assert_eq!(&whole, bytes, "case {case}: {target:#x} argument {i} record");
                }
            }
        }
    }
}

/// The transport of a case (`trn` with its up flag at `+9` and the object at `+0x3C`, `stt`, with its state at `+0x24`):
/// absent when the pointer is null. Returns the addresses the exe had.
fn connect(v: &Vectors, c: &Case, s: &mut Session, pointer: u32) -> Bases {
    if pointer == 0 {
        return Bases::default();
    }
    let trn = input(v, c, "trn");
    s.connection = Some(Connection { mode: value(v, c, "g_mode"), up: trn[9] != 0, state: word(input(v, c, "stt"), 0x24) });
    Bases { transport: pointer, inner: word(trn, 0x3C) }
}

/// The globals `ready` and the mode tests read.
fn globals(v: &Vectors, c: &Case) -> Vec<(u32, u32)> {
    vec![(0xDFBD74, value(v, c, "g_net")), (0x17C0BC8, value(v, c, "g_mode"))]
}

/// `[0x1175FE4]` as the port's stores leave it.
fn result_word(before: &[u8], host: &Host) -> Vec<u8> {
    let mut r = word(before, 0);
    for (a, val) in &host.stores {
        assert_eq!(*a, 0x117_5FE4, "a store to another global");
        r = *val;
    }
    r.to_le_bytes().to_vec()
}

/// `0x6C8A20`, the two bytes `Session::reset` sets besides the fields the earlier test compares: `+0x1BD` = 0 and `+0xF18A` = 1
/// (the vectors file captures the manager's bytes from `+0x1B8` and the byte at `+0xF18A`). The transport's fields go back
/// to their defaults.
#[test]
fn fn_006c8a20_reset_bytes_1bd_and_f18a() {
    let v = load(include_str!("fn_vectors/006c8a20.vec"), "0x006c8a20");
    for c in all_returned(&v, 5) {
        let mut s = Session::new();
        s.lobby.field_1bd = input(&v, c, "g_m2")[5];
        s.lobby.field_f18a = 0;
        s.transport.phase = 0xB;
        s.transport.inner_ready = 1;
        s.reset();
        assert_eq!(c.outputs[2][5], s.lobby.field_1bd, "case {}: +0x1BD", c.index);
        assert_eq!(c.outputs[4], [s.lobby.field_f18a], "case {}: +0xF18A", c.index);
        assert_eq!((s.transport.phase, s.transport.inner_ready), (0, 0), "the transport's fields");
    }
    assert_eq!(Session::new().lobby.field_f18a, 1);
}

/// `0x6CC520`: the two events' posts, and the byte at `+0xF18A` set to 1.
#[test]
fn fn_006cc520_connect_events_store() {
    let v = load(include_str!("fn_vectors/006cc520_flag.vec"), "0x006cc520");
    let (mut both, mut one) = (0, 0);
    for c in all_returned(&v, 4) {
        let mut s = Session::new();
        s.lobby.field_f18a = input(&v, c, "flag")[0];
        let w = |n| value(&v, c, n);
        let events = s.connect_events(w("arg3"), w("arg4"), input(&v, c, "name"), w("arg9"), w("arg10"), w("arg11"));
        assert_eq!(c.outputs[0], [s.lobby.field_f18a], "case {}: +0xF18A", c.index);
        let exe: Vec<u32> = calls(&v, &c.outputs[1]).iter().map(|c| c.0).collect();
        let mine: Vec<u32> = events.iter().map(|e| e.post().address()).collect();
        assert_eq!(mine, exe, "case {}: the posts", c.index);
        if events.len() == 2 { both += 1 } else { one += 1 }
    }
    assert!(both > 0 && one > 0);
}

/// `0x6CCA60`: `strncpy` of the name into `+0xF0E5`, 0x3F bytes, nothing else written.
#[test]
fn fn_006cca60_set_guest_name() {
    let v = load(include_str!("fn_vectors/006cca60.vec"), "0x006cca60");
    let mut lengths = Vec::new();
    for c in all_returned(&v, 3) {
        let mut s = Session::new();
        s.player2_name = "before".into();
        s.set_guest_name(input(&v, c, "name"));
        let mut mgr = input(&v, c, "mgr").to_vec();
        let mut field = [0u8; 0x3F];
        let name: Vec<u8> = s.player2_name.chars().map(|c| c as u8).collect();
        field[..name.len()].copy_from_slice(&name);
        mgr[0xF0E5..0xF0E5 + 0x3F].copy_from_slice(&field);
        assert_eq!(c.outputs[0], mgr, "case {}: the manager", c.index);
        lengths.push(name.len());
    }
    assert_eq!(lengths, [0, 8, 0x3F]);
}

/// `0x6CC170`: with `+0x15C` == 1 the transport is left (`0x841330`) and the byte cleared.
#[test]
fn fn_006cc170_end_pending() {
    let v = load(include_str!("fn_vectors/006cc170.vec"), "0x006cc170");
    let mut counts = [0; 3];
    for c in all_returned(&v, 6) {
        let mgr = input(&v, c, "mgr");
        let pointer = word(mgr, 0x144);
        let mut s = Session::new();
        if pointer != 0 {
            s.connection = Some(Connection { mode: 1, up: true, state: 2 });
        }
        s.lobby.flag_15c = mgr[0x15C];
        let mut host = Host::default();
        s.end_pending(&mut host);
        let mut after = mgr.to_vec();
        after[0x15C] = s.lobby.flag_15c;
        assert_eq!(c.outputs[0], after, "case {}: the manager", c.index);
        same_calls(c.index, &calls(&v, &c.outputs[1]), &host.calls, &Bases { transport: pointer, inner: 0 });
        counts[if mgr[0x15C] != 1 { 0 } else if host.calls.is_empty() { 1 } else { 2 }] += 1;
    }
    assert!(counts.iter().all(|n| *n > 0), "the three branches: {counts:?}");
}

/// `0x6CAEA0`: `+0xF125` cleared in mode 1; event `0x39` when the guard and the record's byte hold.
#[test]
fn fn_006caea0_report_member() {
    let v = load(include_str!("fn_vectors/006caea0.vec"), "0x006caea0");
    let (mut posted, mut quiet) = (0, 0);
    for c in all_returned(&v, 52) {
        let mut s = Session::new();
        let b = connect(&v, c, &mut s, value(&v, c, "g_tr"));
        s.enabled = value(&v, c, "g_en") != 0;
        s.lobby.field_f125 = input(&v, c, "g_f125")[0];
        let mut host = Host { loads: globals(&v, c), ..Host::default() };
        s.report_member(&mut host, input(&v, c, "record")[0x47]);
        assert_eq!(c.outputs[0], [s.lobby.field_f125], "case {}: +0xF125", c.index);
        same_calls(c.index, &calls(&v, &c.outputs[1]), &host.calls, &b);
        if host.calls.is_empty() { quiet += 1 } else { posted += 1 }
    }
    assert!(posted > 0 && quiet > 0, "both branches: {posted} {quiet}");
}

/// `0x6CADD0`: event `0x52`, then the question box or `0x843F60`.
#[test]
fn fn_006cadd0_open_online_lobby() {
    let mut seen = std::collections::BTreeSet::new();
    for (text, rows, answer) in [(include_str!("fn_vectors/006cadd0_ask1.vec"), 36, 1), (include_str!("fn_vectors/006cadd0_ask0.vec"), 3, 0)] {
        let v = load(text, "0x006cadd0");
        for c in all_returned(&v, rows) {
            let mut s = Session::new();
            let b = connect(&v, c, &mut s, value(&v, c, "g_tr"));
            s.enabled = value(&v, c, "g_en") != 0;
            let mut loads = globals(&v, c);
            loads.push((0x17C_0DE9, value(&v, c, "g_de9")));
            let mut host = Host { loads, answers: vec![(0x615680, answer)], ..Host::default() };
            s.open_online_lobby(&mut host);
            assert_eq!(c.outputs[0], result_word(input(&v, c, "g_res"), &host), "case {}: [0x1175FE4]", c.index);
            same_calls(c.index, &calls(&v, &c.outputs[1]), &host.calls, &b);
            seen.insert((host.calls.len(), host.calls.last().expect("the post at least").0, host.stores.len()));
        }
    }
    // the box with and without its store, the lobby entry, and the entry held back by [0x17C0DE9]
    assert_eq!(seen.len(), 4, "{seen:?}");
}

/// A manager buffer with the port's records written where `this` = manager + `0x1C` puts them (`this+0x1AC`, count at
/// `this+0x1A8`).
fn with_records(mgr: &[u8], s: &Session) -> Vec<u8> {
    let mut mgr = mgr.to_vec();
    mgr[0x1A8..0x1AC].copy_from_slice(&(s.records.len() as u32).to_le_bytes());
    for (i, r) in s.records.iter().enumerate() {
        mgr[0x1AC + i * RECORD_SIZE..][..RECORD_SIZE].copy_from_slice(r);
    }
    mgr
}

/// The session with the records a case's manager buffer holds: the count is 0..=2 in every spec.
fn session_with_records(mgr: &[u8], case: u32) -> Session {
    let n = word(mgr, 0x1A8) as usize;
    assert!(n <= 2, "case {case}: {n} records");
    let mut s = Session::new();
    s.records = (0..n).map(|i| mgr[0x1AC + i * RECORD_SIZE..][..RECORD_SIZE].try_into().expect("a record")).collect();
    s
}

/// `0x6CC690`: the record appended and event `0x5C`.
#[test]
fn fn_006cc690_add_listed_game() {
    let v = load(include_str!("fn_vectors/006cc690.vec"), "0x006cc690");
    for c in all_returned(&v, 15) {
        let mgr = input(&v, c, "mgr");
        let mut s = session_with_records(mgr, c.index);
        let mut args = [0u32; 15];
        for i in [0, 2, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14] {
            args[i] = value(&v, c, &format!("a{i}"));
        }
        let mut host = Host::default();
        s.add_listed_game(&mut host, &args, input(&v, c, "a1"), input(&v, c, "a3"), input(&v, c, "a4"));
        assert_eq!(c.outputs[0], with_records(mgr, &s), "case {}: the manager", c.index);
        same_calls(c.index, &calls(&v, &c.outputs[1]), &host.calls, &Bases::default());
    }
}

/// `0x6CC240`: the refusal box, the callee's veto, and the record with the built event.
#[test]
fn fn_006cc240_join_listed_game() {
    let mut seen = std::collections::BTreeSet::new();
    for (text, rows, answer) in [(include_str!("fn_vectors/006cc240_yes.vec"), 14, 1), (include_str!("fn_vectors/006cc240_no.vec"), 4, 0)] {
        let v = load(text, "0x006cc240");
        for c in all_returned(&v, rows) {
            let mgr = input(&v, c, "mgr");
            let mut s = session_with_records(mgr, c.index);
            let exe = calls(&v, &c.outputs[2]);
            let mut args = [0u32; 16];
            for i in [2, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15] {
                args[i] = value(&v, c, &format!("a{i}"));
            }
            // the pointer words (arguments 0, 1, 3, 4) are the emulator's addresses: taken from the exe's own calls
            if let Some((_, build)) = exe.iter().find(|c| c.0 == 0x6B3710) {
                args[0] = build.words[0];
                for i in [1, 3, 4] {
                    args[i] = build.words[i + 1];
                }
            }
            if let Some((_, gate)) = exe.iter().find(|c| c.0 == 0x6B5840) {
                args[3] = gate.words[1];
            }
            let a0 = input(&v, c, "a0");
            let flags = value(&v, c, "g_flags");
            let loads = vec![
                (0x117_5CDC, flags),
                (flags.wrapping_add(0x61), u32::from(input(&v, c, "flags")[0x61])),
                (0x117_613C, value(&v, c, "g_eax")),
            ];
            let mut host = Host { loads, answers: vec![(0x6B5840, answer), (0x615680, answer), (0x6B3710, 0xAB_CDE0)], ..Host::default() };
            let before = s.records.len();
            s.join_listed_game(&mut host, &args, a0.first().copied(), [input(&v, c, "a1"), input(&v, c, "a3"), input(&v, c, "a4")]);
            assert_eq!(c.outputs[0], with_records(mgr, &s), "case {}: the manager", c.index);
            assert_eq!(c.outputs[1], result_word(input(&v, c, "g_res"), &host), "case {}: [0x1175FE4]", c.index);
            // the builder's buffer argument is an address on the exe's stack: the port's list leaves it out
            let exe: Vec<(u32, Call)> = exe
                .into_iter()
                .map(|(t, mut call)| {
                    if t == 0x6B3710 {
                        call.words.remove(1);
                        call.bytes.remove(1);
                    }
                    (t, call)
                })
                .collect();
            same_calls(c.index, &exe, &host.calls, &Bases::default());
            seen.insert((host.calls.iter().map(|c| c.0).collect::<Vec<_>>(), s.records.len() - before, host.stores.len()));
        }
    }
    // the box (stored or not), the veto, the record with and without the gate, and the post without a record
    assert_eq!(seen.len(), 6, "{seen:?}");
}

/// `0x6CA9E0`: the unlock box, or the code filtered through `isalnum` and handed to `0x846990`.
#[test]
fn fn_006ca9e0_redeem_code() {
    let (mut boxed, mut redeemed, mut quiet) = (0, 0, 0);
    let mut bytes_seen = [false; 256];
    for (text, rows, answer) in [(include_str!("fn_vectors/006ca9e0_ask1.vec"), 13, 1), (include_str!("fn_vectors/006ca9e0_ask0.vec"), 2, 0)] {
        let v = load(text, "0x006ca9e0");
        for c in all_returned(&v, rows) {
            let mgr = input(&v, c, "mgr");
            let mut s = Session::new();
            let b = connect(&v, c, &mut s, word(mgr, 0x144));
            s.enabled = mgr[0x158] != 0;
            s.lobby.field_1bd = mgr[0x1BD];
            let code = input(&v, c, "code");
            let mut host = Host { loads: globals(&v, c), answers: vec![(0x615680, answer)], ..Host::default() };
            s.redeem_code(&mut host, code);
            assert_eq!(c.outputs[0], result_word(input(&v, c, "g_res"), &host), "case {}: [0x1175FE4]", c.index);
            assert_eq!(c.outputs[1], mgr, "case {}: the manager is not written", c.index);
            same_calls(c.index, &calls(&v, &c.outputs[2]), &host.calls, &b);
            match host.calls.first().map(|c| c.0) {
                Some(0x615680) => boxed += 1,
                Some(_) => {
                    redeemed += 1;
                    for byte in code.iter().take_while(|b| **b != 0) {
                        bytes_seen[usize::from(*byte)] = true;
                    }
                }
                None => quiet += 1,
            }
        }
    }
    assert!(boxed > 0 && redeemed > 0 && quiet > 0, "the branches: {boxed} {redeemed} {quiet}");
    assert!(bytes_seen[1..].iter().all(|b| *b), "every byte 1..=255 went through the filter");
}

/// `0x6CA880`: the leaderboard page request: the list invoke, the three fields and the calls.
#[test]
fn fn_006ca880_request_leaderboard_page() {
    let v = load(include_str!("fn_vectors/006ca880.vec"), "0x006ca880");
    let (mut listed, mut plain, mut quiet) = (0, 0, 0);
    for c in all_returned(&v, 74) {
        let mgr = input(&v, c, "mgr");
        let mut s = Session::new();
        let b = connect(&v, c, &mut s, word(mgr, 0x144));
        s.enabled = mgr[0x158] != 0;
        s.lobby.field_170 = word(mgr, 0x170);
        s.lobby.field_174 = word(mgr, 0x174);
        s.lobby.field_1b8 = word(mgr, 0x1B8);
        s.lobby.field_1bc = mgr[0x1BC];
        let mut loads = globals(&v, c);
        loads.push((0x117_5FB0, value(&v, c, "g_world")));
        loads.push((0x14D_81E8, value(&v, c, "g_obj")));
        let mut host = Host { loads, answers: vec![(0x609940, 0x14D_8000)], ..Host::default() };
        s.request_leaderboard_page(&mut host, value(&v, c, "arg0"));
        let mut after = mgr.to_vec();
        after[0x174..0x178].copy_from_slice(&s.lobby.field_174.to_le_bytes());
        after[0x1BC] = s.lobby.field_1bc;
        assert_eq!(c.outputs[0], after, "case {}: the manager", c.index);
        let exe = calls(&v, &c.outputs[2]);
        // 0x401860 builds the array the list is written into: the compiler's array-constructor helper, not a call of the port's
        let mut array = None;
        let exe: Vec<(u32, Call)> = exe
            .into_iter()
            .filter(|(t, call)| {
                if *t == 0x40_1860 {
                    assert_eq!(&call.words[1..], &[0x10, 2, 0x6C_EA50], "case {}: two arguments of 0x10 bytes", c.index);
                    array = Some(call.words[0]);
                }
                *t != 0x40_1860
            })
            .collect();
        let mut mine = host.calls.clone();
        if let Some(address) = array {
            assert_eq!(address, 0x0F0E_FFD8, "case {}: where the spec reads the list", c.index);
            let at = mine.iter().position(|c| c.0 == 0x61C550).expect("the list invoke");
            let Rec::Record(fields) = mine[at].1[0].clone() else { panic!("case {}: the first invoke takes the list", c.index) };
            let mut list = [0u8; 0x20];
            for (off, width, val) in fields {
                list[off as usize..(off + u32::from(width)) as usize].copy_from_slice(&val.to_le_bytes()[..usize::from(width)]);
            }
            assert_eq!(c.outputs[1], list, "case {}: the invoke list", c.index);
            mine[at].1[0] = Rec::Word(address);
            listed += 1;
        } else if mine.len() > 1 {
            plain += 1;
        } else {
            quiet += 1;
        }
        same_calls(c.index, &exe, &mine, &b);
    }
    assert!(listed > 0 && plain > 0 && quiet > 0, "the branches: {listed} {plain} {quiet}");
}
