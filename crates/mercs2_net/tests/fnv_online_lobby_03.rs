//! The lobby class's functions (`0x8449F0..0x847760`, vtable `0xBE3030`) against the exe's own bytes: each test reads the
//! vectors files that `mercs2_probe fn-vectors` wrote for the function's specs (`tests/fn_vectors/<va>[_variant].yaml` ->
//! `.vec`), gives the port's own item the same inputs, and compares the calls it makes and the memory it leaves with what the
//! exe's bytes did. The SDK's answers are read from the spec's `returns:` values.
//!
//! In a spec, a stub with an `at:` inside the image is a function of the exe; any other stub is a vtable slot and is named
//! `s<slot>_<low 16 bits of the object>` (both hexadecimal), the object being at `0x017D0000 | <those bits>`.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<va>.vec`.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};
    use mercs2_net::lobby::{Lobby, LobbySdk, LOBBY_SIZE};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Where the specs put the lobby object.
    pub const LOBBY_AT: u32 = 0x017D_0000;
    /// The capture of the whole lobby object.
    pub const LOBBY_MEM: &str = "mem:0x017D0000:0x200";

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Callee {
        /// A vtable slot: the object's address and the slot offset.
        Slot(u32, u32),
        /// A function of the exe the port does not have.
        Ext(u32),
    }

    struct Stub {
        callee: Callee,
        /// Each argument's byte count behind the word (0 = the word only).
        layout: Vec<usize>,
    }

    /// One call: the argument words (a pointer whose bytes are recorded is 0) and those bytes.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Made {
        pub callee: Callee,
        pub args: Vec<u32>,
        pub buf: Vec<u8>,
    }

    /// The SDK the port's function calls: records every call and answers each from the spec's `returns:`.
    pub struct Host {
        pub made: Vec<Made>,
        answers: Vec<(Callee, Vec<u32>, bool, usize)>,
        /// Answers the test gives for callees the spec replaces with code of its own (a `poke:`), which the exe's run does
        /// not record: the port's call is answered and left out of the comparison.
        pub poked: Vec<(Callee, u32)>,
        /// The 64-bit answers of those: the callee and the object it is called on. A call of another slot or address,
        /// on another object or with other arguments is not answered.
        pub wide: Vec<(Callee, u32, u64)>,
        /// What a callee writes through its pointer argument, by callee address.
        pub fills: Vec<(u32, Vec<(usize, u32)>)>,
        /// The memory the SDK gives: `(address, bytes)`.
        pub memory: Vec<(u32, Vec<u8>)>,
    }

    impl Host {
        fn read(&self, address: u32) -> Option<&[u8]> {
            self.memory.iter().find(|(at, b)| address >= *at && address < *at + b.len() as u32).map(|(at, b)| &b[(address - at) as usize..])
        }
    }

    impl Host {
        fn record(&mut self, callee: Callee, args: &[u32], buf: &[u8]) -> u32 {
            if let Some((_, v)) = self.poked.iter().find(|p| p.0 == callee) {
                return *v;
            }
            self.made.push(Made { callee, args: args.to_vec(), buf: buf.to_vec() });
            let entry = self.answers.iter_mut().find(|a| a.0 == callee);
            let (_, values, listed, next) = entry.unwrap_or_else(|| panic!("the spec has no stub for {callee:x?}"));
            let i = if *listed { *next } else { 0 };
            *next += 1;
            *values.get(i).unwrap_or_else(|| panic!("call {} of {callee:x?} is past the spec's `returns` list", i + 1))
        }
    }

    impl LobbySdk for Host {
        fn vcall(&mut self, object: u32, slot: u32, args: &[u32]) -> u32 {
            self.record(Callee::Slot(object, slot), args, &[])
        }

        fn ext(&mut self, address: u32, args: &[u32]) -> u32 {
            self.record(Callee::Ext(address), args, &[])
        }

        fn vcall_buf(&mut self, object: u32, slot: u32, args: &[u32], buf_at: usize, buf: &[u8]) -> u32 {
            let mut a = args.to_vec();
            a[buf_at] = 0;
            self.record(Callee::Slot(object, slot), &a, buf)
        }

        /// Writes the key (the first argument) into the buffer, so that the test can follow the buffer to its use.
        fn vcall_fill(&mut self, object: u32, slot: u32, args: &[u32], buf_at: usize, buf: &mut [u8]) -> Option<u32> {
            buf[..4].copy_from_slice(&args[0].to_le_bytes());
            let mut a = args.to_vec();
            a[buf_at] = 0;
            Some(self.record(Callee::Slot(object, slot), &a, &[]))
        }

        fn ext_fill(&mut self, address: u32, args: &[u32], buf_at: usize, buf: &mut [u8]) -> Option<u32> {
            let mut a = args.to_vec();
            a[buf_at] = 0;
            let answer = self.record(Callee::Ext(address), &a, &[]);
            for (at, word) in self.fills.iter().filter(|f| f.0 == address).flat_map(|f| &f.1) {
                buf[*at..*at + 4].copy_from_slice(&word.to_le_bytes());
            }
            Some(answer)
        }

        fn vcall64(&mut self, object: u32, slot: u32, args: &[u32]) -> Option<u64> {
            self.wide.iter().find(|w| w.0 == Callee::Slot(object, slot) && args.is_empty()).map(|w| w.2)
        }

        fn ext64(&mut self, address: u32, args: &[u32]) -> Option<u64> {
            self.wide.iter().find(|w| w.0 == Callee::Ext(address) && args == [w.1]).map(|w| w.2)
        }

        fn word(&mut self, address: u32) -> Option<u32> {
            self.read(address).filter(|b| b.len() >= 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        }

        fn text(&mut self, address: u32) -> Option<Vec<u8>> {
            self.read(address).map(|b| b.iter().copied().take_while(|c| *c != 0).collect())
        }
    }

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    fn number(s: &str) -> u32 {
        let s = s.trim();
        match s.strip_prefix("0x") {
            Some(h) => u32::from_str_radix(h, 16),
            None => s.parse::<i64>().map(|v| v as u32),
        }
        .unwrap_or_else(|_| panic!("number {s:?} in the spec"))
    }

    /// The text of `key:` in a one-line flow mapping.
    fn field<'a>(line: &'a str, key: &str) -> Option<&'a str> {
        let at = line.find(&format!(" {key}: "))? + key.len() + 3;
        let rest = &line[at..];
        if let Some(list) = rest.strip_prefix('[') {
            return Some(&rest[..list.find(']')? + 2]);
        }
        Some(&rest[..rest.find([',', '}']).unwrap_or(rest.len())])
    }

    /// One spec run: the vectors and what the spec declares.
    pub struct Rig {
        pub v: Vectors,
        args: Vec<String>,
        captures: Vec<String>,
        stubs: Vec<Stub>,
        returns: Vec<(String, Vec<u32>, bool)>,
        names: Vec<String>,
    }

    impl Rig {
        pub fn new(vec: &str, yaml: &str, function: &str, cases: usize) -> Rig {
            let v = Vectors::parse(vec).expect("vectors file parses");
            assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
            assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
            let returned = v.cases.iter().filter(|c| c.end == End::Returned).count();
            assert_eq!((returned, v.cases.len()), (cases, cases), "every row returned");
            let list = |key: &str| v.header(key).map_or(Vec::new(), |s| s.split(',').map(str::to_string).collect::<Vec<_>>());
            let args = list("args").iter().map(|a| a.split(':').next().unwrap_or_default().to_string()).collect();
            let captures = list("captures");
            let mut stubs = Vec::new();
            let mut names = Vec::new();
            for (key, value) in &v.header {
                if key != "stub" {
                    continue;
                }
                let mut parts = value.split(' ');
                let (_, name) = (parts.next(), parts.next().expect("stub name"));
                let at = number(parts.next().and_then(|p| p.strip_prefix("at=")).expect("stub address"));
                let layout = parts.next().and_then(|p| p.strip_prefix("args=")).expect("stub arguments");
                let layout = layout.split(',').filter(|a| !a.is_empty()).map(|a| a.split(':').nth(1).map_or(0, |n| n.parse().unwrap_or(0))).collect();
                let hex = |s: &str| u32::from_str_radix(s, 16).expect("hex in a stub name");
                // `t<address>`: a stub that a `poke:` at `address` jumps to, so it sits elsewhere.
                let callee = if let Some((slot, object)) = name.strip_prefix('s').and_then(|n| n.split_once('_')) {
                    Callee::Slot(0x017D_0000 | hex(object), hex(slot))
                } else if let Some(target) = name.strip_prefix('t') {
                    Callee::Ext(hex(target))
                } else {
                    assert!(at < 0x0D00_0000, "stub {name} is neither a slot nor at an address of the exe");
                    Callee::Ext(at)
                };
                stubs.push(Stub { callee, layout });
                names.push(name.to_string());
            }
            let mut returns = Vec::new();
            for line in yaml.lines().filter(|l| l.trim_start().starts_with("- {name: ")) {
                let name = line.trim_start().trim_start_matches("- {name: ");
                let name = &name[..name.find(',').unwrap_or(name.len())];
                let Some(r) = field(line, "returns") else { continue };
                let listed = r.starts_with('[');
                let values = r.trim_matches(['[', ']']).split(',').map(number).collect();
                returns.push((name.to_string(), values, listed));
            }
            Rig { v, args, captures, stubs, returns, names }
        }

        pub fn input<'a>(&self, c: &'a Case, name: &str) -> &'a [u8] {
            let i = self.args.iter().position(|a| a == name).unwrap_or_else(|| panic!("no argument {name}"));
            &c.inputs[i]
        }

        pub fn input_word(&self, c: &Case, name: &str) -> u32 {
            word(self.input(c, name), 0)
        }

        pub fn output<'a>(&self, c: &'a Case, capture: &str) -> &'a [u8] {
            let i = self.captures.iter().position(|a| a == capture).unwrap_or_else(|| panic!("no capture {capture}"));
            &c.outputs[i]
        }

        pub fn lobby(&self, c: &Case) -> Lobby {
            let mut lob = Lobby::new(LOBBY_AT);
            let b = self.input(c, "lobby");
            assert_eq!(b.len(), LOBBY_SIZE);
            lob.bytes.copy_from_slice(b);
            lob
        }

        pub fn host(&self) -> Host {
            let answers = self
                .stubs
                .iter()
                .zip(&self.names)
                .map(|(s, name)| {
                    let r = self.returns.iter().find(|r| &r.0 == name).unwrap_or_else(|| panic!("no `returns` for {name}"));
                    (s.callee, r.1.clone(), r.2, 0)
                })
                .collect();
            Host { made: Vec::new(), answers, poked: Vec::new(), wide: Vec::new(), fills: Vec::new(), memory: Vec::new() }
        }

        /// The first word (`ecx`, the object) of the exe's first call of `address` in this case: where the exe's function
        /// keeps a stack object.
        pub fn exe_object(&self, c: &Case, address: u32) -> Option<u32> {
            self.expected(c).iter().find(|m| m.callee == Callee::Ext(address)).map(|m| m.args[0])
        }

        /// As [`Rig::assert_calls_with`], leaving out the exe's calls of `without`, which the port only logs. Returns how many
        /// of those the exe made.
        pub fn assert_calls_without(&self, c: &Case, host: &Host, without: u32) -> usize {
            let mut want = self.expected(c);
            let n = want.len();
            want.retain(|m| m.callee != Callee::Ext(without));
            assert_eq!(host.made, want, "case {}: the calls into the SDK", c.index);
            n - want.len()
        }

        /// The exe's calls of this case as the port's host would have seen them.
        fn expected(&self, c: &Case) -> Vec<Made> {
            let out = self.output(c, "calls");
            let n = word(out, 0) as usize;
            assert!(n <= 512, "case {}: {n} calls", c.index);
            let mut at = 4;
            let mut v = Vec::new();
            for _ in 0..n {
                let stub = &self.stubs[word(out, at) as usize];
                at += 8;
                let mut args = Vec::new();
                let mut buf = Vec::new();
                for &len in &stub.layout {
                    let w = word(out, at);
                    at += 4;
                    if len == 0 {
                        args.push(w);
                    } else {
                        args.push(0);
                        buf.extend_from_slice(&out[at..at + len]);
                        at += len;
                    }
                }
                let callee = match stub.callee {
                    Callee::Slot(_, slot) => Callee::Slot(args.remove(0), slot),
                    ext => ext,
                };
                v.push(Made { callee, args, buf });
            }
            assert_eq!(at, out.len(), "the calls output is decoded to its end");
            v
        }

        /// Compare the port's calls with the exe's, after `adjust` has been applied to each pair.
        pub fn assert_calls_with(&self, c: &Case, host: &Host, adjust: impl Fn(usize, &mut Made, &mut Made)) {
            let mut want = self.expected(c);
            let mut got = host.made.clone();
            for (i, (g, w)) in got.iter_mut().zip(&mut want).enumerate() {
                adjust(i, g, w);
                assert_eq!(g, w, "case {}: call {i} into the SDK", c.index);
            }
            assert_eq!(got.len(), want.len(), "case {}: number of calls into the SDK", c.index);
        }

        pub fn assert_calls(&self, c: &Case, host: &Host) {
            self.assert_calls_with(c, host, |_, _, _| {});
        }

        pub fn assert_lobby(&self, c: &Case, lob: &Lobby) {
            assert_eq!(lob.bytes.as_slice(), self.output(c, LOBBY_MEM), "case {}: the lobby's bytes", c.index);
        }
    }
}

