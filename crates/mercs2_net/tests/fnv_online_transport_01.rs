//! The net transport's small methods (`0x842410..0x8434B0`: the endpoint of the constructor `0x842230`, its packet
//! buffers, listener array and packet ring) against the exe's own bytes: each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>[_variant].yaml` -> `.vec`), feeds the
//! same inputs to the port's own item and compares every captured output.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<name>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<name>.vec`.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};
    use mercs2_net::transport::{PacketBuffer, PacketRing, RingNode};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file and check it is for `function` and for the image above.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// The cases that returned; every case of the file must have.
    pub fn returned(v: &Vectors) -> Vec<&Case> {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!(ok.len(), v.cases.len(), "every row of the vectors file returned");
        assert!(!ok.is_empty());
        ok
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    pub fn half(b: &[u8], off: usize) -> u16 {
        u16::from_le_bytes([b[off], b[off + 1]])
    }

    pub fn put_word(b: &mut [u8], off: usize, v: u32) {
        b[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }

    pub fn put_half(b: &mut [u8], off: usize, v: u16) {
        b[off..off + 2].copy_from_slice(&v.to_le_bytes());
    }

    /// The packet buffer the exe object bytes `obj` (0x30 bytes, the buffer is the first 0x24) hold; `block` is the data
    /// the `+0x1C` pointer reaches (empty when the pointer is 0).
    pub fn packet_buffer(obj: &[u8], block: &[u8]) -> PacketBuffer {
        PacketBuffer {
            id0: word(obj, 0),
            id1: word(obj, 4),
            pos: half(obj, 8),
            cap: half(obj, 0xA),
            f0c: word(obj, 0xC),
            f10: word(obj, 0x10),
            f14: obj[0x14],
            f18: word(obj, 0x18),
            data: if word(obj, 0x1C) == 0 { Vec::new() } else { block.to_vec() },
            error: obj[0x20] != 0,
        }
    }

    /// `obj` with the fields of `b` written over it (the bytes the buffer does not hold stay as they were); `ptr` is the
    /// word at `+0x1C` before the call.
    pub fn packet_buffer_bytes(obj: &[u8], b: &PacketBuffer, ptr: u32) -> Vec<u8> {
        let mut o = obj.to_vec();
        put_word(&mut o, 0, b.id0);
        put_word(&mut o, 4, b.id1);
        put_half(&mut o, 8, b.pos);
        put_half(&mut o, 0xA, b.cap);
        put_word(&mut o, 0xC, b.f0c);
        put_word(&mut o, 0x10, b.f10);
        o[0x14] = b.f14;
        put_word(&mut o, 0x18, b.f18);
        put_word(&mut o, 0x1C, if b.data.is_empty() { 0 } else { ptr });
        o[0x20] = u8::from(b.error);
        o
    }

    const NODE: usize = 0x14;

    /// The ring the exe bytes `ring` (0x34), `nodes` (the node array) and `slab` (the data blocks) hold; node addresses
    /// become indexes from the address the ring's `+8` holds.
    pub fn ring(ring: &[u8], nodes: &[u8], slab: &[u8]) -> PacketRing {
        let base = word(ring, 8);
        let size = word(ring, 0x14) as usize;
        let count = word(ring, 0x18) as usize;
        assert!(count <= 4 && size <= 8, "ring of {count} nodes of {size} bytes");
        let idx = |p: u32| -> Option<usize> {
            if p == 0 {
                return None;
            }
            let d = p.wrapping_sub(base) as usize;
            assert_eq!(d % NODE, 0, "a node address");
            Some(d / NODE)
        };
        let list = (0..count)
            .map(|i| {
                let n = &nodes[i * NODE..(i + 1) * NODE];
                RingNode {
                    id: word(n, 0),
                    data: slab[i * size..(i + 1) * size].to_vec(),
                    len: word(n, 8),
                    next: idx(word(n, 0xC)),
                    free: n[0x10] != 0,
                }
            })
            .collect();
        PacketRing { head: idx(word(ring, 0)), tail: idx(word(ring, 4)), nodes: list, filled: word(ring, 0x10) as i32 }
    }

    /// The exe bytes `(ring, nodes, slab)` after the port's `r`, written over the inputs.
    pub fn ring_bytes(r: &PacketRing, ring: &[u8], nodes: &[u8], slab: &[u8]) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        let base = word(ring, 8);
        let size = word(ring, 0x14) as usize;
        let addr = |i: Option<usize>| i.map_or(0, |i| base + (i * NODE) as u32);
        let (mut rb, mut nb, mut sb) = (ring.to_vec(), nodes.to_vec(), slab.to_vec());
        put_word(&mut rb, 0, addr(r.head));
        put_word(&mut rb, 4, addr(r.tail));
        put_word(&mut rb, 0x10, r.filled as u32);
        for (i, n) in r.nodes.iter().enumerate() {
            put_word(&mut nb, i * NODE, n.id);
            put_word(&mut nb, i * NODE + 8, n.len);
            put_word(&mut nb, i * NODE + 0xC, addr(n.next));
            nb[i * NODE + 0x10] = u8::from(n.free);
            sb[i * size..(i + 1) * size].copy_from_slice(&n.data);
        }
        (rb, nb, sb)
    }

    /// The calls a recording stub saw, one word per call: the layout `mercs2_probe`'s `fn_vectors` module doc gives for
    /// the `calls` output (`u32 count`, per call `u32 stub index, u32 return address`, then the argument words).
    /// `words[stub]` is the number of argument words stub `stub` records; each call comes back as `(stub, words)`.
    pub fn calls(out: &[u8], words: &[usize]) -> Vec<(u32, Vec<u32>)> {
        let n = word(out, 0) as usize;
        let mut at = 4;
        let mut v = Vec::new();
        for _ in 0..n {
            let stub = word(out, at);
            at += 8;
            let mut w = Vec::new();
            for _ in 0..words[stub as usize] {
                w.push(word(out, at));
                at += 4;
            }
            v.push((stub, w));
        }
        assert_eq!(at, out.len(), "the calls output is decoded to its end");
        v
    }
}

