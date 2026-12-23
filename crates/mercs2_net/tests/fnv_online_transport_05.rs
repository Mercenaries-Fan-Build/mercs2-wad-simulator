//! The network manager's transport object against the exe's own bytes: each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>[_variant].yaml` -> `.vec`), feeds the
//! same inputs to the port's own item and compares every captured output. Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<name>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<name>.vec`.
//!
//! The specs keep the handler object, the inner object, the endpoints, the ring and the pool at fixed addresses, so a
//! word the exe stores or passes is the address the port is given.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};
    use mercs2_net::lobby::{Handle, LobbySdk};
    use mercs2_net::transport::{Endpoint, NodeQueue, Slot, SlotLink, Transport};
    use mercs2_net::transport_core::{Inner, TransportHost, TransportObject};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";
    /// The fixed addresses of the specs.
    pub const OBJ: u32 = 0x017C_8000;
    pub const INNER: u32 = 0x017D_2000;
    pub const RING: u32 = 0x017D_3000;
    pub const EP28_AT: u32 = 0x017E_0000;
    pub const EP24_AT: u32 = 0x017F_0000;
    /// The address the harness gives the first buffer of a case.
    pub const BASE: u32 = 0x0E00_0100;

    /// Parse a vectors file, check it is for `function` and the image above and that every case returned. Where the
    /// spec's first argument is `self` as a pointer or a word (the object's address, which the port is given), its input
    /// is taken off, so a test counts from the first word.
    pub fn load(text: &str, function: &str) -> Vectors {
        let mut v = Vectors::parse(text).expect("vectors file parses");
        let named = v.header("function").is_some_and(|f| f.eq_ignore_ascii_case(function));
        assert!(named, "vectors file is for another function");
        let args = v.header("args").expect("an args line");
        if args.starts_with("self:ptr") || args.starts_with("self:int") {
            for c in v.cases.iter_mut() {
                c.inputs.remove(0);
            }
        }
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(!v.cases.is_empty());
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
        }
        v
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    pub fn input(c: &Case, i: usize) -> u32 {
        word(&c.inputs[i], 0)
    }

    pub fn put(b: &mut [u8], off: usize, v: u32) {
        b[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }

    /// One recorded call: the stub, its argument words and the bytes recorded behind its pointers.
    #[derive(Debug)]
    pub struct Call {
        pub stub: u32,
        pub words: Vec<u32>,
        pub bytes: Vec<u8>,
    }

    /// Decode the `calls` output at `at`: `layout[stub]` gives, per argument, how many bytes are recorded behind it.
    pub fn calls(c: &Case, at: usize, layout: &[&[usize]]) -> Vec<Call> {
        let out = &c.outputs[at];
        let n = word(out, 0);
        assert!(n <= 16, "case {}: a small number of calls", c.index);
        let mut off = 4;
        let mut all = Vec::new();
        for _ in 0..n {
            let stub = word(out, off);
            off += 8;
            let (mut words, mut bytes) = (Vec::new(), Vec::new());
            for &extra in layout[stub as usize] {
                words.push(word(out, off));
                off += 4;
                bytes.extend_from_slice(&out[off..off + extra]);
                off += extra;
            }
            all.push(Call { stub, words, bytes });
        }
        assert_eq!(off, out.len(), "case {}: the calls output is decoded to its end", c.index);
        all
    }

    /// The words of the calls to stub `stub`.
    pub fn words_of(all: &[Call], stub: u32) -> Vec<Vec<u32>> {
        all.iter().filter(|c| c.stub == stub).map(|c| c.words.clone()).collect()
    }

    /// What the port asked of its host.
    #[derive(Debug, PartialEq, Eq)]
    pub enum Ev {
        Allocate(u32),
        Free(u32),
        ConstructInner,
        StartLobby(u32, u32, u32),
        StopLobby(u32),
        ShutdownSdk,
        /// The address and the `up` byte of the object deleted.
        DeleteInner(u32, u8),
        SessionReset,
        SessionClose(u32, u32),
        CreateGame(u32, [u32; 8]),
        Attributes(u32, [u32; 8]),
        Leave(u32),
        Invite(u32, u32),
        PadWords(u32, u32, u32),
        Failure,
        Pump,
        Endpoint(u32, u32, u32, u32),
        Send,
        Handler(u32, u32, Vec<u32>),
        /// The handler, the slot, the words before the address, the address, the words after it.
        Around(u32, u32, Vec<u32>, [u32; 2], Vec<u32>),
        Listeners(u32, u32),
    }

    /// A host that records and answers with the values the spec's stubs answer.
    #[derive(Default)]
    pub struct Host {
        pub log: Vec<Ev>,
        pub blocks: Vec<u32>,
        pub inner: Option<Inner>,
        pub present: bool,
        pub socket: bool,
    }

    impl LobbySdk for Host {
        fn vcall(&mut self, _object: Handle, slot: u32, _args: &[u32]) -> u32 {
            assert_eq!(slot, 0x0C, "0x8474A0 asks one virtual");
            // an answer that leaves the state word alone, as the stub of 0x8474A0 does
            4
        }
        fn ext(&mut self, address: u32, _args: &[u32]) -> u32 {
            if address == 0x0098_28D0 {
                self.log.push(Ev::Failure);
            }
            0
        }
        fn vcall_buf(&mut self, _object: Handle, _slot: u32, _args: &[u32], _at: usize, _buf: &[u8]) -> u32 {
            unreachable!("the transport asks no virtual with a buffer")
        }
    }

    impl TransportHost for Host {
        fn allocate(&mut self, size: u32) -> u32 {
            self.log.push(Ev::Allocate(size));
            self.blocks.remove(0)
        }
        fn free(&mut self, addr: u32) {
            self.log.push(Ev::Free(addr));
        }
        fn construct_inner(&mut self) -> Option<Inner> {
            self.log.push(Ev::ConstructInner);
            self.inner.take()
        }
        fn start_lobby(&mut self, inner: &mut Inner, version: u32, flag: u32) {
            self.log.push(Ev::StartLobby(inner.addr, version, flag));
        }
        fn stop_lobby(&mut self, lobby: u32) {
            self.log.push(Ev::StopLobby(lobby));
        }
        fn shutdown_sdk(&mut self) {
            self.log.push(Ev::ShutdownSdk);
        }
        fn delete_inner(&mut self, inner: &Inner) {
            self.log.push(Ev::DeleteInner(inner.addr, inner.up));
        }
        fn session_reset(&mut self) {
            self.log.push(Ev::SessionReset);
        }
        fn session_close(&mut self, reason: u32, text: u32) {
            self.log.push(Ev::SessionClose(reason, text));
        }
        fn session_present(&mut self) -> bool {
            self.present
        }
        fn create_game(&mut self, lobby: u32, words: [u32; 8]) {
            self.log.push(Ev::CreateGame(lobby, words));
        }
        fn set_game_attributes(&mut self, accept_type: u32, words: [u32; 8]) {
            self.log.push(Ev::Attributes(accept_type, words));
        }
        fn leave_game(&mut self, arg: u32) {
            self.log.push(Ev::Leave(arg));
        }
        fn accept_invite(&mut self, first: u32, second: u32) {
            self.log.push(Ev::Invite(first, second));
        }
        fn send_pad_words(&mut self, lobby: u32, first: u32, second: u32) {
            self.log.push(Ev::PadWords(lobby, first, second));
        }
        fn failure_owner(&mut self) -> u32 {
            0
        }
        fn socket_open(&mut self) -> bool {
            self.socket
        }
        fn pump_socket(&mut self) {
            self.log.push(Ev::Pump);
        }
        fn poll_listener(&mut self, _handle: u32) -> bool {
            unreachable!("every listener of the specs is an endpoint of the object")
        }
        fn listening(&mut self) -> bool {
            false
        }
        fn endpoint_event(&mut self, slot: u32, context: u32, endpoint: u32, index: u32) {
            self.log.push(Ev::Endpoint(slot, context, endpoint, index));
        }
        fn send(&mut self, _lobby: u32, _byte: u32, _data: &[u8], _len: i32) {
            self.log.push(Ev::Send);
        }
        fn handler(&mut self, handler: u32, slot: u32, args: &[u32]) {
            self.log.push(Ev::Handler(handler, slot, args.to_vec()));
        }
        fn handler_around_address(&mut self, h: u32, slot: u32, before: &[u32], address: [u32; 2], after: &[u32]) {
            self.log.push(Ev::Around(h, slot, before.to_vec(), address, after.to_vec()));
        }
        fn set_lobby_listeners(&mut self, lobby: u32, listener: u32) {
            self.log.push(Ev::Listeners(lobby, listener));
        }
    }

    /// The object's words the forwarders read, from the bytes of a spec's object buffer.
    pub fn small_object(b: &[u8]) -> TransportObject {
        TransportObject {
            addr: OBJ,
            pad_sent: b[0xA],
            phase: word(b, 0x1C),
            result: word(b, 0x20),
            handler: word(b, 0x34),
            flag_7448: b.get(0x7448).copied().unwrap_or(0),
            ..TransportObject::default()
        }
    }

    /// `b` with the words of [`small_object`] as the port left them.
    pub fn small_bytes(b: &[u8], o: &TransportObject) -> Vec<u8> {
        let mut out = b.to_vec();
        out[0xA] = o.pad_sent;
        put(&mut out, 0x1C, o.phase);
        put(&mut out, 0x20, o.result);
        put(&mut out, 0x34, o.handler);
        if let Some(f) = out.get_mut(0x7448) {
            *f = o.flag_7448;
        }
        out
    }

    pub fn queue(b: &[u8], off: usize) -> NodeQueue {
        NodeQueue {
            head: word(b, off) as i32,
            tail: word(b, off + 4) as i32,
            count: word(b, off + 8) as i32,
            f0c: word(b, off + 0xC),
            f10: word(b, off + 0x10),
            f14: word(b, off + 0x14),
            flag: b[off + 0x18],
        }
    }

    pub fn put_queue(b: &mut [u8], off: usize, q: &NodeQueue) {
        for (k, v) in [q.head as u32, q.tail as u32, q.count as u32, q.f0c, q.f10, q.f14].into_iter().enumerate() {
            put(b, off + 4 * k, v);
        }
        b[off + 0x18] = q.flag;
    }

    /// The 0x74 bytes of a slot as a `(Slot, SlotLink)`.
    pub fn slot(b: &[u8]) -> (Slot, SlotLink) {
        let f = |off| f32::from_bits(word(b, off));
        let slot = Slot { taken: b[0x70], open: b[0x71], state: word(b, 0x5C), substate: word(b, 0x60) };
        let link = SlotLink {
            address: [word(b, 0), word(b, 4)],
            f08: word(b, 8),
            taken_count: word(b, 0xC),
            closed_busy: f(0x10),
            open_time: f(0x14),
            closed_idle: f(0x18),
            open_time2: f(0x1C),
            silence: f(0x20),
            pending: queue(b, 0x24),
            held: queue(b, 0x40),
            f64: word(b, 0x64),
            route: word(b, 0x68),
            f6c: word(b, 0x6C),
        };
        (slot, link)
    }

    /// Compare 256 slots of 0x74 bytes from `at`: the port's `table` and `links` written over `input` against `output`.
    /// Bits 17..31 of a slot's `+4` are a stale stack word whose residue differs per call site, so only the low 17 are
    /// compared.
    pub fn check_slots(input: &[u8], output: &[u8], at: usize, ep: &Endpoint, case: u32) {
        assert_eq!(ep.links.len(), 256, "case {case}");
        for (i, l) in ep.links.iter().enumerate() {
            let s = ep.table.slots.get(i).copied().unwrap_or_default();
            let from = at + 0x74 * i;
            let mut want = input[from..from + 0x74].to_vec();
            put(&mut want, 0, l.address[0]);
            put(&mut want, 4, l.address[1]);
            put(&mut want, 8, l.f08);
            put(&mut want, 0xC, l.taken_count);
            for (off, v) in [(0x10, l.closed_busy), (0x14, l.open_time), (0x18, l.closed_idle), (0x1C, l.open_time2), (0x20, l.silence)] {
                put(&mut want, off, v.to_bits());
            }
            put_queue(&mut want, 0x24, &l.pending);
            put_queue(&mut want, 0x40, &l.held);
            put(&mut want, 0x5C, s.state);
            put(&mut want, 0x60, s.substate);
            put(&mut want, 0x64, l.f64);
            put(&mut want, 0x68, l.route);
            put(&mut want, 0x6C, l.f6c);
            want[0x70] = s.taken;
            want[0x71] = s.open;
            let mut got = output[from..from + 0x74].to_vec();
            let low = word(&got, 4) & 0x1_FFFF;
            put(&mut got, 4, low);
            let low = word(&want, 4) & 0x1_FFFF;
            put(&mut want, 4, low);
            assert_eq!(got, want, "case {case} slot {i}");
        }
    }

    /// An endpoint of `count` slots whose 256 links are fresh, for the specs that give only a few slot words.
    pub fn endpoint(count: usize) -> Endpoint {
        assert!(count <= 256, "a slot count within the table");
        Endpoint {
            table: Transport { slots: vec![Slot::default(); count] },
            links: (0..256).map(|_| SlotLink::construct(0).1).collect(),
            ..Endpoint::default()
        }
    }
}

