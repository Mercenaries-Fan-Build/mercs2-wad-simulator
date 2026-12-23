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
        pub words: Vec<u32>,
        pub bytes: Vec<Vec<u8>>,
    }

    /// Decode a `calls` output by the header's `# stub:` lines (each argument a word, followed by its recorded bytes): the
    /// calls in order, each with the address its stub stands at.
    pub fn calls(v: &Vectors, out: &[u8]) -> Vec<(u32, Call)> {
        let stubs: Vec<(u32, Vec<usize>)> = v
            .header
            .iter()
            .filter(|(k, _)| k == "stub")
            .map(|(_, line)| {
                let at = line.split_whitespace().find_map(|w| w.strip_prefix("at=0x")).expect("stub address");
                let at = u32::from_str_radix(at, 16).expect("hex address");
                let args = line.split_whitespace().find_map(|w| w.strip_prefix("args=")).unwrap_or("");
                let layout = args
                    .split(',')
                    .filter(|a| !a.is_empty())
                    .map(|a| match a.split_once(':').expect("name:layout").1 {
                        "word" => 0,
                        n => n.parse().expect("a byte count"),
                    })
                    .collect();
                (at, layout)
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
            list.push((*target, Call { words, bytes }));
        }
        assert_eq!(at, out.len(), "the calls output is decoded to its end");
        list
    }
}

use mercs2_formats::fn_vectors::{Case, Vectors};
use mercs2_net::session::{Connection, NAME_BUFFER_SIZE, NAME_SECOND, NetArg, NetHost, NetHostFill, RECORD_SIZE, Session, TransportFields};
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
    /// The strings at `0x17C0BCC` and `0x1175AB8`, for a case whose virtual `+0x28` is `0x6D6B70` itself; without them the
    /// virtual is a stub that writes nothing.
    names: Option<(Vec<u8>, Vec<u8>)>,
    /// A callee that stores `value` at `address` while it runs: `(callee, address, value)`.
    stores_in: Option<(u32, u32, u32)>,
}