use mercs2_net::transport::{ListenerSet, Slot, Transport};
use support::*;

/// The transport the exe bytes `t` hold: the count at `+0x7410`, each slot's `+0x70` and `+0x71` bytes.
fn transport(t: &[u8]) -> Transport {
    let count = word(t, 0x7410) as usize;
    assert!(count <= 0x100, "slot count {count} within the exe's 256 slots");
    let slots = (0..count)
        .map(|i| Slot { taken: t[0x80 + i * 0x74], open: t[0x81 + i * 0x74], state: 0, substate: 0 })
        .collect();
    Transport { slots }
}

/// One `0x842430` vectors file; `ready` and `busy` are what the two stubs answer (every call).
fn slot_status_cases(text: &str, name: &str, ready: bool, busy: bool) -> Vec<u32> {
    let v = load(text, name);
    let mut seen = Vec::new();
    for c in returned(&v) {
        let t = &c.inputs[1];
        // The vectors hold a 0x400-byte transport: the slots the function can reach are the first four.
        let slots = (0..4)
            .map(|i| Slot { taken: 0, open: 0, state: word(t, 0x6C + i * 0x74), substate: word(t, 0x70 + i * 0x74) })
            .collect();
        let index = c.input_u32(2);
        let (mut ready_calls, mut busy_calls) = (Vec::new(), Vec::new());
        let r = Transport { slots }.slot_status(
            index,
            || {
                ready_calls.push(());
                ready
            },
            |i| {
                busy_calls.push(i);
                busy
            },
        );
        assert_eq!(r, c.output_u32(0), "case {} status", c.index);
        let calls = calls(&c.outputs[1], &[1, 2]);
        let want: Vec<(u32, Option<u32>)> = ready_calls
            .iter()
            .map(|_| (0, None))
            .chain(busy_calls.iter().map(|i| (1, Some(*i))))
            .collect();
        assert_eq!(calls.len(), want.len(), "case {} number of calls", c.index);
        for (call, w) in calls.iter().zip(&want) {
            assert_eq!(call.0, w.0, "case {} which call", c.index);
            if let Some(i) = w.1 {
                assert_eq!(call.1[1], i, "case {} index passed", c.index);
            }
        }
        seen.push(r);
    }
    seen
}