use mercs2_formats::fn_vectors::Case;
use mercs2_net::lobby::{
    answer_join_845b00, connection_failure_8474a0, delete_96c700, request_846440, request_846590, request_846760, request_846990, request_846a50, CreateGame, Lobby, LobbyRecord, SocketGlobals, UpdateGame,
    FAILURE_BLOCK_SIZE, LOBBY_RECORD_SIZE,
};
use support::{Callee, Rig, LOBBY_AT};

macro_rules! rig {
    ($file:literal, $function:literal, $cases:literal) => {
        Rig::new(include_str!(concat!("fn_vectors/", $file, ".vec")), include_str!(concat!("fn_vectors/", $file, ".yaml")), $function, $cases)
    };
}

const RECORD_AT: u32 = 0x017D_4000;
const RECORD_MEM: &str = "mem:0x017D4000:0x30C";

fn record(r: &Rig, c: &Case) -> LobbyRecord {
    let mut record = LobbyRecord { addr: RECORD_AT, bytes: [0; LOBBY_RECORD_SIZE] };
    record.bytes.copy_from_slice(r.input(c, "record"));
    record
}

/// `0x8449F0` (`esi` = the lobby): a record present, a record built, and the allocator answering null.
#[test]
fn fn_008449f0_create_record() {
    for r in [rig!("008449f0", "0x008449f0", 2), rig!("008449f0_nomem", "0x008449f0", 1)] {
        for c in &r.v.cases {
            let (mut lob, mut host) = (r.lobby(c), r.host());
            lob.create_record(&mut host);
            r.assert_lobby(c, &lob);
            r.assert_calls(c, &host);
        }
    }
}