impl NetHostFill for Host {
    fn call_fill(&mut self, target: u32, object: u32, buffer: &mut [u8; NAME_BUFFER_SIZE]) {
        let entry = buffer.split(|b| *b == 0).next().unwrap_or(&[]).to_vec();
        self.calls.push((target, vec![Rec::Word(object), Rec::Bytes(entry)]));
        let Some((host_name, level)) = &self.names else { return };
        assert_eq!(target, 0x6D_6B70, "the virtual whose bytes the names stand for");
        // 0x6D6B70: strncpy(buffer, 0x17C0BCC, 0x1F), strncpy(buffer+0x20, 0x1175AB8, 0xF), NUL at +0x1F and +0x2F
        for (at, source, n) in [(0, host_name, 0x1F), (NAME_SECOND, level, 0xF)] {
            let len = source.iter().take(n).take_while(|b| **b != 0).count();
            buffer[at..at + n].fill(0);
            buffer[at..at + len].copy_from_slice(&source[..len]);
        }
        buffer[0x1F] = 0;
        buffer[0x2F] = 0;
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
    fn store_byte(&mut self, addr: u32, value: u8) {
        self.byte_stores.push((addr, value));
    }
    fn call(&mut self, target: u32, args: &[NetArg]) -> u32 {
        self.calls.push((target, args.iter().map(Rec::from).collect()));
        if let Some((callee, address, value)) = self.stores_in {
            if callee == target {
                for load in self.loads.iter_mut().filter(|(a, _)| *a == address) {
                    load.1 = value;
                }
            }
        }
        self.answers.iter().find(|(t, _)| *t == target).map_or(0, |(_, v)| *v)
    }
}

/// What an argument that is not a plain word has to equal in the exe's call.
#[derive(Default)]
struct Bases {
    manager: u32,
    transport: u32,
    inner: u32,
}

/// The port's calls against the exe's, in order: the same target, argument count and arguments. `low_byte` names the
/// arguments `(target, index)` of which the callee reads the low byte only: the exe leaves a pointer's upper bytes there.
fn same_calls(case: u32, exe: &[(u32, Call)], mine: &[(u32, Vec<Rec>)], b: &Bases, low_byte: &[(u32, usize)]) {
    let targets: Vec<u32> = exe.iter().map(|c| c.0).collect();
    let ported: Vec<u32> = mine.iter().map(|c| c.0).collect();
    assert_eq!(ported, targets, "case {case}: the calls, in order");
    for ((target, e), (_, args)) in exe.iter().zip(mine) {
        assert_eq!(args.len(), e.words.len(), "case {case}: {target:#x} argument count");
        for (i, a) in args.iter().enumerate() {
            let (w, bytes) = (e.words[i], &e.bytes[i]);
            match a {
                Rec::Word(v) if low_byte.contains(&(*target, i)) => assert_eq!(*v, w & 0xFF, "case {case}: {target:#x} argument {i} low byte"),
                Rec::Word(v) => assert_eq!(*v, w, "case {case}: {target:#x} argument {i}"),
                Rec::Manager => assert_eq!(w, b.manager, "case {case}: {target:#x} argument {i} the manager"),
                Rec::Transport => assert_eq!(w, b.transport, "case {case}: {target:#x} argument {i} the transport"),
                Rec::Inner(o) => assert_eq!(w, b.inner + o, "case {case}: {target:#x} argument {i} the inner object + {o:#x}"),
                // a buffer the callee reads whole
                Rec::Bytes(v) if v.len() == bytes.len() && !v.is_empty() => assert_eq!(v, bytes, "case {case}: {target:#x} argument {i} buffer"),
                Rec::Bytes(v) => {
                    assert!(v.len() < bytes.len(), "case {case}: {target:#x} argument {i} is longer than the stub recorded");
                    assert_eq!(&bytes[..v.len()], &v[..], "case {case}: {target:#x} argument {i} string");
                    assert_eq!(bytes[v.len()], 0, "case {case}: {target:#x} argument {i} NUL");
                }
                Rec::Record(_) => panic!("case {case}: no method here passes a record"),
            }
        }
    }
}

/// The transport of a case (`trn` with its up flag at `+9` and the object at `+0x3C`, `stt`, with its state at `+0x24`):
/// absent when the pointer is null. Returns the transport and inner addresses the exe had.
fn connect(v: &Vectors, c: &Case, s: &mut Session, pointer: u32) -> (u32, u32) {
    s.net_mode = value(v, c, "g_mode");
    if pointer == 0 {
        return (0, 0);
    }
    let trn = input(v, c, "trn");
    s.connection = Some(Connection { up:trn[9] != 0, state: word(input(v, c, "stt"), 0x24) });
    (pointer, word(trn, 0x3C))
}

/// The little-endian words of `image`, at `base`, with the port's stores applied: dwords, then bytes.
fn apply(image: &[u8], base: u32, host: &Host) -> Vec<u8> {
    let mut out = image.to_vec();
    let inside = |addr: u32, width: usize| addr >= base && ((addr - base) as usize) + width <= image.len();
    for (addr, val) in &host.stores {
        if inside(*addr, 4) {
            let at = (addr - base) as usize;
            out[at..at + 4].copy_from_slice(&val.to_le_bytes());
        }
    }
    for (addr, val) in &host.byte_stores {
        if inside(*addr, 1) {
            out[(addr - base) as usize] = *val;
        }
    }
    out
}

/// `0x6CB3C0` over one vectors file; `answers` are the spec's stubs' `returns`. Returns how many rows reached: the early
/// return for `+0x15B`, the created path, the failed path.
fn server_created_rows(text: &str, rows: usize, answers: &[(u32, u32)]) -> (u32, u32, u32) {
    let v = load(text, "0x006cb3c0");
    let (mut early, mut made, mut failed) = (0, 0, 0);
    for c in all_returned(&v, rows) {
        let manager = input(&v, c, "g_m");
        let created = input(&v, c, "res")[0];
        let mut s = Session::new();
        s.lobby.flag_15a = manager[2];
        s.lobby.flag_15b = manager[3];
        s.server_online = input(&v, c, "g_on")[0] != 0;
        let pointer = value(&v, c, "g_tr");
        if pointer != 0 {
            s.connection = Some(Connection { up: true, state: 2 });
        }
        let ui = input(&v, c, "ui");
        let ui_at = value(&v, c, "g_ui");
        let players = input(&v, c, "players");
        let players_at = value(&v, c, "g_players");
        let box_at = value(&v, c, "g_box");
        let holder = value(&v, c, "g_holder");
        let object = word(input(&v, c, "holder"), 0x24);
        let mut loads = vec![
            (0x117_6184, holder),
            (holder + 0x24, object),
            (0x117_5FB0, ui_at),
            (ui_at + 4, u32::from(ui[4])),
            (ui_at + 0xC, u32::from(ui[0xC])),
            (ui_at + 0x5C, word(ui, 0x5C)),
            (ui_at + 0x64, word(ui, 0x64)),
            (word(ui, 0x5C).wrapping_add(8), word(input(&v, c, "list"), 8)),
            (0xDF_C2F8, players_at),
            (players_at + 0x2B90, word(players, 0x2B90)),
            (0x117_634C, box_at),
            (0x117_5BFE, u32::from(input(&v, c, "g_bfe")[0])),
            (0x117_5BFF, u32::from(input(&v, c, "g_bfe")[1])),
            (0xDF_BD8A, value(&v, c, "g_log")),
        ];
        // the object the success path calls through, where the spec gives it a vtable
        if v.header("args").expect("args").contains("vtb:") {
            let vtable = word(input(&v, c, "obj"), 0);
            loads.push((object, vtable));
            loads.push((vtable.wrapping_add(0x28), word(input(&v, c, "vtb"), 0x28)));
        }
        let mut host = Host { loads, answers: answers.to_vec(), ..Host::default() };
        let exe = calls(&v, &c.outputs[7]);
        s.server_created(&mut host, created);
        same_calls(c.index, &exe, &host.calls, &Bases { manager: 0, transport: pointer, inner: 0 }, &[]);
        assert_eq!([s.lobby.flag_15a, s.lobby.flag_15b], c.outputs[0][2..4], "case {}: +0x15A, +0x15B", c.index);
        // an untouched `+0xF189` keeps the case's byte; a written one is 0 or 1
        let online = if c.outputs[1] == input(&v, c, "g_on") { s.server_online == (c.outputs[1][0] != 0) } else { c.outputs[1] == [u8::from(s.server_online)] };
        assert!(online, "case {}: +0xF189", c.index);
        assert_eq!(apply(ui, ui_at, &host), c.outputs[2], "case {}: the UI object", c.index);
        assert_eq!(apply(players, players_at, &host), c.outputs[3], "case {}: the players", c.index);
        assert_eq!(apply(input(&v, c, "box"), box_at, &host), c.outputs[4], "case {}: [0x117634C]", c.index);
        assert_eq!(apply(input(&v, c, "g_res"), 0x117_5FE4, &host), c.outputs[5], "case {}: [0x1175FE4]", c.index);
        assert_eq!(apply(input(&v, c, "g_node"), 0x014D_8000, &host), c.outputs[6], "case {}: the event node", c.index);
        match (manager[3], created) {
            (1, _) => early += 1,
            (_, 0) => failed += 1,
            _ => made += 1,
        }
    }
    (early, made, failed)
}

/// `0x6CB3C0`: `0x6CCB00` answers 1, `0x60EB20` 0, the box 1.
#[test]
fn fn_006cb3c0_server_created() {
    let text = include_str!("fn_vectors/006cb3c0.vec");
    let (early, made, failed) = server_created_rows(text, 14, &[(0x84AC20, 0x014D_8000), (0x6CCB00, 1), (0x615680, 1)]);
    assert!(early > 0 && made > 0 && failed > 0, "branches {early} {made} {failed}");
}

/// `0x6CB3C0` with no memory for the event node (`0x84AC20` answers 0).
#[test]
fn fn_006cb3c0_oom_server_created() {
    let text = include_str!("fn_vectors/006cb3c0_oom.vec");
    let (early, made, failed) = server_created_rows(text, 4, &[(0x60EB20, 1)]);
    assert!(early > 0 && made > 0 && failed > 0, "branches {early} {made} {failed}");
}

/// The port's calls of a `_name` case against the exe's: there the virtual `+0x28` (`0x6D6B70`) ran in the exe, so it is
/// not among the recorded calls; the port's call of it is checked here and taken out.
fn same_calls_past_the_virtual(case: u32, exe: &[(u32, Call)], host: &Host, object: u32, transport: u32) {
    let mut mine = host.calls.clone();
    let at = mine.iter().position(|c| c.0 == 0x6D_6B70).unwrap_or_else(|| panic!("case {case}: the virtual was not called"));
    assert_eq!(mine.remove(at).1, [Rec::Word(object), Rec::Bytes(Vec::new())], "case {case}: the virtual's arguments");
    same_calls(case, exe, &mine, &Bases { transport, ..Bases::default() }, &[]);
}

fn names(v: &Vectors, c: &Case) -> Option<(Vec<u8>, Vec<u8>)> {
    Some((input(v, c, "g_host").to_vec(), input(v, c, "g_level").to_vec()))
}

/// `0x6C98B0` with the object's own virtual `+0x28`: the string it leaves reaches `0x4B8A90` twice.
#[test]
fn fn_006c98b0_name_host_game() {
    let v = load(include_str!("fn_vectors/006c98b0_name.vec"), "0x006c98b0");
    for c in all_returned(&v, 3) {
        let record: &[u8; 0xCC] = input(&v, c, "rec").try_into().expect("a 0xCC-byte record");
        let mut s = Session::new();
        s.enabled = input(&v, c, "g_m")[0] != 0;
        s.net_mode = value(&v, c, "g_mode");
        let holder = value(&v, c, "g_hl");
        let object = word(input(&v, c, "hl"), 0x24);
        let vtable = word(input(&v, c, "obj"), 0);
        let mut host = Host {
            loads: vec![
                (0xDFBD74, value(&v, c, "g_net")),
                (0x117_6184, holder),
                (holder + 0x24, object),
                (object, vtable),
                (vtable.wrapping_add(0x28), word(input(&v, c, "vtb"), 0x28)),
            ],
            answers: vec![(0x6CCB00, 1)],
            names: names(&v, c),
            ..Host::default()
        };
        s.host_game(&mut host, record);
        same_calls_past_the_virtual(c.index, &calls(&v, &c.outputs[0]), &host, object, 0);
    }
}

/// `0x6CB3C0` with the object's own virtual `+0x28`, on the created path.
#[test]
fn fn_006cb3c0_name_server_created() {
    let v = load(include_str!("fn_vectors/006cb3c0_name.vec"), "0x006cb3c0");
    for c in all_returned(&v, 3) {
        let mut s = Session::new();
        s.connection = Some(Connection { up: true, state: 2 });
        let ui_at = value(&v, c, "g_ui");
        let players = input(&v, c, "players");
        let players_at = value(&v, c, "g_players");
        let holder = value(&v, c, "g_holder");
        let object = word(input(&v, c, "holder"), 0x24);
        let vtable = word(input(&v, c, "obj"), 0);
        let mut host = Host {
            loads: vec![
                (0x117_6184, holder),
                (holder + 0x24, object),
                (object, vtable),
                (vtable.wrapping_add(0x28), word(input(&v, c, "vtb"), 0x28)),
                (0x117_5FB0, ui_at),
                (0xDF_C2F8, players_at),
                (players_at + 0x2B90, word(players, 0x2B90)),
                (0x117_634C, value(&v, c, "g_box")),
                (0x117_5BFE, 0),
                (0xDF_BD8A, value(&v, c, "g_log")),
            ],
            answers: vec![(0x6CCB00, 1)],
            names: names(&v, c),
            ..Host::default()
        };
        s.server_created(&mut host, input(&v, c, "res")[0]);
        same_calls_past_the_virtual(c.index, &calls(&v, &c.outputs[0]), &host, object, value(&v, c, "g_tr"));
    }
}

/// `0x6C98B0` with `[0x1176054]` changed while `0x841370` runs: which of the block's words come through which pointer.
#[test]
fn fn_006c98b0_reload_host_game() {
    let v = load(include_str!("fn_vectors/006c98b0_reload.vec"), "0x006c98b0");
    for c in all_returned(&v, 1) {
        let record: &[u8; 0xCC] = input(&v, c, "rec").try_into().expect("a 0xCC-byte record");
        let manager = input(&v, c, "mgr");
        let mut s = Session::new();
        s.lobby.record_78.copy_from_slice(&manager[0x78..0x144]);
        s.lobby.block_d9c8.copy_from_slice(&manager[0xD9C8..0xDA60]);
        s.net_mode = value(&v, c, "g_mode");
        s.connection = Some(Connection { up: true, state: 2 });
        let first = value(&v, c, "g_gp");
        // the spec's `game2`, where the code standing at `0x841370` points `[0x1176054]`
        const SECOND: u32 = 0x017C_0E20;
        let mut loads = vec![
            (0xDFBD74, 1),
            (0x17C_0DE8, 0),
            (0xDF_67F4, 0),
            (0xDF_C365, value(&v, c, "g_c365")),
            (0x117_6054, first),
        ];
        for (base, name) in [(first, "game"), (SECOND, "game2")] {
            let block = input(&v, c, name);
            loads.extend([0x28, 0x2C, 0x30].map(|at| (base + at, word(block, at as usize))));
            loads.extend([0x61, 0xB5].map(|at| (base + at, u32::from(block[at as usize]))));
        }
        let mut host = Host { loads, stores_in: Some((0x841370, 0x117_6054, SECOND)), ..Host::default() };
        s.host_game(&mut host, record);
        let mut after = manager.to_vec();
        after[0x78..0x144].copy_from_slice(&s.lobby.record_78);
        after[0x164..0x168].copy_from_slice(&s.lobby.field_164.to_le_bytes());
        after[0xD9C8..0xDA60].copy_from_slice(&s.lobby.block_d9c8);
        assert_eq!(after, c.outputs[0], "case {}: the manager", c.index);
    }
}

/// `0x6CB3C0`: `0x6CCB00` answers 0, `0x60EB20` 1, the box 0.
#[test]
fn fn_006cb3c0_no_server_created() {
    let text = include_str!("fn_vectors/006cb3c0_no.vec");
    let (early, made, failed) = server_created_rows(text, 4, &[(0x84AC20, 0x014D_8000), (0x60EB20, 1)]);
    assert!(early > 0 && made > 0 && failed > 0, "branches {early} {made} {failed}");
}

/// `0x6C8A20`: the reset zeroes `+0xF140` and `+0xF144`.
#[test]
fn fn_006c8a20_f140_reset_words() {
    let v = load(include_str!("fn_vectors/006c8a20_f140.vec"), "0x006c8a20");
    for c in all_returned(&v, 2) {
        let before = input(&v, c, "g_f140");
        let mut s = Session::new();
        s.lobby.field_f140 = word(before, 0);
        s.lobby.field_f144 = word(before, 4);
        s.reset();
        let after = [s.lobby.field_f140.to_le_bytes(), s.lobby.field_f144.to_le_bytes()].concat();
        assert_eq!(after, c.outputs[0], "case {}: +0xF140, +0xF144", c.index);
    }
}

/// `0x6CBEC0` over one vectors file: `answers` are the spec's stubs' `returns`.
fn controller_input_rows(text: &str, rows: usize, answers: &[(u32, u32)]) -> std::collections::BTreeSet<usize> {
    let v = load(text, "0x006cbec0");
    let mut lengths = std::collections::BTreeSet::new();
    for c in all_returned(&v, rows) {
        let mut s = Session::new();
        s.net_mode = value(&v, c, "g_mode");
        let pointer = value(&v, c, "g_tr");
        let inner = word(input(&v, c, "trn"), 0x3C);
        s.connection = Some(Connection { up: true, state: word(input(&v, c, "stt"), 0x24) });
        let before = input(&v, c, "g_words");
        s.lobby.field_f140 = word(before, 0);
        s.lobby.field_f144 = word(before, 4);
        let (cdc, ui) = (value(&v, c, "g_cdc"), value(&v, c, "g_ui"));
        let screen = value(&v, c, "g_scr");
        let ui_bytes = input(&v, c, "ui");
        let list = word(ui_bytes, 0x5C);
        let mut loads = vec![
            (0x117_5A6C, value(&v, c, "g_pad")),
            (0x17C_0BBF, value(&v, c, "g_bbf")),
            (0x117_5CDC, cdc),
            (cdc + 0x61, u32::from(input(&v, c, "cdc")[0x61])),
            (0x117_5FDC, value(&v, c, "g_fdc")),
            (0x117_5C7C, screen),
            (0xD1_E50C, value(&v, c, "g_num")),
            (0x117_5FB0, ui),
            (ui + 4, u32::from(ui_bytes[4])),
            (ui + 0xC, u32::from(ui_bytes[0xC])),
            (ui + 0x5C, list),
            (list.wrapping_add(8), word(input(&v, c, "list"), 8)),
        ];
        if screen != 0 {
            loads.push((screen + 4, word(input(&v, c, "scr"), 4)));
        }
        let mut host = Host { loads, answers: answers.to_vec(), ..Host::default() };
        let words = input(&v, c, "words");
        s.controller_input(&mut host, value(&v, c, "pad"), [word(words, 0), word(words, 4)]);
        // the post's record: the two words it writes, the others are not read
        let exe = calls(&v, &c.outputs[4]);
        let mut mine = host.calls.clone();
        assert_eq!(mine.iter().map(|k| k.0).collect::<Vec<_>>(), exe.iter().map(|k| k.0).collect::<Vec<_>>(), "case {}: the calls", c.index);
        for ((target, e), (_, args)) in exe.iter().zip(&mine) {
            if *target == 0x4BDDA0 {
                assert_eq!(args, &[Rec::Record(vec![(0, 4, 0x14), (8, 4, 1)])], "case {}: the event", c.index);
                assert_eq!((word(&e.bytes[0], 0), word(&e.bytes[0], 8)), (0x14, 1), "case {}: the exe's event", c.index);
            }
        }
        let rest: Vec<(u32, Call)> = exe.into_iter().filter(|k| k.0 != 0x4BDDA0).collect();
        mine.retain(|k| k.0 != 0x4BDDA0);
        same_calls(c.index, &rest, &mine, &Bases { manager: 0, transport: pointer, inner }, &[]);
        let result = apply(input(&v, c, "g_res"), 0x117_5FE4, &host);
        assert_eq!(result, c.outputs[0], "case {}: [0x1175FE4]", c.index);
        let after = [s.lobby.field_f140.to_le_bytes(), s.lobby.field_f144.to_le_bytes()].concat();
        assert_eq!(after, c.outputs[1], "case {}: +0xF140, +0xF144", c.index);
        assert_eq!(apply(input(&v, c, "g_node"), 0x014D_8000, &host), c.outputs[2], "case {}: the node", c.index);
        assert_eq!(apply(input(&v, c, "g_entry"), 0x014D_9000, &host), c.outputs[3], "case {}: the entry", c.index);
        lengths.insert(host.calls.len());
    }
    lengths
}

/// `0x6CBEC0`: the box answering 1, the node allocated.
#[test]
fn fn_006cbec0_controller_input() {
    let lengths = controller_input_rows(include_str!("fn_vectors/006cbec0.vec"), 18, &[(0x615680, 1), (0x8445B0, 0x014D_8000), (0x60D4C0, 0x014D_9000)]);
    assert!(lengths.len() >= 4, "paths of different lengths: {lengths:?}");
}

/// `0x6CBEC0` with no memory for the node and the box answering 0.
#[test]
fn fn_006cbec0_null_controller_input() {
    let lengths = controller_input_rows(include_str!("fn_vectors/006cbec0_null.vec"), 18, &[(0x60D4C0, 0x014D_9000)]);
    assert!(lengths.len() >= 4, "paths of different lengths: {lengths:?}");
}

/// `strncpy` of `0x3F` bytes: the bytes up to the NUL, then zeros.
fn strncpy_3f(source: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; 0x3F];
    for (slot, byte) in out.iter_mut().zip(source.iter().take_while(|b| **b != 0)) {
        *slot = *byte;
    }
    out
}

