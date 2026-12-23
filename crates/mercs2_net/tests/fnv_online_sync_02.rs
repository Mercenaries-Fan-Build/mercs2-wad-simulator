//! The co-op synced-state manager's second half against the exe's own bytes: the two senders that go through the net object chain
//! (`0x6F5260`, `0x6F5940`), the manager's constructor, init and teardown (`0x700180`, `0x700390`, `0x7004A0`) and the small record
//! methods those call (`0x4C9F60`, `0x4C9FA0`, `0x4C9FE0`, `0x4CA010`, `0x4CA030`, `0x4CA0B0`, `0x4CA210`, `0x700270..0x7002B0`).
//! Each test reads the vectors file `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>[_variant].yaml`
//! -> `.vec`), feeds the same inputs to the port's own item and compares every captured output and every call the exe made to a stub.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};
    use mercs2_net::synced_state::{ChainHost, ChainMessage, ManagerHost, SyncHost, SyncMessage};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file and check it is for `function` and for the image above.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// The cases that returned, after checking every one did.
    pub fn all_returned(v: &Vectors) -> Vec<&Case> {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!(ok.len(), v.cases.len(), "every row returned");
        ok
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// One call a recording stub saw: the stub's index and the bytes behind each argument that declares them (the argument words
    /// are the emulator's addresses and are not compared).
    pub struct Call {
        pub stub: u32,
        pub bytes: Vec<Vec<u8>>,
    }

    /// Decode a `calls` output (`u32 count`, then per call `u32 stub index, u32 return address`, then per argument `u32 word` and
    /// N bytes for an argument declared `bytes: N`). `layout[stub]` lists each argument's byte count (0 = a word only).
    pub fn calls(out: &[u8], layout: &[&[usize]]) -> Vec<Call> {
        let n = word(out, 0) as usize;
        assert!(n <= (out.len() - 4) / 8, "{n} calls do not fit a calls output of {} bytes", out.len());
        let mut at = 4;
        let mut v = Vec::with_capacity(n);
        for _ in 0..n {
            let stub = word(out, at);
            at += 8;
            let mut bytes = Vec::new();
            for &len in layout[stub as usize] {
                at += 4;
                bytes.push(out[at..at + len].to_vec());
                at += len;
            }
            v.push(Call { stub, bytes });
        }
        assert_eq!(at, out.len(), "the calls output is decoded to its end");
        v
    }

    /// The services the chain senders reach: the player count, whether the chain leads to a net object, whether it is busy and
    /// whether `0x6BB060` accepts. Every call is kept in order (`order`: 0 = players, 1 = busy, 2 = send).
    pub struct ChainTestHost {
        pub players: i32,
        pub present: bool,
        pub busy: bool,
        pub accepts: bool,
        pub order: Vec<u32>,
        pub sent: Vec<ChainMessage>,
    }

    impl SyncHost for ChainTestHost {
        fn is_server(&self) -> bool {
            false
        }

        fn player_count(&mut self) -> i32 {
            self.order.push(0);
            self.players
        }

        fn send(&mut self, _message: &SyncMessage) -> bool {
            false
        }

        fn accept_700650(&mut self) -> bool {
            false
        }

        fn event_begin(&mut self) {}

        fn event_known(&mut self, _hash: u32) -> bool {
            false
        }

        fn push_nil(&mut self) {}

        fn push_key(&mut self, _key: u32) {}

        fn post_event(&mut self, _hash: u32, _table: u32, _count: u32) {}

        fn physics_owner_exists(&mut self, _key: u32) -> bool {
            false
        }
    }

    impl ChainHost for ChainTestHost {
        fn net_object_present(&mut self) -> Option<bool> {
            Some(self.present)
        }

        fn net_object_busy(&mut self) -> bool {
            self.order.push(1);
            self.busy
        }

        fn net_object_send(&mut self, message: &ChainMessage) -> bool {
            self.order.push(2);
            self.sent.push(*message);
            self.accepts
        }
    }

    /// `0x60CFC0`'s arguments, one per call.
    #[derive(Default)]
    pub struct ReleaseHost {
        pub slots: Vec<u32>,
    }

    impl ManagerHost for ReleaseHost {
        fn release_slot(&mut self, slot: u32) {
            self.slots.push(slot);
        }
    }

    /// One variant of a chain sender's spec: its vectors file, what the stubs answered and how many rows returned.
    pub struct Variant {
        pub text: &'static str,
        pub players: i32,
        pub busy: bool,
        pub accepts: bool,
        pub rows: usize,
    }

    /// What the rows of one sender reached, summed over its variants.
    #[derive(Default, Debug)]
    pub struct Reached {
        pub sent: usize,
        pub cleared_after_send: usize,
        pub kept_after_refusal: usize,
        pub busy_calls: usize,
        pub absent_cleared: usize,
        pub one_player: usize,
    }

    /// Run every row of every variant through `run` (the port's sender on the record built from the input bytes, `flag` the offset of
    /// its dirty byte) and compare the record's bytes, the order of the calls and the message the exe built. The message's word at `+4`
    /// is the sender's stack as it stood (the exe does not write it), so it is left out of the comparison.
    pub fn check_chain_sender(
        function: &str,
        flag: usize,
        variants: &[Variant],
        run: impl Fn(&[u8], &mut ChainTestHost) -> Vec<u8>,
    ) -> Reached {
        let mut reached = Reached::default();
        for var in variants {
            let v = load(var.text, function);
            let ok = all_returned(&v);
            assert_eq!(ok.len(), var.rows, "{function}: rows in {}", var.text.lines().nth(5).unwrap_or(""));
            for c in ok {
                let present = !c.inputs[3].is_empty();
                let mut host = ChainTestHost { players: var.players, present, busy: var.busy, accepts: var.accepts, order: Vec::new(), sent: Vec::new() };
                let before = c.inputs[0].clone();
                let got = run(&c.inputs[0], &mut host);
                assert_eq!(got, c.outputs[0], "case {}: the record's bytes", c.index);
                let exe = calls(&c.outputs[1], &[&[], &[0, 0], &[0, 40]]);
                let order: Vec<u32> = exe.iter().map(|k| k.stub).collect();
                assert_eq!(host.order, order, "case {}: the calls the exe made, in order", c.index);
                let exe_sends: Vec<&Call> = exe.iter().filter(|k| k.stub == 2).collect();
                assert_eq!(host.sent.len(), exe_sends.len(), "case {}: messages sent", c.index);
                for (m, k) in host.sent.iter().zip(&exe_sends) {
                    let theirs = &k.bytes[1];
                    assert_eq!(m.bytes[0..4], theirs[0..4], "case {}: the message's type word", c.index);
                    assert_eq!(m.bytes[8..], theirs[8..], "case {}: the message's payload", c.index);
                }
                reached.sent += host.sent.len();
                let had_flag = before[flag] != 0;
                if !host.sent.is_empty() && got[flag] == 0 {
                    reached.cleared_after_send += 1;
                }
                if !host.sent.is_empty() && got[flag] != 0 {
                    reached.kept_after_refusal += 1;
                }
                reached.busy_calls += host.order.iter().filter(|s| **s == 1).count();
                if had_flag && var.players > 1 && !present && got[flag] == 0 {
                    reached.absent_cleared += 1;
                }
                if had_flag && var.players <= 1 {
                    reached.one_player += 1;
                    assert_eq!(got, before, "case {}: one player leaves the record", c.index);
                }
            }
        }
        reached
    }
}