/// `0x844A60` (`eax` = the lobby): the three answers of the alternate core, no core, and no record.
#[test]
fn fn_00844a60_shut_down() {
    for r in [
        rig!("00844a60_five", "0x00844a60", 2),
        rig!("00844a60_two", "0x00844a60", 1),
        rig!("00844a60_stay", "0x00844a60", 1),
        rig!("00844a60_nocore", "0x00844a60", 1),
        rig!("00844a60_bare", "0x00844a60", 1),
    ] {
        for c in &r.v.cases {
            let (mut lob, mut host, mut g) = (r.lobby(c), r.host(), socket_globals(&r, c));
            let mut instance = r.input_word(c, "instance");
            lob.shut_down(&mut host, &mut g, &mut instance);
            r.assert_lobby(c, &lob);
            assert_socket_globals(&r, c, &g);
            assert_eq!(&instance.to_le_bytes()[..], r.output(c, "mem:0x0117645C:4"), "case {}: the singleton", c.index);
            r.assert_calls(c, &host);
        }
    }
}

/// `0x8455C0` (`ecx` = the object, stack: flags). The free (`0x84ACD0`) is the one call the port reports instead.
#[test]
fn fn_008455c0_delete() {
    let r = rig!("008455c0", "0x008455c0", 3);
    for c in &r.v.cases {
        let mut host = r.host();
        let free = delete_96c700(&mut host, r.input_word(c, "self"), r.input_word(c, "flags"));
        let exe_frees = r.assert_calls_without(c, &host, 0x0084_ACD0);
        assert_eq!(usize::from(free), exe_frees, "case {}: the free", c.index);
    }
}