#[test]
fn fn_00842430_slot_status_reads_the_slot() {
    let seen = slot_status_cases(include_str!("fn_vectors/00842430_slots.vec"), "0x00842430", true, false);
    for want in [0, 1, 3, 4] {
        assert!(seen.contains(&want), "status {want} reached: {seen:?}");
    }
}

#[test]
fn fn_00842430_slot_status_not_ready() {
    let seen = slot_status_cases(include_str!("fn_vectors/00842430_ready_false.vec"), "0x00842430", false, true);
    assert!(seen.iter().all(|r| *r == 0));
}

#[test]
fn fn_00842430_slot_status_busy() {
    let seen = slot_status_cases(include_str!("fn_vectors/00842430_busy.vec"), "0x00842430", true, true);
    assert!(seen.iter().all(|r| *r == 2));
}

#[test]
fn fn_00842cc0_packet_buffer_reset() {
    let v = load(include_str!("fn_vectors/00842cc0.vec"), "0x00842cc0");
    for c in returned(&v) {
        let obj = &c.inputs[0];
        let mut b = packet_buffer(obj, &[0]);
        b.reset();
        assert_eq!(packet_buffer_bytes(obj, &b, 0), c.outputs[1], "case {}", c.index);
    }
}

#[test]
fn fn_00842d00_packet_buffer_clear_window() {
    let v = load(include_str!("fn_vectors/00842d00.vec"), "0x00842d00");
    for c in returned(&v) {
        let obj = &c.inputs[0];
        let mut b = packet_buffer(obj, &[0]);
        b.clear_window();
        assert_eq!(packet_buffer_bytes(obj, &b, 0), c.outputs[1], "case {}", c.index);
    }
}

#[test]
fn fn_00842d20_packet_buffer_write_u32() {
    let v = load(include_str!("fn_vectors/00842d20.vec"), "0x00842d20");
    let (mut fits, mut full) = (0, 0);
    for c in returned(&v) {
        let obj = &c.inputs[1];
        let mut b = packet_buffer(obj, &c.inputs[2]);
        let ok = b.write_u32(c.input_u32(0));
        // The exe answers in `al` (`xor al,al` / `mov al,1`): the rest of `eax` is the buffer's address.
        assert_eq!(u32::from(ok), c.output_u32(0) & 0xFF, "case {} result", c.index);
        assert_eq!(packet_buffer_bytes(obj, &b, word(obj, 0x1C)), c.outputs[1], "case {} buffer", c.index);
        assert_eq!(b.data, c.outputs[2], "case {} block", c.index);
        if ok {
            fits += 1;
        } else {
            full += 1;
        }
    }
    assert!(fits > 0 && full > 0, "both branches reached: {fits} fits, {full} full");
}

#[test]
fn fn_00842d90_packet_buffer_read_u32() {
    let v = load(include_str!("fn_vectors/00842d90.vec"), "0x00842d90");
    let (mut fits, mut full) = (0, 0);
    for c in returned(&v) {
        let obj = &c.inputs[0];
        let mut b = packet_buffer(obj, &c.inputs[2]);
        let got = b.read_u32();
        // The exe answers in `al`: the rest of `eax` is what the register held on entry.
        assert_eq!(u32::from(got.is_some()), c.output_u32(0) & 0xFF, "case {} result", c.index);
        assert_eq!(packet_buffer_bytes(obj, &b, word(obj, 0x1C)), c.outputs[1], "case {} buffer", c.index);
        // `out` buffers start as 0xCD bytes; the exe writes the word only when it read one.
        let word_out = got.map_or([0xCD; 4], u32::to_le_bytes);
        assert_eq!(word_out.to_vec(), c.outputs[2], "case {} word", c.index);
        if got.is_some() {
            fits += 1;
        } else {
            full += 1;
        }
    }
    assert!(fits > 0 && full > 0, "both branches reached: {fits} fits, {full} full");
}