use mercs2_net::session::Session;
use mercs2_net::synced_state::{
    Manager, Record, Record08, Record10, Record18, Record1D8, Record28, Record3C, Record50, Record60, Record78, SessionHost,
    MANAGER_SIZE,
};
use support::{all_returned, calls, check_chain_sender, load, word, ReleaseHost, Variant};

fn rec<const N: usize>(b: &[u8]) -> Record<N> {
    Record { bytes: b.try_into().expect("the input is the record's bytes") }
}

/// `0x6F5940` (`ecx` = the 8-byte record of vtable `0xBB0974`): type 3 carrying the byte at `+6` through the net object chain.
fn chain_006f5940(variant: Variant) -> support::Reached {
    check_chain_sender("0x006f5940", 4, &[variant], |b, h| {
        let mut r: Record08 = rec(b);
        r.send_chain(h);
        r.bytes.to_vec()
    })
}

/// Two players, the net object takes the message: sent, the dirty byte cleared; a chain without a net object clears it unsent.
#[test]
fn fn_006f5940_ok_record08_send_through_chain() {
    let r = chain_006f5940(Variant { text: include_str!("fn_vectors/006f5940_ok.vec"), players: 2, busy: false, accepts: true, rows: 55 });
    assert!(r.sent > 0 && r.cleared_after_send > 0 && r.absent_cleared > 0 && r.busy_calls > 0, "{r:?}");
}