/// `0x8455E0` (`ecx` = the lobby): status 0 with and without the game's block, -602, -601 and their neighbours.
#[test]
fn fn_008455e0_joined() {
    for r in [
        rig!("008455e0", "0x008455e0", 6),
        rig!("008455e0_noinfo", "0x008455e0", 1),
        rig!("008455e0_nosession", "0x008455e0", 1),
        rig!("008455e0_nocore", "0x008455e0", 1),
    ] {
        for c in &r.v.cases {
            let (mut lob, mut host) = (r.lobby(c), r.host());
            host.memory.push((0x017D_6200, r.input(c, "info").to_vec()));
            let local = r.exe_object(c, 0x0096_BF70).unwrap_or(0);
            lob.joined(&mut host, r.input_word(c, "listener"), r.input_word(c, "status"), local);
            r.assert_lobby(c, &lob);
            r.assert_calls(c, &host);
        }
    }
}

/// `0x845B00`: the name found, not found (a prefix, another, the empty text), an empty list, null entries, an accept type
/// other than 2, and each missing object. `ok` is compared in its low byte: the exe pushes the word holding that byte.
#[test]
fn fn_00845b00_answer_join() {
    for r in [
        rig!("00845b00", "0x00845b00", 4),
        rig!("00845b00_null", "0x00845b00", 1),
        rig!("00845b00_empty", "0x00845b00", 1),
        rig!("00845b00_open", "0x00845b00", 1),
        rig!("00845b00_nofriends", "0x00845b00", 1),
        rig!("00845b00_noobject", "0x00845b00", 1),
        rig!("00845b00_nosession", "0x00845b00", 1),
    ] {
        for c in &r.v.cases {
            let mut host = r.host();
            host.memory.push((0x017D_6300, r.input(c, "mine").to_vec()));
            host.memory.push((0x017D_6400, r.input(c, "theirs").to_vec()));
            answer_join_845b00(&mut host, r.input_word(c, "name"), r.input_word(c, "peer"));
            r.assert_calls_with(c, &host, |_, got, want| {
                if let Callee::Slot(_, 0x60) = got.callee {
                    want.args[1] &= 0xFF;
                }
            });
        }
    }
}

