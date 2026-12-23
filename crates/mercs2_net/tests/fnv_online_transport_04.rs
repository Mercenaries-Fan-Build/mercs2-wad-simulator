//! The net transport's bit stream and the pool and queue helpers beside it against the exe's own bytes: each test reads
//! the vectors file that `mercs2_probe fn-vectors` wrote for the function's spec
//! (`tests/fn_vectors/<va>[_variant].yaml` -> `.vec`), feeds the same inputs to the port's own item and compares every
//! captured output.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<name>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<name>.vec`,
//! adding `--dump <the mattias-nilson-jacket-skin dump>` for a spec with `slots: auto`.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};
    use mercs2_net::transport::{Endpoint, ListenerSet, NodePool, NodeQueue, PacketBuffer, Reclaim};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";
    pub const NODE: usize = 0x24;
    /// The data block of a node in the specs.
    pub const BLOCK: usize = 8;
    /// The stale word the poll specs' filled stack leaves.
    pub const FILL: u32 = 0xA5A5_A5A5;

    /// Parse a vectors file, check it is for `function` and the image above and that every case returned.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(!v.cases.is_empty());
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            assert!(v.is_evidence(c.index), "case {} is marked", c.index);
        }
        v
    }

    /// The input bytes of the spec's argument `name`.
    pub fn arg<'a>(v: &Vectors, c: &'a Case, name: &str) -> &'a [u8] {
        let args = v.header("args").expect("an args header");
        let i = args
            .split(',')
            .position(|a| a.split(':').next() == Some(name))
            .unwrap_or_else(|| panic!("no argument {name}"));
        &c.inputs[i]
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

    /// The address of pool node `i` for the node array at `base`, 0 for none.
    pub fn address(base: u32, i: Option<usize>) -> u32 {
        i.map_or(0, |i| base + (i * NODE) as u32)
    }

    /// The index of the node at address `p`, `None` for the null pointer.
    pub fn index(base: u32, p: u32) -> Option<usize> {
        (p != 0).then(|| (p.wrapping_sub(base) as usize) / NODE)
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

    pub fn queue_bytes(input: &[u8], q: &NodeQueue) -> Vec<u8> {
        let mut o = input.to_vec();
        for (k, v) in [q.head as u32, q.tail as u32, q.count as u32, q.f0c, q.f10, q.f14].into_iter().enumerate() {
            put_word(&mut o, 4 * k, v);
        }
        o[0x18] = q.flag;
        o
    }

    /// The bit stream in the 0x1C bytes `b`: its `+0xC` is a node address in the exe.
    pub fn stream(b: &[u8], base: u32) -> NodeQueue {
        let mut q = queue(b, 0);
        q.set_current(index(base, word(b, 0xC)));
        q
    }

    pub fn stream_bytes(input: &[u8], q: &NodeQueue, base: u32) -> Vec<u8> {
        let mut o = queue_bytes(input, q);
        put_word(&mut o, 0xC, address(base, q.current()));
        o
    }

    /// Where each node's data lies in the block buffer: its `+0x1C` less node 0's.
    fn offset(nodes: &[u8], i: usize) -> usize {
        word(nodes, i * NODE + 0x1C).wrapping_sub(word(nodes, 0x1C)) as usize
    }

    /// The pool the node array `nodes` and the free queue `free` hold, each node's data its 8 bytes of `blocks`.
    pub fn pool(nodes: &[u8], free: Option<&[u8]>, blocks: Option<&[u8]>, size: u32) -> NodePool {
        assert!(nodes.len() <= 4 * NODE, "a pool of at most four nodes");
        let list = (0..nodes.len() / NODE)
            .map(|i| {
                let n = &nodes[i * NODE..(i + 1) * NODE];
                let data = blocks.map_or_else(Vec::new, |b| {
                    let at = offset(nodes, i);
                    b.get(at..at + BLOCK).map_or_else(Vec::new, <[u8]>::to_vec)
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
        NodePool { nodes: list, free: free.map_or_else(NodeQueue::default, |f| queue(f, 0)), size }
    }

    /// `+0x15..+0x17` of a released node hold stale stack bytes that nothing reads.
    pub fn without_stale(nodes: &[u8]) -> Vec<u8> {
        let mut o = nodes.to_vec();
        for n in o.chunks_mut(NODE) {
            n[0x15..0x18].fill(0);
        }
        o
    }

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
            if (o[at + 0x20] != 0) != n.error {
                o[at + 0x20] = u8::from(n.error);
            }
        }
        without_stale(&o)
    }

    pub fn block_bytes(input: &[u8], nodes: &[u8], p: &NodePool) -> Vec<u8> {
        let mut o = input.to_vec();
        for (i, n) in p.nodes.iter().enumerate() {
            if !n.data.is_empty() {
                let at = offset(nodes, i);
                o[at..at + n.data.len()].copy_from_slice(&n.data);
            }
        }
        o
    }

    /// A writer's world: the stream, the pool with its blocks and free queue.
    pub struct World {
        pub base: u32,
        pub stream: NodeQueue,
        pub pool: NodePool,
    }

    impl World {
        pub fn new(v: &Vectors, c: &Case) -> World {
            let base = word(arg(v, c, "base"), 0);
            let size = word(arg(v, c, "size"), 0);
            let pool = pool(arg(v, c, "nodes"), Some(arg(v, c, "free")), Some(arg(v, c, "blk")), size);
            World { base, stream: stream(arg(v, c, "st"), base), pool }
        }

        /// Compare `out:st`, `out:nodes`, `out:blk`, `out:free`, the first four captures.
        pub fn check(&self, v: &Vectors, c: &Case) {
            let nodes = arg(v, c, "nodes");
            assert_eq!(stream_bytes(arg(v, c, "st"), &self.stream, self.base), c.outputs[0], "case {} stream", c.index);
            assert_eq!(node_bytes(nodes, &self.pool), without_stale(&c.outputs[1]), "case {} nodes", c.index);
            assert_eq!(block_bytes(arg(v, c, "blk"), nodes, &self.pool), c.outputs[2], "case {} blocks", c.index);
            assert_eq!(queue_bytes(arg(v, c, "free"), &self.pool.free), c.outputs[3], "case {} free", c.index);
        }
    }

    /// Run `f` with no listener: the specs without one set the listener count to 0.
    pub fn alone(f: impl FnOnce(&mut Reclaim<'_>)) {
        let mut listeners = ListenerSet::default();
        let mut polled = 0;
        let mut poll = |_: u32, _: &mut NodePool| {
            polled += 1;
            false
        };
        f(&mut Reclaim { listeners: &mut listeners, poll: &mut poll });
        assert_eq!(polled, 0);
    }

    /// Run `f` with the specs' one listener, an endpoint: its virtual `+4` is `0x842900`. Answers the endpoint and the
    /// listener array after it.
    pub fn with_endpoint(v: &Vectors, c: &Case, f: impl FnOnce(&mut Reclaim<'_>)) -> (Endpoint, ListenerSet) {
        let object = arg(v, c, "self");
        let mut endpoint = Endpoint { queue: queue(object, 0x7440), ..Endpoint::default() };
        assert_eq!(word(arg(v, c, "lcount"), 0), 1, "case {}", c.index);
        let handle = word(arg(v, c, "listeners"), 0);
        let cursor = word(arg(v, c, "lcursor"), 0) as i32;
        let mut listeners = ListenerSet { count: 1, cursor, before: 0, items: vec![handle] };
        let mut poll = |h: u32, pool: &mut NodePool| {
            assert_eq!(h, handle);
            endpoint.drop_one(pool, FILL)
        };
        f(&mut Reclaim { listeners: &mut listeners, poll: &mut poll });
        (endpoint, listeners)
    }
}

use mercs2_net::transport::{Endpoint, NodeQueue, Slot, SlotLink, StaleWords, Transport};
use support::*;

#[test]
fn fn_00840730_queue_from_chain() {
    let v = load(include_str!("fn_vectors/00840730.vec"), "0x00840730");
    for c in &v.cases {
        let base = word(arg(&v, c, "base"), 0);
        let total = word(arg(&v, c, "total"), 0) as usize;
        assert!(total <= 4, "case {}: {total} nodes", c.index);
        let nodes = pool(arg(&v, c, "nodes"), None, None, 0).nodes;
        let first = index(base, word(arg(&v, c, "first"), 0)).expect("a first node");
        let input = arg(&v, c, "q");
        let mut q = queue(input, 0);
        q.from_chain(&nodes[..total], first);
        assert_eq!(queue_bytes(input, &q), c.outputs[0], "case {}", c.index);
    }
}

#[test]
fn fn_00840970_front() {
    let v = load(include_str!("fn_vectors/00840970.vec"), "0x00840970");
    for c in &v.cases {
        let base = word(arg(&v, c, "base"), 0);
        let mut q = NodeQueue::default();
        let input = arg(&v, c, "q");
        q.head = word(input, 0) as i32;
        q.count = word(input, 8) as i32;
        // A head below -1 is a pointer in front of the pool in the exe; no queue holds one.
        if q.head < -1 && q.count != 0 {
            assert_eq!(c.output_u32(0), base.wrapping_add((q.head as u32).wrapping_mul(NODE as u32)));
            assert_eq!(q.front(), None);
            continue;
        }
        assert_eq!(address(base, q.front()), c.output_u32(0), "case {}", c.index);
    }
}

#[test]
fn fn_00843020_acquire() {
    let v = load(include_str!("fn_vectors/00843020.vec"), "0x00843020");
    for c in &v.cases {
        let base = word(arg(&v, c, "base"), 0);
        let (nodes, free) = (arg(&v, c, "nodes"), arg(&v, c, "free"));
        let mut p = pool(nodes, Some(free), None, 0);
        let mut got = None;
        alone(|r| got = p.acquire(r));
        assert_eq!(address(base, got), c.output_u32(0), "case {}", c.index);
        assert_eq!(queue_bytes(free, &p.free), c.outputs[1], "case {} free", c.index);
        assert_eq!(node_bytes(nodes, &p), without_stale(&c.outputs[2]), "case {} nodes", c.index);
    }
}

#[test]
fn fn_00843020_poll_acquire_from_a_listener() {
    let v = load(include_str!("fn_vectors/00843020_poll.vec"), "0x00843020");
    for c in &v.cases {
        let base = word(arg(&v, c, "base"), 0);
        let (nodes, free) = (arg(&v, c, "nodes"), arg(&v, c, "free"));
        let mut p = pool(nodes, Some(free), None, 0);
        let mut got = None;
        let (endpoint, listeners) = with_endpoint(&v, c, |r| got = p.acquire(r));
        assert_eq!(address(base, got), c.output_u32(0), "case {}", c.index);
        assert_eq!(queue_bytes(free, &p.free), c.outputs[1], "case {} free", c.index);
        assert_eq!(node_bytes(nodes, &p), without_stale(&c.outputs[2]), "case {} nodes", c.index);
        // `self` is the first argument, so its send queue lies at the address the spec captures.
        let q = &arg(&v, c, "self")[0x7440..0x745C];
        assert_eq!(queue_bytes(q, &endpoint.queue)[..0xC], c.outputs[3][..], "case {} send queue", c.index);
        assert_eq!((listeners.cursor as u32).to_le_bytes().to_vec(), c.outputs[4], "case {} cursor", c.index);
    }
}

/// The store-word specs: the stream in `eax`.
fn check_store_word(text: &str) {
    let v = load(text, "0x00840990");
    for c in &v.cases {
        let mut w = World::new(&v, c);
        alone(|r| w.stream.store_word(&mut w.pool, r));
        w.check(&v, c);
    }
}

#[test]
fn fn_00840990_store_word() {
    check_store_word(include_str!("fn_vectors/00840990.vec"));
}

#[test]
fn fn_00840990_nocur_store_word_takes_a_first_node() {
    check_store_word(include_str!("fn_vectors/00840990_nocur.vec"));
}

#[test]
fn fn_00840a20_next_word() {
    let v = load(include_str!("fn_vectors/00840a20.vec"), "0x00840a20");
    for c in &v.cases {
        let base = word(arg(&v, c, "base"), 0);
        let (st, nodes) = (arg(&v, c, "st"), arg(&v, c, "nodes"));
        let mut p = pool(nodes, None, Some(arg(&v, c, "blk")), 8);
        let mut s = stream(st, base);
        s.next_word(&mut p);
        assert_eq!(stream_bytes(st, &s, base), c.outputs[0], "case {} stream", c.index);
        assert_eq!(node_bytes(nodes, &p), without_stale(&c.outputs[1]), "case {} nodes", c.index);
    }
}

/// The write-bits specs: the stream in `edi`, the value and the width.
fn check_write_bits(text: &str) -> Vec<(u32, i32)> {
    let v = load(text, "0x00840a80");
    let mut seen = Vec::new();
    for c in &v.cases {
        let mut w = World::new(&v, c);
        let value = word(arg(&v, c, "value"), 0);
        let width = word(arg(&v, c, "width"), 0) as i32;
        assert!((0..=32).contains(&width), "case {}: width {width}", c.index);
        seen.push((w.stream.f10, width));
        alone(|r| w.stream.write_bits(&mut w.pool, r, value, width));
        w.check(&v, c);
    }
    seen
}

/// Every width at every bit position 0..7 is among `seen`.
fn covers_the_grid(seen: &[(u32, i32)]) {
    for position in 0..8 {
        for width in 0..=32 {
            assert!(seen.contains(&(position, width)), "position {position}, width {width}");
        }
    }
}

#[test]
fn fn_00840a80_write_bits() {
    covers_the_grid(&check_write_bits(include_str!("fn_vectors/00840a80.vec")));
}

#[test]
fn fn_00840a80_nocur_write_bits_takes_a_first_node() {
    check_write_bits(include_str!("fn_vectors/00840a80_nocur.vec"));
}

#[test]
fn fn_00840af0_read_bits() {
    let v = load(include_str!("fn_vectors/00840af0.vec"), "0x00840af0");
    let mut seen = Vec::new();
    for c in &v.cases {
        let base = word(arg(&v, c, "base"), 0);
        let (st, nodes) = (arg(&v, c, "st"), arg(&v, c, "nodes"));
        let width = word(arg(&v, c, "width"), 0) as i32;
        assert!((0..=32).contains(&width), "case {}: width {width}", c.index);
        let mut p = pool(nodes, None, Some(arg(&v, c, "blk")), 8);
        let mut s = stream(st, base);
        seen.push((s.f10, width));
        let value = s.read_bits(&mut p, width);
        assert_eq!(value.to_le_bytes().to_vec(), c.outputs[0], "case {} value", c.index);
        assert_eq!(stream_bytes(st, &s, base), c.outputs[1], "case {} stream", c.index);
        assert_eq!(node_bytes(nodes, &p), without_stale(&c.outputs[2]), "case {} nodes", c.index);
    }
    covers_the_grid(&seen);
}

/// The write-bytes specs without a listener: the stream in `eax`, the bytes and their length.
fn check_write_bytes(text: &str) {
    let v = load(text, "0x00840b80");
    for c in &v.cases {
        let mut w = World::new(&v, c);
        let src = arg(&v, c, "src");
        let len = word(arg(&v, c, "len"), 0) as usize;
        assert!(len <= src.len(), "case {}: length {len}", c.index);
        alone(|r| w.stream.write_bytes(&mut w.pool, r, &src[..len]));
        w.check(&v, c);
    }
}

#[test]
fn fn_00840b80_write_bytes() {
    check_write_bytes(include_str!("fn_vectors/00840b80.vec"));
}

#[test]
fn fn_00840b80_nocur_write_bytes_takes_a_first_node() {
    check_write_bytes(include_str!("fn_vectors/00840b80_nocur.vec"));
}

#[test]
fn fn_00840b80_poll_write_bytes_takes_a_node_from_a_listener() {
    let v = load(include_str!("fn_vectors/00840b80_poll.vec"), "0x00840b80");
    for c in &v.cases {
        let mut w = World::new(&v, c);
        let src = arg(&v, c, "src");
        let len = word(arg(&v, c, "len"), 0) as usize;
        assert!(len <= src.len(), "case {}: length {len}", c.index);
        let (endpoint, _) = with_endpoint(&v, c, |r| w.stream.write_bytes(&mut w.pool, r, &src[..len]));
        w.check(&v, c);
        let q = &arg(&v, c, "self")[0x7440..0x745C];
        assert_eq!(queue_bytes(q, &endpoint.queue), c.outputs[4][0x7440..0x745C], "case {} send queue", c.index);
    }
}

/// The read-bytes specs: the stream, the destination and its length on the stack.
fn check_read_bytes(text: &str) {
    let v = load(text, "0x00840ca0");
    for c in &v.cases {
        // Without a node array the specs hold no `base`: the stream's node pointer is null.
        let base = if v.header("args").is_some_and(|a| a.contains("base:")) { word(arg(&v, c, "base"), 0) } else { 0 };
        let (st, nodes) = (arg(&v, c, "st"), arg(&v, c, "nodes"));
        let blk = v.header("args").is_some_and(|a| a.contains("blk:")).then(|| arg(&v, c, "blk"));
        let mut p = pool(nodes, None, blk, 8);
        let mut s = stream(st, base);
        let len = word(arg(&v, c, "len"), 0) as usize;
        let mut dst = vec![0xCD; 24];
        assert!(len <= dst.len(), "case {}: length {len}", c.index);
        s.read_bytes(&mut p, &mut dst[..len]);
        assert_eq!(dst, c.outputs[0], "case {} destination", c.index);
        assert_eq!(stream_bytes(st, &s, base), c.outputs[1], "case {} stream", c.index);
        assert_eq!(node_bytes(nodes, &p), without_stale(&c.outputs[2]), "case {} nodes", c.index);
    }
}

#[test]
fn fn_00840ca0_read_bytes() {
    check_read_bytes(include_str!("fn_vectors/00840ca0.vec"));
}

#[test]
fn fn_00840ca0_nocur_read_bytes_without_a_node() {
    check_read_bytes(include_str!("fn_vectors/00840ca0_nocur.vec"));
}

/// Slots the close-slot spec models; its captured window holds the first three.
const LINKS: usize = 4;

/// A slot's 0x74 bytes as the port's two halves.
fn slot(s: &[u8]) -> (Slot, SlotLink) {
    let float = |at: usize| f32::from_bits(word(s, at));
    let flags = Slot { taken: s[0x70], open: s[0x71], state: word(s, 0x5C), substate: word(s, 0x60) };
    let link = SlotLink {
        address: [word(s, 0), word(s, 4)],
        f08: word(s, 8),
        taken_count: word(s, 0xC),
        closed_busy: float(0x10),
        open_time: float(0x14),
        closed_idle: float(0x18),
        open_time2: float(0x1C),
        silence: float(0x20),
        pending: queue(s, 0x24),
        held: queue(s, 0x40),
        f64: word(s, 0x64),
        route: word(s, 0x68),
        f6c: word(s, 0x6C),
    };
    (flags, link)
}

fn put_slot(s: &mut [u8], flags: Option<&Slot>, l: &SlotLink) {
    let clocks = [l.closed_busy, l.open_time, l.closed_idle, l.open_time2, l.silence];
    let words = [l.address[0], l.address[1], l.f08, l.taken_count];
    for (k, v) in words.into_iter().chain(clocks.map(f32::to_bits)).enumerate() {
        put_word(s, 4 * k, v);
    }
    for (at, q) in [(0x24, &l.pending), (0x40, &l.held)] {
        let bytes = queue_bytes(&s[at..at + 0x1C], q);
        s[at..at + 0x1C].copy_from_slice(&bytes);
    }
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

#[test]
fn fn_00842510_close_slot() {
    let v = load(include_str!("fn_vectors/00842510.vec"), "0x00842510");
    for c in &v.cases {
        let object = arg(&v, c, "self");
        let count = word(object, 0x7410) as usize;
        assert!(count <= LINKS, "case {}: {count} slots", c.index);
        let at = |i: usize| 0x10 + 0x74 * i..0x84 + 0x74 * i;
        let (slots, links): (Vec<Slot>, Vec<SlotLink>) = (0..LINKS).map(|i| slot(&object[at(i)])).unzip();
        let mut e = Endpoint {
            table: Transport { slots: slots[..count].to_vec() },
            links,
            context: word(object, 8),
            ..Endpoint::default()
        };
        let mut p = pool(arg(&v, c, "nodes"), Some(arg(&v, c, "free")), None, 8);
        let closing = word(arg(&v, c, "index"), 0);
        assert!((closing as usize) < 3, "case {}: a captured slot", c.index);
        let mut seen = Vec::new();
        let words = StaleWords { slot: FILL, node: FILL };
        e.close_slot(closing, &mut p, words, |x, i| seen.push((x, i)));

        let mut after = object.to_vec();
        for (i, l) in e.links.iter().enumerate() {
            put_slot(&mut after[at(i)], e.table.slots.get(i), l);
        }
        let mut got = after[0x10..0x10 + 0x15C].to_vec();
        let mut want = c.outputs[0].clone();
        // The reset's stale address word depends on what ran at that stack depth: compare the bits it masks.
        let stale = 0x74 * closing as usize + 4;
        for b in [&mut got, &mut want] {
            let low = word(b, stale) & !mercs2_net::transport::STALE_WORD_MASK;
            put_word(b, stale, low);
        }
        // The port holds no flags for a slot at or past the count: there the exe still zeroes `+0x5C`, `+0x60` and
        // `+0x71`, and the port leaves them unheld.
        if closing as usize >= count {
            let s = 0x74 * closing as usize;
            assert_eq!((word(&want, s + 0x5C), word(&want, s + 0x60), want[s + 0x71]), (0, 0, 0), "case {}", c.index);
            for b in [&mut got, &mut want] {
                for at in [s + 0x5C, s + 0x60] {
                    put_word(b, at, 0);
                }
                b[s + 0x71] = 0;
            }
        }
        assert_eq!(got, want, "case {} slots", c.index);
        assert_eq!(node_bytes(arg(&v, c, "nodes"), &p), without_stale(&c.outputs[1]), "case {} nodes", c.index);
        assert_eq!(queue_bytes(arg(&v, c, "free"), &p.free), c.outputs[2], "case {} free", c.index);

        let calls = &c.outputs[3];
        assert_eq!(word(calls, 0) as usize, seen.len(), "case {} call count", c.index);
        assert_eq!(calls.len(), 4 + 24 * seen.len(), "case {}", c.index);
        let handler = word(object, 0x7414);
        let endpoint = word(arg(&v, c, "h"), 0);
        assert_ne!(endpoint, 0, "case {}", c.index);
        for (k, &(context, i)) in seen.iter().enumerate() {
            let at = 4 + 24 * k + 8;
            assert_eq!(word(calls, at), handler, "case {} this", c.index);
            assert_eq!((word(calls, at + 4), word(calls, at + 12)), (context, i), "case {} arguments", c.index);
            assert_eq!(word(calls, at + 8), 0x0E00_0100, "case {} endpoint", c.index);
        }
    }
}