/// The net object is busy: nothing is sent and the record stays.
#[test]
fn fn_006f5940_busy_record08_send_through_chain() {
    let r = chain_006f5940(Variant { text: include_str!("fn_vectors/006f5940_busy.vec"), players: 2, busy: true, accepts: true, rows: 55 });
    assert!(r.sent == 0 && r.busy_calls > 0, "{r:?}");
}

/// `0x6BB060` refuses: the record keeps its dirty byte.
#[test]
fn fn_006f5940_refuse_record08_send_through_chain() {
    let r = chain_006f5940(Variant { text: include_str!("fn_vectors/006f5940_refuse.vec"), players: 2, busy: false, accepts: false, rows: 55 });
    assert!(r.sent > 0 && r.kept_after_refusal > 0 && r.cleared_after_send == 0, "{r:?}");
}

/// One player: the sender returns after the player count.
#[test]
fn fn_006f5940_p1_record08_send_through_chain() {
    let r = chain_006f5940(Variant { text: include_str!("fn_vectors/006f5940_p1.vec"), players: 1, busy: false, accepts: true, rows: 55 });
    assert!(r.sent == 0 && r.one_player > 0, "{r:?}");
}

/// `0x6F5260` (`ecx` = the 0x50-byte record of vtable `0xBB0994`): type 4 carrying `+0x30..+0x50` through the net object chain.
fn chain_006f5260(variant: Variant) -> support::Reached {
    check_chain_sender("0x006f5260", 8, &[variant], |b, h| {
        let mut r: Record50 = rec(b);
        r.send_chain(h);
        r.bytes.to_vec()
    })
}

/// Two players, the net object takes the message: sent, the dirty byte cleared; a chain without a net object clears it unsent.
#[test]
fn fn_006f5260_ok_record50_send_through_chain() {
    let r = chain_006f5260(Variant { text: include_str!("fn_vectors/006f5260_ok.vec"), players: 2, busy: false, accepts: true, rows: 84 });
    assert!(r.sent > 0 && r.cleared_after_send > 0 && r.absent_cleared > 0 && r.busy_calls > 0, "{r:?}");
}

/// The net object is busy: nothing is sent and the record stays.
#[test]
fn fn_006f5260_busy_record50_send_through_chain() {
    let r = chain_006f5260(Variant { text: include_str!("fn_vectors/006f5260_busy.vec"), players: 2, busy: true, accepts: true, rows: 84 });
    assert!(r.sent == 0 && r.busy_calls > 0, "{r:?}");
}

/// `0x6BB060` refuses: the record keeps its dirty byte.
#[test]
fn fn_006f5260_refuse_record50_send_through_chain() {
    let r = chain_006f5260(Variant { text: include_str!("fn_vectors/006f5260_refuse.vec"), players: 2, busy: false, accepts: false, rows: 84 });
    assert!(r.sent > 0 && r.kept_after_refusal > 0 && r.cleared_after_send == 0, "{r:?}");
}

/// One player: the sender returns after the player count.
#[test]
fn fn_006f5260_p1_record50_send_through_chain() {
    let r = chain_006f5260(Variant { text: include_str!("fn_vectors/006f5260_p1.vec"), players: 1, busy: false, accepts: true, rows: 84 });
    assert!(r.sent == 0 && r.one_player > 0, "{r:?}");
}