/// `0x844B60` (`eax` = the lobby, stack: the name), with and without the core's slot `0x40` object. The spec replaces the
/// 64-bit slot `0x38` with code answering `0x1122334455667788`.
#[test]
fn fn_00844b60_send() {
    for r in [rig!("00844b60", "0x00844b60", 2), rig!("00844b60_nosession", "0x00844b60", 1)] {
        for c in &r.v.cases {
            let (mut lob, mut host) = (r.lobby(c), r.host());
            host.wide.push((Callee::Slot(0x017D_0E00, 0x38), 0x017D_0E00, 0x1122_3344_5566_7788));
            lob.send_844b60(&mut host, r.input_word(c, "name"));
            r.assert_lobby(c, &lob);
            r.assert_calls(c, &host);
        }
    }
}

/// `0x846550` (`ecx` = the lobby): a failed request, a good one, and no object at `+0x120`.
#[test]
fn fn_00846550_callback() {
    for r in [rig!("00846550_fail", "0x00846550", 1), rig!("00846550_ok", "0x00846550", 1), rig!("00846550_none", "0x00846550", 1)] {
        for c in &r.v.cases {
            let (lob, mut host) = (r.lobby(c), r.host());
            lob.on_846550(&mut host, r.input_word(c, "req"));
            r.assert_calls(c, &host);
        }
    }
}

/// `0x846C30` (`ecx` = the lobby): a failed request and a good one.
#[test]
fn fn_00846c30_callback() {
    for r in [rig!("00846c30_fail", "0x00846c30", 1), rig!("00846c30_ok", "0x00846c30", 1)] {
        for c in &r.v.cases {
            let (lob, mut host) = (r.lobby(c), r.host());
            lob.on_846c30(&mut host, r.input_word(c, "req"));
            r.assert_calls(c, &host);
        }
    }
}

/// `0x846850` (`ecx` = the lobby): a failed request, an entry, no entry, no object at `+0x120`. The spec's code at
/// `0x973560` writes the text `"ABCD"`, the float 1.5 and the word `0x1234` into the record before the stub answers.
#[test]
fn fn_00846850_callback() {
    for r in [
        rig!("00846850_fail", "0x00846850", 1),
        rig!("00846850_entry", "0x00846850", 1),
        rig!("00846850_noentry", "0x00846850", 1),
        rig!("00846850_none", "0x00846850", 1),
    ] {
        for c in &r.v.cases {
            let (lob, mut host) = (r.lobby(c), r.host());
            host.fills.push((0x0097_3560, vec![(0, 0x4443_4241), (0x40, 1.5f32.to_bits()), (0x144, 0x1234)]));
            let reader = r.exe_object(c, 0x0097_35C0).unwrap_or(0);
            lob.on_846850(&mut host, r.input_word(c, "req"), reader);
            r.assert_calls_with(c, &host, |i, got, want| {
                // The record's address on the exe's stack.
                if got.callee == Callee::Ext(0x0097_3560) {
                    want.args[2] = 0;
                }
                if let Callee::Slot(_, 0x58) = got.callee {
                    assert_eq!(got.buf.len(), 0x148, "call {i}");
                    got.buf.truncate(4);
                }
            });
        }
    }
}