use mercs2_formats::fn_vectors::{Case, Vectors};
use mercs2_net::transport::{ListenerSet, NodePool, PacketBuffer, PacketRing, RingNode, StaleWords};
use mercs2_net::transport_core::{
    close_endpoint_slot, construct_endpoint, Inner,TransportGlobals, TransportObject, EP24, EP28, ENDPOINT_SIZE, RING_SIZE,
};
use support::*;

/// A forwarder's vectors: `n` argument words, then the object. Runs `run` on the port's object and compares the handler
/// calls and the object. The stub records the handler object and then its stack words.
fn forwarder(v: &Vectors, n: usize, slot: u32, run: impl Fn(&mut TransportObject, &[u32], &mut Host)) {
    for c in &v.cases {
        let args: Vec<u32> = (0..n).map(|i| input(c, i)).collect();
        let obj = &c.inputs[n];
        let mut o = small_object(obj);
        let mut host = Host::default();
        run(&mut o, &args, &mut host);
        assert_eq!(c.outputs[0], small_bytes(obj, &o), "case {} object", c.index);
        let want: Vec<Ev> = seen(c, 1, n + 1).into_iter().map(|w| Ev::Handler(w[0], slot, w[1..].to_vec())).collect();
        assert_eq!(host.log, want, "case {} calls", c.index);
    }
}

/// The words of each recorded call of a one-stub spec, whose stub records `words` words and no bytes.
fn seen(c: &Case, at: usize, words: usize) -> Vec<Vec<u32>> {
    let layout = vec![0; words];
    calls(c, at, &[&layout]).into_iter().map(|k| k.words).collect()
}

/// The forwarders whose spec captures `+0x1C`, `+0x7448` and the calls.
fn phase_and_flag(v: &Vectors, n: usize, slot: u32, run: impl Fn(&mut TransportObject, &[u32], &mut Host)) {
    for c in &v.cases {
        let args: Vec<u32> = (0..n).map(|i| input(c, i)).collect();
        let mut o = small_object(&c.inputs[n]);
        let mut host = Host::default();
        run(&mut o, &args, &mut host);
        assert_eq!(word(&c.outputs[0], 0), o.phase, "case {} phase", c.index);
        assert_eq!(c.outputs[1], [o.flag_7448], "case {} flag", c.index);
        let want: Vec<Ev> = seen(c, 2, n + 1).into_iter().map(|w| Ev::Handler(w[0], slot, w[1..].to_vec())).collect();
        assert_eq!(host.log, want, "case {} calls", c.index);
    }
}

#[test]
fn fn_00841700_event_08() {
    let v = load(include_str!("fn_vectors/00841700.vec"), "0x00841700");
    phase_and_flag(&v, 1, 8, |o, a, h| o.on_event_08(a[0], h));
}

#[test]
fn fn_00841720_event_0c() {
    let v = load(include_str!("fn_vectors/00841720.vec"), "0x00841720");
    phase_and_flag(&v, 0, 0xC, |o, _, h| o.on_event_0c(h));
}

#[test]
fn fn_00841740_event_10() {
    let v = load(include_str!("fn_vectors/00841740.vec"), "0x00841740");
    phase_and_flag(&v, 1, 0x10, |o, a, h| o.on_event_10(a[0], h));
}

#[test]
fn fn_00841760_event_14() {
    let v = load(include_str!("fn_vectors/00841760.vec"), "0x00841760");
    forwarder(&v, 1, 0x14, |o, a, h| o.on_event_14(a[0], h));
}

#[test]
fn fn_00841780_event_18() {
    let v = load(include_str!("fn_vectors/00841780.vec"), "0x00841780");
    forwarder(&v, 2, 0x18, |o, a, h| o.on_event_18([a[0], a[1]], h));
}

#[test]
fn fn_008417a0_event_1c() {
    let v = load(include_str!("fn_vectors/008417a0.vec"), "0x008417A0");
    forwarder(&v, 3, 0x1C, |o, a, h| o.on_event_1c([a[0], a[1], a[2]], h));
}

fn fifteen(a: &[u32]) -> [u32; 15] {
    let mut w = [0; 15];
    w.copy_from_slice(a);
    w
}

/// The word of `pad_sent` is pushed whole by the exe, its upper bytes from the handler's address; the port passes the
/// byte.
fn low_byte_at(c: &Case, at: usize, index: usize, slot: u32, words: usize, log: &[Ev]) {
    let want: Vec<Ev> = seen(c, at, words)
        .into_iter()
        .map(|w| {
            let mut args = w[1..].to_vec();
            args[index] &= 0xFF;
            Ev::Handler(w[0], slot, args)
        })
        .collect();
    assert_eq!(log, want, "case {} calls", c.index);
}

#[test]
fn fn_008417f0_lobby_20() {
    let v = load(include_str!("fn_vectors/008417f0.vec"), "0x008417F0");
    for c in &v.cases {
        let args: Vec<u32> = (0..15).map(|i| input(c, i)).collect();
        let obj = &c.inputs[15];
        let mut o = small_object(obj);
        let mut host = Host::default();
        o.on_lobby_20(fifteen(&args), &mut host);
        assert_eq!(c.outputs[0], small_bytes(obj, &o), "case {} object", c.index);
        low_byte_at(c, 1, 9, 0x20, 17, &host.log);
    }
}

