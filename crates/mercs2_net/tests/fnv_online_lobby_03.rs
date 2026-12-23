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
    }

    impl Host {
        fn record(&mut self, callee: Callee, args: &[u32], buf: &[u8]) -> u32 {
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
                let callee = if at < 0x0D00_0000 {
                    Callee::Ext(at)
                } else {
                    let (slot, object) = name.strip_prefix('s').and_then(|n| n.split_once('_')).unwrap_or_else(|| panic!("slot stub name {name}"));
                    let hex = |s: &str| u32::from_str_radix(s, 16).expect("hex in a stub name");
                    Callee::Slot(0x017D_0000 | hex(object), hex(slot))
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
            Host { made: Vec::new(), answers }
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
use mercs2_net::lobby::{CreateGame, Lobby, LobbyRecord, SocketGlobals, UpdateGame, LOBBY_RECORD_SIZE};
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

/// `0x845000` (stack: the source object). The exe's buffer is whatever its stack held (no stub writes it), so the bytes of
/// each slot `0x6C` call are compared with what the port's host wrote for that key: the buffer the port read is the buffer
/// it hands on.
#[test]
fn fn_00845000_copy_attributes() {
    for r in [rig!("00845000", "0x00845000", 1), rig!("00845000_nosession", "0x00845000", 1)] {
        for c in &r.v.cases {
            let mut host = r.host();
            Lobby::copy_attributes(&mut host, r.input_word(c, "source"));
            r.assert_calls_with(c, &host, |i, got, want| {
                if let Callee::Slot(_, 0x6C) = got.callee {
                    assert_eq!(got.buf.len(), 0x80, "call {i}");
                    assert_eq!(&got.buf[..4], &got.args[0].to_le_bytes(), "call {i}: the value read for this key");
                    got.buf.clear();
                }
                // The buffer's address on the exe's stack: slot 0x20's second argument and slot 0x6C's second.
                if let Callee::Slot(_, 0x20 | 0x6C) = want.callee {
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