/// The exe's request object in this case.
fn request_of(r: &Rig, c: &Case) -> u32 {
    r.exe_object(c, 0x0097_5650).unwrap_or(0)
}

/// The exe's game-request block: the pointer and the unset word cleared, followed by the records the spec's code copied out.
fn game_block(r: &Rig, c: &Case, got: &mut support::Made, want: &mut support::Made, records: &str) {
    if let Callee::Slot(_, 0x0C) = got.callee {
        want.buf[0x0C..0x10].fill(0);
        want.buf[0x14..0x18].fill(0);
        want.buf.extend_from_slice(r.output(c, records));
    }
}

/// `0x846440`: the record for levels 0, -0, 1.5 and NaN, a failed request, and no object.
#[test]
fn fn_00846440_request() {
    for r in [rig!("00846440", "0x00846440", 4), rig!("00846440_fail", "0x00846440", 1), rig!("00846440_none", "0x00846440", 1)] {
        for c in &r.v.cases {
            let mut host = r.host();
            request_846440(&mut host, r.input_word(c, "user"), r.input_word(c, "value"), r.input_word(c, "level"), request_of(&r, c));
            r.assert_calls_with(c, &host, |_, got, want| game_block(&r, c, got, want, "mem:0x017D6000:20"));
        }
    }
}

/// `0x846590`: the two records with a positive, a zero and a negative age, a failed request, and no object. The spec's code
/// gives the clock (`0x017D6100`) and the date (`0x96D200`) the 64-bit values below.
#[test]
fn fn_00846590_request() {
    let cases: [(Rig, u64); 4] = [
        (rig!("00846590", "0x00846590", 3), 0x0000_0001_0000_0003),
        (rig!("00846590_ago", "0x00846590", 1), 0x01D0_0000_0000_0001),
        (rig!("00846590_fail", "0x00846590", 1), 0x0000_0001_0000_0003),
        (rig!("00846590_none", "0x00846590", 1), 0x0000_0001_0000_0003),
    ];
    for (r, date) in &cases {
        for c in &r.v.cases {
            let time = r.exe_object(c, 0x0096_D1D0).unwrap_or(0);
            let mut host = r.host();
            if time != 0 {
                let clock = r.input(c, "clock");
                let now = u64::from_le_bytes(clock[..8].try_into().expect("eight bytes"));
                host.wide.push((Callee::Ext(0x0096_D3A0), 0x017D_6100, now));
                host.wide.push((Callee::Ext(0x0096_D3A0), time, *date));
            }
            request_846590(&mut host, r.input_word(c, "user"), r.input_word(c, "value"), request_of(r, c), time);
            r.assert_calls_with(c, &host, |_, got, want| game_block(r, c, got, want, "mem:0x017D6000:40"));
        }
    }
}

/// `0x846760`: both callbacks (the byte, not the word), a failed request, and no object.
#[test]
fn fn_00846760_request() {
    for r in [rig!("00846760", "0x00846760", 3), rig!("00846760_fail", "0x00846760", 1), rig!("00846760_none", "0x00846760", 1)] {
        for c in &r.v.cases {
            let mut host = r.host();
            let quiet = r.input_word(c, "quiet") as u8;
            request_846760(&mut host, r.input_word(c, "user"), r.input_word(c, "value"), quiet, request_of(&r, c));
            r.assert_calls(c, &host);
        }
    }
}

/// `0x846990` and `0x846A50`, with and without the core's slot `0x10` object.
#[test]
fn fn_00846990_request() {
    for r in [rig!("00846990", "0x00846990", 1), rig!("00846990_none", "0x00846990", 1)] {
        for c in &r.v.cases {
            let mut host = r.host();
            request_846990(&mut host, r.input_word(c, "user"), r.input_word(c, "value"), request_of(&r, c));
            r.assert_calls(c, &host);
        }
    }
}