#[test]
fn fn_008418e0_lobby_2c() {
    let v = load(include_str!("fn_vectors/008418e0.vec"), "0x008418E0");
    for c in &v.cases {
        let obj = &c.inputs[1];
        let mut o = small_object(obj);
        let mut host = Host::default();
        o.on_lobby_2c(input(c, 0), &mut host);
        assert_eq!(c.outputs[0], small_bytes(obj, &o), "case {} object", c.index);
        low_byte_at(c, 1, 1, 0x2C, 3, &host.log);
    }
}

#[test]
fn fn_00841860_lobby_24() {
    let v = load(include_str!("fn_vectors/00841860.vec"), "0x00841860");
    forwarder(&v, 15, 0x24, |o, a, h| o.on_lobby_24(fifteen(a), h));
}

#[test]
fn fn_00841dc0_lobby_68() {
    let v = load(include_str!("fn_vectors/00841dc0.vec"), "0x00841DC0");
    forwarder(&v, 15, 0x68, |o, a, h| o.on_lobby_68(fifteen(a), h));
}

#[test]
fn fn_008418c0_lobby_28() {
    let v = load(include_str!("fn_vectors/008418c0.vec"), "0x008418C0");
    forwarder(&v, 1, 0x28, |o, a, h| o.on_lobby_28(a[0], h));
}

#[test]
fn fn_00841910_lobby_30() {
    let v = load(include_str!("fn_vectors/00841910.vec"), "0x00841910");
    forwarder(&v, 0, 0x30, |o, _, h| o.on_lobby_30(h));
}

#[test]
fn fn_00841930_lobby_34() {
    let v = load(include_str!("fn_vectors/00841930.vec"), "0x00841930");
    forwarder(&v, 3, 0x34, |o, a, h| o.on_lobby_34([a[0], a[1], a[2]], h));
}

#[test]
fn fn_00841af0_lobby_44() {
    let v = load(include_str!("fn_vectors/00841af0.vec"), "0x00841AF0");
    forwarder(&v, 0, 0x44, |o, _, h| o.on_lobby_44(h));
}

#[test]
fn fn_00841b80_lobby_4c() {
    let v = load(include_str!("fn_vectors/00841b80.vec"), "0x00841B80");
    forwarder(&v, 0, 0x4C, |o, _, h| o.on_lobby_4c(h));
}

#[test]
fn fn_00841c20_lobby_54() {
    let v = load(include_str!("fn_vectors/00841c20.vec"), "0x00841C20");
    for c in &v.cases {
        let mut o = small_object(&c.inputs[0]);
        let mut host = Host::default();
        o.on_lobby_54(&mut host);
        assert_eq!(c.outputs[0], [o.flag_7448], "case {} flag", c.index);
        let want: Vec<Ev> = seen(c, 1, 1).into_iter().map(|w| Ev::Handler(w[0], 0x54, w[1..].to_vec())).collect();
        assert_eq!(host.log, want, "case {} calls", c.index);
    }
}

#[test]
fn fn_00841c40_lobby_58() {
    let v = load(include_str!("fn_vectors/00841c40.vec"), "0x00841C40");
    forwarder(&v, 1, 0x58, |o, a, h| o.on_lobby_58(a[0], h));
}

#[test]
fn fn_00841c60_lobby_5c() {
    let v = load(include_str!("fn_vectors/00841c60.vec"), "0x00841C60");
    forwarder(&v, 0, 0x5C, |o, _, h| o.on_lobby_5c(h));
}

#[test]
fn fn_00841c80_lobby_60() {
    let v = load(include_str!("fn_vectors/00841c80.vec"), "0x00841C80");
    forwarder(&v, 1, 0x60, |o, a, h| o.on_lobby_60(a[0], h));
}

#[test]
fn fn_00841ca0_lobby_64() {
    let v = load(include_str!("fn_vectors/00841ca0.vec"), "0x00841CA0");
    forwarder(&v, 3, 0x64, |o, a, h| o.on_lobby_64(a[0], a[1], a[2], h));
}

#[test]
fn fn_00841e20_lobby_6c() {
    let v = load(include_str!("fn_vectors/00841e20.vec"), "0x00841E20");
    forwarder(&v, 1, 0x6C, |o, a, h| o.on_lobby_6c(a[0], h));
}

/// The harness keeps a signalling NaN's bits through `fld m32`; a real x87 quiets it (BRIEF_LANE.md). On a row whose
/// float input is one, the quiet bit is set on the exe's word too.
fn quiet_row(c: &Case, at: usize, float_arg: usize, slot: u32, words: usize, log: &[Ev]) {
    let input = input(c, float_arg);
    let signalling = f32::from_bits(input).is_nan() && input & 0x0040_0000 == 0;
    let want: Vec<Ev> = seen(c, at, words)
        .into_iter()
        .map(|w| {
            let mut args = w[1..].to_vec();
            if signalling {
                args[float_arg] |= 0x0040_0000;
            }
            Ev::Handler(w[0], slot, args)
        })
        .collect();
    assert_eq!(log, want, "case {} calls", c.index);
}

#[test]
fn fn_00841e40_lobby_70() {
    let v = load(include_str!("fn_vectors/00841e40.vec"), "0x00841E40");
    for c in &v.cases {
        let obj = &c.inputs[3];
        let mut o = small_object(obj);
        let mut host = Host::default();
        o.on_lobby_70([input(c, 0), input(c, 1), input(c, 2)], &mut host);
        assert_eq!(c.outputs[0], small_bytes(obj, &o), "case {} object", c.index);
        quiet_row(c, 1, 1, 0x70, 4, &host.log);
    }
}

#[test]
fn fn_00841e70_lobby_74() {
    let v = load(include_str!("fn_vectors/00841e70.vec"), "0x00841E70");
    for c in &v.cases {
        let obj = &c.inputs[5];
        let mut o = small_object(obj);
        let mut host = Host::default();
        o.on_lobby_74([input(c, 0), input(c, 1), input(c, 2), input(c, 3), input(c, 4)], &mut host);
        assert_eq!(c.outputs[0], small_bytes(obj, &o), "case {} object", c.index);
        quiet_row(c, 1, 2, 0x74, 6, &host.log);
    }
}

#[test]
fn fn_00841ea0_lobby_78() {
    let v = load(include_str!("fn_vectors/00841ea0.vec"), "0x00841EA0");
    forwarder(&v, 0, 0x78, |o, _, h| o.on_lobby_78(h));
}

#[test]
fn fn_00841ec0_lobby_7c() {
    let v = load(include_str!("fn_vectors/00841ec0.vec"), "0x00841EC0");
    forwarder(&v, 1, 0x7C, |o, a, h| o.on_lobby_7c(a[0], h));
}

#[test]
fn fn_00841ee0_lobby_80() {
    let v = load(include_str!("fn_vectors/00841ee0.vec"), "0x00841EE0");
    forwarder(&v, 2, 0x80, |o, a, h| o.on_lobby_80([a[0], a[1]], h));
}

/// The address words as the exe's stub recorded them behind the pointer, without the stale bits 17..31.
fn address_of(bytes: &[u8]) -> [u32; 2] {
    [word(bytes, 0), word(bytes, 4) & 0x1_FFFF]
}

#[test]
fn fn_00841a60_lobby_40() {
    let v = load(include_str!("fn_vectors/00841a60.vec"), "0x00841A60");
    const H: &[usize] = &[0, 0, 0, 0, 0, 0, 0, 8, 0, 0, 0, 0, 0];
    for c in &v.cases {
        let obj = &c.inputs[13];
        let mut o = small_object(obj);
        let mut host = Host::default();
        let mut args = [0; 13];
        for (i, a) in args.iter_mut().enumerate() {
            *a = input(c, i);
        }
        o.on_lobby_40(args, 0, &mut host);
        assert_eq!(c.outputs[0], small_bytes(obj, &o), "case {} object", c.index);
        let want: Vec<Ev> = calls(c, 1, &[H])
            .into_iter()
            .map(|k| {
                let w = k.words;
                Ev::Around(w[0], 0x40, w[1..7].to_vec(), address_of(&k.bytes), w[8..].to_vec())
            })
            .collect();
        assert_eq!(host.log, want, "case {} calls", c.index);
    }
}

#[test]
fn fn_00841ba0_lobby_50() {
    let v = load(include_str!("fn_vectors/00841ba0.vec"), "0x00841BA0");
    for c in &v.cases {
        let mut o = small_object(&c.inputs[6]);
        let mut host = Host::default();
        let args = [input(c, 0), input(c, 1), input(c, 2), input(c, 3), input(c, 4), input(c, 5)];
        o.on_lobby_50(args, 0, &mut host);
        assert_eq!(word(&c.outputs[0], 0), o.phase, "case {} phase", c.index);
        assert_eq!(c.outputs[1], [o.flag_7448], "case {} flag", c.index);
        let want: Vec<Ev> = calls(c, 2, &[&[0, 0, 0, 0, 0, 8]])
            .into_iter()
            .map(|k| Ev::Around(k.words[0], 0x50, k.words[1..5].to_vec(), address_of(&k.bytes), Vec::new()))
            .collect();
        assert_eq!(host.log, want, "case {} calls", c.index);
    }
}