/// The port's own host does not know the net object chain: with two players neither sender touches its dirty byte.
#[test]
fn session_host_with_two_players_leaves_the_chain_senders_dirty() {
    let mut session = Session::host(1);
    session.join(2);
    assert_eq!(session.player_count(), 2, "one player would leave before the chain is asked");
    let mut host = SessionHost { session: &session };

    let mut small = Record08::zeroed();
    small.bytes[4] = 1;
    small.bytes[6] = 7;
    let before = small.clone();
    small.send_chain(&mut host);
    assert_eq!(small, before);

    let mut large = Record50::zeroed();
    large.bytes[8] = 1;
    large.bytes[0x30] = 7;
    let before = large.clone();
    large.send_chain(&mut host);
    assert_eq!(large, before);
}

/// Run every row of a one-record method spec: `run` takes the input record and returns its bytes; the row's output is the record.
fn check_record(text: &str, function: &str, rows: usize, run: impl Fn(&[u8]) -> Vec<u8>) {
    let v = load(text, function);
    let ok = all_returned(&v);
    assert_eq!(ok.len(), rows, "{function}: rows");
    let mut changed = 0;
    for c in ok {
        let got = run(&c.inputs[0]);
        assert_eq!(got, c.outputs[0], "case {}: the record's bytes", c.index);
        if got != c.inputs[0] {
            changed += 1;
        }
    }
    assert!(changed > 0, "{function}: some row changes the record");
}

/// The clear methods of the record classes: `+4` and `+8` of the class's vtable.
#[test]
fn fn_004c9f60_record28_clear() {
    check_record(include_str!("fn_vectors/004c9f60.vec"), "0x004c9f60", 32, |b| {
        let mut r: Record28 = rec(b);
        r.clear();
        r.bytes.to_vec()
    });
}

#[test]
fn fn_004ca210_record08_clear() {
    check_record(include_str!("fn_vectors/004ca210.vec"), "0x004ca210", 32, |b| {
        let mut r: Record08 = rec(b);
        r.clear();
        r.bytes.to_vec()
    });
}

#[test]
fn fn_004c9fa0_record18_clear() {
    check_record(include_str!("fn_vectors/004c9fa0.vec"), "0x004c9fa0", 32, |b| {
        let mut r: Record18 = rec(b);
        r.clear();
        r.bytes.to_vec()
    });
}

#[test]
fn fn_004c9fe0_record3c_clear() {
    check_record(include_str!("fn_vectors/004c9fe0.vec"), "0x004c9fe0", 32, |b| {
        let mut r: Record3C = rec(b);
        r.clear();
        r.bytes.to_vec()
    });
}

#[test]
fn fn_004ca010_record10_clear() {
    check_record(include_str!("fn_vectors/004ca010.vec"), "0x004ca010", 32, |b| {
        let mut r: Record10 = rec(b);
        r.clear();
        r.bytes.to_vec()
    });
}

#[test]
fn fn_004ca030_record60_clear() {
    check_record(include_str!("fn_vectors/004ca030.vec"), "0x004ca030", 32, |b| {
        let mut r: Record60 = rec(b);
        r.clear();
        r.bytes.to_vec()
    });
}

#[test]
fn fn_004ca0b0_record78_clear() {
    check_record(include_str!("fn_vectors/004ca0b0.vec"), "0x004ca0b0", 32, |b| {
        let mut r: Record78 = rec(b);
        r.clear();
        r.bytes.to_vec()
    });
}

/// The element constructors `0x700270..0x7002B0`: the row's outputs are `eax` (the record's address, the emulator's) and the record.
fn check_ctor(text: &str, function: &str, rows: usize, run: impl Fn(&[u8]) -> Vec<u8>) {
    let v = load(text, function);
    let ok = all_returned(&v);
    assert_eq!(ok.len(), rows, "{function}: rows");
    for c in ok {
        let got = run(&c.inputs[0]);
        assert_eq!(got, c.outputs[1], "case {}: the record's bytes", c.index);
    }
}

#[test]
fn fn_00700270_record1d8_construct() {
    check_ctor(include_str!("fn_vectors/00700270.vec"), "0x00700270", 8, |b| {
        let mut r: Record1D8 = rec(b);
        r.construct();
        r.bytes.to_vec()
    });
}

