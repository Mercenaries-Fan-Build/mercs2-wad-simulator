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
                // a stub with no argument has nothing after `args=`
                let args = line.split_whitespace().find_map(|w| w.strip_prefix("args=")).unwrap_or("");
                let layout = args
                    .split(',')
                    .filter(|a| !a.is_empty())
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
    byte_stores: Vec<(u32, u8)>,
}

impl NetHost for Host {
    fn load(&mut self, addr: u32, size: u8) -> u32 {
        let v = self.loads.iter().find(|(a, _)| *a == addr).unwrap_or_else(|| panic!("the method loaded {addr:#x}, which the case does not give")).1;
        if size == 1 { v & 0xFF } else { v }
    }
    fn store(&mut self, addr: u32, value: u32) {
        self.stores.push((addr, value));
    }
    fn store_byte(&mut self, addr: u32, value: u8) {
        self.byte_stores.push((addr, value));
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
                // a buffer the callee reads whole
                Rec::Bytes(v) if v.len() == bytes.len() && !v.is_empty() => assert_eq!(v, bytes, "case {case}: {target:#x} argument {i} buffer"),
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

/// The exe's calls without those to `0x401860`, the compiler's array-constructor helper that builds an invoke list's
/// elements (`array`, element size `0x10`, `count`, the element constructor `0x6CEA50`), and the address it built at.
fn without_array_helper(case: u32, exe: Vec<(u32, Call)>, count: u32) -> (Vec<(u32, Call)>, Option<u32>) {
    let mut array = None;
    let exe = exe
        .into_iter()
        .filter(|(t, call)| {
            if *t == 0x40_1860 {
                assert_eq!(&call.words[1..], &[0x10, count, 0x6C_EA50], "case {case}: the array helper's words");
                array = Some(call.words[0]);
            }
            *t != 0x40_1860
        })
        .collect();
    (exe, array)
}

/// When a `0x61C550` call of the port's passes a list, compare it with the bytes the exe left at `address` (the list the
/// vectors file captured: zero wherever the exe writes nothing), and put the address the exe passed in its place. Says
/// whether there was a list.
fn match_list(case: u32, mine: &mut [(u32, Vec<Rec>)], captured: &[u8], address: u32) -> bool {
    for (target, args) in mine.iter_mut() {
        if *target != 0x61C550 {
            continue;
        }
        let Rec::Record(fields) = args[0].clone() else { continue };
        let mut list = vec![0u8; captured.len()];
        for (off, width, val) in fields {
            list[off as usize..(off + u32::from(width)) as usize].copy_from_slice(&val.to_le_bytes()[..usize::from(width)]);
        }
        assert_eq!(captured, list, "case {case}: the invoke list");
        args[0] = Rec::Word(address);
        return true;
    }
    false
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

/// `0x6C8A20`: the byte `+0xF139` and the two blocks `+0xD9C8` and `+0xF149` the reset clears (the exe's `memset`s).
#[test]
fn fn_006c8a20_reset_blocks() {
    let v = load(include_str!("fn_vectors/006c8a20_f139.vec"), "0x006c8a20");
    for c in all_returned(&v, 2) {
        let mut s = Session::new();
        s.lobby.field_f139 = input(&v, c, "g_f139")[0];
        s.lobby.block_d9c8 = [0xAA; 0x98];
        s.lobby.name_f149 = [0xAA; 0x40];
        s.reset();
        assert_eq!(c.outputs[0], [s.lobby.field_f139], "case {}: +0xF139", c.index);
        let cleared: Vec<(u32, u32)> = calls(&v, &c.outputs[1]).iter().map(|(_, k)| (k.words[0] - 0x14C_F228, k.words[2])).collect();
        for (offset, block) in [(0xD9C8, &s.lobby.block_d9c8[..]), (0xF149, &s.lobby.name_f149[..])] {
            assert!(cleared.contains(&(offset, block.len() as u32)), "case {}: memset of +{offset:#x}", c.index);
            assert!(block.iter().all(|b| *b == 0), "case {}: the port clears +{offset:#x}", c.index);
        }
    }
}

/// `0x6CCA30`: the byte `+0x1BD` takes the second word's low byte when the guard holds.
#[test]
fn fn_006cca30_set_unlock_done() {
    let v = load(include_str!("fn_vectors/006cca30.vec"), "0x006cca30");
    let (mut stored, mut kept) = (0, 0);
    for c in all_returned(&v, 41) {
        let mut s = Session::new();
        let before = input(&v, c, "g_byte")[0];
        s.lobby.field_1bd = before;
        let mut host = Host { loads: globals(&v, c), ..Host::default() };
        s.set_unlock_done(&mut host, value(&v, c, "a0"), value(&v, c, "a1"));
        assert_eq!(c.outputs[0], [s.lobby.field_1bd], "case {}: +0x1BD", c.index);
        if s.lobby.field_1bd == before { kept += 1 } else { stored += 1 }
    }
    assert!(stored > 0 && kept > 0, "both branches: {stored} {kept}");
}

/// `0x6CCA80`: `+0xF125` read and cleared, the formatted text handed to `0x60A120`, player 2's name cleared.
#[test]
fn fn_006cca80_drop_guest() {
    let v = load(include_str!("fn_vectors/006cca80.vec"), "0x006cca80");
    let mut lengths = Vec::new();
    for c in all_returned(&v, 4) {
        let mut s = Session::new();
        s.player2_name = "someone".into();
        s.lobby.field_f125 = input(&v, c, "g_byte")[0];
        let mut loads = vec![(0xDF_BD78, value(&v, c, "g_on"))];
        loads.extend(input(&v, c, "g_name").iter().enumerate().map(|(i, b)| (0xED_B1D8 + i as u32, u32::from(*b))));
        let mut host = Host { loads, ..Host::default() };
        s.drop_guest(&mut host);
        assert_eq!(c.outputs[0], [s.lobby.field_f125], "case {}: +0xF125", c.index);
        let mut exe = calls(&v, &c.outputs[1]);
        let (target, clear) = exe.pop().expect("the memset");
        assert_eq!(target, 0x9E_E8D8, "case {}: the memset is last", c.index);
        assert_eq!(clear.words, [0x14DE30D, 0, 0x40], "case {}: memset(+0xF0E5, 0, 0x40)", c.index);
        assert_eq!(s.player2_name, "", "case {}: player 2's name", c.index);
        lengths.push(exe.first().map(|(_, k)| k.bytes[0].iter().position(|b| *b == 0).expect("a NUL")));
        same_calls(c.index, &exe, &host.calls, &Bases::default());
    }
    assert_eq!(lengths, [Some(21), Some(0x7F), Some(13), None],"a short name, a cut one, an empty one, no log");
}

/// `0x6CC4D0`: the queue entry, or the two bytes.
#[test]
fn fn_006cc4d0_post_front_end_message_11() {
    let v = load(include_str!("fn_vectors/006cc4d0.vec"), "0x006cc4d0");
    let (mut queued, mut full, mut off) = (0, 0, 0);
    for c in all_returned(&v, 33) {
        let flags = value(&v, c, "g_flags");
        let loads = vec![
            (0x117_5CDC, flags),
            (flags.wrapping_add(0x61), u32::from(input(&v, c, "flags")[0x61])),
            (0x117_5FEC, value(&v, c, "g_count")),
        ];
        let mut host = Host { loads, ..Host::default() };
        Session::post_front_end_message_11(&mut host);
        let mut count = value(&v, c, "g_count");
        let mut queue = input(&v, c, "g_queue").to_vec();
        for (a, val) in &host.stores {
            if *a == 0x117_5FEC {
                count = *val;
            } else {
                let at = a.checked_sub(0xED_B110).expect("a store into the queue") as usize;
                queue[at..at + 4].copy_from_slice(&val.to_le_bytes());
            }
        }
        let byte = |addr: u32, name: &str| {
            host.byte_stores.iter().find(|(a, _)| *a == addr).map_or(input(&v, c, name)[0], |(_, b)| *b)
        };
        assert_eq!(c.outputs[0], count.to_le_bytes(), "case {}: the count", c.index);
        assert_eq!(c.outputs[1], queue, "case {}: the queue", c.index);
        assert_eq!(c.outputs[2], [byte(0xCF_B58B, "g_b58b")], "case {}: [0xCFB58B]", c.index);
        assert_eq!(c.outputs[3], [byte(0x117_5FBF, "g_fbf")], "case {}: [0x1175FBF]", c.index);
        if !host.byte_stores.is_empty() { off += 1 } else if host.stores.is_empty() { full += 1 } else { queued += 1 }
    }
    assert!(queued > 0 && full > 0 && off > 0, "the branches: {queued} {full} {off}");
}

/// `0x6CAB40`: `0x96DAD0`'s object, its slot `+0xC`, and `0x844810` on an answer of 5.
#[test]
fn fn_006cab40_check_session_state() {
    let mut lengths = std::collections::BTreeSet::new();
    for (text, rows, answer) in [(include_str!("fn_vectors/006cab40.vec"), 7, 5), (include_str!("fn_vectors/006cab40_other.vec"), 1, 4)] {
        let v = load(text, "0x006cab40");
        for c in all_returned(&v, rows) {
            let mut s = Session::new();
            let b = connect(&v, c, &mut s, value(&v, c, "g_tr"));
            s.enabled = value(&v, c, "g_en") != 0;
            let vtable = value(&v, c, "g_obj");
            let mut loads = globals(&v, c);
            loads.extend([(0x14D_8000, vtable), (vtable.wrapping_add(0xC), 0x0D20_0010)]);
            let mut host = Host { loads, answers: vec![(0x96DAD0, 0x14D_8000), (0x0D20_0010, answer)], ..Host::default() };
            s.check_session_state(&mut host);
            same_calls(c.index, &calls(&v, &c.outputs[0]), &host.calls, &b);
            lengths.insert(host.calls.len());
        }
    }
    assert_eq!(lengths.into_iter().collect::<Vec<_>>(), [0, 2, 3]);
}

/// `0x6CAB90`: the block at `+0xD9C8` filled and handed to `0x8413C0`.
#[test]
fn fn_006cab90_publish_session() {
    let v = load(include_str!("fn_vectors/006cab90.vec"), "0x006cab90");
    let (mut published, mut quiet) = (0, 0);
    for c in all_returned(&v, 3) {
        let mgr = input(&v, c, "mgr");
        let mut s = Session::new();
        let b = connect(&v, c, &mut s, word(mgr, 0x144));
        s.enabled = mgr[0x158] != 0;
        s.transport.field_7448 = input(&v, c, "trn")[0x7448];
        s.lobby.block_d9c8.copy_from_slice(&mgr[0xD9C8..0xD9C8 + 0x98]);
        s.lobby.name_f149.copy_from_slice(&mgr[0xF149..0xF149 + 0x40]);
        let game = value(&v, c, "g_game");
        let mut loads = globals(&v, c);
        loads.push((0x117_6054, game));
        loads.extend([0x28, 0x2C, 0x30].map(|at| (game + at, word(input(&v, c, "game"), at as usize))));
        let mut host = Host { loads, ..Host::default() };
        s.publish_session(&mut host, value(&v, c, "a0"));
        let mut after = mgr.to_vec();
        after[0xD9C8..0xD9C8 + 0x98].copy_from_slice(&s.lobby.block_d9c8);
        assert_eq!(c.outputs[0], after, "case {}: the manager", c.index);
        same_calls(c.index, &calls(&v, &c.outputs[1]), &host.calls, &b);
        if host.calls.is_empty() { quiet += 1 } else { published += 1 }
    }
    assert!(published > 0 && quiet > 0, "both branches: {published} {quiet}");
}

/// `0x6CAC70`: the sign-in's two outcomes.
#[test]
fn fn_006cac70_sign_in_result() {
    let mut seen = std::collections::BTreeSet::new();
    for (text, rows, string, answer) in [
        (include_str!("fn_vectors/006cac70_yes.vec"), 10, 0x00AB_C123, 1),
        (include_str!("fn_vectors/006cac70_no.vec"), 2, 0, 0),
    ] {
        let v = load(text, "0x006cac70");
        for c in all_returned(&v, rows) {
            let pointer = value(&v, c, "g_tr");
            let trn = input(&v, c, "trn");
            let mut s = Session::new();
            let mut b = Bases::default();
            if pointer != 0 {
                s.connection = Some(Connection { mode: 1, up: true, state: 0 });
                s.transport.phase = word(trn, 0x1C);
                s.transport.inner_ready = input(&v, c, "stt")[8];
                b.transport = pointer;
            }
            s.enabled = input(&v, c, "g_en")[0] != 0;
            s.lobby.flag_15c = input(&v, c, "g_15c")[0];
            s.lobby.field_f139 = input(&v, c, "g_f139")[0];
            let loads = vec![
                (0x17C0BC8, value(&v, c, "g_mode")),
                (0xDF_BD8A, value(&v, c, "g_8a")),
                (0x117_5FB0, value(&v, c, "g_world")),
                (0x14D_81E8, value(&v, c, "g_obj")),
            ];
            let answers = vec![(0x464230, string), (0x609940, 0x14D_8000), (0x615680, answer)];
            let mut host = Host { loads, answers, ..Host::default() };
            s.sign_in_result(&mut host, input(&v, c, "a0")[0]);
            // the bytes the exe did not reach keep their input
            assert_eq!(c.outputs[0], [u8::from(s.enabled)], "case {}: +0x158", c.index);
            assert_eq!(c.outputs[1], [s.lobby.flag_15c], "case {}: +0x15C", c.index);
            assert_eq!(c.outputs[2], [s.lobby.field_f139], "case {}: +0xF139", c.index);
            assert_eq!(c.outputs[3], result_word(input(&v, c, "g_res"), &host), "case {}: [0x1175FE4]", c.index);
            if pointer != 0 {
                let mut after = trn.to_vec();
                after[0x1C..0x20].copy_from_slice(&s.transport.phase.to_le_bytes());
                assert_eq!(c.outputs[4], after, "case {}: the transport", c.index);
            }
            let mut mine = host.calls.clone();
            let listed = match_list(c.index, &mut mine, &c.outputs[5], 0x0F0E_FFE8);
            same_calls(c.index, &calls(&v, &c.outputs[6]), &mine, &b);
            seen.insert((mine.iter().map(|c| c.0).collect::<Vec<_>>(), listed, host.stores.len()));
        }
    }
    assert!(seen.iter().any(|s| s.1) && seen.iter().any(|s| s.0.is_empty()) && seen.len() >= 7, "the branches: {}", seen.len());
}

/// `0x6CC1A0`: `pleaseWaitStop`, then `ViewEATerms` for a set first word.
#[test]
fn fn_006cc1a0_view_terms() {
    let v = load(include_str!("fn_vectors/006cc1a0.vec"), "0x006cc1a0");
    let mut seen = std::collections::BTreeSet::new();
    for c in all_returned(&v, 42) {
        let loads = vec![(0x117_5FB0, value(&v, c, "g_world")), (0x14D_81E8, value(&v, c, "g_obj"))];
        let mut host = Host { loads, answers: vec![(0x609940, 0x14D_8000)], ..Host::default() };
        Session::view_terms(&mut host, value(&v, c, "a0"), value(&v, c, "a1"));
        let (exe, array) = without_array_helper(c.index, calls(&v, &c.outputs[1]), 2);
        let mut mine = host.calls.clone();
        if match_list(c.index, &mut mine, &c.outputs[0], 0x0F0E_FFE0) {
            assert_eq!(array, Some(0x0F0E_FFE0), "case {}: the list's array", c.index);
        }
        same_calls(c.index, &exe, &mine, &Bases::default());
        seen.insert(mine.len());
    }
    // state not 3 with and without a0; state 3 with and without a0
    assert_eq!(seen.into_iter().collect::<Vec<_>>(), [1, 2, 4]);
}

/// `0x6CC920`: the unlock box and `LTIUnlockableResult`.
#[test]
fn fn_006cc920_unlock_result() {
    let mut seen = std::collections::BTreeSet::new();
    for (text, rows, answer) in [(include_str!("fn_vectors/006cc920_yes.vec"), 5, 1), (include_str!("fn_vectors/006cc920_no.vec"), 2, 0)] {
        let v = load(text, "0x006cc920");
        for c in all_returned(&v, rows) {
            let mut s = Session::new();
            s.lobby.field_1bd = input(&v, c, "g_byte")[0];
            let loads = vec![(0x117_5FB0, value(&v, c, "g_world")), (0x14D_81E8, value(&v, c, "g_obj"))];
            let mut host = Host { loads, answers: vec![(0x615680, answer), (0x609940, 0x14D_8000)], ..Host::default() };
            s.unlock_result(&mut host, value(&v, c, "a0"));
            assert_eq!(c.outputs[0], [s.lobby.field_1bd], "case {}: +0x1BD", c.index);
            assert_eq!(c.outputs[1], result_word(input(&v, c, "g_res"), &host), "case {}: [0x1175FE4]", c.index);
            let (exe, array) = without_array_helper(c.index, calls(&v, &c.outputs[3]), 1);
            assert_eq!(array, Some(0x0F0E_FFF0), "case {}: the list's array", c.index);
            let mut mine = host.calls.clone();
            let listed = match_list(c.index, &mut mine, &c.outputs[2], 0x0F0E_FFF0);
            same_calls(c.index, &exe, &mine, &Bases::default());
            seen.insert((s.lobby.field_1bd, listed, host.stores.len()));
        }
    }
    assert!(seen.len() >= 6, "the branches: {seen:?}");
}

/// The regions (address, bytes before) with the port's stores written into them; every store has to land in one.
fn written(case: u32, host: &Host, mut regions: Vec<(u32, Vec<u8>)>) -> Vec<Vec<u8>> {
    let stores = host.stores.iter().map(|(a, v)| (*a, v.to_le_bytes().to_vec()));
    for (addr, bytes) in stores.chain(host.byte_stores.iter().map(|(a, b)| (*a, vec![*b]))) {
        let (base, region) = regions
            .iter_mut()
            .find(|(base, region)| addr >= *base && ((addr - *base) as usize) < region.len())
            .unwrap_or_else(|| panic!("case {case}: a store to {addr:#x}"));
        region[(addr - *base) as usize..][..bytes.len()].copy_from_slice(&bytes);
    }
    regions.into_iter().map(|r| r.1).collect()
}

/// The globals the shell-event and player-flag code loads from a case's buffers.
fn ui_loads(v: &Vectors, c: &Case, from: u32) -> Vec<(u32, u32)> {
    let (ui, players, boxed) = (value(v, c, "g_ui"), value(v, c, "g_players"), value(v, c, "g_box"));
    let name = if from == 0x117_5BFF { "g_bff" } else { "g_bfe" };
    let count = input(v, c, "players");
    vec![
        (0x117_5FB0, ui),
        (0xDF_C2F8, players),
        (players + 0x2B90, u32::from(u16::from_le_bytes([count[0x2B90], count[0x2B91]]))),
        (0x117_634C, boxed),
        (from, value(v, c, name)),
    ]
}

/// `0x6CA1A0`: the transport's fields, the lobby calls, the event, the UI object, the player flags.
#[test]
fn fn_006ca1a0_start_optimatch() {
    let v = load(include_str!("fn_vectors/006ca1a0.vec"), "0x006ca1a0");
    let (mut full, mut short, mut quiet) = (0, 0, 0);
    for c in all_returned(&v, 11) {
        let mut s = Session::new();
        let b = connect(&v, c, &mut s, value(&v, c, "g_tr"));
        s.enabled = value(&v, c, "g_en") != 0;
        if s.connection.is_some() {
            s.transport.phase = word(input(&v, c, "trn"), 0x1C);
            s.transport.inner_ready = input(&v, c, "stt")[8];
            s.transport.field_e8 = input(&v, c, "stt")[0xE8];
        }
        let (vt, vt2) = (value(&v, c, "g_obj"), value(&v, c, "g_obj2"));
        let mut loads = globals(&v, c);
        loads.extend(ui_loads(&v, c, 0x117_5BFF));
        loads.extend([(0x14D_8000, vt), (vt + 0x3C, 0x0D20_0010), (0x14D_8100, vt2), (vt2 + 0x58, 0x0D20_0020)]);
        let answers = vec![(0x96DAC0, 0x14D_8000), (0x0D20_0010, 0x14D_8100)];
        let mut host = Host { loads, answers, ..Host::default() };
        s.start_optimatch(&mut host);
        if s.connection.is_some() {
            let mut trn = input(&v, c, "trn").to_vec();
            trn[0x1C..0x20].copy_from_slice(&s.transport.phase.to_le_bytes());
            let mut stt = input(&v, c, "stt").to_vec();
            stt[0xE8] = s.transport.field_e8;
            assert_eq!(c.outputs[0], trn, "case {}: the transport", c.index);
            assert_eq!(c.outputs[1], stt, "case {}: the inner object", c.index);
        }
        let after = written(c.index, &host, vec![
            (value(&v, c, "g_ui"), input(&v, c, "ui").to_vec()),
            (value(&v, c, "g_players"), input(&v, c, "players").to_vec()),
            (value(&v, c, "g_box"), input(&v, c, "box").to_vec()),
        ]);
        assert_eq!(c.outputs[2..5], after[..], "case {}: the UI object, the players, the box", c.index);
        same_calls(c.index, &calls(&v, &c.outputs[5]), &host.calls, &b);
        match host.calls.len() {
            0 => quiet += 1,
            1 => short += 1,
            _ => full += 1,
        }
    }
    assert!(full > 0 && short > 0 && quiet > 0, "the branches: {full} {short} {quiet}");
}

/// `0x6CB5E0`: the two shell events and what follows each.
#[test]
fn fn_006cb5e0_join_finished() {
    let mut seen = std::collections::BTreeSet::new();
    for (text, rows, down, box_answer) in [(include_str!("fn_vectors/006cb5e0.vec"), 15, 0, 1), (include_str!("fn_vectors/006cb5e0_ok.vec"), 2, 1, 0)] {
        let v = load(text, "0x006cb5e0");
        for c in all_returned(&v, rows) {
            let pointer = value(&v, c, "g_tr");
            let mut s = Session::new();
            let mut b = Bases::default();
            if pointer != 0 {
                s.connection = Some(Connection { mode: 1, up: true, state: 2 });
                b.transport = pointer;
            }
            s.player2_name = "guest".into();
            let (ui, list, holder) = (value(&v, c, "g_ui"), word(input(&v, c, "ui"), 0x5C), value(&v, c, "g_holder"));
            let flags = input(&v, c, "ui");
            let mut loads = ui_loads(&v, c, 0x117_5BFF);
            loads.extend([
                (ui + 4, u32::from(flags[4])),
                (ui + 0xC, u32::from(flags[0xC])),
                (ui + 0x5C, list),
                (ui + 0x64, word(flags, 0x64)),
                (list + 8, word(input(&v, c, "list"), 8)),
                (0x117_6184, holder),
                (holder + 0x24, word(input(&v, c, "holder"), 0x24)),
            ]);
            let answers = vec![(0x84AC20, 0x14D_8000), (0x60EB20, down), (0x6CCB00, down), (0x615680, box_answer)];
            let mut host = Host { loads, answers, ..Host::default() };
            let a0 = input(&v, c, "a0");
            s.join_finished(&mut host, a0[0], word(a0, 4));
            let after = written(c.index, &host, vec![
                (ui, input(&v, c, "ui").to_vec()),
                (value(&v, c, "g_players"), input(&v, c, "players").to_vec()),
                (value(&v, c, "g_box"), input(&v, c, "box").to_vec()),
                (0x117_5FE4, input(&v, c, "g_res").to_vec()),
                (0x14D_8000, vec![0xAA; 12]),
            ]);
            assert_eq!(c.outputs[0..5], after[..], "case {}: the UI object, players, box, result word, node", c.index);
            // the exe's memset of player 2's name is the port's own clear
            let mut exe = calls(&v, &c.outputs[5]);
            let cleared = exe.iter().position(|c| c.0 == 0x9E_E8D8);
            assert_eq!(cleared.is_some(), a0[0] == 0, "case {}: the memset", c.index);
            if let Some(at) = cleared {
                assert_eq!(exe.remove(at).1.words, [0x14DE30D, 0, 0x40], "case {}: memset(+0xF0E5, 0, 0x40)", c.index);
            }
            assert_eq!(s.player2_name.is_empty(), a0[0] == 0, "case {}: player 2's name", c.index);
            same_calls(c.index, &exe, &host.calls, &b);
            seen.insert(host.calls.iter().map(|c| c.0).collect::<Vec<_>>());
        }
    }
    assert!(seen.len() >= 6, "the branches: {}", seen.len());
}

/// `0x6CB800`: nothing, the question box, or the shell event and the flags.
#[test]
fn fn_006cb800_optimatch_result() {
    let mut seen = std::collections::BTreeSet::new();
    for (text, rows, node) in [(include_str!("fn_vectors/006cb800.vec"), 8, 0x14D_8000), (include_str!("fn_vectors/006cb800_null.vec"), 1, 0)] {
        let v = load(text, "0x006cb800");
        for c in all_returned(&v, rows) {
            let ui = value(&v, c, "g_ui");
            let flags = input(&v, c, "ui");
            let mut loads = ui_loads(&v, c, 0x117_5BFE);
            let list = word(flags, 0x5C);
            loads.extend([(ui + 4, u32::from(flags[4])), (ui + 0xC, u32::from(flags[0xC])), (ui + 0x5C, list)]);
            if node != 0 {
                loads.push((list + 8, word(input(&v, c, "list"), 8)));
            }
            let mut host = Host { loads, answers: vec![(0x84AC20, node), (0x615680, 1)], ..Host::default() };
            let a0 = input(&v, c, "a0");
            Session::optimatch_result(&mut host, a0[0], a0[1]);
            let allocated = node != 0 && !host.stores.is_empty() && a0[0] != 0 && a0[1] == 0;
            let after = written(c.index, &host, vec![
                (ui, input(&v, c, "ui").to_vec()),
                (value(&v, c, "g_players"), input(&v, c, "players").to_vec()),
                (value(&v, c, "g_box"), input(&v, c, "box").to_vec()),
                (0x117_5FE4, input(&v, c, "g_res").to_vec()),
                (0x14D_8000, if allocated { vec![0xAA; 12] } else { c.outputs[4].clone() }),
            ]);
            assert_eq!(c.outputs[0..5], after[..], "case {}: the UI object, players, box, result word, node", c.index);
            same_calls(c.index, &calls(&v, &c.outputs[5]), &host.calls, &Bases::default());
            seen.insert(host.calls.iter().map(|c| c.0).collect::<Vec<_>>());
        }
    }
    assert!(seen.len() >= 4, "the branches: {}", seen.len());
}

/// `0x6CB930`: the question box, or the eight-value `AddOptimatchResult` list.
#[test]
fn fn_006cb930_add_optimatch_row() {
    let v = load(include_str!("fn_vectors/006cb930.vec"), "0x006cb930");
    let (mut boxed, mut listed, mut quiet) = (0, 0, 0);
    for c in all_returned(&v, 54) {
        let loads = vec![(0x117_5FB0, value(&v, c, "g_world")), (0x14D_81E8, value(&v, c, "g_obj"))];
        let mut host = Host { loads, answers: vec![(0x615680, 1), (0x609940, 0x14D_8000)], ..Host::default() };
        let (exe, array) = without_array_helper(c.index, calls(&v, &c.outputs[2]), 8);
        // the row's address is the emulator's: the exe stores it as the first string of the list
        let row_at = word(&c.outputs[1], 8);
        Session::add_optimatch_row(&mut host, row_at, input(&v, c, "a0"));
        assert_eq!(c.outputs[0], result_word(input(&v, c, "g_res"), &host), "case {}: [0x1175FE4]", c.index);
        let mut mine = host.calls.clone();
        if match_list(c.index, &mut mine, &c.outputs[1], 0x0F0E_FF78) {
            assert_eq!(array, Some(0x0F0E_FF78), "case {}: the list's array", c.index);
            listed += 1;
        } else if mine.first().is_some_and(|c| c.0 == 0x615680) {
            boxed += 1;
        } else {
            quiet += 1;
        }
        same_calls(c.index, &exe, &mine, &Bases::default());
    }
    assert!(boxed > 0 && listed > 0 && quiet > 0, "the branches: {boxed} {listed} {quiet}");
}

/// `0x6CA6F0`: the previous leaderboard page: the step, the list invoke, the fields and the calls.
#[test]
fn fn_006ca6f0_request_leaderboard_previous() {
    let v = load(include_str!("fn_vectors/006ca6f0.vec"), "0x006ca6f0");
    let (mut listed, mut plain, mut quiet) = (0, 0, 0);
    for c in all_returned(&v, 67) {
        let mgr = input(&v, c, "mgr");
        let mut s = Session::new();
        let b = connect(&v, c, &mut s, word(mgr, 0x144));
        s.enabled = mgr[0x158] != 0;
        s.lobby.field_170 = word(mgr, 0x170);
        s.lobby.field_174 = word(mgr, 0x174);
        s.lobby.field_1b8 = word(mgr, 0x1B8);
        s.lobby.field_1bc = mgr[0x1BC];
        let mut loads = globals(&v, c);
        loads.extend([(0x117_5FB0, value(&v, c, "g_world")), (0x14D_81E8, value(&v, c, "g_obj"))]);
        let mut host = Host { loads, answers: vec![(0x609940, 0x14D_8000)], ..Host::default() };
        s.request_leaderboard_previous(&mut host, value(&v, c, "arg0"));
        let mut after = mgr.to_vec();
        after[0x174..0x178].copy_from_slice(&s.lobby.field_174.to_le_bytes());
        after[0x1B8..0x1BC].copy_from_slice(&s.lobby.field_1b8.to_le_bytes());
        after[0x1BC] = s.lobby.field_1bc;
        assert_eq!(c.outputs[0], after, "case {}: the manager", c.index);
        let (exe, array) = without_array_helper(c.index, calls(&v, &c.outputs[2]), 2);
        let mut mine = host.calls.clone();
        if match_list(c.index, &mut mine, &c.outputs[1], 0x0F0E_FFD8) {
            assert_eq!(array, Some(0x0F0E_FFD8), "case {}: the list's array", c.index);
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

/// `0x6CC450`: the builder's arguments and the post of the pointer it returns.
#[test]
fn fn_006cc450_post_built_event_through() {
    let v = load(include_str!("fn_vectors/006cc450.vec"), "0x006cc450");
    for c in all_returned(&v, 86) {
        let args: [u32; 12] = std::array::from_fn(|i| value(&v, c, &format!("arg{i}")));
        let mut host = Host { answers: vec![(0x6B37C0, 0x1234_5678)], ..Host::default() };
        Session::post_built_event_through(&mut host, &args);
        let mut exe = calls(&v, &c.outputs[0]);
        // the builder's buffer pointer is an address on the exe's stack
        exe[0].1.words.remove(1);
        exe[0].1.bytes.remove(1);
        same_calls(c.index, &exe, &host.calls, &Bases::default());
    }
}

/// The leaderboard page methods with no shell movie: the manager and the one call.
fn no_movie(text: &str, function: &str, run: impl Fn(&mut Session, &mut Host, u32)) {
    let v = load(text, function);
    for c in all_returned(&v, 1) {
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
        let mut host = Host { loads, ..Host::default() };
        run(&mut s, &mut host, value(&v, c, "arg0"));
        let mut after = mgr.to_vec();
        after[0x174..0x178].copy_from_slice(&s.lobby.field_174.to_le_bytes());
        after[0x1B8..0x1BC].copy_from_slice(&s.lobby.field_1b8.to_le_bytes());
        after[0x1BC] = s.lobby.field_1bc;
        assert_eq!(c.outputs[0], after, "case {}: the manager", c.index);
        same_calls(c.index, &calls(&v, &c.outputs[1]), &host.calls, &b);
    }
}

#[test]
fn fn_006ca880_nil_no_movie() {
    no_movie(include_str!("fn_vectors/006ca880_nil.vec"), "0x006ca880", |s, h, a| s.request_leaderboard_page(h, a));
}

#[test]
fn fn_006ca6f0_nil_no_movie() {
    no_movie(include_str!("fn_vectors/006ca6f0_nil.vec"), "0x006ca6f0", |s, h, a| s.request_leaderboard_previous(h, a));
}

/// `0x6CB930` with no shell movie, and its box answering 0.
#[test]
fn fn_006cb930_nil_no_movie_and_no() {
    let v = load(include_str!("fn_vectors/006cb930_nil.vec"), "0x006cb930");
    for c in all_returned(&v, 2) {
        let mut host = Host { loads: vec![(0x117_5FB0, value(&v, c, "g_world"))], ..Host::default() };
        Session::add_optimatch_row(&mut host, 0, input(&v, c, "a0"));
        assert_eq!(c.outputs[0], result_word(input(&v, c, "g_res"), &host), "case {}: [0x1175FE4]", c.index);
        same_calls(c.index, &calls(&v, &c.outputs[1]), &host.calls, &Bases::default());
    }
}

/// `0x6CC1A0` with no shell movie, and with one at the first lookup only.
#[test]
fn fn_006cc1a0_nil_no_movie() {
    let v = load(include_str!("fn_vectors/006cc1a0_nil.vec"), "0x006cc1a0");
    for c in all_returned(&v, 2) {
        let mut host = Host { loads: vec![(0x117_5FB0, value(&v, c, "g_world"))], ..Host::default() };
        Session::view_terms(&mut host, value(&v, c, "a0"), value(&v, c, "a1"));
        let (exe, _) = without_array_helper(c.index, calls(&v, &c.outputs[0]), 2);
        same_calls(c.index, &exe, &host.calls, &Bases::default());
    }
}

/// A host whose `0x609940` answers the movie once, then 0.
struct Once {
    host: Host,
    asked: bool,
}

impl NetHost for Once {
    fn load(&mut self, addr: u32, size: u8) -> u32 {
        self.host.load(addr, size)
    }
    fn store(&mut self, addr: u32, value: u32) {
        self.host.store(addr, value);
    }
    fn call(&mut self, target: u32, args: &[NetArg]) -> u32 {
        let answer = self.host.call(target, args);
        if target != 0x609940 {
            return answer;
        }
        if std::mem::replace(&mut self.asked, true) { 0 } else { answer }
    }
}

#[test]
fn fn_006cc1a0_second_lookup_fails() {
    let v = load(include_str!("fn_vectors/006cc1a0_second.vec"), "0x006cc1a0");
    for c in all_returned(&v, 1) {
        let loads = vec![(0x117_5FB0, value(&v, c, "g_world")), (0x14D_81E8, value(&v, c, "g_obj"))];
        let mut once = Once { host: Host { loads, answers: vec![(0x609940, 0x14D_8000)], ..Host::default() }, asked: false };
        Session::view_terms(&mut once, value(&v, c, "a0"), value(&v, c, "a1"));
        let (exe, _) = without_array_helper(c.index, calls(&v, &c.outputs[0]), 2);
        same_calls(c.index, &exe, &once.host.calls, &Bases::default());
    }
}

/// `0x6CC920` with no shell movie.
#[test]
fn fn_006cc920_nil_no_movie() {
    let v = load(include_str!("fn_vectors/006cc920_nil.vec"), "0x006cc920");
    for c in all_returned(&v, 2) {
        let mut s = Session::new();
        s.lobby.field_1bd = input(&v, c, "g_byte")[0];
        let mut host = Host { loads: vec![(0x117_5FB0, value(&v, c, "g_world"))], answers: vec![(0x615680, 1)], ..Host::default() };
        s.unlock_result(&mut host, value(&v, c, "a0"));
        assert_eq!(c.outputs[0], [s.lobby.field_1bd], "case {}: +0x1BD", c.index);
        assert_eq!(c.outputs[1], result_word(input(&v, c, "g_res"), &host), "case {}: [0x1175FE4]", c.index);
        let (exe, _) = without_array_helper(c.index, calls(&v, &c.outputs[2]), 1);
        same_calls(c.index, &exe, &host.calls, &Bases::default());
    }
}

/// `0x6CAC70` signed in with no shell movie.
#[test]
fn fn_006cac70_nil_no_movie() {
    let v = load(include_str!("fn_vectors/006cac70_nil.vec"), "0x006cac70");
    for c in all_returned(&v, 1) {
        let trn = input(&v, c, "trn");
        let mut s = Session::new();
        s.connection = Some(Connection { mode: 1, up: true, state: 0 });
        s.transport.phase = word(trn, 0x1C);
        s.transport.inner_ready = input(&v, c, "stt")[8];
        s.enabled = input(&v, c, "g_en")[0] != 0;
        s.lobby.field_f139 = input(&v, c, "g_f139")[0];
        let loads = vec![(0x17C0BC8, value(&v, c, "g_mode")), (0xDF_BD8A, value(&v, c, "g_8a")), (0x117_5FB0, value(&v, c, "g_world"))];
        let mut host = Host { loads, answers: vec![(0x464230, 0x00AB_C123)], ..Host::default() };
        s.sign_in_result(&mut host, input(&v, c, "a0")[0]);
        assert_eq!(c.outputs[0], [u8::from(s.enabled)], "case {}: +0x158", c.index);
        assert_eq!(c.outputs[1], [s.lobby.field_f139], "case {}: +0xF139", c.index);
        let mut after = trn.to_vec();
        after[0x1C..0x20].copy_from_slice(&s.transport.phase.to_le_bytes());
        assert_eq!(c.outputs[2], after, "case {}: the transport", c.index);
        same_calls(c.index, &calls(&v, &c.outputs[3]), &host.calls, &Bases::default());
    }
}

/// `0x6CB800` failed, the box answering 0.
#[test]
fn fn_006cb800_nobox_no_store() {
    let v = load(include_str!("fn_vectors/006cb800_nobox.vec"), "0x006cb800");
    for c in all_returned(&v, 1) {
        let mut host = Host::default();
        let a0 = input(&v, c, "a0");
        Session::optimatch_result(&mut host, a0[0], a0[1]);
        assert_eq!(c.outputs[0], result_word(input(&v, c, "g_res"), &host), "case {}: [0x1175FE4]", c.index);
        same_calls(c.index, &calls(&v, &c.outputs[1]), &host.calls, &Bases::default());
    }
}

/// `0x6CB5E0` with no event node, and one player or none.
#[test]
fn fn_006cb5e0_null_no_node() {
    let v = load(include_str!("fn_vectors/006cb5e0_null.vec"), "0x006cb5e0");
    for c in all_returned(&v, 3) {
        let pointer = value(&v, c, "g_tr");
        let mut s = Session::new();
        s.connection = Some(Connection { mode: 1, up: true, state: 2 });
        let (ui, holder) = (value(&v, c, "g_ui"), value(&v, c, "g_holder"));
        let mut loads = ui_loads(&v, c, 0x117_5BFF);
        loads.extend([(0x117_6184, holder), (holder + 0x24, word(input(&v, c, "holder"), 0x24))]);
        let mut host = Host { loads, answers: vec![(0x6CCB00, 1)], ..Host::default() };
        let a0 = input(&v, c, "a0");
        s.join_finished(&mut host, a0[0], word(a0, 4));
        let after = written(c.index, &host, vec![
            (ui, input(&v, c, "ui").to_vec()),
            (value(&v, c, "g_players"), input(&v, c, "players").to_vec()),
            (value(&v, c, "g_box"), input(&v, c, "box").to_vec()),
            (0x117_5FE4, input(&v, c, "g_res").to_vec()),
        ]);
        assert_eq!(c.outputs[0..4], after[..], "case {}: the UI object, players, box, result word", c.index);
        let mut exe = calls(&v, &c.outputs[4]);
        exe.retain(|c| c.0 != 0x9E_E8D8);
        same_calls(c.index, &exe, &host.calls, &Bases { transport: pointer, inner: 0 });
    }
}

/// `0x6CAB90`: each guard failing.
#[test]
fn fn_006cab90_guards_publish_nothing() {
    let v = load(include_str!("fn_vectors/006cab90_guards.vec"), "0x006cab90");
    for c in all_returned(&v, 5) {
        let mut s = Session::new();
        let b = connect(&v, c, &mut s, value(&v, c, "g_tr"));
        s.enabled = value(&v, c, "g_en") != 0;
        s.transport.field_7448 = 1;
        s.lobby.block_d9c8.copy_from_slice(input(&v, c, "g_block"));
        let mut host = Host { loads: globals(&v, c), ..Host::default() };
        s.publish_session(&mut host, 0);
        assert!(host.calls.is_empty(), "case {}", c.index);
        assert_eq!(c.outputs[0], s.lobby.block_d9c8, "case {}: the block +0xD9C8", c.index);
        same_calls(c.index, &calls(&v, &c.outputs[1]), &host.calls, &b);
    }
}

/// `0x6C97B0`: the name's `strncpy` into the manager, compared on the manager's bytes.
#[test]
fn fn_006c97b0_copy_join_by_name() {
    let v = load(include_str!("fn_vectors/006c97b0_copy.vec"), "0x006c97b0");
    let mut lengths = Vec::new();
    for c in all_returned(&v, 3) {
        let mgr = input(&v, c, "mgr");
        let mut s = Session::new();
        let b = connect(&v, c, &mut s, word(mgr, 0x144));
        s.enabled = mgr[0x158] != 0;
        s.transport.inner_ready = input(&v, c, "stt")[8];
        s.player2_name = "before".into();
        let mut host = Host { loads: globals(&v, c), ..Host::default() };
        s.join_by_name(&mut host, input(&v, c, "name"));
        let name: Vec<u8> = s.player2_name.chars().map(|c| c as u8).collect();
        let mut field = [0u8; 0x3F];
        field[..name.len()].copy_from_slice(&name);
        let mut after = mgr.to_vec();
        after[0xF0E5..0xF0E5 + 0x3F].copy_from_slice(&field);
        after[0x164..0x168].copy_from_slice(&s.lobby.field_164.to_le_bytes());
        assert_eq!(c.outputs[0], after, "case {}: the manager", c.index);
        same_calls(c.index, &calls(&v, &c.outputs[1]), &host.calls, &b);
        lengths.push(name.len());
    }
    assert_eq!(lengths, [0, 8, 0x3F]);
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
            // the strings behind the builder's words are arguments 1, 3 and 4 of this row, which fixes which word is which
            if let Some((_, build)) = exe.iter().find(|c| c.0 == 0x6B3710) {
                for (at, name) in [(2, "a1"), (4, "a3"), (5, "a4")] {
                    assert_eq!(build.bytes[at], input(&v, c, name), "case {}: the string behind builder word {at}", c.index);
                }
            }
            if let Some((_, gate)) = exe.iter().find(|c| c.0 == 0x6B5840) {
                if let Some((_, build)) = exe.iter().find(|c| c.0 == 0x6B3710) {
                    assert_eq!(gate.words[1], build.words[4], "case {}: the gate takes argument 3", c.index);
                }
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
        let (exe, array) = without_array_helper(c.index, exe, 2);
        let mut mine = host.calls.clone();
        if match_list(c.index, &mut mine, &c.outputs[1], 0x0F0E_FFD8) {
            assert_eq!(array, Some(0x0F0E_FFD8), "case {}: the list's array", c.index);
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