#[test]
fn fn_00842de0_packet_buffer_read_u32_clamped() {
    let v = load(include_str!("fn_vectors/00842de0.vec"), "0x00842de0");
    let (mut whole, mut short) = (0, 0);
    for c in returned(&v) {
        let obj = &c.inputs[0];
        let mut b = packet_buffer(obj, &c.inputs[2]);
        let (w, moved) = b.read_u32_clamped();
        assert_eq!(moved, c.output_u32(0), "case {} moved", c.index);
        assert_eq!(packet_buffer_bytes(obj, &b, word(obj, 0x1C)), c.outputs[1], "case {} buffer", c.index);
        assert_eq!(w.to_le_bytes().to_vec(), c.outputs[2], "case {} word", c.index);
        if moved == 4 {
            whole += 1;
        } else {
            short += 1;
        }
    }
    assert!(whole > 0 && short > 0, "both branches reached: {whole} whole, {short} short");
}

#[test]
fn fn_008429c0_first_claimable_slot() {
    let v = load(include_str!("fn_vectors/008429c0.vec"), "0x008429c0");
    let (mut found, mut none) = (0, 0);
    for c in returned(&v) {
        let r = transport(&c.inputs[0]).first_claimable_slot();
        assert_eq!(r, c.output_u32(0), "case {}", c.index);
        if r == 0xFFFF_FFFF {
            none += 1;
        } else {
            found += 1;
        }
    }
    assert!(found > 0 && none > 0, "both branches reached: {found} found, {none} none");
}

#[test]
fn fn_00842c80_open_slot_count() {
    let v = load(include_str!("fn_vectors/00842c80.vec"), "0x00842c80");
    let mut counts = std::collections::BTreeSet::new();
    for c in returned(&v) {
        let r = transport(&c.inputs[0]).open_slot_count();
        assert_eq!(r, c.output_u32(0), "case {}", c.index);
        counts.insert(r);
    }
    assert!(counts.len() > 3, "different counts reached: {counts:?}");
}

#[test]
fn fn_00842410_slot_open_flag() {
    let v = load(include_str!("fn_vectors/00842410.vec"), "0x00842410");
    let mut seen = std::collections::BTreeSet::new();
    for c in returned(&v) {
        // The vectors hold a 0x400-byte transport: the slots the function can reach are the first eight.
        let t = &c.inputs[0];
        let slots = (0..8).map(|i| Slot { taken: 0, open: t[0x81 + i * 0x74], state: 0, substate: 0 }).collect();
        let r = Transport { slots }.slot_open_flag(c.input_u32(1));
        // The exe answers in `al`; the rest of `eax` is `index * 0x74`.
        assert_eq!(u32::from(r), c.output_u32(0) & 0xFF, "case {}", c.index);
        seen.insert(r);
    }
    assert!(seen.len() > 8, "many different bytes answered: {}", seen.len());
}

#[test]
fn fn_008430c0_listener_remove() {
    let v = load(include_str!("fn_vectors/008430c0.vec"), "0x008430c0");
    let (mut found, mut missing, mut single, mut cleared, mut kept) = (0, 0, 0, 0, 0);
    for c in returned(&v) {
        let arr = &c.inputs[1];
        let mut s = ListenerSet {
            count: word(&c.inputs[2], 0) as i32,
            cursor: word(&c.inputs[3], 0) as i32,
            before: word(arr, 0),
            items: (0..8).map(|i| word(arr, 4 + i * 4)).collect(),
        };
        let handle = c.input_u32(0);
        let had = s.items.iter().take(s.count.max(0) as usize).any(|h| *h == handle);
        let old_cursor = s.cursor;
        let old_count = s.count;
        s.remove(handle);
        let mut a = vec![0u8; 36];
        put_word(&mut a, 0, s.before);
        for (i, h) in s.items.iter().enumerate() {
            put_word(&mut a, 4 + i * 4, *h);
        }
        assert_eq!(a, c.outputs[0], "case {} array", c.index);
        assert_eq!((s.count as u32).to_le_bytes().to_vec(), c.outputs[1], "case {} count", c.index);
        assert_eq!((s.cursor as u32).to_le_bytes().to_vec(), c.outputs[2], "case {} cursor", c.index);
        if had {
            found += 1;
        } else if old_count > 1 {
            missing += 1;
        }
        if old_count == 1 {
            single += 1;
        }
        if old_cursor >= s.count && old_cursor != 0 {
            cleared += 1;
        } else if old_cursor < s.count {
            kept += 1;
        }
    }
    assert!(found > 0 && missing > 0 && single > 0 && cleared > 0 && kept > 0, "{found} {missing} {single} {cleared} {kept}");
}