/// The object with an inner object of the spec's `up`, state and byte `+0x18`.
fn with_inner(obj: &[u8], inner: &[u8]) -> TransportObject {
    let mut i = Inner { addr: word(obj, 0x3C), up: inner[8], ..Inner::default() };
    i.block.copy_from_slice(&inner[0xC..0xC + 0x1C]);
    TransportObject { inner: Some(i), ..small_object(obj) }
}

#[test]
fn fn_008412e0_leave_session() {
    let v = load(include_str!("fn_vectors/008412e0.vec"), "0x008412E0");
    for c in &v.cases {
        let (obj, inner) = (&c.inputs[0], &c.inputs[1]);
        let mut o = with_inner(obj, inner);
        let mut host = Host::default();
        let answer = o.leave_session(&mut host);
        assert_eq!(c.outputs[0][0], u8::from(answer), "case {} al", c.index);
        assert_eq!(c.outputs[1], small_bytes(obj, &o), "case {} object", c.index);
        let mut want = inner.clone();
        want[0xC..0x28].copy_from_slice(&o.inner.as_ref().unwrap().block);
        assert_eq!(c.outputs[2], want, "case {} inner", c.index);
        let want: Vec<Ev> = calls(c, 3, &[&[0]]).iter().map(|_| Ev::SessionReset).collect();
        assert_eq!(host.log, want, "case {} calls", c.index);
    }
}

#[test]
fn fn_00841330_close_session() {
    let v = load(include_str!("fn_vectors/00841330.vec"), "0x00841330");
    for c in &v.cases {
        let (obj, inner) = (&c.inputs[0], &c.inputs[1]);
        let mut o = with_inner(obj, inner);
        let mut host = Host::default();
        o.close_session(&mut host);
        assert_eq!(c.outputs[0], small_bytes(obj, &o), "case {} object", c.index);
        let want: Vec<Ev> = calls(c, 1, &[&[0, 0, 1]])
            .into_iter()
            .map(|k| {
                assert_eq!(k.bytes, [0], "case {}: the string is empty", c.index);
                Ev::SessionClose(k.words[1], k.words[2])
            })
            .collect();
        assert_eq!(host.log, want, "case {} calls", c.index);
    }
}

fn eight(w: &[u32]) -> [u32; 8] {
    let mut a = [0; 8];
    a.copy_from_slice(w);
    a
}

#[test]
fn fn_00841370_create_game() {
    let v = load(include_str!("fn_vectors/00841370.vec"), "0x00841370");
    for c in &v.cases {
        let (ecx, edx) = (input(c, 0), input(c, 1));
        let args = [input(c, 2), input(c, 3), input(c, 4), input(c, 5), input(c, 6), input(c, 7)];
        let (obj, inner) = (&c.inputs[8], &c.inputs[9]);
        let mut o = with_inner(obj, inner);
        let mut host = Host::default();
        let answer = o.create_game(args, edx, ecx, &mut host);
        assert_eq!(c.outputs[0][0], u8::from(answer), "case {} al", c.index);
        assert_eq!(c.outputs[1], small_bytes(obj, &o), "case {} object", c.index);
        let want: Vec<Ev> = calls(c, 2, &[&[0; 9]])
            .into_iter()
            .map(|k| Ev::CreateGame(k.words[0], eight(&k.words[1..])))
            .collect();
        assert_eq!(host.log, want, "case {} calls", c.index);
    }
}

/// The `0x8413C0` vectors file `v`, the session object's virtual answering `answer`.
fn set_game_attributes(v: &Vectors, answer: bool) {
    for c in &v.cases {
        let args: Vec<u32> = (1..9).map(|i| input(c, i)).collect();
        let mut o = with_inner(&c.inputs[9], &c.inputs[10]);
        let mut host = Host { present: answer, ..Host::default() };
        let al = o.set_game_attributes(input(c, 0), eight(&args), &mut host);
        assert_eq!(c.outputs[0][0], u8::from(al), "case {} al", c.index);
        let all = calls(c, 1, &[&[0], &[0; 9]]);
        assert_eq!(words_of(&all, 0).len(), 1, "case {} asked once", c.index);
        let want: Vec<Ev> = words_of(&all, 1).into_iter().map(|w| Ev::Attributes(w[0], eight(&w[1..]))).collect();
        assert_eq!(host.log, want, "case {} calls", c.index);
    }
}

#[test]
fn fn_008413c0_set_game_attributes() {
    set_game_attributes(&load(include_str!("fn_vectors/008413c0.vec"), "0x008413C0"), true);
}

#[test]
fn fn_008413c0_no_session_object() {
    set_game_attributes(&load(include_str!("fn_vectors/008413c0_no.vec"), "0x008413C0"), false);
}

#[test]
fn fn_00841420_leave_game() {
    let v = load(include_str!("fn_vectors/00841420.vec"), "0x00841420");
    for c in &v.cases {
        let (obj, inner) = (&c.inputs[1], &c.inputs[2]);
        let mut o = with_inner(obj, inner);
        let mut host = Host::default();
        let al = o.leave_game(input(c, 0), &mut host);
        assert_eq!(c.outputs[0][0], u8::from(al), "case {} al", c.index);
        assert_eq!(c.outputs[1], small_bytes(obj, &o), "case {} object", c.index);
        let want: Vec<Ev> = calls(c, 2, &[&[0]]).into_iter().map(|k| Ev::Leave(k.words[0])).collect();
        assert_eq!(host.log, want, "case {} calls", c.index);
    }
}

/// The `0x841450` vectors file `v`, the session object's virtual answering `answer`.
fn accept_invite(v: &Vectors, answer: bool) {
    for c in &v.cases {
        let mut o = with_inner(&c.inputs[1], &c.inputs[2]);
        let mut host = Host { present: answer, ..Host::default() };
        let al = o.accept_invite(input(c, 0), &mut host);
        assert_eq!(c.outputs[0][0], u8::from(al), "case {} al", c.index);
        let all = calls(c, 1, &[&[0], &[0, 0]]);
        assert_eq!(words_of(&all, 0).len(), usize::from(al), "case {} asked", c.index);
        let want: Vec<Ev> = words_of(&all, 1).into_iter().map(|w| Ev::Invite(w[0], w[1])).collect();
        assert_eq!(host.log, want, "case {} calls", c.index);
    }
}

#[test]
fn fn_00841450_accept_invite() {
    accept_invite(&load(include_str!("fn_vectors/00841450.vec"), "0x00841450"), true);
}

#[test]
fn fn_00841450_no_session_object() {
    accept_invite(&load(include_str!("fn_vectors/00841450_no.vec"), "0x00841450"), false);
}

#[test]
fn fn_00841490_post_pad_words() {
    let v = load(include_str!("fn_vectors/00841490.vec"), "0x00841490");
    for c in &v.cases {
        let (obj, inner) = (&c.inputs[2], &c.inputs[3]);
        let mut o = with_inner(obj, inner);
        o.pending_words = [word(obj, 0x10), word(obj, 0x14)];
        o.pending = obj[0x18];
        let mut host = Host::default();
        o.post_pad_words(input(c, 0), input(c, 1), &mut host);
        let mut want = small_bytes(obj, &o);
        put(&mut want, 0x10, o.pending_words[0]);
        put(&mut want, 0x14, o.pending_words[1]);
        want[0x18] = o.pending;
        assert_eq!(c.outputs[0], want, "case {} object", c.index);
        let want: Vec<Ev> =
            calls(c, 1, &[&[0, 0, 0]]).into_iter().map(|k| Ev::PadWords(k.words[0], k.words[1], k.words[2])).collect();
        assert_eq!(host.log, want, "case {} calls", c.index);
    }
}

/// `b`'s object words as the constructor and destructor leave them, for the fields the port holds; the vtable pointers
/// are the exe's constants.
fn put_vtables(b: &mut [u8], base: bool) {
    if base {
        put(b, 0, 0x00BE_287C);
        put(b, 4, 0x00BE_2910);
        put(b, 0x30, 0x00BD_0850);
        put(b, 0x38, 0x00BB_0610);
    } else {
        put(b, 0, 0x00BE_26F8);
        put(b, 4, 0x00BE_2718);
        put(b, 0x30, 0x00BE_2784);
        put(b, 0x38, 0x00BE_2798);
    }
}

