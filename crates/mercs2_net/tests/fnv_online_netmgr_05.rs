//! Network-manager methods against the exe's own bytes (`tests/fn_vectors/<va>_<variant>.yaml` -> `.vec`, written by
//! `mercs2_probe fn-vectors`): each test feeds a row's inputs to the port's own item and compares what it wrote and every
//! call the exe made into its recording stubs.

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

    pub fn input<'a>(v: &Vectors, c: &'a Case, name: &str) -> &'a [u8] {
        let args = v.header("args").expect("args header");
        let at = args.split(',').position(|a| a.split(':').next() == Some(name)).expect("argument is in the spec");
        &c.inputs[at]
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

use mercs2_net::session::{Connection, DATE_TEXT_SIZE, NAME_BUFFER_SIZE, NetArg, NetHost, NetHostDate, NetHostFill, RECORD_SIZE, Session, TransportFields};
use support::{all_returned, calls, input, load, value, word};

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

/// What a callee leaves in the transport when it returns, taken from what the exe's own callee wrote in the row.
struct Writes {
    target: u32,
    up: Option<bool>,
    inner_ready: Option<u8>,
    state: Option<u32>,
}

/// The game as a case gives it: the globals the method loads, what each callee answers and writes, and what it was asked.
#[derive(Default)]
struct Host {
    loads: Vec<(u32, u32)>,
    answers: Vec<(u32, u32)>,
    writes: Vec<Writes>,
    calls: Vec<(u32, Vec<Rec>)>,
    stores: Vec<(u32, u32)>,
    byte_stores: Vec<(u32, u8)>,
    /// What `0x844060` leaves at `[inner+0x140]`.
    field_140: Option<u32>,
    /// What `0x96D3A0` answers.
    wide: u64,
    /// The callee after which the manager has no records.
    clears_records: Option<u32>,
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

impl NetHostFill for Host {
    fn call_fill(&mut self, target: u32, _object: u32, _buffer: &mut [u8; NAME_BUFFER_SIZE]) {
        panic!("no method tested in this file fills a buffer through {target:#x}");
    }
    fn call_writing(
        &mut self,
        target: u32,
        args: &[NetArg],
        connection: &mut Option<Connection>,
        transport: &mut TransportFields,
        records: &mut Vec<[u8; RECORD_SIZE]>,
    ) {
        self.call(target, args);
        if self.clears_records == Some(target) {
            records.clear();
        }
        if target == 0x844060 {
            transport.field_140 = self.field_140.unwrap_or(transport.field_140);
        }
        for w in self.writes.iter().filter(|w| w.target == target) {
            let c = connection.as_mut().expect("the callee of these cases leaves the transport pointer");
            c.up = w.up.unwrap_or(c.up);
            c.state = w.state.unwrap_or(c.state);
            transport.inner_ready = w.inner_ready.unwrap_or(transport.inner_ready);
        }
    }
}

/// `0x6C9E70` with `0x6C9640` writing `[inner+8]` and the inner state: the second test is made on what the callee left.
#[test]
fn fn_006c9e70_writes_quick_match() {
    let v = load(include_str!("fn_vectors/006c9e70_writes.vec"), "0x006c9e70");
    let (mut matched, mut left) = (0, 0);
    for c in all_returned(&v, 7) {
        let trn = input(&v, c, "trn");
        let stt = input(&v, c, "stt");
        let mut s = Session::new();
        s.net_mode = value(&v, c, "g_mode");
        s.enabled = input(&v, c, "g_m")[0] != 0;
        s.connection = Some(Connection { up: trn[9] != 0, state: word(stt, 0x24) });
        s.transport.phase = word(trn, 0x1C);
        s.transport.inner_ready = stt[8];
        // the callee's two writes are the case's `g_w`: a byte and a dword
        let writes = input(&v, c, "g_w");
        assert_eq!((writes[0], word(writes, 4)), (c.outputs[3][8], word(&c.outputs[3], 0x24)), "case {}: the callee wrote its words", c.index);
        let mut host = Host {
            loads: vec![(0xDFBD74, value(&v, c, "g_net"))],
            writes: vec![Writes { target: 0x6C9640, up: None, inner_ready: Some(c.outputs[3][8]), state: Some(word(&c.outputs[3], 0x24)) }],
            clears_records: Some(0x6C9640),
            ..Host::default()
        };
        assert_eq!(word(input(&v, c, "g_m2"), 0xC), 2, "case {}: two records at +0x1C4", c.index);
        s.records = vec![[0x41; RECORD_SIZE]; 2];
        s.quick_match(&mut host);
        assert_eq!(s.records.len() as u32, word(&c.outputs[5], 0), "case {}: +0x1C4", c.index);
        let exe = calls(&v, &c.outputs[4]);
        let targets: Vec<u32> = host.calls.iter().map(|k| k.0).collect();
        // the code standing at 0x6C9640 is not a recording stub: the port's call of it is checked and taken out
        assert_eq!(targets[0], 0x6C9640, "case {}: the first call", c.index);
        assert_eq!(targets[1..], exe.iter().map(|k| k.0).collect::<Vec<_>>()[..], "case {}: the calls after it", c.index);
        for ((_, e), (_, args)) in exe.iter().zip(&host.calls[1..]) {
            assert_eq!(args, &[Rec::Inner(0x38)], "case {}: 0x844F60's argument", c.index);
            assert_eq!(e.words, [word(trn, 0x3C) + 0x38], "case {}: the exe's", c.index);
        }
        assert_eq!(s.transport.phase, word(&c.outputs[2], 0x1C), "case {}: transport +0x1C", c.index);
        assert!(host.stores.is_empty(), "case {}: a store", c.index);
        assert_eq!(c.outputs[1], input(&v, c, "g_res"), "case {}: [0x1175FE4]", c.index);
        if exe.is_empty() { left += 1 } else { matched += 1 }
    }
    assert!(matched > 0 && left > 0, "both sides of the second test: {matched} {left}");
}

/// `0x6C9F50`: the question boxes, the two records built for `0x844060` byte for byte against the exe's stack, the dword
/// `0x844060` leaves at `[inner+0x140]` handed on to the virtual `+0x54`.
#[test]
fn fn_006c9f50_optimatch_search() {
    let v = load(include_str!("fn_vectors/006c9f50.vec"), "0x006c9f50");
    let (mut asked, mut both, mut one, mut none, mut left) = (0, 0, 0, 0, 0);
    for c in all_returned(&v, 21) {
        let trn = input(&v, c, "trn");
        let stt = input(&v, c, "stt");
        let params = input(&v, c, "params");
        let pointer = value(&v, c, "g_tr");
        let mut s = Session::new();
        s.net_mode = value(&v, c, "g_mode");
        s.enabled = input(&v, c, "g_m")[0] != 0;
        if pointer != 0 {
            s.connection = Some(Connection { up: trn[9] != 0, state: word(stt, 0x24) });
            s.transport.phase = word(trn, 0x1C);
            s.transport.inner_ready = stt[8];
            s.transport.field_e8 = stt[0xE8];
        }
        // what the exe left: the count (or all ones when 0x844060 was not reached), the records' address, `esi`, the stack
        let kept = &c.outputs[3];
        let (count, records, esi) = (word(kept, 0), word(kept, 4), word(kept, 8));
        let frame = &c.outputs[4];
        let params_at = word(frame, 8).wrapping_sub(0x40);
        // the table and the strings it points to, as the image holds them
        let mut loads: Vec<(u32, u32)> = (0..0x31).map(|k| (0xD0_2188 + 8 * k, word(&c.outputs[6], 8 * k as usize))).collect();
        loads.extend(c.outputs[7].iter().enumerate().map(|(i, b)| (0xBC_FA78 + i as u32, u32::from(*b))));
        loads.push((0xDFBD74, value(&v, c, "g_net")));
        let vtb = word(input(&v, c, "vtb"), 0x3C);
        let vtb2 = word(input(&v, c, "vtb2"), 0x54);
        let (table1, table2) = (word(input(&v, c, "obj"), 0), word(input(&v, c, "obj2"), 0));
        loads.extend([(0x17C_1000, table1), (table1 + 0x3C, vtb), (0x17C_1040, table2), (table2 + 0x54, vtb2)]);
        let w140 = value(&v, c, "g_w140");
        let mut host = Host {
            loads,
            answers: vec![(0x615680, 1), (0x96DAC0, 0x17C_1000), (vtb, 0x17C_1040)],
            writes: vec![Writes { target: 0x844060, up: None, inner_ready: None, state: None }],
            ..Host::default()
        };
        if count != u32::MAX {
            assert_eq!(word(&c.outputs[2], 0x140), w140, "case {}: the exe's [inner+0x140]", c.index);
            host.field_140 = Some(w140);
        }
        s.optimatch_search(&mut host, params_at, params);

        let exe = calls(&v, &c.outputs[5]);
        let mine: Vec<&(u32, Vec<Rec>)> = host.calls.iter().filter(|k| k.0 != 0x844060).collect();
        assert_eq!(mine.iter().map(|k| k.0).collect::<Vec<_>>(), exe.iter().map(|k| k.0).collect::<Vec<_>>(), "case {}: the calls", c.index);
        for ((target, e), (_, args)) in exe.iter().zip(mine.iter().copied()) {
            match *target {
                // the manager's address, 0x14 below `this`
                0x6C9640 => assert_eq!((e.words[0], args.as_slice()), (value(&v, c, "self") - 0x14, &[Rec::Manager][..]), "case {}", c.index),
                _ => assert_eq!(args, &e.words.iter().map(|w| Rec::Word(*w)).collect::<Vec<_>>(), "case {}: {target:#x}", c.index),
            }
        }
        let sent = host.calls.iter().position(|k| k.0 == 0x844060);
        assert_eq!(sent.is_some(), count != u32::MAX, "case {}: 0x844060", c.index);
        if let Some(at) = sent {
            assert_eq!(host.calls[at - 1].0, 0x6C9640, "case {}: 0x844060 follows 0x6C9640", c.index);
            let args = &host.calls[at].1;
            assert_eq!(args[..2], [Rec::Inner(0xEC), Rec::Word(count)], "case {}: 0x844060's first arguments", c.index);
            assert_eq!(esi, word(trn, 0x3C) + 0xEC, "case {}: the exe's esi", c.index);
            assert!(count <= 2, "case {}: {count} records", c.index);
            let mut rest = &args[2..];
            for i in 0..count as usize {
                let record = &frame[0x10 + 0x14 * i..0x10 + 0x14 * (i + 1)];
                let Rec::Record(fields) = &rest[0] else { panic!("case {}: record {i} is not a record", c.index) };
                for (off, _, val) in fields {
                    assert_eq!(word(record, *off as usize), *val, "case {}: record {i} +{off:#x}", c.index);
                }
                if word(record, 0) == 1 {
                    // the values are the frame's table copy; the selected word is the frame's `[esp+0x1C]`
                    assert_eq!((word(record, 0xC), word(record, 0x10)), (records + 0x3C, records - 8), "case {}: pointers", c.index);
                    assert_eq!(rest[1], Rec::Bytes(frame[0x4C..0x4C + 0x31 * 4].to_vec()), "case {}: the values", c.index);
                    assert_eq!(rest[2], Rec::Word(word(frame, 8)), "case {}: the selected word", c.index);
                    rest = &rest[3..];
                } else {
                    assert_eq!(fields.len(), 4, "case {}: record {i}", c.index);
                    assert_eq!(word(record, 0x10), records - 0x10, "case {}: the selected pointer", c.index);
                    assert_eq!(rest[1], Rec::Word(word(frame, 0)), "case {}: the selected word", c.index);
                    rest = &rest[2..];
                }
            }
            assert!(rest.is_empty(), "case {}: more arguments", c.index);
            match count {
                2 => both += 1,
                1 => one += 1,
                _ => none += 1,
            }
        }
        if pointer != 0 {
            assert_eq!(s.transport.phase, word(&c.outputs[1], 0x1C), "case {}: transport +0x1C", c.index);
            assert_eq!(s.transport.field_e8, c.outputs[2][0xE8], "case {}: [inner+0xE8]", c.index);
        }
        let mut result = input(&v, c, "g_res").to_vec();
        for (addr, val) in &host.stores {
            assert_eq!(*addr, 0x117_5FE4, "case {}: a store", c.index);
            result = val.to_le_bytes().to_vec();
        }
        assert_eq!(result, c.outputs[0], "case {}: [0x1175FE4]", c.index);
        if exe.iter().any(|k| k.0 == 0x615680) { asked += 1 } else if sent.is_none() { left += 1 }
    }
    assert!(asked > 0 && both > 0 && one > 0 && none > 0 && left > 0, "branches {asked} {both} {one} {none} {left}");
}

/// `0x6C9F50` with the question box answering 0: nothing is stored.
#[test]
fn fn_006c9f50_no_optimatch_search() {
    let v = load(include_str!("fn_vectors/006c9f50_no.vec"), "0x006c9f50");
    for c in all_returned(&v, 2) {
        let mut s = Session::new();
        s.net_mode = value(&v, c, "g_mode");
        let mut host = Host { loads: vec![(0xDFBD74, value(&v, c, "g_net"))], ..Host::default() };
        s.optimatch_search(&mut host, 0, input(&v, c, "params"));
        let exe = calls(&v, &c.outputs[1]);
        assert_eq!(host.calls.len(), 1, "case {}", c.index);
        assert_eq!(host.calls[0].0, exe[0].0, "case {}", c.index);
        assert_eq!(host.calls[0].1, exe[0].1.words.iter().map(|w| Rec::Word(*w)).collect::<Vec<_>>(), "case {}: the question", c.index);
        assert!(host.stores.is_empty(), "case {}: a store", c.index);
        assert_eq!(c.outputs[0], input(&v, c, "g_res"), "case {}: [0x1175FE4]", c.index);
    }
}

/// The port's calls against the exe's, in order: the same target, argument count and arguments. A word is the word; a
/// record's fields and a string's bytes are compared with what the stub read at the exe's pointer. `low_byte` names the
/// arguments `(target, index)` of which the callee reads the low byte only.
fn same_calls(case: u32, exe: &[(u32, support::Call)], mine: &[(u32, Vec<Rec>)], transport: u32, low_byte: &[(u32, usize)]) {
    assert_eq!(mine.iter().map(|c| c.0).collect::<Vec<_>>(), exe.iter().map(|c| c.0).collect::<Vec<_>>(), "case {case}: the calls, in order");
    for ((target, e), (_, args)) in exe.iter().zip(mine) {
        assert_eq!(args.len(), e.words.len(), "case {case}: {target:#x} argument count");
        for (i, a) in args.iter().enumerate() {
            let (w, bytes) = (e.words[i], &e.bytes[i]);
            match a {
                Rec::Word(v) if low_byte.contains(&(*target, i)) => assert_eq!(*v, w & 0xFF, "case {case}: {target:#x} argument {i} low byte"),
                Rec::Word(v) => assert_eq!(*v, w, "case {case}: {target:#x} argument {i}"),
                Rec::Transport => assert_eq!(w, transport, "case {case}: {target:#x} argument {i} the transport"),
                Rec::Manager => assert_eq!(w, 0x014C_F228, "case {case}: {target:#x} argument {i} the manager"),
                Rec::Inner(_) => panic!("case {case}: {target:#x} argument {i}: compared by the test itself"),
                Rec::Record(fields) => {
                    for (off, width, val) in fields {
                        let (o, n) = (*off as usize, *width as usize);
                        assert_eq!(bytes[o..o + n], val.to_le_bytes()[..n], "case {case}: {target:#x} argument {i} record at {off:#x}");
                    }
                }
                // a buffer the callee reads whole, or a string
                Rec::Bytes(v) if v.len() == bytes.len() => assert_eq!(v, bytes, "case {case}: {target:#x} argument {i} buffer"),
                Rec::Bytes(v) => {
                    assert!(v.len() < bytes.len(), "case {case}: {target:#x} argument {i} is longer than the stub recorded");
                    assert_eq!((&bytes[..v.len()], bytes[v.len()]), (&v[..], 0), "case {case}: {target:#x} argument {i} string");
                }
            }
        }
    }
}

/// `image`, at `base`, with the port's dword stores inside it applied.
fn apply(image: &[u8], base: u32, host: &Host) -> Vec<u8> {
    let mut out = image.to_vec();
    for (addr, val) in &host.stores {
        if *addr >= base && ((addr - base) as usize) + 4 <= image.len() {
            let at = (addr - base) as usize;
            out[at..at + 4].copy_from_slice(&val.to_le_bytes());
        }
    }
    out
}

/// What the rows of one `0x6CAF20` vectors file reached.
#[derive(Default)]
struct Reached {
    joined: u32,
    waited: u32,
    queued: u32,
    full: u32,
    silent: u32,
    invoked: u32,
    hashes: std::collections::BTreeSet<u32>,
}

/// `0x6CAF20` over one vectors file; `text` and `movie` are what the spec's stubs of `0x464230` and `0x609940` answer.
/// The manager's bytes, the front end's queue and every call of each row.
fn session_result_rows(file: &str, rows: usize, text: u32, movie: u32) -> Reached {
    let v = load(file, "0x006caf20");
    let mut reached = Reached::default();
    for c in all_returned(&v, rows) {
        let res = input(&v, c, "res");
        let manager = input(&v, c, "mgr");
        let trn = input(&v, c, "trn");
        let stt = input(&v, c, "stt");
        let mut s = Session::new();
        s.lobby.record_78.copy_from_slice(&manager[0x78..0x144]);
        s.lobby.flag_159 = manager[0x159];
        s.lobby.flag_15a = manager[0x15A];
        s.lobby.flag_15b = manager[0x15B];
        s.lobby.field_154 = word(manager, 0x154);
        s.lobby.field_1c0 = word(manager, 0x1C0);
        s.connection = Some(Connection { up: true, state: 2 });
        s.transport.inner_ready = stt[8];
        s.transport.field_1c = word(stt, 0x1C);
        let transport = word(manager, 0x144);
        assert!(word(trn, 0x3C) != 0, "case {}: the inner object", c.index);
        let game = value(&v, c, "g_gp");
        let rec = input(&v, c, "game");
        let level = input(&v, c, "g_level");
        let mut loads = vec![
            (0x17C_0DE8, value(&v, c, "g_de8")),
            (0xDF_67F4, value(&v, c, "g_7f4")),
            (0x117_6054, game),
            (game + 0x61, u32::from(rec[0x61])),
            (game + 0xB5, u32::from(rec[0xB5])),
            (0xDF_C365, value(&v, c, "g_c365")),
            (0x117_5FB0, value(&v, c, "g_ui")),
            (0x14D_81E8, value(&v, c, "movie")),
            (0x117_5FEC, value(&v, c, "g_n")),
            (0xDF_BD8A, value(&v, c, "g_8a")),
        ];
        loads.extend(level.iter().enumerate().map(|(i, b)| (0x117_5AB8 + i as u32, u32::from(*b))));
        let mut host = Host { loads, answers: vec![(0x464230, text), (0x609940, movie), (0x841370, 1)], ..Host::default() };
        s.session_result(&mut host, res[0], word(res, 4));
        let exe = calls(&v, &c.outputs[3]);
        same_calls(c.index, &exe, &host.calls, transport, &[(0x841370, 6), (0x841370, 7)]);
        let mut after = manager.to_vec();
        after[0x159] = s.lobby.flag_159;
        after[0x15A] = s.lobby.flag_15a;
        after[0x15B] = s.lobby.flag_15b;
        after[0x154..0x158].copy_from_slice(&s.lobby.field_154.to_le_bytes());
        after[0x1C0..0x1C4].copy_from_slice(&s.lobby.field_1c0.to_le_bytes());
        assert_eq!(after, c.outputs[0], "case {}: the manager", c.index);
        assert_eq!(apply(input(&v, c, "g_n"), 0x117_5FEC, &host), c.outputs[1], "case {}: [0x1175FEC]", c.index);
        assert_eq!(apply(input(&v, c, "g_q"), 0xED_B118, &host), c.outputs[2], "case {}: the queue", c.index);
        if host.calls.iter().any(|k| k.0 == 0x841370) { reached.joined += 1 }
        if host.calls.iter().any(|k| k.0 == 0x61C550) { reached.invoked += 1 }
        if res[0] != 0 && manager[0x15A] != 1 { reached.waited += 1 }
        if let Some((_, hash)) = host.stores.iter().find(|(a, _)| (*a >= 0xED_B118) && (*a < 0xED_B158) && a % 8 == 4) {
            reached.queued += 1;
            reached.hashes.insert(*hash);
        } else if res[0] == 0 {
            reached.full += 1;
        }
        if res[0] != 0 && value(&v, c, "movie") != 3 { reached.silent += 1 }
    }
    reached
}

#[test]
fn fn_006caf20_session_result() {
    let r = session_result_rows(include_str!("fn_vectors/006caf20.vec"), 22, 0x00AB_C123, 0x014D_8000);
    let branches = [r.joined, r.waited, r.queued, r.full, r.silent];
    assert!(branches.iter().all(|n| *n > 0), "branches {branches:?}");
    assert_eq!(r.hashes.len(), 8, "the seven codes' hashes and the other: {:x?}", r.hashes);
}

/// `0x6CAF20` with no string from `0x464230`.
#[test]
fn fn_006caf20_notext_session_result() {
    let r = session_result_rows(include_str!("fn_vectors/006caf20_notext.vec"), 1, 0, 0x014D_8000);
    assert_eq!(r.invoked, 1, "the second invoke alone");
}

/// `0x6CAF20` with no shell movie.
#[test]
fn fn_006caf20_noworld_session_result() {
    let r = session_result_rows(include_str!("fn_vectors/006caf20_noworld.vec"), 3, 0x00AB_C123, 0);
    assert_eq!((r.invoked, r.queued), (0, 2), "nothing invoked, both failures queued");
}

impl NetHostDate for Host {
    fn call_wide(&mut self, target: u32, args: &[NetArg]) -> u64 {
        self.call(target, args);
        self.wide
    }
    // the code standing at `0x636B60` in the spec writes "DAY"
    fn call_format(&mut self, target: u32, args: &[NetArg], buffer: &mut [u8; DATE_TEXT_SIZE]) {
        self.call(target, args);
        buffer[..4].copy_from_slice(b"DAY\0");
    }
}

/// `0x6CBC40`: the names, `+0x1B8`, the date's two words and the invoke's list.
#[test]
fn fn_006cbc40_add_leaderboard_row() {
    let v = load(include_str!("fn_vectors/006cbc40.vec"), "0x006cbc40");
    let (mut listed, mut shown, mut quiet, mut before) = (0, 0, 0, 0);
    let mut kinds = std::collections::BTreeSet::new();
    for c in all_returned(&v, 34) {
        let manager = input(&v, c, "g_a");
        // the 0x40 bytes before the names, then the names
        let array = input(&v, c, "g_arr");
        let row = input(&v, c, "row");
        let time = input(&v, c, "g_time");
        let mut s = Session::new();
        s.lobby.field_168 = word(manager, 0);
        s.lobby.field_170 = word(manager, 8);
        s.lobby.field_174 = word(manager, 0xC);
        s.lobby.field_1b8 = word(manager, 0x50);
        s.lobby.field_1bc = manager[0x54];
        s.lobby.block_da65.copy_from_slice(&array[0x40..]);
        let row_at = value(&v, c, "prow");
        assert_eq!(row_at, 0x17C_1100, "the row's address");
        let mut host = Host {
            loads: vec![(0x117_5FB0, value(&v, c, "g_ui")), (0x14D_81E8, value(&v, c, "movie"))],
            answers: vec![(0x609940, 0x014D_8000)],
            wide: u64::from(word(time, 0)) | u64::from(word(time, 4)) << 32,
            ..Host::default()
        };
        s.add_leaderboard_row(&mut host, row_at, row);

        assert_eq!(s.lobby.field_1b8, word(&c.outputs[0], 0x50), "case {}: +0x1B8", c.index);
        assert_eq!(s.lobby.block_da65[..], c.outputs[1][0x40..], "case {}: the names", c.index);
        // only a negative remainder writes before the array, which the port leaves out
        if c.outputs[1][..0x40] != array[..0x40] {
            assert!((word(row, 0) as i32) % 0x5A < 0, "case {}: a write before the array", c.index);
            before += 1;
        }
        let exe = calls(&v, &c.outputs[3]);
        let mine: Vec<&(u32, Vec<Rec>)> = host.calls.iter().filter(|k| k.0 != 0x96D3A0 && k.0 != 0x636B60).collect();
        assert_eq!(mine.iter().map(|k| k.0).collect::<Vec<_>>(), exe.iter().map(|k| k.0).collect::<Vec<_>>(), "case {}: the calls", c.index);
        for ((target, e), (_, args)) in exe.iter().zip(mine.iter().copied()) {
            match *target {
                // the date object's address, on the exe's stack
                0x96D1D0 => assert!(args.is_empty() && e.words.len() == 1, "case {}: the constructor", c.index),
                0x96D200 => assert_eq!(args, &e.words[1..].iter().map(|w| Rec::Word(*w)).collect::<Vec<_>>(), "case {}: the date", c.index),
                0x61C550 => {
                    assert_eq!(args[1..5], e.words[1..].iter().map(|w| Rec::Word(*w)).collect::<Vec<_>>()[..], "case {}: invoke", c.index);
                    let Rec::Record(fields) = &args[0] else { panic!("case {}: the list", c.index) };
                    for (off, width, val) in fields {
                        let (o, n) = (*off as usize, *width as usize);
                        assert_eq!(e.bytes[0][o..o + n], val.to_le_bytes()[..n], "case {}: the list at {off:#x}", c.index);
                    }
                    kinds.insert((word(&e.bytes[0], 0x30), if word(&e.bytes[0], 0x30) == 2 { e.bytes[0][0x38] } else { 0 }));
                    assert_eq!(args[5], Rec::Bytes(b"DAY".to_vec()), "case {}: the text", c.index);
                }
                _ => assert_eq!(args, &e.words.iter().map(|w| Rec::Word(*w)).collect::<Vec<_>>(), "case {}: {target:#x}", c.index),
            }
        }
        match host.calls.iter().find(|k| k.0 == 0x636B60) {
            Some((_, args)) => {
                assert_eq!(args, &[Rec::Word(word(&c.outputs[2], 0)), Rec::Word(word(&c.outputs[2], 4))], "case {}: the time", c.index);
                shown += 1;
            }
            None => {
                assert_eq!(c.outputs[2], [0xAA; 8], "case {}: no time", c.index);
                if host.calls.is_empty() { listed += 1 } else { quiet += 1 }
            }
        }
    }
    assert!(listed > 0 && shown > 0 && quiet > 0 && before > 0, "branches {listed} {shown} {quiet} {before}");
    assert_eq!(kinds.into_iter().collect::<Vec<_>>(), [(0, 0), (2, 0), (2, 1)], "the boolean's three forms");
}

/// `0x6CB1B0` over one vectors file; `text` and `movie` are what the spec's stubs of `0x464230` and `0x609940` answer.
/// The flags it clears, `+0x15A`, `+0xDA64` and every call, the log's text from the exe's `sprintf`. Returns the port's
/// calls of every row.
fn connection_ended_rows(file: &str, rows: usize, text: u32, movie: u32) -> Vec<Vec<(u32, Vec<Rec>)>> {
    let v = load(file, "0x006cb1b0");
    let mut all = Vec::new();
    for c in all_returned(&v, rows) {
        let trn = input(&v, c, "trn");
        let global = input(&v, c, "g_a");
        let pointer = word(global, 0);
        let endpoint = word(trn, 0x24);
        let peer = word(trn, 0x28);
        let mut s = Session::new();
        s.lobby.flag_15a = global[0x16];
        s.lobby.field_da64 = input(&v, c, "g_da")[0];
        s.connection = Some(Connection { up: true, state: 2 });
        s.transport.endpoint_24 = endpoint;
        s.transport.peer_7c = if peer == 0 { 0 } else { word(input(&v, c, "peer"), 0x7C) };
        let screen = value(&v, c, "g_scr");
        let holder = value(&v, c, "g_hl");
        let object = word(input(&v, c, "holder"), 0x24);
        let vtable = word(input(&v, c, "ep"), 0);
        let slot = word(input(&v, c, "vtb"), 0x20);
        let flags = input(&v, c, "g_fbc");
        let mut loads = vec![
            (0xDF_BD8A, value(&v, c, "g_8a")),
            (0xDF_BD78, value(&v, c, "g_78")),
            (0xDF_BD75, value(&v, c, "g_75")),
            (0xDF_BD77, value(&v, c, "g_77")),
            (0x117_5C7C, screen),
            (0x117_5FB0, value(&v, c, "g_ui")),
            (0x14D_81E8, value(&v, c, "movie")),
            (0x117_5FBE, u32::from(flags[2])),
            (0x117_6184, holder),
            (holder + 0x24, object),
            (endpoint, vtable),
            (vtable.wrapping_add(0x20), slot),
        ];
        if screen != 0 {
            loads.push((screen + 4, word(input(&v, c, "scr"), 4)));
        }
        let mut host = Host { loads, answers: vec![(0x609940, movie), (0x464230, text)], ..Host::default() };
        s.connection_ended(&mut host);
        let exe = calls(&v, &c.outputs[6]);
        same_calls(c.index, &exe, &host.calls, pointer, &[]);
        let mut after = global.to_vec();
        after[0x16] = s.lobby.flag_15a;
        assert_eq!(after, c.outputs[0], "case {}: +0x15A", c.index);
        assert_eq!(s.lobby.field_da64, c.outputs[1][0], "case {}: +0xDA64", c.index);
        for (output, name, base) in [(2, "g_ffe", 0x117_5FFC), (3, "g_fbc", 0x117_5FBC), (4, "g_198", 0xED_B198), (5, "g_158", 0xED_B158)] {
            let mut bytes = input(&v, c, name).to_vec();
            for (addr, val) in &host.byte_stores {
                if *addr >= base && *addr < base + 4 {
                    bytes[(*addr - base) as usize] = *val;
                }
            }
            assert_eq!(bytes, c.outputs[output], "case {}: the bytes at {base:#x}", c.index);
        }
        all.push(host.calls);
    }
    all
}

/// How many rows made a call of `target`.
fn rows_calling(rows: &[Vec<(u32, Vec<Rec>)>], target: u32) -> usize {
    rows.iter().filter(|calls| calls.iter().any(|k| k.0 == target)).count()
}

#[test]
fn fn_006cb1b0_connection_ended() {
    let rows = connection_ended_rows(include_str!("fn_vectors/006cb1b0.vec"), 14, 0x00AB_C123, 0x014D_8000);
    for target in [0x60A120, 0x841450, 0x6CCE70, 0x6158C0] {
        let n = rows_calling(&rows, target);
        assert!(n > 0 && n < rows.len(), "{target:#x}: both sides: {n}");
    }
}

/// `0x6CB1B0` with no string from `0x464230`: the log gets `*NULL*`.
#[test]
fn fn_006cb1b0_notext_connection_ended() {
    let rows = connection_ended_rows(include_str!("fn_vectors/006cb1b0_notext.vec"), 2, 0, 0x014D_8000);
    let logged: Vec<_> = rows.iter().flatten().filter(|k| k.0 == 0x60A120).map(|k| k.1.clone()).collect();
    assert_eq!(logged, [vec![Rec::Bytes(b"*NULL*".to_vec())]]);
}

/// `0x6CB1B0` with no shell movie.
#[test]
fn fn_006cb1b0_noworld_connection_ended() {
    let rows = connection_ended_rows(include_str!("fn_vectors/006cb1b0_noworld.vec"), 2, 0x00AB_C123, 0);
    assert_eq!((rows_calling(&rows, 0x609940), rows_calling(&rows, 0x61C550)), (2, 0));
}

/// `0x6CBC40` with no shell movie: the name kept and `+0x1B8` raised, then nothing.
#[test]
fn fn_006cbc40_noworld_add_leaderboard_row() {
    let v = load(include_str!("fn_vectors/006cbc40_noworld.vec"), "0x006cbc40");
    for c in all_returned(&v, 1) {
        let manager = input(&v, c, "g_a");
        let row = input(&v, c, "row");
        let mut s = Session::new();
        s.lobby.field_1b8 = word(manager, 0x50);
        s.lobby.block_da65.copy_from_slice(&input(&v, c, "g_arr")[0x40..]);
        let mut host = Host { loads: vec![(0x117_5FB0, value(&v, c, "g_ui"))], ..Host::default() };
        s.add_leaderboard_row(&mut host, value(&v, c, "prow"), row);
        assert_eq!(s.lobby.field_1b8, word(&c.outputs[0], 0x50), "case {}: +0x1B8", c.index);
        assert_eq!(s.lobby.block_da65[..], c.outputs[1][0x40..], "case {}: the names", c.index);
        let exe = calls(&v, &c.outputs[2]);
        same_calls(c.index, &exe, &host.calls, 0, &[]);
        assert_eq!(host.calls.len(), 1, "case {}: the movie is asked for and no more", c.index);
    }
}

/// `0x6C9F50` with `0x6C9640` leaving the inner object unready or not in state 2: nothing is sent.
#[test]
fn fn_006c9f50_writes_optimatch_search() {
    let v = load(include_str!("fn_vectors/006c9f50_writes.vec"), "0x006c9f50");
    for c in all_returned(&v, 2) {
        let trn = input(&v, c, "trn");
        let stt = input(&v, c, "stt");
        let mut s = Session::new();
        s.enabled = input(&v, c, "g_m")[0] != 0;
        s.net_mode = value(&v, c, "g_mode");
        s.connection = Some(Connection { up: trn[9] != 0, state: word(stt, 0x24) });
        s.transport.phase = word(trn, 0x1C);
        s.transport.inner_ready = stt[8];
        let mut loads: Vec<(u32, u32)> = (0..0x31).map(|k| (0xD0_2188 + 8 * k, word(&c.outputs[3], 8 * k as usize))).collect();
        loads.extend(c.outputs[4].iter().enumerate().map(|(i, b)| (0xBC_FA78 + i as u32, u32::from(*b))));
        loads.push((0xDFBD74, value(&v, c, "g_net")));
        let mut host = Host {
            loads,
            writes: vec![Writes { target: 0x6C9640, up: None, inner_ready: Some(c.outputs[1][8]), state: Some(word(&c.outputs[1], 0x24)) }],
            ..Host::default()
        };
        s.optimatch_search(&mut host, 0, input(&v, c, "params"));
        assert_eq!(host.calls.iter().map(|k| k.0).collect::<Vec<_>>(), [0x6C9640], "case {}: the callee alone", c.index);
        assert!(calls(&v, &c.outputs[2]).is_empty(), "case {}: the exe sent nothing", c.index);
        assert_eq!(s.transport.phase, word(&c.outputs[0], 0x1C), "case {}: transport +0x1C", c.index);
    }
}

/// `0x6C9B00` with the exe's own `0x6C8EE0`: the byte `+9` it leaves is what the method tests next.
#[test]
fn fn_006c9b00_hook_lobby_tick() {
    let v = load(include_str!("fn_vectors/006c9b00_hook.vec"), "0x006c9b00");
    let (mut hooked, mut texted, mut plain) = (0, 0, 0);
    for c in all_returned(&v, 5) {
        let trn = input(&v, c, "trn");
        let stt = input(&v, c, "stt");
        let after = &c.outputs[1];
        let mut s = Session::new();
        s.net_mode = value(&v, c, "g_mode");
        s.enabled = input(&v, c, "g_m")[0] != 0;
        s.connection = Some(Connection { up: trn[9] != 0, state: word(stt, 0x24) });
        s.transport.phase = word(trn, 0x1C);
        s.transport.inner_ready = stt[8];
        let table = value(&v, c, "g_tab");
        let index = word(input(&v, c, "idx"), 0);
        assert_eq!(index, 1, "the cases all take the second language");
        let mut host = Host {
            loads: vec![
                (0x1176018, table),
                (table, index),
                (0xCF_281C + 4, 0xBE13CC),
                (0x1175A6C, value(&v, c, "g_a6c")),
                (0x17C0DF4, value(&v, c, "g_df4")),
            ],
            writes: vec![Writes { target: 0x6C8EE0, up: Some(after[9] != 0), inner_ready: None, state: None }],
            ..Host::default()
        };
        s.lobby_tick(&mut host);
        let exe = calls(&v, &c.outputs[2]);
        // 0x6C8EE0 ran in the exe (its own callees are the stubs): the port's call of it is checked and taken out
        let mut mine = host.calls.clone();
        if trn[9] == 0 {
            assert_eq!(mine.remove(0), (0x6C8EE0, vec![Rec::Manager]), "case {}: the call of 0x6C8EE0", c.index);
            assert!(exe.iter().any(|k| k.0 == 0x84AC20), "case {}: the exe ran 0x8410D0", c.index);
            hooked += 1;
        } else {
            assert!(exe.iter().all(|k| k.0 == 0x847550), "case {}: the exe did not run 0x6C8EE0", c.index);
            plain += 1;
        }
        let sent: Vec<&support::Call> = exe.iter().filter(|k| k.0 == 0x847550).map(|k| &k.1).collect();
        assert_eq!(mine.len(), sent.len(), "case {}: the calls of 0x847550", c.index);
        for (e, (target, args)) in sent.iter().zip(&mine) {
            assert_eq!(*target, 0x847550, "case {}", c.index);
            let inner = word(trn, 0x3C);
            assert_eq!(args, &[Rec::Word(e.words[0]), Rec::Inner(0xC), Rec::Word(e.words[2])], "case {}: its arguments", c.index);
            assert_eq!(e.words[1], inner + 0xC, "case {}: the exe's inner argument", c.index);
            texted += 1;
        }
        let manager = &c.outputs[0];
        assert_eq!(u8::from(s.enabled), manager[0], "case {}: +0x158", c.index);
        assert_eq!(s.lobby.flag_159, if manager[1] == 0xAA { 0 } else { manager[1] }, "case {}: +0x159", c.index);
        assert_eq!(s.transport.phase, word(after, 0x1C), "case {}: transport +0x1C", c.index);
        assert_eq!(s.connection.map(|k| k.up), Some(after[9] != 0), "case {}: transport +9", c.index);
        if manager[4] != 0xAA {
            assert_eq!((s.lobby.flag_15c, s.lobby.field_160), (manager[4], word(manager, 8)), "case {}: +0x15C, +0x160", c.index);
        }
    }
    assert!(hooked > 0 && texted > 0 && plain > 0, "branches {hooked} {texted} {plain}");
}