/// One `0x843120` vectors file: the stub answers `answers` one per call.
fn poll_next_case(text: &str, name: &str, answers: &[bool]) -> (usize, usize) {
    let v = load(text, name);
    let (mut yes, mut no) = (0, 0);
    for c in returned(&v) {
        let arr = &c.inputs[5];
        let mut s = ListenerSet {
            count: word(&c.inputs[6], 0) as i32,
            cursor: word(&c.inputs[7], 0) as i32,
            before: 0,
            items: (0..4).map(|i| word(arr, i * 4)).collect(),
        };
        let mut seen = Vec::new();
        let mut asked = 0;
        let r = s.poll_next(|h| {
            seen.push(h);
            let a = answers.get(asked).copied().unwrap_or(false);
            asked += 1;
            a
        });
        assert_eq!(u32::from(r), c.output_u32(0) & 0xFF, "case {} result", c.index);
        assert_eq!((s.cursor as u32).to_le_bytes().to_vec(), c.outputs[1], "case {} cursor", c.index);
        let calls = calls(&c.outputs[3], &[1]);
        assert_eq!(calls.len(), seen.len(), "case {} number of polls", c.index);
        for (k, call) in calls.iter().enumerate() {
            assert_eq!(call.1[0], seen[k], "case {} poll {k}", c.index);
        }
        if r {
            yes += 1;
        } else {
            no += 1;
        }
    }
    (yes, no)
}

#[test]
fn fn_00843120_listener_poll_next_third_answers() {
    let (yes, no) = poll_next_case(include_str!("fn_vectors/00843120_third.vec"), "0x00843120", &[false, false, true]);
    assert!(yes > 0 && no > 0, "both branches reached: {yes} yes, {no} no");
}

#[test]
fn fn_00843120_listener_poll_next_first_answers() {
    let (yes, no) = poll_next_case(include_str!("fn_vectors/00843120_first.vec"), "0x00843120", &[true]);
    assert!(yes > 0 && no == 0, "{yes} yes, {no} no");
}

#[test]
fn fn_00843340_ring_reset() {
    let v = load(include_str!("fn_vectors/00843340.vec"), "0x00843340");
    for c in returned(&v) {
        let (ring_in, nodes_in, slab_in) = (&c.inputs[0], &c.inputs[1], &c.inputs[2]);
        let mut r = ring(ring_in, nodes_in, slab_in);
        r.reset();
        let (rb, nb, sb) = ring_bytes(&r, ring_in, nodes_in, slab_in);
        assert_eq!(rb, c.outputs[0], "case {} ring", c.index);
        assert_eq!(nb, c.outputs[1], "case {} nodes", c.index);
        assert_eq!(sb, c.outputs[2], "case {} slab", c.index);
    }
}