#[test]
fn fn_00840e80_construct() {
    let v = load(include_str!("fn_vectors/00840e80.vec"), "0x00840E80");
    for c in &v.cases {
        let input_obj = &c.inputs[0];
        let out = &c.outputs[0];
        let mut globals = TransportGlobals { live: input(c, 1), byte_11764a2: c.inputs[2][0] };
        let o = TransportObject::new(BASE, 0, &mut globals);
        check_slots(input_obj, out, 0x40, &o.slots, c.index);
        let mut want = input_obj.clone();
        put_vtables(&mut want, false);
        (want[8], want[9], want[0xA]) = (o.up, o.started, o.pad_sent);
        put(&mut want, 0x10, o.pending_words[0]);
        put(&mut want, 0x14, o.pending_words[1]);
        want[0x18] = o.pending;
        put(&mut want, 0x1C, o.phase);
        put(&mut want, 0x20, o.result);
        put(&mut want, 0x24, o.endpoint_addrs[EP24]);
        put(&mut want, 0x28, o.endpoint_addrs[EP28]);
        put(&mut want, 0x2C, o.listener);
        put(&mut want, 0x34, o.handler);
        put(&mut want, 0x7444, o.ring_addr);
        want[0x7448] = o.flag_7448;
        assert!(o.inner.is_none() && o.ring.is_none() && o.endpoints == [None, None]);
        assert_eq!(out[..0x40], want[..0x40], "case {} head", c.index);
        assert_eq!(out[0x7440..], want[0x7440..], "case {} tail", c.index);
        assert_eq!(word(&c.outputs[1], 0), globals.live, "case {} live", c.index);
        assert_eq!(c.outputs[2], [globals.byte_11764a2], "case {} byte", c.index);
    }
}

const NODE: usize = 0x24;

/// The pool of the four-node array `nodes`, the free queue `free` and, when given, the 8-byte blocks of `blocks`.
fn pool(nodes: &[u8], free: &[u8], blocks: Option<&[u8]>) -> NodePool {
    assert_eq!(nodes.len(), 4 * NODE, "a four-node array");
    let list = (0..4)
        .map(|i| {
            let n = &nodes[i * NODE..][..NODE];
            PacketBuffer {
                id0: word(n, 0),
                id1: word(n, 4),
                pos: u16::from_le_bytes([n[8], n[9]]),
                cap: u16::from_le_bytes([n[0xA], n[0xB]]),
                f0c: word(n, 0xC),
                f10: word(n, 0x10),
                f14: n[0x14],
                f18: word(n, 0x18),
                data: blocks.map_or_else(Vec::new, |b| b[8 * i..8 * i + 8].to_vec()),
                error: n[0x20] != 0,
            }
        })
        .collect();
    NodePool { nodes: list, free: queue(free, 0), size: 8 }
}

/// The node array after the port's `p`, against the exe's: all but the data pointers, the stale bytes `+0x15..+0x17` and
/// the stale bits 17..31 of `+0x10`.
fn check_nodes(input: &[u8], output: &[u8], p: &NodePool, case: u32) {
    for (i, n) in p.nodes.iter().enumerate() {
        let mut want = input[i * NODE..][..NODE].to_vec();
        put(&mut want, 0, n.id0);
        put(&mut want, 4, n.id1);
        want[8..0xA].copy_from_slice(&n.pos.to_le_bytes());
        want[0xA..0xC].copy_from_slice(&n.cap.to_le_bytes());
        put(&mut want, 0xC, n.f0c);
        put(&mut want, 0x10, n.f10);
        want[0x14] = n.f14;
        put(&mut want, 0x18, n.f18);
        want[0x20] = u8::from(n.error);
        let mut got = output[i * NODE..][..NODE].to_vec();
        for b in [&mut want, &mut got] {
            let low = word(b, 0x10) & 0x1_FFFF;
            put(b, 0x10, low);
            b[0x15..0x18].fill(0);
            // the data pointer is the emulator's
            b[0x1C..0x20].fill(0);
        }
        assert_eq!(got, want, "case {case} node {i}");
    }
}

#[test]
fn fn_00840f50_destroy() {
    let v = load(include_str!("fn_vectors/00840f50.vec"), "0x00840F50");
    for c in &v.cases {
        let (obj, out) = (&c.inputs[0], &c.outputs[0]);
        let mut o = TransportObject {
            addr: BASE,
            endpoint_addrs: [word(obj, 0x24), word(obj, 0x28)],
            ring_addr: word(obj, 0x7444),
            slots: endpoint(256),
            ..TransportObject::default()
        };
        for i in 0..256 {
            let (s, l) = slot(&obj[0x40 + 0x74 * i..][..0x74]);
            o.slots.table.slots[i] = s;
            o.slots.links[i] = l;
        }
        let mut p = pool(&c.inputs[2], &c.inputs[3], None);
        let mut globals = TransportGlobals { live: input(c, 1), byte_11764a2: 0 };
        o.destroy(&mut p, StaleWords::default(), &mut globals);
        check_slots(obj, out, 0x40, &o.slots, c.index);
        let mut want = obj.clone();
        put_vtables(&mut want, true);
        put(&mut want, 0x24, o.endpoint_addrs[EP24]);
        put(&mut want, 0x28, o.endpoint_addrs[EP28]);
        put(&mut want, 0x7444, o.ring_addr);
        assert_eq!(out[..0x40], want[..0x40], "case {} head", c.index);
        assert_eq!(out[0x7440..], want[0x7440..], "case {} tail", c.index);
        assert_eq!(word(&c.outputs[1], 0), globals.live, "case {} live", c.index);
        check_nodes(&c.inputs[2], &c.outputs[2], &p, c.index);
        let mut free = c.inputs[3].clone();
        put_queue(&mut free, 0, &p.free);
        assert_eq!(c.outputs[3], free, "case {} free queue", c.index);
    }
}

#[test]
fn fn_00840fb0_open() {
    let v = load(include_str!("fn_vectors/00840fb0.vec"), "0x00840FB0");
    for c in &v.cases {
        let (version, flag, obj, inner) = (input(c, 0), input(c, 1), &c.inputs[2], &c.inputs[3]);
        let mut o = small_object(obj);
        o.up = obj[8];
        let mut host =
            Host { inner: Some(Inner { addr: INNER, up: inner[8], ..Inner::default() }), ..Host::default() };
        o.open(version, flag, &mut host);
        let made = o.inner.as_ref().expect("the object is made");
        let mut want = small_bytes(obj, &o);
        want[8] = o.up;
        put(&mut want, 0x3C, made.addr);
        assert_eq!(c.outputs[0], want, "case {} object", c.index);
        let mut want = inner.clone();
        put(&mut want, 0x28, made.owner);
        assert_eq!(c.outputs[1], want, "case {} inner", c.index);
        let all = calls(c, 2, &[&[0, 0], &[0], &[0, 0, 0]]);
        assert_eq!(words_of(&all, 0), [[0x200, 1]], "case {} allocation", c.index);
        assert_eq!(words_of(&all, 1), [[INNER]], "case {} construction", c.index);
        let started: Vec<Ev> = words_of(&all, 2).into_iter().map(|w| Ev::StartLobby(w[0], w[1], w[2])).collect();
        assert_eq!(host.log[0], Ev::ConstructInner);
        assert_eq!(host.log[1..], started, "case {} calls", c.index);
    }
}

#[test]
fn fn_00841010_close() {
    let v = load(include_str!("fn_vectors/00841010.vec"), "0x00841010");
    for c in &v.cases {
        let (obj, tail, inner) = (&c.inputs[0], &c.inputs[1], &c.inputs[2]);
        let mut o = with_inner(obj, inner);
        o.up = obj[8];
        o.started = obj[9];
        o.pending_words = [word(obj, 0x10), word(obj, 0x14)];
        o.pending = obj[0x18];
        o.endpoint_addrs = [word(obj, 0x24), word(obj, 0x28)];
        o.listener = word(obj, 0x2C);
        o.flag_7448 = tail[0];
        let mut host = Host::default();
        o.close(&mut host);
        let mut want = obj.clone();
        (want[8], want[9], want[0xA]) = (o.up, o.started, o.pad_sent);
        put(&mut want, 0x10, o.pending_words[0]);
        put(&mut want, 0x14, o.pending_words[1]);
        want[0x18] = o.pending;
        put(&mut want, 0x1C, o.phase);
        put(&mut want, 0x20, o.result);
        put(&mut want, 0x24, o.endpoint_addrs[EP24]);
        put(&mut want, 0x28, o.endpoint_addrs[EP28]);
        put(&mut want, 0x2C, o.listener);
        put(&mut want, 0x34, o.handler);
        put(&mut want, 0x3C, o.inner.as_ref().map_or(0, |i| i.addr));
        assert_eq!(c.outputs[0], want, "case {} object", c.index);
        assert_eq!(c.outputs[1], [o.flag_7448], "case {} flag", c.index);
        // the exe clears the inner byte `+8` before the delete; the stubs leave the rest of the object as it was
        let after = &c.outputs[2];
        let mut want = inner.clone();
        want[8] = after[8];
        assert_eq!(after, &want, "case {} inner", c.index);
        let all = calls(c, 3, &[&[0], &[], &[0]]);
        let want: Vec<Ev> = all
            .iter()
            .map(|k| match k.stub {
                0 => Ev::StopLobby(k.words[0]),
                1 => Ev::ShutdownSdk,
                _ => Ev::DeleteInner(k.words[0], after[8]),
            })
            .collect();
        assert_eq!(host.log, want, "case {} calls", c.index);
    }
}

