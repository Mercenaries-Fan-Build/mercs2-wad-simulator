//! The net transport's node queues, node pool, connection slots, send pump and packet ring against the exe's own bytes:
//! each test reads the vectors file that `mercs2_probe fn-vectors` wrote for the function's spec
//! (`tests/fn_vectors/<va>[_variant].yaml` -> `.vec`), feeds the same inputs to the port's own item and compares every
//! captured output.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<name>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<name>.vec`,
//! adding `--dump <the mattias-nilson-jacket-skin dump>` for a spec with `slots: auto` (that capture holds the native
//! bodies of both SecuROM slots these functions reach).
//!
//! Where a spec fills the stack below the entry pointer, the stale stack words the exe stores are the fill.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};
    use mercs2_net::transport::{
        Endpoint, NodePool, NodeQueue, PacketBuffer, PacketRing, RingNode, Slot, SlotLink, StaleWords, Transport,
    };

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";
    /// The address the harness gives the first buffer of a case: the endpoint in the endpoint specs.
    pub const BASE: u32 = 0x0E00_0100;
    /// The first block of the harness's bump allocator.
    pub const HEAP: u32 = 0x0C00_0000;
    /// The word the composite specs fill the stack with.
    pub const FILL: u32 = 0xA5A5_A5A5;
    pub const WORDS: StaleWords = StaleWords { slot: FILL, node: FILL };
    /// Nodes in the specs' pools.
    pub const NODES: usize = 4;
    pub const NODE: usize = 0x24;
    /// Slots the tests model; no spec sets a slot count above it.
    pub const LINKS: usize = 4;
    pub const OBJECT: usize = 0x745C;

    /// Parse a vectors file, check it is for `function` and the image above and that every case returned.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(!v.cases.is_empty());
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            // A marked row is evidence only under the signalling-NaN rule: `0x842580`'s clock (object `+0x743C`).
            let snan_clock = function == "0x00842580" && signalling(word(&c.inputs[0], 0x743C));
            assert!(v.is_evidence(c.index) || snan_clock, "case {} is marked", c.index);
        }
        v
    }

    pub fn signalling(w: u32) -> bool {
        f32::from_bits(w).is_nan() && w & 0x0040_0000 == 0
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

    pub fn float(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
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
            put_word(b, off + 4 * k, v);
        }
        b[off + 0x18] = q.flag;
    }

    /// The queue's 0x1C bytes after the port's `q`, over `input`.
    pub fn queue_bytes(input: &[u8], q: &NodeQueue) -> Vec<u8> {
        let mut o = input.to_vec();
        put_queue(&mut o, 0, q);
        o
    }

    /// The pool the node array `nodes` and the free queue `free` hold. With `blocks`, a node's data is the 8 bytes its
    /// `+0x1C` reaches (node 0 points at the start of `blocks`).
    pub fn pool(nodes: &[u8], free: Option<&[u8]>, blocks: Option<&[u8]>) -> NodePool {
        assert_eq!(nodes.len(), NODES * NODE, "a four-node array");
        let first = word(nodes, 0x1C);
        let list = (0..NODES)
            .map(|i| {
                let n = &nodes[i * NODE..(i + 1) * NODE];
                let data = blocks.map_or_else(Vec::new, |b| {
                    let at = word(n, 0x1C).wrapping_sub(first) as usize;
                    b.get(at..at + 8).map_or_else(Vec::new, <[u8]>::to_vec)
                });
                PacketBuffer {
                    id0: word(n, 0),
                    id1: word(n, 4),
                    pos: half(n, 8),
                    cap: half(n, 0xA),
                    f0c: word(n, 0xC),
                    f10: word(n, 0x10),
                    f14: n[0x14],
                    f18: word(n, 0x18),
                    data,
                    error: n[0x20] != 0,
                }
            })
            .collect();
        NodePool { nodes: list, free: free.map_or_else(NodeQueue::default, |f| queue(f, 0)), size: 8 }
    }

    /// `input` with the port's node fields written over it. The data pointer is not the port's, and `+0x15..+0x17` get
    /// stale stack bytes in the exe, so those three are zeroed here and in [`without_stale`].
    pub fn node_bytes(input: &[u8], p: &NodePool) -> Vec<u8> {
        let mut o = input.to_vec();
        for (i, n) in p.nodes.iter().enumerate() {
            let at = i * NODE;
            put_word(&mut o, at, n.id0);
            put_word(&mut o, at + 4, n.id1);
            o[at + 8..at + 0xA].copy_from_slice(&n.pos.to_le_bytes());
            o[at + 0xA..at + 0xC].copy_from_slice(&n.cap.to_le_bytes());
            put_word(&mut o, at + 0xC, n.f0c);
            put_word(&mut o, at + 0x10, n.f10);
            o[at + 0x14] = n.f14;
            put_word(&mut o, at + 0x18, n.f18);
            // The spec's fill leaves other non-zero bytes here than the flag the port writes.
            if (o[at + 0x20] != 0) != n.error {
                o[at + 0x20] = u8::from(n.error);
            }
        }
        without_stale(&o)
    }

    pub fn without_stale(nodes: &[u8]) -> Vec<u8> {
        let mut o = nodes.to_vec();
        for n in o.chunks_mut(NODE) {
            n[0x15..0x18].fill(0);
        }
        o
    }

    /// A slot's 0x74 bytes as the port's two halves.
    pub fn slot(s: &[u8]) -> (Slot, SlotLink) {
        let flags = Slot { taken: s[0x70], open: s[0x71], state: word(s, 0x5C), substate: word(s, 0x60) };
        let link = SlotLink {
            address: [word(s, 0), word(s, 4)],
            f08: word(s, 8),
            taken_count: word(s, 0xC),
            closed_busy: float(s, 0x10),
            open_time: float(s, 0x14),
            closed_idle: float(s, 0x18),
            open_time2: float(s, 0x1C),
            silence: float(s, 0x20),
            pending: queue(s, 0x24),
            held: queue(s, 0x40),
            f64: word(s, 0x64),
            route: word(s, 0x68),
            f6c: word(s, 0x6C),
        };
        (flags, link)
    }

    /// Write the port's slot over the 0x74 bytes `s`. A slot past the port's table has no flags to write.
    pub fn put_slot(s: &mut [u8], flags: Option<&Slot>, l: &SlotLink) {
        put_word(s, 0, l.address[0]);
        put_word(s, 4, l.address[1]);
        put_word(s, 8, l.f08);
        put_word(s, 0xC, l.taken_count);
        let clocks = [l.closed_busy, l.open_time, l.closed_idle, l.open_time2, l.silence];
        for (k, v) in clocks.into_iter().enumerate() {
            put_word(s, 0x10 + 4 * k, v.to_bits());
        }
        put_queue(s, 0x24, &l.pending);
        put_queue(s, 0x40, &l.held);
        put_word(s, 0x64, l.f64);
        put_word(s, 0x68, l.route);
        put_word(s, 0x6C, l.f6c);
        if let Some(f) = flags {
            s[0x70] = f.taken;
            s[0x71] = f.open;
            put_word(s, 0x5C, f.state);
            put_word(s, 0x60, f.substate);
        }
    }

    /// The endpoint the object bytes hold (a shorter buffer reads as zeros past its end).
    pub fn endpoint(bytes: &[u8]) -> Endpoint {
        let mut o = bytes.to_vec();
        o.resize(OBJECT, 0);
        let count = word(&o, 0x7410) as usize;
        assert!(count <= LINKS, "slot count {count} within the modelled slots");
        let (slots, links): (Vec<Slot>, Vec<SlotLink>) =
            (0..LINKS).map(|i| slot(&o[0x10 + 0x74 * i..0x84 + 0x74 * i])).unzip();
        Endpoint {
            table: Transport { slots: slots[..count].to_vec() },
            links,
            context: word(&o, 8),
            role: word(&o, 0xC),
            peer: word(&o, 0x7424),
            lobby: word(&o, 0x7428),
            silence_limit: float(&o, 0x742C),
            now: float(&o, 0x743C),
            queue: queue(&o, 0x7440),
        }
    }

    /// The object bytes after the port's `e`, over `input`.
    pub fn endpoint_bytes(input: &[u8], e: &Endpoint) -> Vec<u8> {
        let mut o = input.to_vec();
        o.resize(OBJECT, 0);
        for (i, l) in e.links.iter().enumerate() {
            put_slot(&mut o[0x10 + 0x74 * i..0x84 + 0x74 * i], e.table.slots.get(i), l);
        }
        put_word(&mut o, 8, e.context);
        put_word(&mut o, 0xC, e.role);
        put_word(&mut o, 0x7424, e.peer);
        put_word(&mut o, 0x7428, e.lobby);
        put_word(&mut o, 0x743C, e.now.to_bits());
        put_queue(&mut o, 0x7440, &e.queue);
        o
    }

    /// The `len` bytes at object offset `at` of the port's `e`.
    pub fn window(input: &[u8], e: &Endpoint, at: usize, len: usize) -> Vec<u8> {
        endpoint_bytes(input, e)[at..at + len].to_vec()
    }

    /// One recorded call: the stub, its argument words and the bytes recorded behind its pointers.
    #[derive(Debug, PartialEq, Eq)]
    pub struct Call {
        pub stub: u32,
        pub words: Vec<u32>,
        pub bytes: Vec<u8>,
    }

    /// Decode a `calls` output. `layout[stub]` gives, per argument, how many bytes are recorded behind it.
    pub fn calls(out: &[u8], layout: &[&[usize]]) -> Vec<Call> {
        let n = word(out, 0);
        assert!(n <= 16, "a small number of calls");
        let mut at = 4;
        let mut v = Vec::new();
        for _ in 0..n {
            let stub = word(out, at);
            at += 8;
            let (mut words, mut bytes) = (Vec::new(), Vec::new());
            for &extra in layout[stub as usize] {
                words.push(word(out, at));
                at += 4;
                bytes.extend_from_slice(&out[at..at + extra]);
                at += extra;
            }
            v.push(Call { stub, words, bytes });
        }
        assert_eq!(at, out.len(), "the calls output is decoded to its end");
        v
    }

    /// The ring the exe bytes `ring` (0x34), `nodes` (the node array) and `slab` (the data blocks) hold; node addresses
    /// become indexes from the address the ring's `+8` holds. The specs' rings have at most 4 nodes of 8 bytes.
    pub fn ring(ring: &[u8], nodes: &[u8], slab: &[u8]) -> PacketRing {
        let base = word(ring, 8);
        let size = word(ring, 0x14) as usize;
        let count = word(ring, 0x18) as usize;
        assert!(count <= 4 && size <= 8, "ring of {count} nodes of {size} bytes");
        let idx = |p: u32| (p != 0).then(|| (p.wrapping_sub(base) / 0x14) as usize);
        let list = (0..count)
            .map(|i| {
                let n = &nodes[i * 0x14..(i + 1) * 0x14];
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
        let addr = |i: Option<usize>| i.map_or(0, |i| base + (i * 0x14) as u32);
        let (mut rb, mut nb, mut sb) = (ring.to_vec(), nodes.to_vec(), slab.to_vec());
        put_word(&mut rb, 0, addr(r.head));
        put_word(&mut rb, 4, addr(r.tail));
        put_word(&mut rb, 0x10, r.filled as u32);
        for (i, n) in r.nodes.iter().enumerate() {
            put_word(&mut nb, i * 0x14, n.id);
            put_word(&mut nb, i * 0x14 + 8, n.len);
            put_word(&mut nb, i * 0x14 + 0xC, addr(n.next));
            nb[i * 0x14 + 0x10] = u8::from(n.free);
            sb[i * size..(i + 1) * size].copy_from_slice(&n.data);
        }
        (rb, nb, sb)
    }

    /// The index of the node at address `p` in the array at `base`.
    pub fn index_of(p: u32, base: u32) -> usize {
        (p.wrapping_sub(base) as usize) / NODE
    }

    pub fn input_word(c: &Case, i: usize) -> u32 {
        word(&c.inputs[i], 0)
    }

    /// A slot reset below the function under test leaves a stale word at `+4` that depends on what ran before at that
    /// stack depth (a return address, a pool address), not on the spec's fill: compare the low 17 bits only, which
    /// `0x843200` zeroes. `slots` starts at slot 0.
    pub fn forget_stale_address(slots: &mut [u8], index: usize) {
        let at = 0x74 * index + 4;
        let low = word(slots, at) & !mercs2_net::transport::STALE_WORD_MASK;
        put_word(slots, at, low);
    }
}

use mercs2_net::transport::{ListenerSet, NodePool, PacketRing, SlotLink, StaleWords, STALE_WORD_MASK};
use std::cell::RefCell;
use support::*;

#[test]
fn fn_00840690_queue_clear() {
    let v = load(include_str!("fn_vectors/00840690.vec"), "0x00840690");
    for c in &v.cases {
        let mut p = pool(&c.inputs[1], Some(&c.inputs[3]), None);
        let mut q = queue(&c.inputs[0], 0);
        q.clear(&mut p, input_word(c, 7));
        assert_eq!(queue_bytes(&c.inputs[0], &q), c.outputs[0], "case {} queue", c.index);
        assert_eq!(node_bytes(&c.inputs[1], &p), without_stale(&c.outputs[1]), "case {} nodes", c.index);
        assert_eq!(queue_bytes(&c.inputs[3], &p.free), c.outputs[2], "case {} free", c.index);
    }
}

#[test]
fn fn_00840840_queue_push_back() {
    let v = load(include_str!("fn_vectors/00840840.vec"), "0x00840840");
    for c in &v.cases {
        let mut p = pool(&c.inputs[2], None, None);
        let mut q = queue(&c.inputs[0], 0);
        q.push_back(&mut p.nodes, index_of(c.input_u32(1), input_word(c, 4)));
        assert_eq!(queue_bytes(&c.inputs[0], &q), c.outputs[0], "case {} queue", c.index);
        assert_eq!(node_bytes(&c.inputs[2], &p), without_stale(&c.outputs[1]), "case {} nodes", c.index);
    }
}

#[test]
fn fn_008407c0_queue_push_front() {
    let v = load(include_str!("fn_vectors/008407c0.vec"), "0x008407c0");
    for c in &v.cases {
        let mut p = pool(&c.inputs[1], Some(&c.inputs[3]), None);
        let node = index_of(c.input_u32(0), input_word(c, 4));
        p.free.push_front(&mut p.nodes, node);
        assert_eq!(queue_bytes(&c.inputs[3], &p.free), c.outputs[0], "case {} queue", c.index);
        assert_eq!(node_bytes(&c.inputs[1], &p), without_stale(&c.outputs[1]), "case {} nodes", c.index);
    }
}

/// `0x8408B0` and `0x840910`: the node taken (as its address), the queue and the nodes.
fn pop_cases(text: &str, name: &str, back: bool) {
    let v = load(text, name);
    let (mut some, mut none) = (0, 0);
    for c in &v.cases {
        let mut p = pool(&c.inputs[1], None, None);
        let mut q = queue(&c.inputs[0], 0);
        let got = if back { q.pop_back(&mut p.nodes) } else { q.pop_front(&mut p.nodes) };
        let base = input_word(c, 3);
        assert_eq!(got.map_or(0, |i| base + (i * NODE) as u32), c.output_u32(0), "case {} node", c.index);
        assert_eq!(queue_bytes(&c.inputs[0], &q), c.outputs[1], "case {} queue", c.index);
        assert_eq!(node_bytes(&c.inputs[1], &p), without_stale(&c.outputs[2]), "case {} nodes", c.index);
        if got.is_some() {
            some += 1;
        } else {
            none += 1;
        }
    }
    assert!(some > 0 && none > 0, "both branches reached: {some} taken, {none} none");
}

#[test]
fn fn_008408b0_queue_pop_front() {
    pop_cases(include_str!("fn_vectors/008408b0.vec"), "0x008408b0", false);
}

#[test]
fn fn_00840910_queue_pop_back() {
    pop_cases(include_str!("fn_vectors/00840910.vec"), "0x00840910", true);
}

#[test]
fn fn_00843060_pool_release() {
    let v = load(include_str!("fn_vectors/00843060.vec"), "0x00843060");
    for c in &v.cases {
        let mut p = pool(&c.inputs[1], Some(&c.inputs[3]), None);
        p.release(index_of(c.input_u32(0), input_word(c, 4)), input_word(c, 7));
        assert_eq!(queue_bytes(&c.inputs[3], &p.free), c.outputs[0], "case {} free", c.index);
        assert_eq!(node_bytes(&c.inputs[1], &p), without_stale(&c.outputs[1]), "case {} nodes", c.index);
    }
}

#[test]
fn fn_00842e70_pool_new() {
    let v = load(include_str!("fn_vectors/00842e70.vec"), "0x00842e70");
    for c in &v.cases {
        let (count, size) = (c.input_u32(0), c.input_u32(1));
        assert!(count <= 4 && size <= 8, "case {}: {count} nodes of {size} bytes", c.index);
        let p = NodePool::new(count as i32, size);
        let (globals, heap) = (&c.outputs[0], &c.outputs[1]);
        let at = |ptr: u32| (ptr - HEAP) as usize;
        let (nodes, header, blocks) = (word(globals, 0), word(globals, 4), word(globals, 0x18));
        assert_eq!(p.nodes.len() as u32, word(globals, 8), "case {} count", c.index);
        assert_eq!(p.size, word(globals, 0xC), "case {} size", c.index);
        assert_eq!(word(heap, at(nodes) - 4), count, "case {} count word", c.index);
        let head = &heap[at(header)..at(header) + 0x1C];
        assert_eq!(queue_bytes(&[0; 0x1C], &p.free), head, "case {} free queue", c.index);
        let mut want = vec![0; p.nodes.len() * NODE];
        for (i, n) in p.nodes.iter().enumerate() {
            assert_eq!(n.data, vec![0; size as usize], "case {} node {i} block", c.index);
            put_word(&mut want, i * NODE + 0x1C, blocks + i as u32 * size);
        }
        let want = node_bytes(&want, &p);
        assert_eq!(want, heap[at(nodes)..at(nodes) + want.len()], "case {} nodes", c.index);
    }
}

/// One `0x842F90` vectors file: `head` is the input holding the free queue's header, `frees` the blocks the exe frees.
fn shutdown_cases(text: &str, head: usize, frees: usize) {
    let v = load(text, "0x00842f90");
    for c in &v.cases {
        let head = &c.inputs[head];
        let mut p = NodePool::new(2, 8);
        p.free = queue(head, 0);
        p.shutdown();
        assert!(p.nodes.is_empty(), "case {}", c.index);
        let globals = &c.outputs[0];
        // The node, queue and block pointers: the port's pool holds no address.
        for at in [0, 4, 0x18] {
            assert_eq!(word(globals, at), 0, "case {} global +{at:#x}", c.index);
        }
        assert_eq!(p.nodes.len() as u32, word(globals, 8), "case {} count", c.index);
        assert_eq!(p.size, word(globals, 0xC), "case {} size", c.index);
        assert_eq!(queue_bytes(head, &p.free), c.outputs[1], "case {} free queue", c.index);
        assert_eq!(calls(&c.outputs[2], &[&[0]]).len(), frees, "case {} blocks freed", c.index);
    }
}

#[test]
fn fn_00842f90_pool_shutdown() {
    shutdown_cases(include_str!("fn_vectors/00842f90.vec"), 1, 3);
}

#[test]
fn fn_00842f90_null_pool_shutdown() {
    shutdown_cases(include_str!("fn_vectors/00842f90_null.vec"), 0, 2);
}

#[test]
fn fn_00843200_slot_reset() {
    let v = load(include_str!("fn_vectors/00843200.vec"), "0x00843200");
    for c in &v.cases {
        let mut p = pool(&c.inputs[1], Some(&c.inputs[3]), None);
        let mut e = one_slot(&c.inputs[0]);
        e.reset_slot(0, &mut p, StaleWords { slot: input_word(c, 8), node: input_word(c, 7) });
        let mut s = c.inputs[0].clone();
        put_slot(&mut s, e.table.slots.first(), &e.links[0]);
        assert_eq!(s, c.outputs[0], "case {} slot", c.index);
        assert_eq!(node_bytes(&c.inputs[1], &p), without_stale(&c.outputs[1]), "case {} nodes", c.index);
        assert_eq!(queue_bytes(&c.inputs[3], &p.free), c.outputs[2], "case {} free", c.index);
    }
}

#[test]
fn fn_008431e0_slot_destroy() {
    let v = load(include_str!("fn_vectors/008431e0.vec"), "0x008431e0");
    for c in &v.cases {
        let mut p = pool(&c.inputs[1], Some(&c.inputs[3]), None);
        let mut e = one_slot(&c.inputs[0]);
        e.destroy_slot(0, &mut p, StaleWords { slot: input_word(c, 8), node: input_word(c, 7) });
        let mut s = c.inputs[0].clone();
        put_slot(&mut s, e.table.slots.first(), &e.links[0]);
        assert_eq!(s, c.outputs[0], "case {} slot", c.index);
        assert_eq!(node_bytes(&c.inputs[1], &p), without_stale(&c.outputs[1]), "case {} nodes", c.index);
        assert_eq!(queue_bytes(&c.inputs[3], &p.free), c.outputs[2], "case {} free", c.index);
    }
}

/// An endpoint whose only slot is the 0x74 bytes `s`.
fn one_slot(s: &[u8]) -> mercs2_net::transport::Endpoint {
    let (flags, link) = slot(s);
    let mut e = mercs2_net::transport::Endpoint::default();
    e.table.slots.push(flags);
    e.links.push(link);
    e
}

#[test]
fn fn_00843180_slot_construct() {
    let v = load(include_str!("fn_vectors/00843180.vec"), "0x00843180");
    for c in &v.cases {
        let (flags, link) = SlotLink::construct(input_word(c, 1));
        let mut s = c.inputs[0].clone();
        put_slot(&mut s, Some(&flags), &link);
        assert_eq!(s, c.outputs[1], "case {} slot", c.index);
        // The exe answers the slot it was given, the first buffer of the case.
        assert_eq!(c.output_u32(0), BASE, "case {} eax", c.index);
    }
}

#[test]
fn fn_008427a0_take_pending() {
    let v = load(include_str!("fn_vectors/008427a0.vec"), "0x008427a0");
    let (mut some, mut none) = (0, 0);
    for c in &v.cases {
        let mut p = pool(&c.inputs[2], None, None);
        let mut e = endpoint(&c.inputs[0]);
        let got = e.take_pending(c.input_u32(1), &mut p);
        let base = word(&c.inputs[3], 0);
        assert_eq!(got.map_or(0, |i| base + (i * NODE) as u32), c.output_u32(0), "case {} node", c.index);
        assert_eq!(window(&c.inputs[0], &e, 0x10, 0xE8), c.outputs[1], "case {} slots", c.index);
        assert_eq!(node_bytes(&c.inputs[2], &p), without_stale(&c.outputs[2]), "case {} nodes", c.index);
        if got.is_some() {
            some += 1;
        } else {
            none += 1;
        }
    }
    assert!(some > 0 && none > 0, "both branches reached: {some} taken, {none} none");
}

/// One `0x8428D0` vectors file; `answer` is what the stub of the virtual answers.
fn hold_cases(text: &str, answer: bool) {
    let v = load(text, "0x008428d0");
    for c in &v.cases {
        let mut p = pool(&c.inputs[4], None, None);
        let mut e = endpoint(&c.inputs[0]);
        let mut asked = Vec::new();
        let node = index_of(c.input_u32(2), word(&c.inputs[5], 0));
        e.hold(c.input_u32(1), node, &mut p, |i| {
            asked.push(i);
            answer
        });
        assert_eq!(window(&c.inputs[0], &e, 0x10, 0x100), c.outputs[0], "case {} slots", c.index);
        assert_eq!(node_bytes(&c.inputs[4], &p), without_stale(&c.outputs[1]), "case {} nodes", c.index);
        let want: Vec<Call> = asked.iter().map(|i| Call { stub: 0, words: vec![BASE, *i], bytes: Vec::new() }).collect();
        assert_eq!(calls(&c.outputs[2], &[&[0, 0]]), want, "case {} calls", c.index);
    }
}

#[test]
fn fn_008428d0_hold() {
    hold_cases(include_str!("fn_vectors/008428d0.vec"), true);
}

#[test]
fn fn_008428d0_no_hold() {
    hold_cases(include_str!("fn_vectors/008428d0_no.vec"), false);
}

#[test]
fn fn_00842900_drop_one() {
    let v = load(include_str!("fn_vectors/00842900.vec"), "0x00842900");
    let (mut yes, mut no) = (0, 0);
    for c in &v.cases {
        let mut p = pool(&c.inputs[2], Some(&c.inputs[3]), None);
        let mut e = endpoint(&c.inputs[0]);
        let dropped = e.drop_one(&mut p, FILL);
        // The exe answers in `al`.
        assert_eq!(u32::from(dropped), c.output_u32(0) & 0xFF, "case {} result", c.index);
        assert_eq!(window(&c.inputs[0], &e, 0x10, 0xE8), c.outputs[1], "case {} slots", c.index);
        assert_eq!(window(&c.inputs[0], &e, 0x7440, 0xC), c.outputs[2], "case {} send queue", c.index);
        assert_eq!(node_bytes(&c.inputs[2], &p), without_stale(&c.outputs[3]), "case {} nodes", c.index);
        assert_eq!(queue_bytes(&c.inputs[3], &p.free), c.outputs[4], "case {} free", c.index);
        if dropped {
            yes += 1;
        } else {
            no += 1;
        }
    }
    assert!(yes > 0 && no > 0, "both answers reached: {yes} yes, {no} no");
}

/// The calls a handler stub saw: `this` is the handler object, then the context, the endpoint and the index.
fn handler_calls(out: &[u8], handler: u32, seen: &[(u32, u32)], case: u32) {
    let want: Vec<Call> = seen
        .iter()
        .map(|&(context, index)| Call { stub: 0, words: vec![handler, context, BASE, index], bytes: Vec::new() })
        .collect();
    assert_eq!(calls(out, &[&[0, 0, 0, 0]]), want, "case {case} calls");
}

#[test]
fn fn_008424b0_open_first() {
    let v = load(include_str!("fn_vectors/008424b0.vec"), "0x008424b0");
    for c in &v.cases {
        let obj = &c.inputs[0];
        let mut p = pool(&c.inputs[6], Some(&c.inputs[7]), None);
        let mut e = endpoint(obj);
        let address = [word(&c.inputs[3], 0), word(&c.inputs[3], 4)];
        let mut seen = Vec::new();
        e.open_first(address, c.input_u32(2), &mut p, WORDS, |x, i| seen.push((x, i)));
        let mut got = window(obj, &e, 0x10, 0xE8);
        let mut want = c.outputs[0].clone();
        // With a slot count of 0 the port holds no flags for slot 0, which the exe writes all the same.
        if e.table.slots.is_empty() {
            for b in [&mut got, &mut want] {
                b[0x5C..0x64].fill(0);
                b[0x71] = 0;
            }
        }
        assert_eq!(got, want, "case {} slots", c.index);
        assert_eq!(node_bytes(&c.inputs[6], &p), without_stale(&c.outputs[1]), "case {} nodes", c.index);
        assert_eq!(queue_bytes(&c.inputs[7], &p.free), c.outputs[2], "case {} free", c.index);
        handler_calls(&c.outputs[3], word(obj, 0x7414), &seen, c.index);
    }
}

#[test]
fn fn_00842a00_claim() {
    let v = load(include_str!("fn_vectors/00842a00.vec"), "0x00842a00");
    let (mut yes, mut no) = (0, 0);
    for c in &v.cases {
        let obj = &c.inputs[0];
        let mut p = pool(&c.inputs[6], Some(&c.inputs[7]), None);
        let mut e = endpoint(obj);
        let address = [word(&c.inputs[3], 0), word(&c.inputs[3], 4)];
        let mut seen = Vec::new();
        let claimed = e.claim(address, c.input_u32(2), &mut p, WORDS, |x, i| seen.push((x, i)));
        assert_eq!(u32::from(claimed), c.output_u32(0) & 0xFF, "case {} result", c.index);
        assert_eq!(window(obj, &e, 0x10, 0xE8), c.outputs[1], "case {} slots", c.index);
        assert_eq!(node_bytes(&c.inputs[6], &p), without_stale(&c.outputs[2]), "case {} nodes", c.index);
        assert_eq!(queue_bytes(&c.inputs[7], &p.free), c.outputs[3], "case {} free", c.index);
        handler_calls(&c.outputs[4], word(obj, 0x7414), &seen, c.index);
        if claimed {
            yes += 1;
        } else {
            no += 1;
        }
    }
    assert!(yes > 0 && no > 0, "both answers reached: {yes} yes, {no} no");
}

#[test]
fn fn_00842540_close_open_slots() {
    let v = load(include_str!("fn_vectors/00842540.vec"), "0x00842540");
    for c in &v.cases {
        let obj = &c.inputs[0];
        let mut p = pool(&c.inputs[3], Some(&c.inputs[4]), None);
        let mut e = endpoint(obj);
        let mut seen = Vec::new();
        e.close_open_slots(&mut p, WORDS, |x, i| seen.push((x, i)));
        let mut got = window(obj, &e, 0x10, 0xE8);
        let mut want = c.outputs[0].clone();
        for &(_, i) in &seen {
            forget_stale_address(&mut got, i as usize);
            forget_stale_address(&mut want, i as usize);
        }
        assert_eq!(got, want, "case {} slots", c.index);
        assert_eq!(node_bytes(&c.inputs[3], &p), without_stale(&c.outputs[1]), "case {} nodes", c.index);
        assert_eq!(queue_bytes(&c.inputs[4], &p.free), c.outputs[2], "case {} free", c.index);
        handler_calls(&c.outputs[3], word(obj, 0x7414), &seen, c.index);
    }
}

#[test]
fn fn_00842370_teardown() {
    let v = load(include_str!("fn_vectors/00842370.vec"), "0x00842370");
    for c in &v.cases {
        let obj = &c.inputs[0];
        let mut p = pool(&c.inputs[3], Some(&c.inputs[4]), None);
        let mut e = endpoint(obj);
        let (arr, cnt, cur) = (&c.inputs[9], &c.inputs[10], &c.inputs[11]);
        let mut listeners = ListenerSet {
            count: word(cnt, 0) as i32,
            cursor: word(cur, 0) as i32,
            before: 0,
            items: (0..4).map(|i| word(arr, 4 * i)).collect(),
        };
        let listening = c.inputs[8][0] != 0;
        let mut seen = Vec::new();
        e.teardown(&mut p, &mut listeners, listening.then_some(BASE + 4), WORDS, |x, i| seen.push((x, i)));

        // With the count at 0 the port holds no flags: the exe's `+0x5C`, `+0x60` and `+0x71` are zero on every slot.
        let mut slots = c.outputs[0].clone();
        let mut want = window(obj, &e, 0x10, 0x1D0);
        for i in 0..LINKS {
            let s = 0x74 * i;
            assert_eq!((word(&slots, s + 0x5C), word(&slots, s + 0x60), slots[s + 0x71]), (0, 0, 0), "case {}", c.index);
            for b in [&mut slots, &mut want] {
                b[s + 0x5C..s + 0x64].fill(0);
                b[s + 0x71] = 0;
                forget_stale_address(b, i);
            }
        }
        assert_eq!(want, slots, "case {} slots", c.index);
        assert!(e.table.slots.is_empty(), "case {} count", c.index);

        // `+0x7414` points back at the handler at `+0x7418`, whose vtable is the base one: C++ state the port has not.
        let mut tail = c.outputs[1].clone();
        assert_eq!((word(&tail, 4), word(&tail, 8)), (BASE + 0x7418, 0x00BD_0850), "case {} handler", c.index);
        let mut want = window(obj, &e, 0x7410, 0x4C);
        put_word(&mut want, 0, e.table.slots.len() as u32);
        for b in [&mut tail, &mut want] {
            b[4..0xC].fill(0);
        }
        assert_eq!(want, tail, "case {} fields after the slots", c.index);
        assert_eq!(e.context.to_le_bytes().to_vec(), c.outputs[2], "case {} context", c.index);
        // The one node on the send queue is released by the `0x840690` that `0x842370` calls itself, a shallower frame
        // than the slots' clears, so its stale word is another residue: its `+0x10` is compared in the low 17 bits.
        assert_eq!(word(obj, 0x7448), 1, "case {}: one node on the send queue", c.index);
        let direct = word(obj, 0x7440) as usize;
        assert!(direct < NODES, "case {}: node {direct}", c.index);
        let mut got = node_bytes(&c.inputs[3], &p);
        let mut want = without_stale(&c.outputs[3]);
        for b in [&mut got, &mut want] {
            let low = word(b, direct * NODE + 0x10) & !STALE_WORD_MASK;
            put_word(b, direct * NODE + 0x10, low);
        }
        assert_eq!(got, want, "case {} nodes", c.index);
        assert_eq!(queue_bytes(&c.inputs[4], &p.free), c.outputs[4], "case {} free", c.index);
        let mut a = arr.clone();
        for (i, h) in listeners.items.iter().enumerate() {
            put_word(&mut a, 4 * i, *h);
        }
        assert_eq!(a, c.outputs[5], "case {} listeners", c.index);
        assert_eq!((listeners.count as u32).to_le_bytes().to_vec(), c.outputs[6], "case {} count", c.index);
        assert_eq!((listeners.cursor as u32).to_le_bytes().to_vec(), c.outputs[7], "case {} cursor", c.index);
        handler_calls(&c.outputs[8], word(obj, 0x7414), &seen, c.index);
    }
}

/// The call the send stub records for one `send`.
fn sent(stub: u32, lobby: u32, byte: u32, data: &[u8], len: i32) -> Call {
    Call { stub, words: vec![lobby, byte, 0, len as u32], bytes: data.to_vec() }
}

/// The recorded calls with the send stub's data pointer (its third word) zeroed: the port passes the bytes.
fn without_pointers(mut calls: Vec<Call>, send_stub: u32) -> Vec<Call> {
    for c in calls.iter_mut().filter(|c| c.stub == send_stub) {
        c.words[2] = 0;
    }
    calls
}

const SEND: &[usize] = &[0, 0, 8, 0];

/// Signalling-NaN rows only: the processor quiets one at `fld m32` (`0x842580` copies the clock that way) where the
/// harness's emulator keeps its bits, so the quiet bit is set on every node's `+0x18` NaN on both sides.
fn quiet_node_times(nodes: &mut [u8]) {
    for n in nodes.chunks_mut(NODE) {
        let w = word(n, 0x18);
        if f32::from_bits(w).is_nan() {
            put_word(n, 0x18, w | 0x0040_0000);
        }
    }
}

#[test]
fn fn_00842580_submit() {
    let with_peer = load(include_str!("fn_vectors/00842580.vec"), "0x00842580");
    let mut peers = 0;
    for c in &with_peer.cases {
        let obj = &c.inputs[0];
        let (node, index) = (c.input_u32(1), c.input_u32(2));
        let mut p = pool(&c.inputs[3], Some(&c.inputs[7]), Some(&c.inputs[4]));
        let mut e = endpoint(obj);
        let mut peer = endpoint(&c.inputs[5]);
        let node = index_of(node, word(&c.inputs[8], 0));
        let log = RefCell::new(Vec::new());
        e.submit(
            node,
            index,
            &mut p,
            FILL,
            |handle, i, n, pool| {
                peer.hold(i, n, pool, |x| {
                    log.borrow_mut().push(Call { stub: 1, words: vec![handle, x], bytes: Vec::new() });
                    true
                });
            },
            |lobby, byte, data, len| log.borrow_mut().push(sent(0, lobby, byte, data, len)),
        );
        let mut got = node_bytes(&c.inputs[3], &p);
        let mut want = without_stale(&c.outputs[1]);
        if signalling(word(obj, 0x743C)) {
            quiet_node_times(&mut got);
            quiet_node_times(&mut want);
        }
        assert_eq!(window(obj, &e, 0x7440, 0xC), c.outputs[0], "case {} send queue", c.index);
        assert_eq!(got, want, "case {} nodes", c.index);
        assert_eq!(queue_bytes(&c.inputs[7], &p.free), c.outputs[2], "case {} free", c.index);
        let peer_after = endpoint_bytes(&c.inputs[5], &peer)[..c.inputs[5].len()].to_vec();
        assert_eq!(peer_after, c.outputs[3], "case {} peer", c.index);
        let recorded = without_pointers(calls(&c.outputs[4], &[SEND, &[0, 0]]), 0);
        peers += recorded.iter().filter(|c| c.stub == 1).count();
        assert_eq!(log.into_inner(), recorded, "case {} calls", c.index);
    }
    assert!(peers > 0, "the loopback path is reached");
}

#[test]
fn fn_00842580_nopeer_submit() {
    let alone = load(include_str!("fn_vectors/00842580_nopeer.vec"), "0x00842580");
    for c in &alone.cases {
        let obj = &c.inputs[0];
        let mut p = pool(&c.inputs[3], Some(&c.inputs[5]), Some(&c.inputs[4]));
        let mut e = endpoint(obj);
        let node = index_of(c.input_u32(1), word(&c.inputs[6], 0));
        let mut log = Vec::new();
        e.submit(
            node,
            c.input_u32(2),
            &mut p,
            FILL,
            |_, _, _, _| panic!("case {}: no peer to hand to", c.index),
            |lobby, byte, data, len| log.push(sent(0, lobby, byte, data, len)),
        );
        assert_eq!(window(obj, &e, 0x7440, 0xC), c.outputs[0], "case {} send queue", c.index);
        assert_eq!(node_bytes(&c.inputs[3], &p), without_stale(&c.outputs[1]), "case {} nodes", c.index);
        assert_eq!(queue_bytes(&c.inputs[5], &p.free), c.outputs[2], "case {} free", c.index);
        assert_eq!(log, without_pointers(calls(&c.outputs[3], &[SEND]), 0), "case {} calls", c.index);
    }
}

#[test]
fn fn_00842610_flush() {
    let v = load(include_str!("fn_vectors/00842610.vec"), "0x00842610");
    let mut sends = 0;
    for c in &v.cases {
        let obj = &c.inputs[0];
        let mut p = pool(&c.inputs[1], Some(&c.inputs[3]), Some(&c.inputs[2]));
        let mut e = endpoint(obj);
        let mut log = Vec::new();
        e.flush(&mut p, FILL, |lobby, byte, data, len| log.push(sent(0, lobby, byte, data, len)));
        assert_eq!(window(obj, &e, 0x7440, 0xC), c.outputs[0], "case {} send queue", c.index);
        assert_eq!(node_bytes(&c.inputs[1], &p), without_stale(&c.outputs[1]), "case {} nodes", c.index);
        assert_eq!(queue_bytes(&c.inputs[3], &p.free), c.outputs[2], "case {} free", c.index);
        sends += log.len();
        assert_eq!(log, without_pointers(calls(&c.outputs[3], &[SEND]), 0), "case {} calls", c.index);
    }
    assert!(sends > 4, "sends reached: {sends}");
}

#[test]
fn fn_008427e0_tick() {
    let v = load(include_str!("fn_vectors/008427e0.vec"), "0x008427e0");
    let mut silences = 0;
    for c in &v.cases {
        let obj = &c.inputs[0];
        let mut p = pool(&c.inputs[3], Some(&c.inputs[5]), Some(&c.inputs[4]));
        let mut e = endpoint(obj);
        let log = RefCell::new(Vec::new());
        let handler = word(obj, 0x7414);
        e.tick(
            &mut p,
            FILL,
            |context, i| {
                log.borrow_mut().push(Call { stub: 0, words: vec![handler, context, BASE, i], bytes: Vec::new() })
            },
            |lobby, byte, data, len| log.borrow_mut().push(sent(1, lobby, byte, data, len)),
        );
        assert_eq!(window(obj, &e, 0x10, 0xE8), c.outputs[0], "case {} slots", c.index);
        assert_eq!(window(obj, &e, 0x743C, 0x10), c.outputs[1], "case {} clock and send queue", c.index);
        assert_eq!(node_bytes(&c.inputs[3], &p), without_stale(&c.outputs[2]), "case {} nodes", c.index);
        assert_eq!(queue_bytes(&c.inputs[5], &p.free), c.outputs[3], "case {} free", c.index);
        let recorded = without_pointers(calls(&c.outputs[4], &[&[0, 0, 0, 0], SEND]), 1);
        silences += recorded.iter().filter(|c| c.stub == 0).count();
        assert_eq!(log.into_inner(), recorded, "case {} calls", c.index);
    }
    assert!(silences > 0, "the silence limit is reached");
}

#[test]
fn fn_00843270_ring_new() {
    let v = load(include_str!("fn_vectors/00843270.vec"), "0x00843270");
    for c in &v.cases {
        let (count, size) = (c.input_u32(1), c.input_u32(2));
        assert!(count <= 4 && size <= 8, "case {}: {count} nodes of {size} bytes", c.index);
        let r = PacketRing::new(count as i32, size);
        let (ring_out, heap) = (&c.outputs[0], &c.outputs[1]);
        let (nodes, data) = (word(ring_out, 8), word(ring_out, 0xC));
        let mut want = c.inputs[0].clone();
        put_word(&mut want, 0, 0);
        put_word(&mut want, 4, 0);
        put_word(&mut want, 8, nodes);
        put_word(&mut want, 0xC, data);
        put_word(&mut want, 0x10, r.filled as u32);
        put_word(&mut want, 0x14, size);
        put_word(&mut want, 0x18, r.nodes.len() as u32);
        assert_eq!(&want, ring_out, "case {} ring", c.index);
        assert_eq!((r.head, r.tail), (None, None), "case {}", c.index);
        for (i, n) in r.nodes.iter().enumerate() {
            let at = (nodes - HEAP) as usize + i * 0x14;
            let block = data + i as u32 * size;
            let mut node = vec![0; 0x11];
            put_word(&mut node, 0, n.id);
            put_word(&mut node, 4, block);
            put_word(&mut node, 8, n.len);
            node[0x10] = u8::from(n.free);
            assert_eq!(n.next, None, "case {} node {i}", c.index);
            assert_eq!(node, heap[at..at + 0x11], "case {} node {i}", c.index);
            let at = (block - HEAP) as usize;
            assert_eq!(n.data, heap[at..at + size as usize], "case {} node {i} block", c.index);
        }
    }
}

/// One `0x843390` vectors file: how many cases found the ring full and how many had room.
fn push_cases(text: &str) -> (u32, u32) {
    let v = load(text, "0x00843390");
    let (mut full, mut room) = (0, 0);
    for c in &v.cases {
        let (ring_in, nodes_in, slab_in) = (&c.inputs[0], &c.inputs[4], &c.inputs[5]);
        let len = c.input_u32(3) as usize;
        assert!(len <= 8, "case {}: length {len}", c.index);
        let mut r = ring(ring_in, nodes_in, slab_in);
        if r.filled == r.nodes.len() as i32 {
            full += 1;
        } else {
            room += 1;
        }
        assert!(r.push(c.input_u32(1), &c.inputs[2][..len]).is_some(), "case {}", c.index);
        let (rb, nb, sb) = ring_bytes(&r, ring_in, nodes_in, slab_in);
        assert_eq!(rb, c.outputs[0], "case {} ring", c.index);
        assert_eq!(nb, c.outputs[1], "case {} nodes", c.index);
        assert_eq!(sb, c.outputs[2], "case {} slab", c.index);
    }
    (full, room)
}

#[test]
fn fn_00843390_ring_push() {
    let (full, room) = push_cases(include_str!("fn_vectors/00843390.vec"));
    assert!(full > 0 && room > 0, "both branches reached: {full} full, {room} with room");
}

#[test]
fn fn_00843390_one_ring_push() {
    assert_eq!(push_cases(include_str!("fn_vectors/00843390_one.vec")), (2, 0));
}

#[test]
fn fn_00843390_null_ring_push() {
    assert_eq!(push_cases(include_str!("fn_vectors/00843390_null.vec")), (0, 2));
}