/// `0x6C98B0` over one vectors file whose strncpy import is a recording stub (the stub's calls are the exe's two copies,
/// checked here and taken out before the port's calls are compared). Returns what the rows reached.
fn host_game_rows(text: &str, rows: usize, answers: &[(u32, u32)]) -> (u32, u32, u32, u32) {
    const MANAGER: u32 = 0x014C_F228;
    let v = load(text, "0x006c98b0");
    let (mut idle, mut connected, mut alone, mut shut) = (0, 0, 0, 0);
    for c in all_returned(&v, rows) {
        let record: &[u8; 0xCC] = input(&v, c, "rec").try_into().expect("a 0xCC-byte record");
        let mut s = Session::new();
        let manager_bytes = input(&v, c, "g_m");
        s.enabled = manager_bytes[0] != 0;
        s.lobby.field_164 = word(manager_bytes, 0xC);
        s.lobby.record_78.copy_from_slice(input(&v, c, "g_78"));
        s.lobby.block_d9c8.copy_from_slice(input(&v, c, "g_blk"));
        let pointer = value(&v, c, "g_tr");
        let (transport, inner) = connect(&v, c, &mut s, pointer);
        let game = value(&v, c, "g_gp");
        let rec = input(&v, c, "g_rec");
        let holder = value(&v, c, "g_hl");
        // the spec of the file without an object leaves the holder's `+0x24` zero; `obj` and `vtb` are the other files'
        let object = word(input(&v, c, "hl"), 0x24);
        let vtable = word(input(&v, c, "obj"), 0);
        let function = word(input(&v, c, "vtb"), 0x28);
        let mut host = Host {
            loads: vec![
                (0xDFBD74, value(&v, c, "g_net")),
                (0x17C_0DE8, value(&v, c, "g_de8")),
                (0xDF_67F4, value(&v, c, "g_7f4")),
                (0xDF_C365, value(&v, c, "g_c365")),
                (0x117_6054, game),
                (game + 0x28, word(rec, 0)),
                (game + 0x2C, word(rec, 4)),
                (game + 0x30, word(rec, 8)),
                (game + 0x61, u32::from(rec[0x39])),
                (game + 0xB5, u32::from(rec[0x8D])),
                (0x117_6184, holder),
                (holder + 0x24, object),
                (object, vtable),
                (vtable.wrapping_add(0x28), function),
            ],
            ..Host::default()
        };
        let exe = calls(&v, &c.outputs[4]);
        let mut copies = Vec::new();
        // `answers` are the spec's stubs' `returns`, the same for every row of a file
        host.answers.extend_from_slice(answers);
        // the strncpy recorder stands where the import `[0xB052EC]` points
        let strncpy = value(&v, c, "g_sn");
        let exe: Vec<(u32, Call)> = exe
            .into_iter()
            .filter_map(|(t, call)| {
                if t == strncpy {
                    copies.push(call);
                    None
                } else {
                    Some((t, call))
                }
            })
            .collect();
        s.host_game(&mut host, record);
        same_calls(c.index, &exe, &host.calls, &Bases { manager: MANAGER, transport, inner }, &[(0x841370, 6), (0x841370, 7)]);
        let block = s.lobby.block_d9c8;
        if copies.is_empty() {
            assert_eq!(block[..], c.outputs[1][..], "case {}: the block", c.index);
        } else {
            connected += 1;
            assert_eq!(copies.len(), 2, "case {}: two copies", c.index);
            for (copy, (at, from)) in copies.iter().zip([(0usize, 0x40usize), (0x40, 0x80)]) {
                assert_eq!((copy.words[0], copy.words[2]), (MANAGER + 0xD9C8 + at as u32, 0x3F), "case {}: copy to +{at:#x}", c.index);
                assert_eq!(copy.bytes[1][..], record[from..from + 0x3F], "case {}: copy from the record", c.index);
                assert_eq!(block[at..at + 0x3F], strncpy_3f(&record[from..])[..], "case {}: the string at +{at:#x}", c.index);
                // the byte after the copy is not written
                assert_eq!(block[at + 0x3F], c.outputs[1][at + 0x3F], "case {}: +{:#x}", c.index, at + 0x3F);
            }
            assert_eq!(block[0x80..], c.outputs[1][0x80..], "case {}: the block's words", c.index);
        }
        assert_eq!(s.lobby.record_78[..], c.outputs[0][..], "case {}: +0x78", c.index);
        assert_eq!(s.lobby.field_164.to_le_bytes()[..], c.outputs[2][0xC..0x10], "case {}: +0x164", c.index);
        let mut result = input(&v, c, "g_res").to_vec();
        for (addr, val) in &host.stores {
            assert_eq!(*addr, 0x117_5FE4, "case {}: a store", c.index);
            result = val.to_le_bytes().to_vec();
        }
        assert_eq!(result, c.outputs[3], "case {}: [0x1175FE4]", c.index);
        if host.calls.is_empty() {
            idle += 1;
        }
        if host.calls.iter().any(|x| x.0 == 0x4B8A90) {
            alone += 1;
        }
        if host.calls.iter().any(|x| x.0 == 0x6CCB00) {
            shut += 1;
        }
    }
    (idle, connected, alone, shut)
}