#[test]
fn fn_008410d0_start() {
    let v = load(include_str!("fn_vectors/008410d0.vec"), "0x008410D0");
    const LAYOUT: &[&[usize]] = &[&[0, 0], &[0, 0, 0, 0], &[0], &[0], &[0, 0, 0]];
    for c in &v.cases {
        let (obj, ringp, inner) = (&c.inputs[0], &c.inputs[1], &c.inputs[2]);
        let mut o = with_inner(obj, inner);
        o.addr = OBJ;
        o.started = obj[9];
        o.endpoint_addrs = [word(obj, 0x24), word(obj, 0x28)];
        o.ring_addr = word(ringp, 0);
        let nodes = input(c, 5);
        assert_eq!(nodes, 4, "case {}: the spec's pool", c.index);
        let p = NodePool {
            nodes: vec![PacketBuffer::default(); nodes as usize],
            size: input(c, 6),
            ..NodePool::default()
        };
        assert!(p.size <= 64, "case {}: the spec's node size", c.index);
        let mut listeners = ListenerSet::default();
        let mut seed = 0;
        let mut host = Host { blocks: vec![EP28_AT, EP24_AT, RING], ..Host::default() };
        o.start(&p, &mut listeners, &mut seed, 0, &mut host);

        let mut want = obj.clone();
        want[9] = o.started;
        put(&mut want, 0x24, o.endpoint_addrs[EP24]);
        put(&mut want, 0x28, o.endpoint_addrs[EP28]);
        assert_eq!(c.outputs[0], want, "case {} object", c.index);
        assert_eq!(word(&c.outputs[1], 0), o.ring_addr, "case {} ring", c.index);
        let all = calls(c, 4, LAYOUT);
        for (at, out, before) in [(EP24, 2, 3), (EP28, 3, 4)] {
            // only a lobby write changes the word; without one the port's endpoint keeps 0
            let lobby = o.endpoints[at].as_ref().map_or(0, |e| e.lobby);
            let now = if lobby == 0 { input(c, before) } else { lobby };
            assert_eq!(word(&c.outputs[out], 0), now, "case {} lobby of endpoint {at}", c.index);
        }
        let made: Vec<Vec<u32>> = [EP28, EP24]
            .iter()
            .filter_map(|&at| {
                let e = o.endpoints[at].as_ref()?;
                Some(vec![o.endpoint_addrs[at], e.context, e.role, e.table.slots.len() as u32])
            })
            .collect();
        assert_eq!(words_of(&all, 1), made, "case {} endpoints", c.index);
        let ring: Vec<Vec<u32>> = o
            .ring
            .iter()
            .filter(|_| obj[9] == 0)
            .map(|r| vec![o.ring_addr, r.nodes.len() as u32, r.nodes[0].data.len() as u32])
            .collect();
        assert_eq!(words_of(&all, 4), ring, "case {} ring made", c.index);
        assert_eq!(words_of(&all, 2), words_of(&all, 3), "case {}: the released ring is the freed one", c.index);
        let want: Vec<Ev> = all
            .iter()
            .filter_map(|k| match k.stub {
                0 => Some(Ev::Allocate(k.words[0])),
                3 => Some(Ev::Free(k.words[0])),
                _ => None,
            })
            .collect();
        assert_eq!(host.log, want, "case {} calls", c.index);
        assert!(host.log.is_empty() || host.log[0] == Ev::Allocate(ENDPOINT_SIZE));
        assert!(host.log.is_empty() || host.log.last() == Some(&Ev::Allocate(RING_SIZE)));
    }
}

#[test]
fn fn_008410d0_fail_no_memory() {
    let v = load(include_str!("fn_vectors/008410d0_fail.vec"), "0x008410D0");
    for c in &v.cases {
        let (obj, ringp, inner) = (&c.inputs[0], &c.inputs[1], &c.inputs[2]);
        let mut o = with_inner(obj, inner);
        o.started = obj[9];
        o.endpoint_addrs = [word(obj, 0x24), word(obj, 0x28)];
        o.ring_addr = word(ringp, 0);
        let mut host = Host { blocks: vec![0, 0, 0], ..Host::default() };
        o.start(&NodePool::default(), &mut ListenerSet::default(), &mut 0, 0, &mut host);
        let mut want = obj.clone();
        want[9] = o.started;
        put(&mut want, 0x24, o.endpoint_addrs[EP24]);
        put(&mut want, 0x28, o.endpoint_addrs[EP28]);
        assert_eq!(c.outputs[0], want, "case {} object", c.index);
        assert_eq!(word(&c.outputs[1], 0), o.ring_addr, "case {} ring", c.index);
        assert!(o.endpoints == [None, None] && o.ring.is_none(), "case {}", c.index);
        let want: Vec<Ev> = calls(c, 2, &[&[0, 0]]).into_iter().map(|k| Ev::Allocate(k.words[0])).collect();
        assert_eq!(host.log, want, "case {} calls", c.index);
    }
}

#[test]
fn fn_008411e0_stop() {
    let v = load(include_str!("fn_vectors/008411e0.vec"), "0x008411E0");
    const LAYOUT: &[&[usize]] = &[&[0, 0], &[0, 0], &[0], &[0]];
    for c in &v.cases {
        let (obj, ringp) = (&c.inputs[0], &c.inputs[1]);
        let (a, acount, b, bcount) = (&c.inputs[2], &c.inputs[3], &c.inputs[4], &c.inputs[5]);
        let build = |bytes: &[u8], count: &[u8]| {
            let count = word(count, 0) as usize;
            assert!(count <= 2, "case {}: the spec's counts", c.index);
            let mut e = endpoint(count);
            for (i, s) in e.table.slots.iter_mut().enumerate() {
                s.open = bytes[0x81 + 0x74 * i];
            }
            e
        };
        let mut o = small_object(obj);
        o.started = obj[9];
        o.endpoint_addrs = [word(obj, 0x24), word(obj, 0x28)];
        o.ring_addr = word(ringp, 0);
        o.ring = (o.ring_addr != 0).then(PacketRing::default);
        let eps = [build(b, bcount), build(a, acount)];
        for at in [EP24, EP28] {
            o.endpoints[at] = (o.endpoint_addrs[at] != 0).then(|| eps[at].clone());
        }
        // slots the gate on slot 0 leaves open are closed by the destructor (`0x842540`), inside the stubbed `+0` here
        let left_open: Vec<(u32, u32)> = [EP28, EP24]
            .iter()
            .filter_map(|&at| o.endpoints[at].as_ref().map(|e| (at, e)))
            .filter(|(_, e)| e.table.slot_open_flag(0) == 0)
            .flat_map(|(at, e)| {
                let addr = o.endpoint_addrs[at];
                e.table.slots.iter().enumerate().filter(|(_, s)| s.open != 0).map(move |(i, _)| (addr, i as u32))
            })
            .collect();
        let (mut p, mut listeners) = (NodePool::default(), ListenerSet::default());
        let mut host = Host::default();
        o.stop(&mut p, &mut listeners, StaleWords::default(), &mut host);

        let mut want = obj.clone();
        want[9] = o.started;
        put(&mut want, 0x24, o.endpoint_addrs[EP24]);
        put(&mut want, 0x28, o.endpoint_addrs[EP28]);
        assert_eq!(c.outputs[0], want, "case {} object", c.index);
        assert_eq!(word(&c.outputs[1], 0), o.ring_addr, "case {} ring", c.index);
        let all = calls(c, 2, LAYOUT);
        assert_eq!(words_of(&all, 2), words_of(&all, 3), "case {}: the released ring is the freed one", c.index);
        let from_exe: Vec<Ev> = all
            .iter()
            .filter_map(|k| match k.stub {
                0 => {
                    assert_eq!(k.words[1], 1, "case {}: delete", c.index);
                    Some(Ev::Free(k.words[0]))
                }
                1 => Some(Ev::Endpoint(8, 0, k.words[0], k.words[1])),
                3 => Some(Ev::Free(k.words[0])),
                _ => None,
            })
            .collect();
        let teardown_only = |e: &Ev| matches!(e, Ev::Endpoint(_, _, addr, i) if left_open.contains(&(*addr, *i)));
        let port: Vec<&Ev> = host.log.iter().filter(|e| !teardown_only(e)).collect();
        assert_eq!(port, from_exe.iter().collect::<Vec<_>>(), "case {} calls", c.index);
    }
}