#[test]
fn fn_00843440_ring_pop() {
    let v = load(include_str!("fn_vectors/00843440.vec"), "0x00843440");
    let (mut popped, mut empty) = (0, 0);
    for c in returned(&v) {
        let (ring_in, nodes_in, slab_in) = (&c.inputs[0], &c.inputs[1], &c.inputs[2]);
        let mut r = ring(ring_in, nodes_in, slab_in);
        let got = r.pop();
        let base = word(ring_in, 8);
        assert_eq!(got.map_or(0, |i| base + (i * 0x14) as u32), c.output_u32(0), "case {} node", c.index);
        let (rb, nb, _) = ring_bytes(&r, ring_in, nodes_in, slab_in);
        assert_eq!(rb, c.outputs[1], "case {} ring", c.index);
        assert_eq!(nb, c.outputs[2], "case {} nodes", c.index);
        if got.is_some() {
            popped += 1;
        } else {
            empty += 1;
        }
    }
    assert!(popped > 0 && empty > 0, "both branches reached: {popped} popped, {empty} empty");
}

#[test]
fn fn_008434b0_ring_store() {
    let v = load(include_str!("fn_vectors/008434b0.vec"), "0x008434b0");
    let mut used = std::collections::BTreeSet::new();
    for c in returned(&v) {
        let (ring_in, nodes_in, slab_in) = (&c.inputs[0], &c.inputs[4], &c.inputs[5]);
        let len = c.input_u32(3) as usize;
        let mut r = ring(ring_in, nodes_in, slab_in);
        let got = r.store(c.input_u32(1), &c.inputs[2][..len]);
        assert_eq!(got.map_or(u32::MAX, |i| i as u32), c.output_u32(0), "case {} index", c.index);
        let (rb, nb, sb) = ring_bytes(&r, ring_in, nodes_in, slab_in);
        assert_eq!(rb, c.outputs[1], "case {} ring", c.index);
        assert_eq!(nb, c.outputs[2], "case {} nodes", c.index);
        assert_eq!(sb, c.outputs[3], "case {} slab", c.index);
        used.insert(got);
    }
    assert_eq!(used.len(), 3, "nodes 0, 1 and 2 each used: {used:?}");
}

#[test]
fn fn_00843440_nullhead_ring_pop() {
    let v = load(include_str!("fn_vectors/00843440_nullhead.vec"), "0x00843440");
    for c in returned(&v) {
        let (ring_in, nodes_in, slab_in) = (&c.inputs[0], &c.inputs[1], &c.inputs[2]);
        assert_eq!(word(ring_in, 0), 0, "case {}: the head is null", c.index);
        let mut r = ring(ring_in, nodes_in, slab_in);
        assert_eq!(r.pop(), None, "case {} node", c.index);
        assert_eq!(c.output_u32(0), 0, "case {} eax", c.index);
        let (rb, nb, _) = ring_bytes(&r, ring_in, nodes_in, slab_in);
        assert_eq!(rb, c.outputs[1], "case {} ring", c.index);
        assert_eq!(nb, c.outputs[2], "case {} nodes", c.index);
    }
}

/// With a null head `0x8434B0` takes node 0 without looking at any free byte.
#[test]
fn fn_008434b0_nullhead_ring_store() {
    let v = load(include_str!("fn_vectors/008434b0_nullhead.vec"), "0x008434b0");
    let mut taken_node_0 = 0;
    for c in returned(&v) {
        let (ring_in, nodes_in, slab_in) = (&c.inputs[0], &c.inputs[4], &c.inputs[5]);
        assert_eq!(word(ring_in, 0), 0, "case {}: the head is null", c.index);
        taken_node_0 += u32::from(nodes_in[0x10] == 0);
        let len = c.input_u32(3) as usize;
        assert!(len <= 8, "case {}: length {len}", c.index);
        let mut r = ring(ring_in, nodes_in, slab_in);
        let got = r.store(c.input_u32(1), &c.inputs[2][..len]);
        assert_eq!(got.map_or(u32::MAX, |i| i as u32), c.output_u32(0), "case {} index", c.index);
        let (rb, nb, sb) = ring_bytes(&r, ring_in, nodes_in, slab_in);
        assert_eq!(rb, c.outputs[1], "case {} ring", c.index);
        assert_eq!(nb, c.outputs[2], "case {} nodes", c.index);
        assert_eq!(sb, c.outputs[3], "case {} slab", c.index);
    }
    assert!(taken_node_0 > 0, "a case where node 0 is not free");
}