#[test]
fn fn_00846a50_request() {
    for r in [rig!("00846a50", "0x00846a50", 1), rig!("00846a50_none", "0x00846a50", 1)] {
        for c in &r.v.cases {
            let mut host = r.host();
            request_846a50(&mut host, r.input_word(c, "user"), request_of(&r, c));
            r.assert_calls(c, &host);
        }
    }
}

/// `0x8474A0` (`eax` = the block): every state answer against every first flag, with and without an owner. The exe's post
/// (`0x61C550`) is the one call the port logs instead.
#[test]
fn fn_008474a0_connection_failure() {
    let r = rig!("008474a0", "0x008474a0", 36);
    for c in &r.v.cases {
        let mut host = r.host();
        host.poked.push((Callee::Slot(0x017D_0C80, 0x0C), r.input_word(c, "state")));
        let mut block = [0u8; FAILURE_BLOCK_SIZE];
        block.copy_from_slice(r.input(c, "block"));
        let posted = connection_failure_8474a0(&mut host, &mut block, r.input_word(c, "owner"));
        assert_eq!(block.as_slice(), r.output(c, "mem:0x017D7000:0x1C"), "case {}: the block", c.index);
        let exe_posts = r.assert_calls_without(c, &host, 0x0061_C550);
        assert_eq!(usize::from(posted), exe_posts, "case {}: whether the event is posted", c.index);
    }
}

/// `0x844F90` (`eax` = the lobby, `esi` = the record).
#[test]
fn fn_00844f90_init_record() {
    let r = rig!("00844f90", "0x00844f90", 5);
    for c in &r.v.cases {
        let (lob, mut host, mut rec) = (Lobby::new(r.input_word(c, "lob")), r.host(), record(&r, c));
        lob.init_record(&mut host, &mut rec);
        assert_eq!(rec.bytes.as_slice(), r.output(c, RECORD_MEM), "case {}: the record", c.index);
        r.assert_calls(c, &host);
    }
}

/// `0x844BF0` (`edi` = the lobby, eight stack words), with and without the core's slot `0x40` object.
#[test]
fn fn_00844bf0_create_game() {
    for r in [rig!("00844bf0", "0x00844bf0", 4), rig!("00844bf0_nosession", "0x00844bf0", 1)] {
        for c in &r.v.cases {
            let (mut lob, mut host, mut rec) = (r.lobby(c), r.host(), record(&r, c));
            let game = CreateGame {
                a1: r.input_word(c, "a1"),
                map: r.input_word(c, "map"),
                mission: r.input_word(c, "mission"),
                character: r.input_word(c, "character"),
                accept_type: r.input_word(c, "accept"),
                friendly_fire: r.input_word(c, "fire"),
                use_voice: r.input_word(c, "voice"),
                is_dlc: r.input_word(c, "dlc"),
            };
            lob.create_game(&mut host, &mut rec, game);
            r.assert_lobby(c, &lob);
            assert_eq!(rec.bytes.as_slice(), r.output(c, RECORD_MEM), "case {}: the record", c.index);
            r.assert_calls(c, &host);
        }
    }
}

/// `0x844DF0` (`edi` = the accept type, eight stack words): the whole path and both early exits.
#[test]
fn fn_00844df0_update_game() {
    for r in [rig!("00844df0", "0x00844df0", 3), rig!("00844df0_nogame", "0x00844df0", 1), rig!("00844df0_noobject", "0x00844df0", 2)] {
        for c in &r.v.cases {
            let mut host = r.host();
            let game = UpdateGame {
                map: r.input_word(c, "map"),
                mission: r.input_word(c, "mission"),
                character: r.input_word(c, "character"),
                accept_type: r.input_word(c, "accept"),
                friendly_fire: r.input_word(c, "fire"),
                is_dlc: r.input_word(c, "dlc"),
                money: r.input_word(c, "money"),
                oil: r.input_word(c, "oil"),
                duration: r.input_word(c, "duration"),
            };
            Lobby::update_game(&mut host, game);
            r.assert_calls(c, &host);
        }
    }
}