/// `0x6C98B0`, the box and `0x6CCB00` answering 0.
#[test]
fn fn_006c98b0_host_game() {
    let (idle, connected, _, shut) = host_game_rows(include_str!("fn_vectors/006c98b0.vec"), 113, &[(0x841370, 1)]);
    assert!(idle > 0 && connected > 0 && shut > 0, "branches {idle} {connected} {shut}");
}

/// `0x6C98B0`, the box and `0x6CCB00` answering 1: the result store, the virtual call and `0x4B8A90` after the shutdown.
#[test]
fn fn_006c98b0_ask_host_game() {
    let answers = [(0x841370, 1), (0x615680, 1), (0x6CCB00, 1)];
    let (_, connected, alone, shut) = host_game_rows(include_str!("fn_vectors/006c98b0_ask.vec"), 92, &answers);
    assert!(connected > 0 && alone > 0 && shut > 0, "branches {connected} {alone} {shut}");
}

/// `0x6C98B0` with no object at `[[0x1176184]+0x24]`.
#[test]
fn fn_006c98b0_nil_host_game() {
    let (_, connected, alone, shut) = host_game_rows(include_str!("fn_vectors/006c98b0_nil.vec"), 104, &[(0x841370, 1)]);
    // most rows have no object (the generated cases also fill the word at `+0x24` with other values)
    assert!(connected > 0 && alone > shut, "branches {connected} {alone} {shut}");
}