#[test]
fn fn_00842510_close_endpoint_slot() {
    let v = load(include_str!("fn_vectors/00842510.vec"), "0x00842510");
    for c in &v.cases {
        let (index, bytes) = (input(c, 0), &c.inputs[1]);
        assert!(index < 2, "case {}: the spec's slots", c.index);
        let mut ep = endpoint(2);
        ep.context = word(bytes, 8);
        for i in 0..2 {
            let (s, l) = slot(&bytes[0x10 + 0x74 * i..][..0x74]);
            ep.table.slots[i] = s;
            ep.links[i] = l;
        }
        let mut closed = Vec::new();
        close_endpoint_slot(&mut ep, index, &mut NodePool::default(), StaleWords::default(), |context, i| {
            closed.push((context, i));
        });
        let mut want = bytes.clone();
        for i in 0..2 {
            let at = 0x10 + 0x74 * i;
            let (s, l) = (ep.table.slots[i], &ep.links[i]);
            put(&mut want, at, l.address[0]);
            put(&mut want, at + 4, l.address[1]);
            put(&mut want, at + 8, l.f08);
            put(&mut want, at + 0xC, l.taken_count);
            for (off, x) in
                [(0x10, l.closed_busy), (0x14, l.open_time), (0x18, l.closed_idle), (0x1C, l.open_time2), (0x20, l.silence)]
            {
                put(&mut want, at + off, x.to_bits());
            }
            put_queue(&mut want, at + 0x24, &l.pending);
            put_queue(&mut want, at + 0x40, &l.held);
            put(&mut want, at + 0x5C, s.state);
            put(&mut want, at + 0x60, s.substate);
            put(&mut want, at + 0x64, l.f64);
            put(&mut want, at + 0x68, l.route);
            put(&mut want, at + 0x6C, l.f6c);
            want[at + 0x70] = s.taken;
            want[at + 0x71] = s.open;
        }
        let mut got = c.outputs[0].clone();
        // the reset slot's `+4` takes a stale stack word; only its low 17 bits are a value
        let at = 0x14 + 0x74 * index as usize;
        let low = word(&got, at) & 0x1_FFFF;
        put(&mut got, at, low);
        assert_eq!(got, want, "case {} endpoint", c.index);
        let seen: Vec<(u32, u32)> = seen(c, 1, 4).into_iter().map(|w| (w[1], w[3])).collect();
        assert_eq!(closed, seen, "case {} calls", c.index);
    }
}

#[test]
fn fn_00842230_construct_endpoint() {
    let v = load(include_str!("fn_vectors/00842230.vec"), "0x00842230");
    for c in &v.cases {
        let obj = &c.inputs[0];
        let (context, role, count) = (input(c, 1), input(c, 2), input(c, 3));
        assert!(count <= 2, "case {}: the spec's counts", c.index);
        let mut seed = input(c, 4);
        let n = input(c, 6) as i32;
        assert!((0..2).contains(&n), "case {}: the spec's listener count", c.index);
        let mut listeners = ListenerSet { count: n, items: vec![word(&c.inputs[5], 0), 0], ..ListenerSet::default() };
        let (ep, id) = construct_endpoint(BASE, context, role, count, &mut seed, 0, &mut listeners);
        let out = &c.outputs[0];
        assert_eq!(ep.table.slots.len(), count as usize);
        check_slots(obj, out, 0x10, &ep, c.index);
        let mut want = obj.clone();
        put(&mut want, 0, 0x00BE_29D8);
        put(&mut want, 4, 0x00BE_2A1C);
        put(&mut want, 8, ep.context);
        put(&mut want, 0xC, ep.role);
        put(&mut want, 0x7410, ep.table.slots.len() as u32);
        // the handler object at `+0x7418` and the word at `+0x7434` are not held by the port
        put(&mut want, 0x7414, BASE + 0x7418);
        put(&mut want, 0x7418, 0x00BE_2784);
        put(&mut want, 0x741C, 0);
        put(&mut want, 0x7420, word(obj, 0x7420) & 0xFFFE_0000);
        put(&mut want, 0x7434, 0);
        put(&mut want, 0x7424, ep.peer);
        put(&mut want, 0x7428, ep.lobby);
        put(&mut want, 0x742C, ep.silence_limit.to_bits());
        put(&mut want, 0x7430, id);
        put(&mut want, 0x743C, ep.now.to_bits());
        put_queue(&mut want, 0x7440, &ep.queue);
        assert_eq!(out[..0x10], want[..0x10], "case {} head", c.index);
        assert_eq!(out[0x7410..], want[0x7410..], "case {} tail", c.index);
        assert_eq!(word(&c.outputs[1], 0), seed, "case {} seed", c.index);
        let mut arr = c.inputs[5].clone();
        for (i, item) in listeners.items.iter().take(2).enumerate() {
            if i == n as usize {
                put(&mut arr, 4 * i, *item);
            }
        }
        assert_eq!(c.outputs[2], arr, "case {} array", c.index);
        assert_eq!(word(&c.outputs[3], 0), listeners.count as u32, "case {} count", c.index);
    }
}

#[test]
fn fn_00841960_peer_joined() {
    let v = load(include_str!("fn_vectors/00841960.vec"), "0x00841960");
    for c in &v.cases {
        let args = [input(c, 0), input(c, 1), input(c, 2), input(c, 3), input(c, 4), input(c, 5)];
        let obj = &c.inputs[6];
        let mut o = small_object(obj);
        o.endpoint_addrs = [word(obj, 0x24), 0];
        let mut ep = endpoint(1);
        ep.table.slots[0].taken = 1;
        o.endpoints[EP24] = Some(ep);
        let mut host = Host::default();
        let mut p = NodePool::default();
        o.on_peer_joined(args, &mut p, StaleWords::default(), 0, &mut host);
        let all = calls(c, 0, &[&[0, 8, 0], &[0, 0, 0, 0, 8]]);
        let claim = &all[0];
        assert_eq!(claim.stub, 0, "case {}", c.index);
        let ep = o.endpoints[EP24].as_ref().expect("the endpoint stays");
        assert_eq!(claim.words[0], o.endpoint_addrs[EP24], "case {} endpoint", c.index);
        assert_eq!(address_of(&claim.bytes), ep.links[0].address, "case {} claimed address", c.index);
        assert_eq!(claim.words[2], ep.links[0].route, "case {} route", c.index);
        let mut want = vec![Ev::Endpoint(4, ep.context, o.endpoint_addrs[EP24], 0)];
        want.extend(all.iter().filter(|k| k.stub == 1).map(|k| {
            Ev::Around(k.words[0], 0x38, k.words[1..4].to_vec(), address_of(&k.bytes), Vec::new())
        }));
        assert_eq!(host.log, want, "case {} calls", c.index);
    }
}

#[test]
fn fn_00841a00_peer_left() {
    let v = load(include_str!("fn_vectors/00841a00.vec"), "0x00841A00");
    for c in &v.cases {
        let args = [input(c, 0), input(c, 1), input(c, 2)];
        let (obj, b, count) = (&c.inputs[3], &c.inputs[6], word(&c.inputs[7], 0) as usize);
        assert!(count <= 2, "case {}: the spec's counts", c.index);
        let mut o = small_object(obj);
        o.endpoint_addrs = [word(obj, 0x24), 0];
        let mut ep = endpoint(count);
        (ep.links[0].route, ep.links[1].route) = (word(b, 0x78), word(b, 0xEC));
        o.endpoints[EP24] = Some(ep);
        let mut host = Host::default();
        o.on_peer_left(args, &mut NodePool::default(), StaleWords::default(), &mut host);
        let all = calls(c, 0, &[&[0, 0], &[0, 0, 0, 0]]);
        let want: Vec<Ev> = all
            .iter()
            .map(|k| match k.stub {
                0 => Ev::Endpoint(8, 0, k.words[0], k.words[1]),
                _ => Ev::Handler(k.words[0], 0x3C, k.words[1..].to_vec()),
            })
            .collect();
        assert_eq!(host.log, want, "case {} calls", c.index);
    }
}

#[test]
fn fn_00841b10_lobby_48() {
    let v = load(include_str!("fn_vectors/00841b10.vec"), "0x00841B10");
    for c in &v.cases {
        let obj = &c.inputs[1];
        let (e28, e24, count) = (&c.inputs[4], &c.inputs[5], word(&c.inputs[6], 0) as usize);
        assert!(count <= 2, "case {}: the spec's counts", c.index);
        let mut o = small_object(obj);
        o.endpoint_addrs = [word(obj, 0x24), word(obj, 0x28)];
        let (mut a, mut b) = (endpoint(count), endpoint(1));
        (a.links[0].route, a.links[1].route) = (word(e24, 0x78), word(e24, 0xEC));
        (b.links[0].route, b.links[1].route) = (word(e28, 0x78), word(e28, 0xEC));
        b.role = word(e28, 0xC);
        o.endpoints = [Some(a), Some(b)];
        let mut host = Host::default();
        o.on_lobby_48(input(c, 0), &mut host);
        let want: Vec<Ev> = seen(c, 0, 5).into_iter().map(|w| Ev::Handler(w[0], 0x48, w[1..].to_vec())).collect();
        assert_eq!(host.log, want, "case {} calls", c.index);
    }
}

#[test]
fn fn_008416b0_logged_in() {
    let v = load(include_str!("fn_vectors/008416b0.vec"), "0x008416B0");
    for c in &v.cases {
        let (obj, inner) = (&c.inputs[1], &c.inputs[4]);
        let mut o = small_object(obj);
        o.endpoint_addrs = [word(obj, 0x24), word(obj, 0x28)];
        o.endpoints = [Some(endpoint(2)), Some(endpoint(1))];
        o.inner = Some(Inner { addr: word(obj, 0x3C), up: inner[8], ..Inner::default() });
        let mut host = Host::default();
        o.on_logged_in(input(c, 0), &mut host);
        assert_eq!(c.outputs[0], small_bytes(obj, &o), "case {} object", c.index);
        let (lobby, listener) = match host.log[0] {
            Ev::Listeners(lobby, listener) => (lobby, listener),
            ref other => panic!("case {}: {other:?}", c.index),
        };
        assert_eq!(lobby, o.inner.as_ref().expect("kept").addr + 0x38, "case {}", c.index);
        assert_eq!(word(&c.outputs[1], 0), listener, "case {} +0xC0", c.index);
        assert_eq!(word(&c.outputs[2], 0), listener, "case {} +0x120", c.index);
        let lobbies: Vec<u32> = o.endpoints.iter().flatten().map(|e| e.lobby).collect();
        assert_eq!(lobbies, [word(&c.outputs[3], 0), word(&c.outputs[4], 0)], "case {} endpoints", c.index);
        let want: Vec<Ev> = seen(c, 5, 2).into_iter().map(|w| Ev::Handler(w[0], 4, w[1..].to_vec())).collect();
        assert_eq!(host.log[1..], want, "case {} calls", c.index);
    }
}