/// `0x845000` (stack: the source object). The exe's buffer is whatever its stack held (no stub writes it), so what is
/// compared is that the buffer filled is the buffer handed on: in the exe's calls, each slot `0x6C` gets the pointer the
/// slot `0x20` before it got; in the port's, it gets the bytes the host wrote for that key.
#[test]
fn fn_00845000_copy_attributes() {
    for r in [rig!("00845000", "0x00845000", 1), rig!("00845000_nosession", "0x00845000", 1), rig!("00845000_gone", "0x00845000", 1)] {
        for c in &r.v.cases {
            let mut host = r.host();
            Lobby::copy_attributes(&mut host, r.input_word(c, "source"));
            // The buffer pointer of the exe's last slot 0x20 call.
            let filled = std::cell::Cell::new(None);
            r.assert_calls_with(c, &host, |i, got, want| {
                if let Callee::Slot(_, 0x6C) = got.callee {
                    assert_eq!(got.buf.len(), 0x80, "call {i}");
                    assert_eq!(&got.buf[..4], &got.args[0].to_le_bytes(), "call {i}: the value read for this key");
                    got.buf.clear();
                }
                // The buffer's address on the exe's stack: slot 0x20's second argument and slot 0x6C's second.
                if let Callee::Slot(_, slot @ (0x20 | 0x6C)) = want.callee {
                    if slot == 0x20 {
                        filled.set(Some(want.args[1]));
                    } else {
                        assert_eq!(Some(want.args[1]), filled.get(), "call {i}: the exe hands on the buffer it had filled");
                    }
                    want.args[1] = 0;
                }
            });
        }
    }
}

/// `0x8459E0` (stack: the lobby): the whole path and each early exit.
#[test]
fn fn_008459e0_drop_players() {
    for r in [
        rig!("008459e0_full", "0x008459e0", 34),
        rig!("008459e0_none", "0x008459e0", 1),
        rig!("008459e0_gone", "0x008459e0", 1),
        rig!("008459e0_nob", "0x008459e0", 1),
        rig!("008459e0_noc4", "0x008459e0", 1),
    ] {
        for c in &r.v.cases {
            assert_eq!(r.input_word(c, "lob"), LOBBY_AT);
            let mut lob = r.lobby(c);
            let mut host = r.host();
            lob.drop_players(&mut host);
            r.assert_lobby(c, &lob);
            r.assert_calls(c, &host);
        }
    }
}

fn socket_globals(r: &Rig, c: &mercs2_formats::fn_vectors::Case) -> SocketGlobals {
    let flags = r.input(c, "flags");
    SocketGlobals {
        open_1176458: flags[0],
        byte_1176459: flags[1],
        word_ff44b0: r.input_word(c, "b0"),
        word_ff44b8: r.input_word(c, "b8"),
        socket_ce8e98: r.input_word(c, "sock"),
    }
}

fn assert_socket_globals(r: &Rig, c: &mercs2_formats::fn_vectors::Case, g: &SocketGlobals) {
    assert_eq!(&[g.open_1176458, g.byte_1176459][..], r.output(c, "mem:0x01176458:2"), "case {}", c.index);
    assert_eq!(&g.word_ff44b0.to_le_bytes()[..], r.output(c, "mem:0x00FF44B0:4"), "case {}", c.index);
    assert_eq!(&g.word_ff44b8.to_le_bytes()[..], r.output(c, "mem:0x00FF44B8:4"), "case {}", c.index);
}

/// `0x845960` (`ecx` = the lobby, one unread stack word).
#[test]
fn fn_00845960_leave_after_close() {
    let r = rig!("00845960", "0x00845960", 3);
    for c in &r.v.cases {
        let (mut lob, mut host, mut g) = (r.lobby(c), r.host(), socket_globals(&r, c));
        lob.leave_after_close(&mut host, &mut g);
        r.assert_lobby(c, &lob);
        assert_socket_globals(&r, c, &g);
        r.assert_calls(c, &host);
    }
}

/// `0x8459C0` (`ecx` = the lobby, stack: the word).
#[test]
fn fn_008459c0_leave_with() {
    let r = rig!("008459c0", "0x008459c0", 3);
    for c in &r.v.cases {
        let (mut lob, mut host) = (r.lobby(c), r.host());
        lob.leave_with(&mut host, r.input_word(c, "a"));
        r.assert_lobby(c, &lob);
        r.assert_calls(c, &host);
    }
}

/// `0x845910` (`ecx` = the lobby).
#[test]
fn fn_00845910_leave() {
    let r = rig!("00845910", "0x00845910", 3);
    for c in &r.v.cases {
        let (mut lob, mut host, mut g) = (r.lobby(c), r.host(), socket_globals(&r, c));
        lob.leave(&mut host, &mut g);
        r.assert_lobby(c, &lob);
        assert_socket_globals(&r, c, &g);
        r.assert_calls(c, &host);
    }
}