#[test]
fn fn_00700280_record28_construct() {
    check_ctor(include_str!("fn_vectors/00700280.vec"), "0x00700280", 14, |b| {
        let mut r: Record28 = rec(b);
        r.construct();
        r.bytes.to_vec()
    });
}

#[test]
fn fn_00700290_record08_construct() {
    check_ctor(include_str!("fn_vectors/00700290.vec"), "0x00700290", 14, |b| {
        let mut r: Record08 = rec(b);
        r.construct();
        r.bytes.to_vec()
    });
}

#[test]
fn fn_007002a0_record78_construct() {
    check_ctor(include_str!("fn_vectors/007002a0.vec"), "0x007002a0", 14, |b| {
        let mut r: Record78 = rec(b);
        r.construct();
        r.bytes.to_vec()
    });
}

#[test]
fn fn_007002b0_record18_construct() {
    check_ctor(include_str!("fn_vectors/007002b0.vec"), "0x007002b0", 14, |b| {
        let mut r: Record18 = rec(b);
        r.construct();
        r.bytes.to_vec()
    });
}

/// `0x700180`: the constructor over the static `0x14E87E0` poked with `0xA5` bytes; the row's outputs are `eax` and the 0x11768 bytes.
#[test]
fn fn_00700180_manager_construct() {
    let v = load(include_str!("fn_vectors/00700180.vec"), "0x00700180");
    let ok = all_returned(&v);
    assert_eq!(ok.len(), 1);
    for c in ok {
        assert_eq!(c.inputs[0].len(), MANAGER_SIZE);
        assert_eq!(word(&c.outputs[0], 0), 0x014E_87E0, "the constructor returns the static's address");
        let mut m = Manager::from_bytes(&c.inputs[0]).expect("the input is the manager's bytes");
        m.construct();
        assert_eq!(m.to_bytes(), c.outputs[1], "the manager's bytes");
        assert_ne!(m.to_bytes(), c.inputs[0], "the constructor writes");
    }
}

/// `0x700390`: init over a manager buffer with every vtable word set and the rest `0xA5`, three masks.
#[test]
fn fn_00700390_manager_init() {
    let v = load(include_str!("fn_vectors/00700390.vec"), "0x00700390");
    let ok = all_returned(&v);
    assert_eq!(ok.len(), 3);
    let mut slots = Vec::new();
    for c in ok {
        let mut m = Manager::from_bytes(&c.inputs[0]).expect("the input is the manager's bytes");
        let mut mask = word(&c.inputs[1], 0);
        m.init(&mut mask);
        assert_eq!(m.to_bytes(), c.outputs[0], "case {}: the manager's bytes", c.index);
        assert_eq!(mask, word(&c.outputs[1], 0), "case {}: the mask", c.index);
        slots.push(m.slot);
    }
    assert_eq!(slots, vec![!0u32, 0, !31u32], "bit 0 free, none free, bit 31 free");
}

/// `0x7004A0`: teardown over the same buffer; the stub `0x60CFC0` sees the slot word once.
#[test]
fn fn_007004a0_manager_teardown() {
    let v = load(include_str!("fn_vectors/007004a0.vec"), "0x007004a0");
    let ok = all_returned(&v);
    assert_eq!(ok.len(), 3);
    for c in ok {
        let mut m = Manager::from_bytes(&c.inputs[0]).expect("the input is the manager's bytes");
        let mut host = ReleaseHost::default();
        m.teardown(&mut host);
        assert_eq!(m.to_bytes(), c.outputs[0], "case {}: the manager's bytes", c.index);
        let exe = calls(&c.outputs[1], &[&[4]]);
        assert_eq!(exe.len(), 1, "case {}: one call to 0x60CFC0", c.index);
        let exe_slot = word(&exe[0].bytes[0], 0);
        assert_eq!(host.slots, vec![exe_slot], "case {}: the slot word handed to 0x60CFC0", c.index);
        assert_eq!(host.slots[0], word(&c.inputs[0], 0x11764), "case {}: it is the input's slot word", c.index);
    }
}
