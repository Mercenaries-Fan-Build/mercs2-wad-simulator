//! The co-op synced-state manager's functions (`0x6FEDB0..0x6FFE40`, vtables `0xBB0794..0xBB0874`) against the exe's own
//! bytes: each test reads the vectors files that `mercs2_probe fn-vectors` wrote for the function's specs
//! (`tests/fn_vectors/<va>[_variant].yaml` -> `.vec`), feeds the same inputs to the port's own item and compares every
//! captured output and every call the exe made to the services it reaches (`0x6CDAC0`, `0x6BA020`, `0x700650`).
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<name>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<name>.vec`.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};
    use mercs2_net::synced_state::{SyncHost, SyncMessage};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file and check it is for `function` and for the image above.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// The cases that returned, and how many did not.
    pub fn returned(v: &Vectors) -> (Vec<&Case>, usize) {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        let other = v.cases.len() - ok.len();
        (ok, other)
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// One call a recording stub saw: the stub's index, its argument words and the bytes behind each argument that
    /// declares them (the layout `mercs2_probe`'s `fn_vectors` module doc gives for the `calls` output: `u32 count`, then
    /// per call `u32 stub index, u32 return address`, then per argument `u32 word` and, with `bytes: N`, N bytes).
    pub struct Call {
        pub stub: u32,
        pub words: Vec<u32>,
        pub bytes: Vec<Vec<u8>>,
    }

    /// Decode a `calls` output. `layout[stub]` lists each argument's byte count (0 = a word only).
    pub fn calls(out: &[u8], layout: &[&[usize]]) -> Vec<Call> {
        let n = word(out, 0) as usize;
        assert!(n <= (out.len() - 4) / 8, "{n} calls do not fit a calls output of {} bytes", out.len());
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

    /// The services the exe's stubs stood for: `0x6CDAC0` answers `players` one value per call, `0x6BA020` answers
    /// `accepts` one value per call; every call is kept in order (`order`: 0 = players, 1 = send).
    pub struct Host {
        pub server: bool,
        pub players: Vec<i32>,
        pub accepts: Vec<bool>,
        pub accept_700650: bool,
        pub order: Vec<u32>,
        pub sent: Vec<SyncMessage>,
        pub accepted_calls: usize,
        /// What `0x7002D0` answers, and `0x432740` (`owner`).
        pub known: bool,
        pub owner: bool,
        /// The event calls in order: `[stub index, a, b, c]` as the exe's recording stubs 0..4 hold them (begin, known, nil,
        /// key, post); the owner calls' keys.
        pub ev: Vec<[u32; 4]>,
        pub owner_keys: Vec<u32>,
    }

    impl Host {
        pub fn new(players: &[i32], accepts: &[bool]) -> Host {
            Host {
                server: false,
                players: players.to_vec(),
                accepts: accepts.to_vec(),
                accept_700650: false,
                order: Vec::new(),
                sent: Vec::new(),
                accepted_calls: 0,
                known: false,
                owner: false,
                ev: Vec::new(),
                owner_keys: Vec::new(),
            }
        }
    }

    impl SyncHost for Host {
        fn is_server(&self) -> bool {
            self.server
        }

        fn player_count(&mut self) -> i32 {
            let n = self.order.iter().filter(|s| **s == 0).count();
            self.order.push(0);
            self.players[n]
        }

        fn send(&mut self, message: &SyncMessage) -> bool {
            let n = self.sent.len();
            self.order.push(1);
            self.sent.push(*message);
            self.accepts[n]
        }

        fn accept_700650(&mut self) -> bool {
            self.accepted_calls += 1;
            self.accept_700650
        }

        fn event_begin(&mut self) {
            self.ev.push([0, 0, 0, 0]);
        }

        fn event_known(&mut self, hash: u32) -> bool {
            self.ev.push([1, hash, 0, 0]);
            self.known
        }

        fn push_nil(&mut self) {
            self.ev.push([2, 0, 0, 0]);
        }

        fn push_key(&mut self, key: u32) {
            self.ev.push([3, key, 0, 0]);
        }

        fn post_event(&mut self, hash: u32, table: u32, count: u32) {
            self.ev.push([4, hash, table, count]);
        }

        fn physics_owner_exists(&mut self, key: u32) -> bool {
            self.owner_keys.push(key);
            self.owner
        }
    }

    /// One variant of a sender's spec: its vectors file, what the stubs answered and how many rows returned.
    pub struct Variant {
        pub text: &'static str,
        pub players: &'static [i32],
        pub accepts: &'static [bool],
        pub rows: usize,
    }

    /// Run every returned case of every variant through `run` (the port's method on the record built from the input
    /// bytes) and compare the record's bytes and the calls the stubs recorded. Returns the number of messages sent.
    pub fn check_sender(function: &str, variants: &[Variant], run: impl Fn(&[u8], &mut Host) -> Vec<u8>) -> usize {
        let mut sent_total = 0;
        for var in variants {
            let v = load(var.text, function);
            let (ok, other) = returned(&v);
            assert_eq!((ok.len(), other), (var.rows, 0), "{}: every row returned", var.text.lines().nth(5).unwrap_or(""));
            for c in ok {
                let mut host = Host::new(var.players, var.accepts);
                let got = run(&c.inputs[0], &mut host);
                assert_eq!(got, c.outputs[0], "case {}: the record's bytes", c.index);
                let exe = calls(&c.outputs[1], &[&[], &[60, 0]]);
                let order: Vec<u32> = exe.iter().map(|k| k.stub).collect();
                assert_eq!(host.order, order, "case {}: the calls the exe made, in order", c.index);
                let exe_sends: Vec<&Call> = exe.iter().filter(|k| k.stub == 1).collect();
                assert_eq!(host.sent.len(), exe_sends.len(), "case {}: messages sent", c.index);
                for (m, k) in host.sent.iter().zip(exe_sends) {
                    assert_eq!(m.bytes.to_vec(), k.bytes[0], "case {}: the message the exe built", c.index);
                    assert_eq!(k.words[1], 1, "case {}: EDI is 1 at the send", c.index);
                }
                sent_total += host.sent.len();
            }
        }
        sent_total
    }
}

use mercs2_net::synced_state::{Record, Record08, Record10, Record18, Record1D8, Record28, Record3C, Record60, Record78};
use support::{calls, check_sender, load, returned, Host, Variant};

fn rec<const N: usize>(b: &[u8]) -> Record<N> {
    Record { bytes: b.try_into().expect("the input is the record's bytes") }
}

/// `0x6FF290` (`ecx` = the 0x28-byte record): type 0x13 carrying `+0x18..+0x28`, clears `+4` on an accepted send.
#[test]
fn fn_006ff290_record28_send() {
    let sent = check_sender(
        "0x006ff290",
        &[
            Variant { text: include_str!("fn_vectors/006ff290_p2_ok.vec"), players: &[2], accepts: &[true], rows: 66 },
            Variant { text: include_str!("fn_vectors/006ff290_p2_fail.vec"), players: &[2], accepts: &[false], rows: 56 },
            Variant { text: include_str!("fn_vectors/006ff290_p1.vec"), players: &[1], accepts: &[true], rows: 46 },
        ],
        |b, h| {
            let mut r: Record28 = rec(b);
            r.send(h);
            r.bytes.to_vec()
        },
    );
    assert!(sent > 0);
}

/// `0x6FF6C0` (`ecx` = the 8-byte record): type 0x16 carrying the byte at `+6`.
#[test]
fn fn_006ff6c0_record08_send() {
    let sent = check_sender(
        "0x006ff6c0",
        &[
            Variant { text: include_str!("fn_vectors/006ff6c0_p2_ok.vec"), players: &[2], accepts: &[true], rows: 48 },
            Variant { text: include_str!("fn_vectors/006ff6c0_p2_fail.vec"), players: &[2], accepts: &[false], rows: 38 },
            Variant { text: include_str!("fn_vectors/006ff6c0_p1.vec"), players: &[1], accepts: &[true], rows: 38 },
        ],
        |b, h| {
            let mut r: Record08 = rec(b);
            r.send(h);
            r.bytes.to_vec()
        },
    );
    assert!(sent > 0);
}

/// `0x6FF770` (`ecx` = the 0x10-byte singleton): type 0x27 carrying the word at `+0xC`.
#[test]
fn fn_006ff770_record10_send() {
    let sent = check_sender(
        "0x006ff770",
        &[
            Variant { text: include_str!("fn_vectors/006ff770_p2_ok.vec"), players: &[2], accepts: &[true], rows: 48 },
            Variant { text: include_str!("fn_vectors/006ff770_p2_fail.vec"), players: &[2], accepts: &[false], rows: 38 },
            Variant { text: include_str!("fn_vectors/006ff770_p1.vec"), players: &[1], accepts: &[true], rows: 38 },
        ],
        |b, h| {
            let mut r: Record10 = rec(b);
            r.send(h);
            r.bytes.to_vec()
        },
    );
    assert!(sent > 0);
}

/// `0x6FF850` (`ecx` = the 0x60-byte singleton): type 0x28 carrying `+0x34..+0x60`.
#[test]
fn fn_006ff850_record60_send() {
    let sent = check_sender(
        "0x006ff850",
        &[
            Variant { text: include_str!("fn_vectors/006ff850_p2_ok.vec"), players: &[2], accepts: &[true], rows: 84 },
            Variant { text: include_str!("fn_vectors/006ff850_p2_fail.vec"), players: &[2], accepts: &[false], rows: 74 },
            Variant { text: include_str!("fn_vectors/006ff850_p1.vec"), players: &[1], accepts: &[true], rows: 74 },
        ],
        |b, h| {
            let mut r: Record60 = rec(b);
            r.send(h);
            r.bytes.to_vec()
        },
    );
    assert!(sent > 0);
}

/// `0x6FF9E0` (`ecx` = the 0x78-byte record): type 2 carrying `+0x40..+0x78`.
#[test]
fn fn_006ff9e0_record78_send() {
    let sent = check_sender(
        "0x006ff9e0",
        &[
            Variant { text: include_str!("fn_vectors/006ff9e0_p2_ok.vec"), players: &[2], accepts: &[true], rows: 96 },
            Variant { text: include_str!("fn_vectors/006ff9e0_p2_fail.vec"), players: &[2], accepts: &[false], rows: 86 },
            Variant { text: include_str!("fn_vectors/006ff9e0_p1.vec"), players: &[1], accepts: &[true], rows: 86 },
        ],
        |b, h| {
            let mut r: Record78 = rec(b);
            r.send(h);
            r.bytes.to_vec()
        },
    );
    assert!(sent > 0);
}

/// `0x6FFBA0` (`ecx` = the 0x18-byte record): type 0xE carrying `+0x10..+0x18`.
#[test]
fn fn_006ffba0_record18_send() {
    let sent = check_sender(
        "0x006ffba0",
        &[
            Variant { text: include_str!("fn_vectors/006ffba0_p2_ok.vec"), players: &[2], accepts: &[true], rows: 52 },
            Variant { text: include_str!("fn_vectors/006ffba0_p2_fail.vec"), players: &[2], accepts: &[false], rows: 42 },
            Variant { text: include_str!("fn_vectors/006ffba0_p1.vec"), players: &[1], accepts: &[true], rows: 42 },
        ],
        |b, h| {
            let mut r: Record18 = rec(b);
            r.send(h);
            r.bytes.to_vec()
        },
    );
    assert!(sent > 0);
}

/// `0x6FFDD0` (`ecx` = the 0x3C-byte singleton): type 0x1A carrying `+0x20..+0x38`.
#[test]
fn fn_006ffdd0_record3c_send() {
    let sent = check_sender(
        "0x006ffdd0",
        &[
            Variant { text: include_str!("fn_vectors/006ffdd0_p2_ok.vec"), players: &[2], accepts: &[true], rows: 68 },
            Variant { text: include_str!("fn_vectors/006ffdd0_p2_fail.vec"), players: &[2], accepts: &[false], rows: 58 },
            Variant { text: include_str!("fn_vectors/006ffdd0_p1.vec"), players: &[1], accepts: &[true], rows: 58 },
        ],
        |b, h| {
            let mut r: Record3C = rec(b);
            r.send(h);
            r.bytes.to_vec()
        },
    );
    assert!(sent > 0);
}

/// `0x6FEE70` (`ecx` = the 0x1D8-byte record): types 0x10, 0x11 (one entry per call) and 0x12.
#[test]
fn fn_006fee70_record1d8_send() {
    let sent = check_sender(
        "0x006fee70",
        &[
            Variant { text: include_str!("fn_vectors/006fee70_p2_ok.vec"), players: &[2, 2], accepts: &[true, true], rows: 139 },
            Variant { text: include_str!("fn_vectors/006fee70_p2_fail.vec"), players: &[2, 2], accepts: &[false, false], rows: 94 },
            Variant { text: include_str!("fn_vectors/006fee70_p2_second_fails.vec"), players: &[2, 2], accepts: &[true, false], rows: 93 },
            Variant { text: include_str!("fn_vectors/006fee70_p1.vec"), players: &[1, 1], accepts: &[true, true], rows: 84 },
        ],
        |b, h| {
            let mut r: Record1D8 = rec(b);
            r.send(h);
            r.bytes.to_vec()
        },
    );
    assert!(sent > 0);
}

/// `0x6FEE70` keeps one message buffer: the vectors hold rows where the exe sends type 0x10 and then type 0x12 in one call
/// and the 0x12 message carries bytes 2 and 3 of the 0x10 word (message bytes 6 and 7), so the test above compares them.
#[test]
fn fn_006fee70_vectors_reach_the_shared_buffer() {
    let v = load(include_str!("fn_vectors/006fee70_p2_ok.vec"), "0x006fee70");
    let (ok, _) = returned(&v);
    let mut leftover = 0;
    for c in ok {
        let exe = calls(&c.outputs[1], &[&[], &[60, 0]]);
        let sends: Vec<&support::Call> = exe.iter().filter(|k| k.stub == 1).collect();
        if sends.len() == 2 && support::word(&sends[0].bytes[0], 0) == 0x10 && support::word(&sends[1].bytes[0], 0) == 0x12 {
            let (a, b) = (&sends[0].bytes[0], &sends[1].bytes[0]);
            assert_eq!(a[6..8], b[6..8], "case {}: the 0x12 message keeps the 0x10 word's bytes 2 and 3", c.index);
            if a[6..8] != [0, 0] {
                leftover += 1;
            }
        }
    }
    assert!(leftover > 0, "no row of the vectors reaches the shared buffer");
}

/// `0x6FEDB0` (`ecx` = the 0x1D8-byte record): zero `+8..+0x1D8`.
#[test]
fn fn_006fedb0_record1d8_reset() {
    let v = load(include_str!("fn_vectors/006fedb0.vec"), "0x006fedb0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (32, 0));
    for c in ok {
        let mut r: Record1D8 = rec(&c.inputs[0]);
        r.reset();
        assert_eq!(r.bytes.to_vec(), c.outputs[0], "case {}", c.index);
    }
}

/// `0x6FF720` (`ecx` = the 8-byte record): the apply of class `0xBB07D4`.
#[test]
fn fn_006ff720_record08_apply() {
    let v = load(include_str!("fn_vectors/006ff720.vec"), "0x006ff720");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (90, 0));
    let (mut server, mut no_player, mut hit, mut miss, mut nibble) = (0, 0, 0, 0, 0);
    for c in ok {
        let mut host = Host::new(&[], &[]);
        host.server = c.inputs[2][0] != 0;
        let mut r: Record08 = rec(&c.inputs[0]);
        let mut pl = c.inputs[4].clone();
        let id = support::word(&pl, 0);
        let mut val = support::word(&pl, 0x44) as i32;
        let holder_player = support::word(&c.inputs[1], 0x48);
        let owner = if holder_player != 0 { Some((id, &mut val)) } else { None };
        r.apply(&host, owner);
        pl[0x44..0x48].copy_from_slice(&val.to_le_bytes());
        assert_eq!(r.bytes.to_vec(), c.outputs[0], "case {}: the record", c.index);
        assert_eq!(pl, c.outputs[1], "case {}: the player object's words", c.index);
        if host.server {
            server += 1;
        } else if holder_player == 0 {
            no_player += 1;
        } else if u32::from(r.bytes[6] & 0xF) == id {
            hit += 1;
        } else {
            miss += 1;
        }
        if c.inputs[0][5] & 0xF0 != c.inputs[0][6] & 0xF0 && !host.server {
            nibble += 1;
        }
    }
    assert!(server > 0 && no_player > 0 && hit > 0 && miss > 0 && nibble > 0, "{server} {no_player} {hit} {miss} {nibble}");
}

/// `0x6FFE40` (`esi` = the 0x3C-byte singleton): `+0x38` cleared when `0x700650(0)` accepts.
#[test]
fn fn_006ffe40_record3c_clear_accepted() {
    for (text, accept, rows) in [
        (include_str!("fn_vectors/006ffe40_accept.vec"), true, 17),
        (include_str!("fn_vectors/006ffe40_refuse.vec"), false, 16),
    ] {
        let v = load(text, "0x006ffe40");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (rows, 0));
        let mut called = 0;
        for c in ok {
            let mut host = Host::new(&[], &[]);
            host.accept_700650 = accept;
            let mut r: Record3C = rec(&c.inputs[0]);
            r.clear_accepted(&mut host);
            assert_eq!(r.bytes.to_vec(), c.outputs[0], "case {}", c.index);
            let exe = calls(&c.outputs[1], &[&[0]]);
            assert_eq!(host.accepted_calls, exe.len(), "case {}: calls of 0x700650", c.index);
            assert!(exe.iter().all(|k| k.words[0] == 0), "case {}: the argument is 0", c.index);
            called += exe.len();
        }
        assert!(called > 0);
    }
}

/// `0x6FF7D0` (`ecx` = the 0x10-byte singleton): the apply of class `0xBB0834`, which posts event `0xAE9A259B`.
#[test]
fn fn_006ff7d0_record10_apply() {
    let (mut posted, mut nil, mut keyed, mut refused, mut unchanged) = (0, 0, 0, 0, 0);
    for (text, known, rows) in [
        (include_str!("fn_vectors/006ff7d0_known.vec"), true, 66),
        (include_str!("fn_vectors/006ff7d0_unknown.vec"), false, 45),
    ] {
        let v = load(text, "0x006ff7d0");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (rows, 0));
        for c in ok {
            let mut host = Host::new(&[], &[]);
            host.server = c.inputs[2][0] != 0;
            host.known = known;
            let mut r: Record10 = rec(&c.inputs[0]);
            r.apply(&mut host);
            assert_eq!(r.bytes.to_vec(), c.outputs[0], "case {}: the record", c.index);
            let exe = calls(&c.outputs[1], &[&[0], &[0], &[0], &[0, 0], &[0, 0, 0, 0, 0, 0]]);
            // The emulator's frame address is not compared: each call's own words are, as the port's host keeps them.
            let want: Vec<[u32; 4]> = exe
                .iter()
                .map(|k| match k.stub {
                    1 => [1, k.words[0], 0, 0],
                    3 => [3, k.words[1], 0, 0],
                    4 => {
                        assert_eq!((k.words[4], k.words[5]), (0, 0), "case {}: the two last arguments", c.index);
                        [4, k.words[0], k.words[1], k.words[3]]
                    }
                    s => [s, 0, 0, 0],
                })
                .collect();
            assert_eq!(host.ev, want, "case {}: the event calls in order", c.index);
            posted += host.ev.iter().filter(|e| e[0] == 4).count();
            nil += host.ev.iter().filter(|e| e[0] == 2).count();
            keyed += host.ev.iter().filter(|e| e[0] == 3).count();
            refused += usize::from(!known && host.ev.iter().any(|e| e[0] == 1));
            unchanged += usize::from(c.inputs[0][8..12] == c.inputs[0][12..16] && !host.server);
        }
    }
    assert!(posted > 0 && nil > 0 && keyed > 0 && refused > 0 && unchanged > 0, "{posted} {nil} {keyed} {refused} {unchanged}");
}

/// `0x6FE900` (`eax` = key): a non-zero key whose `0x432740` answers non-zero.
#[test]
fn fn_006fe900_has_physics_owner() {
    let mut yes = 0;
    for (text, owner, rows) in
        [(include_str!("fn_vectors/006fe900_found.vec"), true, 25), (include_str!("fn_vectors/006fe900_none.vec"), false, 25)]
    {
        let v = load(text, "0x006fe900");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (rows, 0));
        for c in ok {
            let key = c.input_u32(0);
            let mut host = Host::new(&[], &[]);
            host.owner = owner;
            let got = mercs2_net::synced_state::has_physics_owner(&mut host, key);
            assert_eq!(u32::from(got), c.output_u32(0) & 0xFF, "case {}: AL", c.index);
            let exe = calls(&c.outputs[1], &[&[0]]);
            let keys: Vec<u32> = exe.iter().map(|k| k.words[0]).collect();
            assert_eq!(host.owner_keys, keys, "case {}: the keys 0x432740 is asked", c.index);
            yes += usize::from(got);
        }
    }
    assert!(yes > 0);
}
