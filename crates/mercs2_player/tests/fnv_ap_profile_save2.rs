//! The disguise object's list, reset and two-player mirror against the exe's own bytes: each test reads the vectors
//! file that `mercs2_probe fn-vectors` wrote for one function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`),
//! feeds the same inputs to the port's own item and compares what the exe wrote and which calls it made.

use mercs2_formats::fn_vectors::{End, RecordedCall, Vectors};
use mercs2_player::disguise::{
    init, list_add, list_remove, mirror, sync_check, sync_send, DisguiseHost, DisguiseMessage, SyncState,
};
use mercs2_player::object::{DisguiseEntry, PlayerDisguise};

/// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

/// Where the specs put the disguise object, so the callback's first argument is known.
const OBJECT: u32 = 0x0158_2000;

fn load(text: &str, function: &str) -> Vectors {
    let v = Vectors::parse(text).expect("vectors file parses");
    assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
    assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
    assert!(!v.cases.is_empty(), "the vectors file has cases");
    for c in &v.cases {
        assert_eq!(c.end, End::Returned, "case {}: the exe did not return", c.index);
    }
    v
}

fn word_at(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(b[off..off + 4].try_into().expect("a word is 4 bytes"))
}

fn put_word(b: &mut [u8], off: usize, v: u32) {
    b[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

fn float_at(b: &[u8], off: usize) -> f32 {
    f32::from_bits(word_at(b, off))
}

/// The disguise object's bytes as the port's state.
fn object_from(b: &[u8]) -> PlayerDisguise {
    let flags = b[0x90];
    let mut p = PlayerDisguise {
        base: u64::from(word_at(b, 0)),
        threshold: float_at(b, 4),
        ramp_up: float_at(b, 8),
        ramp_down: float_at(b, 0xC),
        hold: float_at(b, 0x10),
        level: float_at(b, 0x14),
        timer: float_at(b, 0x18),
        list_count: word_at(b, 0x7C) as i32,
        rate: float_at(b, 0x80),
        field_84: float_at(b, 0x84),
        has_disguised: b[0xA0] != 0,
        flag_bit0: flags & 1 != 0,
        flag_bit1: flags & 2 != 0,
        flag_bit2: flags & 4 != 0,
        flag_bit3: flags & 8 != 0,
        ..Default::default()
    };
    for (k, e) in p.list.iter_mut().enumerate() {
        let o = 0x1C + 12 * k;
        *e = DisguiseEntry { guid: word_at(b, o), score: float_at(b, o + 4), timer: float_at(b, o + 8) };
    }
    p
}

/// The port's state written over a copy of the input block: every field the port holds that these functions write.
fn object_into(input: &[u8], p: &PlayerDisguise) -> Vec<u8> {
    let mut b = input.to_vec();
    for (off, v) in [(0x10, p.hold), (0x14, p.level), (0x18, p.timer), (0x80, p.rate), (0x84, p.field_84)] {
        put_word(&mut b, off, v.to_bits());
    }
    for (k, e) in p.list.iter().enumerate() {
        let o = 0x1C + 12 * k;
        put_word(&mut b, o, e.guid);
        put_word(&mut b, o + 4, e.score.to_bits());
        put_word(&mut b, o + 8, e.timer.to_bits());
    }
    put_word(&mut b, 0x7C, p.list_count as u32);
    b[0x90] = (b[0x90] & 0xF0)
        | u8::from(p.flag_bit0)
        | u8::from(p.flag_bit1) << 1
        | u8::from(p.flag_bit2) << 2
        | u8::from(p.flag_bit3) << 3;
    b[0xA0] = u8::from(p.has_disguised);
    b
}

/// The host of the state the specs give: no player joined, no stored callback, no alert record. The list's callback
/// calls are recorded.
#[derive(Default)]
struct Host {
    notified: Vec<(u64, u32, bool)>,
}

impl DisguiseHost for Host {
    fn path_a(&self) -> bool {
        false
    }
    fn character_exists(&mut self, _: u64) -> Option<bool> {
        Some(false)
    }
    fn scale_row(&mut self, _: u64) -> Option<bool> {
        Some(false)
    }
    fn blocked(&mut self, _: u64) -> Option<bool> {
        Some(false)
    }
    fn clear_record(&mut self, _: u64) {}
    fn joined_players(&self) -> i32 {
        0
    }
    fn release_players(&mut self, _: u64) {}
    fn mark_players(&mut self) {}
    fn notify_list(&mut self, character: u64, guid: u32, added: bool) {
        self.notified.push((character, guid, added));
    }
    fn changed_callback(&mut self, _: u64, _: f64, _: bool, _: bool) {}
    fn callback_stored(&self) -> bool {
        false
    }
    fn gate(&self) -> bool {
        false
    }
    fn mirror_other_player(&mut self, _: f32) {}
}

/// The exe's `0x006AC840` calls hold the object's address, the guid and the added flag.
fn check_notified(calls: &[RecordedCall], port: &[(u64, u32, bool)], base: u64, index: u32) {
    let exe: Vec<(u32, u32, u32)> = calls.iter().map(|c| (c.args[0].word, c.args[1].word, c.args[2].word)).collect();
    let want: Vec<(u32, u32, u32)> = port.iter().map(|&(_, g, a)| (OBJECT, g, u32::from(a))).collect();
    assert_eq!(exe, want, "the callback calls, case {index}");
    assert!(port.iter().all(|n| n.0 == base), "the callback is told of this object, case {index}");
}

/// `0x006ABAB0`: the object's reset.
#[test]
fn fn_006abab0_init() {
    let v = load(include_str!("fn_vectors/006abab0.vec"), "0x006abab0");
    for c in &v.cases {
        let mut p = object_from(&c.inputs[0]);
        init(&mut p);
        assert_eq!(c.outputs[0], object_into(&c.inputs[0], &p), "case {}", c.index);
    }
}

/// `0x006AC250`: listing an entry.
#[test]
fn fn_006ac250_list_add() {
    let v = load(include_str!("fn_vectors/006ac250.vec"), "0x006ac250");
    let (mut told, mut silent, mut dropped) = (0, 0, 0);
    for c in &v.cases {
        let before = &c.inputs[3];
        assert!(word_at(before, 0x7C) <= 8, "case {}: a count the list holds", c.index);
        let mut p = object_from(before);
        let mut host = Host::default();
        list_add(&mut p, &mut host, word_at(&c.inputs[1], 0), float_at(&c.inputs[2], 0));
        assert_eq!(word_at(&c.outputs[0], 0) & 0xFF, 1, "case {}", c.index);
        assert_eq!(c.outputs[1], object_into(before, &p), "case {}", c.index);
        check_notified(&v.calls(c.index as usize, 2).expect("calls"), &host.notified, p.base, c.index);
        if !host.notified.is_empty() {
            told += 1;
        } else if c.outputs[1] == *before {
            dropped += 1;
        } else {
            silent += 1;
        }
    }
    assert!(told >= 3 && silent >= 2 && dropped >= 1, "told {told}, silent {silent}, dropped {dropped}");
}

/// `0x006AC310`: taking an entry out.
#[test]
fn fn_006ac310_list_remove() {
    let v = load(include_str!("fn_vectors/006ac310.vec"), "0x006ac310");
    let (mut taken, mut absent) = (0, 0);
    for c in &v.cases {
        let before = &c.inputs[2];
        assert!(word_at(before, 0x7C) <= 8, "case {}: a count the list holds", c.index);
        let mut p = object_from(before);
        let mut host = Host::default();
        list_remove(&mut p, &mut host, word_at(&c.inputs[1], 0));
        assert_eq!(c.outputs[0], object_into(before, &p), "case {}", c.index);
        check_notified(&v.calls(c.index as usize, 1).expect("calls"), &host.notified, p.base, c.index);
        if host.notified.is_empty() {
            absent += 1;
        } else {
            taken += 1;
        }
    }
    assert!(taken >= 4 && absent >= 2, "taken {taken}, absent {absent}");
}

/// The NaN an invalid operation gives on x86 (`0xFFC00000`) and on the arm64 the tests run on (`0x7FC00000`)
/// compare equal; nothing else is loosened.
fn same_float(exe: u32, port: f32) -> bool {
    exe == port.to_bits() || (exe == 0xFFC0_0000 && port.to_bits() == 0x7FC0_0000)
}

fn check_sent(exe: &[u8], sent: &SyncState, what: u32) {
    assert!(same_float(word_at(exe, 0), sent.level), "sent level, case {what}");
    assert!(same_float(word_at(exe, 4), sent.rate), "sent rate, case {what}");
    assert_eq!(exe[8], u8::from(sent.on), "sent flag, case {what}");
}

/// The 0x3C bytes `0x006B9F90` is handed: the number `0x26`, the level, the rate, the flag, zeros.
fn check_message(call: &RecordedCall, m: DisguiseMessage, what: u32) {
    let bytes = &call.args[0].bytes;
    assert_eq!(bytes.len(), 60, "case {what}");
    assert_eq!(word_at(bytes, 0), 0x26, "case {what}");
    assert!(same_float(word_at(bytes, 4), m.level), "message level, case {what}");
    assert!(same_float(word_at(bytes, 8), m.rate), "message rate, case {what}");
    assert_eq!(bytes[12], u8::from(m.on), "message flag, case {what}");
    assert!(bytes[13..].iter().all(|&b| b == 0), "case {what}");
}

fn sent_from(b: &[u8], off: usize) -> SyncState {
    SyncState { level: float_at(b, off), rate: float_at(b, off + 4), on: b[off + 8] != 0 }
}

/// `0x006ABDF0`: remembering a state and making its message.
#[test]
fn fn_006abdf0_sync_send() {
    let v = load(include_str!("fn_vectors/006abdf0.vec"), "0x006abdf0");
    for c in &v.cases {
        let mut sent = sent_from(&c.inputs[0], 0);
        let on = word_at(&c.inputs[1], 0) != 0;
        let message = sync_send(&mut sent, on, float_at(&c.inputs[2], 0), float_at(&c.inputs[3], 0));
        check_sent(&c.outputs[0], &sent, c.index);
        let calls = v.calls(c.index as usize, 1).expect("calls");
        assert_eq!(calls.len(), 1, "case {}", c.index);
        check_message(&calls[0], message, c.index);
    }
}

/// `0x006ABE60`: running the sent level on and sending again when apart.
#[test]
fn fn_006abe60_sync_check() {
    let v = load(include_str!("fn_vectors/006abe60.vec"), "0x006abe60");
    let (mut sends, mut kept) = (0, 0);
    for c in &v.cases {
        let mut sent = sent_from(&c.inputs[0], 0);
        let message = sync_check(
            &mut sent,
            float_at(&c.inputs[1], 0),
            word_at(&c.inputs[2], 0) != 0,
            float_at(&c.inputs[3], 0),
            float_at(&c.inputs[4], 0),
        );
        check_sent(&c.outputs[0], &sent, c.index);
        let calls = v.calls(c.index as usize, 1).expect("calls");
        assert_eq!(calls.len(), usize::from(message.is_some()), "case {}", c.index);
        match message {
            Some(m) => {
                sends += 1;
                check_message(&calls[0], m, c.index);
            }
            None => kept += 1,
        }
    }
    assert!(sends >= 5 && kept >= 2, "sends {sends}, kept {kept}");
}

/// `0x006ABF00`: the two-player mirror. The exe's lookups are stubbed or given the pool the spec builds; what they
/// answer is the port item's `first` and `driver`.
#[test]
fn fn_006abf00_mirror() {
    let (mut mirrored, mut own, mut sends, mut quiet_first) = (0, 0, 0, 0);
    for (text, other, record) in [
        (include_str!("fn_vectors/006abf00.vec"), 5u32, true),
        (include_str!("fn_vectors/006abf00_none.vec"), 0, true),
        (include_str!("fn_vectors/006abf00_norec.vec"), 5, false),
    ] {
        let v = load(text, "0x006abf00");
        for c in &v.cases {
            let dt = float_at(&c.inputs[1], 0);
            let before = &c.inputs[2];
            let base = word_at(before, 0);
            let first = word_at(&c.inputs[3], 0) == base;
            // The pool holds the object's character or is empty; its one owner is the vehicle.
            let seated = word_at(&c.inputs[4], 0) != 0 && word_at(&c.inputs[8], 0) != 0;
            let record_bytes = &c.inputs[9];
            let driver_object = PlayerDisguise {
                level: float_at(record_bytes, 0x3BC),
                rate: float_at(record_bytes, 0x428),
                flag_bit1: record_bytes[0x438] & 2 != 0,
                ..Default::default()
            };
            let driver = (seated && other != 0 && other != base && record).then_some(&driver_object);
            own += usize::from(seated && other == base);

            let mut p = object_from(before);
            let mut sent = sent_from(before, 0x94);
            let mut host = Host::default();
            let message = mirror(&mut p, &mut host, &mut sent, dt, first, driver);

            let exe = &c.outputs[0];
            let port = object_into(before, &p);
            assert_eq!(&exe[..0x94], &port[..0x94], "the object, case {}", c.index);
            assert_eq!(&exe[0xA0..], &port[0xA0..], "the object's last word, case {}", c.index);
            check_sent(&exe[0x94..], &sent, c.index);

            let mut want = vec!["first_id", "by_id"];
            if seated {
                want.push("other");
                if other != 0 && other != base {
                    want.push("by_character");
                }
            }
            if message.is_some() {
                want.push("send");
            }
            let calls = v.calls(c.index as usize, 1).expect("calls");
            assert_eq!(calls.iter().map(|k| k.stub.as_str()).collect::<Vec<_>>(), want, "case {}", c.index);
            if let Some(m) = message {
                sends += 1;
                check_message(calls.last().expect("the send"), m, c.index);
            }
            mirrored += usize::from(driver.is_some());
            quiet_first += usize::from(first);
        }
    }
    assert!(
        mirrored >= 3 && own >= 1 && sends >= 2 && quiet_first >= 1,
        "mirrored {mirrored}, own {own}, sends {sends}, player 0's {quiet_first}"
    );
}