/// `0x6C98B0`'s two `strncpy` copies run in the exe: the whole block of a manager on the heap.
#[test]
fn fn_006c98b0_copy_block() {
    let v = load(include_str!("fn_vectors/006c98b0_copy.vec"), "0x006c98b0");
    for c in all_returned(&v, 2) {
        let record: &[u8; 0xCC] = input(&v, c, "rec").try_into().expect("a 0xCC-byte record");
        let manager = input(&v, c, "mgr");
        let mut s = Session::new();
        s.lobby.record_78.copy_from_slice(&manager[0x78..0x144]);
        s.lobby.block_d9c8.copy_from_slice(&manager[0xD9C8..0xDA60]);
        s.net_mode = value(&v, c, "g_mode");
        s.connection = Some(Connection { up: true, state: 2 });
        let game = value(&v, c, "g_gp");
        let rec = input(&v, c, "game");
        let mut host = Host {
            loads: vec![
                (0xDFBD74, 1),
                (0x17C_0DE8, 0),
                (0xDF_67F4, 0),
                (0xDF_C365, value(&v, c, "g_c365")),
                (0x117_6054, game),
                (game + 0x28, word(rec, 0x28)),
                (game + 0x2C, word(rec, 0x2C)),
                (game + 0x30, word(rec, 0x30)),
                (game + 0x61, u32::from(rec[0x61])),
                (game + 0xB5, u32::from(rec[0xB5])),
            ],
            ..Host::default()
        };
        s.host_game(&mut host, record);
        // the whole manager: the case's bytes with the three things the method writes
        let mut after = manager.to_vec();
        after[0x78..0x144].copy_from_slice(&s.lobby.record_78);
        after[0x164..0x168].copy_from_slice(&s.lobby.field_164.to_le_bytes());
        after[0xD9C8..0xDA60].copy_from_slice(&s.lobby.block_d9c8);
        assert_eq!(after, c.outputs[0], "case {}: the manager", c.index);
    }
}