#[test]
fn fn_008417c0_receive() {
    let v = load(include_str!("fn_vectors/008417c0.vec"), "0x008417C0");
    for c in &v.cases {
        let (sender, data, len, size) = (input(c, 0), input(c, 1), input(c, 2), input(c, 5));
        // only "above the node size" matters past the largest size, so a longer packet is built 9 bytes long
        let packet = vec![0x5A; (len as usize).min(9)];
        assert!(size <= 8, "case {}: the spec's node size", c.index);
        let mut o = TransportObject { ring: Some(PacketRing::new(2, 16)), ..TransportObject::default() };
        o.receive(sender, &packet, size);
        let ring = o.ring.as_ref().expect("kept");
        let pushed = calls(c, 0, &[&[0, 0, 0, 0]]);
        assert_eq!(ring.filled as usize, pushed.len(), "case {} pushes", c.index);
        for k in pushed {
            assert_eq!(k.words, [word(&c.inputs[4], 0), sender, data, len], "case {} push", c.index);
            let node = &ring.nodes[ring.head.expect("a head")];
            assert_eq!((node.id, node.len), (k.words[1], k.words[3]), "case {} node", c.index);
        }
    }
}

/// The ring of the two nodes at `0x017D3100`, whose data blocks are the two halves of `data`.
fn ring_of(ring: &[u8], nodes: &[u8], data: &[u8], case: u32) -> PacketRing {
    let index = |addr: u32| (addr != 0).then(|| ((addr - 0x017D_3100) / 0x14) as usize);
    let list = (0..2)
        .map(|i| {
            let n = &nodes[i * 0x14..][..0x14];
            let at = word(n, 4).wrapping_sub(0x017D_3200) as usize;
            assert!(at == 0 || at == 8, "case {case}: the spec's blocks");
            RingNode {
                id: word(n, 0),
                data: data[at..at + 8].to_vec(),
                len: word(n, 8),
                next: index(word(n, 0xC)),
                free: n[0x10] != 0,
            }
        })
        .collect();
    PacketRing { head: index(word(ring, 0)), tail: index(word(ring, 4)), nodes: list, filled: word(ring, 0x10) as i32 }
}

#[test]
fn fn_008414d0_update() {
    let v = load(include_str!("fn_vectors/008414d0.vec"), "0x008414D0");
    const LAYOUT: &[&[usize]] = &[&[0], &[], &[0], &[0, 0, 0], &[0]];
    let mut delivered = 0;
    for c in &v.cases {
        // `k` counts `self` as 0, which `load` took off
        let i = |k: usize| &c.inputs[k - 1];
        // the inputs after `self`: obj, ringp, inner, ring, rn, rdata, nodes, blocks, free, base, freep, total, lcount,
        // lcur, larr, sock, iat, a, acount, aq, b, bcount, bq
        let (obj, ringp, inner, ring, rn, rdata) = (i(1), i(2), i(3), i(4), i(5), i(6));
        let (nodes, blocks, free) = (i(7), i(8), i(9));
        let (lcount, lcur, larr, sock) = (word(i(13), 0), word(i(14), 0), i(15), i(16));
        let (a, acount, aq, b, bcount, bq) = (i(18), word(i(19), 0), i(20), i(21), word(i(22), 0), i(23));
        assert!(acount <= 1 && bcount <= 2 && lcount <= 2, "case {}: the spec's counts", c.index);

        let build = |bytes: &[u8], count: u32, sendq: &[u8], slots: usize| {
            let mut e = endpoint(count as usize);
            for s in 0..slots {
                let at = 0x10 + 0x74 * s;
                e.links[s].pending = queue(bytes, at + 0x24);
                e.links[s].held = queue(bytes, at + 0x40);
                e.links[s].route = word(bytes, at + 0x68);
                if let Some(t) = e.table.slots.get_mut(s) {
                    t.open = bytes[at + 0x71];
                }
            }
            e.queue = queue(sendq, 0);
            // a silent slot on each, so the order of the two steps shows
            e.silence_limit = 0.5;
            e.links[0].silence = 1.0;
            if let Some(t) = e.table.slots.get_mut(0) {
                t.taken = 1;
            }
            e
        };
        let mut o = with_inner(obj, inner);
        o.addr = OBJ;
        o.started = obj[9];
        o.pending_words = [word(obj, 0x10), word(obj, 0x14)];
        o.pending = obj[0x18];
        o.endpoint_addrs = [word(obj, 0x24), word(obj, 0x28)];
        o.endpoints = [Some(build(b, bcount, bq, 2)), Some(build(a, acount, aq, 1))];
        o.ring_addr = word(ringp, 0);
        o.ring = Some(ring_of(ring, rn, rdata, c.index));
        let mut p = pool(nodes, free, Some(blocks));
        let mut listeners = ListenerSet {
            count: lcount as i32,
            cursor: lcur as i32,
            items: vec![word(larr, 0), word(larr, 4)],
            ..ListenerSet::default()
        };
        let mut host = Host { socket: sock[0] != 0, ..Host::default() };
        o.update(&mut p, &mut listeners, StaleWords::default(), &mut host);

        let out = &c.outputs;
        let mut want = obj.clone();
        put(&mut want, 0x10, o.pending_words[0]);
        put(&mut want, 0x14, o.pending_words[1]);
        want[0x18] = o.pending;
        put(&mut want, 0x1C, o.phase);
        assert_eq!(out[0], want, "case {} object", c.index);

        let r = o.ring.as_ref().expect("kept");
        let addr = |n: Option<usize>| n.map_or(0, |n| 0x017D_3100 + 0x14 * n as u32);
        let mut want = ring.clone();
        put(&mut want, 0, addr(r.head));
        put(&mut want, 4, addr(r.tail));
        put(&mut want, 0x10, r.filled as u32);
        // `+0x1C..` is the lock
        assert_eq!(out[1][..0x1C], want[..0x1C], "case {} ring", c.index);
        let mut want = rn.clone();
        for (k, n) in r.nodes.iter().enumerate() {
            put(&mut want, 0x14 * k + 0xC, addr(n.next));
            want[0x14 * k + 0x10] = u8::from(n.free);
        }
        assert_eq!(out[2], want, "case {} ring nodes", c.index);

        check_nodes(nodes, &out[3], &p, c.index);
        let got: Vec<u8> = p.nodes.iter().flat_map(|n| n.data.clone()).collect();
        assert_eq!(out[4], got, "case {} blocks", c.index);
        let mut want = free.clone();
        put_queue(&mut want, 0, &p.free);
        assert_eq!(out[5], want, "case {} free queue", c.index);
        for (at, input, output, slots) in [(EP28, a, &out[6], 1), (EP24, b, &out[7], 2)] {
            let e = o.endpoints[at].as_ref().expect("kept");
            let mut want = input.clone();
            for s in 0..slots {
                put_queue(&mut want, 0x10 + 0x74 * s + 0x24, &e.links[s].pending);
                put_queue(&mut want, 0x10 + 0x74 * s + 0x40, &e.links[s].held);
                delivered += e.links[s].pending.count;
            }
            assert_eq!(output, &want, "case {} endpoint {at}", c.index);
        }
        assert_eq!(word(&out[8], 0), listeners.cursor as u32, "case {} cursor", c.index);

        let all = calls(c, 9, LAYOUT);
        let mut want = Vec::new();
        for k in &all {
            match k.stub {
                0 => {
                    assert_eq!(k.words[0], o.inner.as_ref().expect("kept").addr + 0xC, "case {}", c.index);
                    want.push(Ev::Failure);
                }
                1 => want.push(Ev::Pump),
                2 => assert_eq!(k.words[0], 1, "case {}: Sleep(1)", c.index),
                3 => {
                    assert_eq!(k.words[0], OBJ, "case {}", c.index);
                    let lobby = o.inner.as_ref().expect("kept").addr + 0x38;
                    want.push(Ev::PadWords(lobby, k.words[1], k.words[2]));
                }
                _ => {
                    // the exe's step is stubbed; the port's runs, and its silent slot says which endpoint ran
                    let ran = o.endpoint_addrs.iter().position(|a| *a == k.words[0]).expect("an endpoint");
                    let e = o.endpoints[ran].as_ref().expect("kept");
                    assert_eq!(e.now, 1.0, "case {} stepped once", c.index);
                    if e.table.slot_open_flag(0) != 0 {
                        want.push(Ev::Endpoint(0x10, 0, k.words[0], 0));
                    }
                }
            }
        }
        assert_eq!(host.log, want, "case {} calls", c.index);
    }
    assert!(delivered > 0, "some case delivers a packet");
}
