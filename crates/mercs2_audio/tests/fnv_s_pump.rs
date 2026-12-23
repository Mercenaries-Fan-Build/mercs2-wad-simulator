//! The stream table's region nodes and their pool against the exe's own bytes (`tests/fn_vectors/<va>.yaml` ->
//! `<va>.vec`). Each test builds [`RegionReads`] from a row's buffers, calls the port's item, and compares every
//! captured buffer whole and every recorded call in order.
//!
//! The port's node ids are the node buffers' addresses in the harness. In a list link the port holds an id, or 0 for the
//! list's sentinel; the exe holds the address of the neighbour's link, or of the sentinel. [`World::node`] and
//! [`World::expect_node`] convert between the two and leave every other word alone.

use std::collections::BTreeMap;

use mercs2_audio::stream::{RegionIo, RegionList, RegionNode, RegionReads, REGION_NODE_SIZE};
use mercs2_audio::voice::{InstanceAllocator, Ring};
use mercs2_formats::fn_vectors::{Case, End, Vectors};

/// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

/// Parse a vectors file and check it is for `function` and for the image above.
fn load(text: &str, function: &str) -> Vectors {
    let v = Vectors::parse(text).expect("vectors file parses");
    assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
    assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
    v
}

/// The little-endian word at `off` of a captured buffer.
fn word(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

const LIVE: usize = 0x08;
const PENDING: usize = 0x14;
/// Stands in a port node for a link word of the input that names neither a sentinel nor a node of the row.
const NOT_A_LINK: u32 = 0xFEED_0001;

fn put(b: &mut [u8], off: usize, v: u32) {
    b[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

/// What the port called, in order, and what its allocations answer.
#[derive(Default)]
struct Io {
    calls: Vec<(&'static str, Vec<u32>)>,
    table: u32,
    block: u32,
    nodes: Vec<u32>,
    contents: BTreeMap<u32, Vec<u8>>,
    destroyed: BTreeMap<u32, RegionNode>,
    clear_in_flight: bool,
}

impl RegionIo for Io {
    fn read(&mut self, id: u32, _node: &RegionNode, in_flight: &mut u32) {
        if self.clear_in_flight {
            *in_flight = 0;
        } else {
            self.calls.push(("read", vec![self.table, id]));
        }
    }
    fn release_parent(&mut self, parent: u32) {
        self.calls.push(("release_record", vec![parent]));
    }
    fn destroy(&mut self, id: u32, node: RegionNode) {
        self.calls.push(("destroy", vec![id, 1]));
        self.destroyed.insert(id, node);
    }
    fn alloc_block(&mut self, bytes: u32) -> u32 {
        self.calls.push(("alloc_block", vec![bytes]));
        self.block
    }
    fn alloc_node(&mut self, bytes: u32) -> Option<(u32, RegionNode)> {
        self.calls.push(("alloc_node", vec![bytes]));
        let id = self.nodes.remove(0);
        if id == 0 {
            return None;
        }
        Some((id, RegionNode::from_bytes(&self.contents[&id]).expect("a node buffer")))
    }
    fn free_block(&mut self, block: u32) {
        self.calls.push(("free_block", vec![block]));
    }
    fn pool_destroyed(&mut self, _done: u32, context: u32) {
        self.calls.push(("done", vec![context]));
    }
}

/// The exe's recorded calls as the port's are written: for the allocators only the size (the line and file words are the
/// allocator's debug tags).
fn exe_calls(v: &Vectors, row: usize, output: usize) -> Vec<(String, Vec<u32>)> {
    v.calls(row, output)
        .expect("the calls decode")
        .into_iter()
        .map(|c| {
            let keep = if c.stub.starts_with("alloc_") { 1 } else { c.args.len() };
            (c.stub.clone(), c.args.iter().take(keep).map(|a| a.word).collect())
        })
        .collect()
}

fn assert_calls(v: &Vectors, row: usize, output: usize, io: &Io, index: u32) {
    let port: Vec<(String, Vec<u32>)> = io.calls.iter().map(|(n, a)| (n.to_string(), a.clone())).collect();
    assert_eq!(port, exe_calls(v, row, output), "case {index} calls");
}

/// The node buffers of a row, by address, and the two sentinels' addresses.
struct World {
    inputs: BTreeMap<u32, Vec<u8>>,
    live: u32,
    pending: u32,
}

impl World {
    fn new(table: u32) -> World {
        World { inputs: BTreeMap::new(), live: table.wrapping_add(0x20), pending: table.wrapping_add(0x30) }
    }

    fn with(mut self, address: u32, bytes: &[u8]) -> World {
        if address != 0 && !bytes.is_empty() {
            assert_eq!(bytes.len(), REGION_NODE_SIZE);
            self.inputs.insert(address, bytes.to_vec());
        }
        self
    }

    fn id_of(&self, link: u32, sentinel: u32, off: usize) -> u32 {
        let id = link.wrapping_sub(off as u32);
        if link == sentinel {
            0
        } else if self.inputs.contains_key(&id) {
            id
        } else {
            NOT_A_LINK
        }
    }

    fn link_of(&self, id: u32, sentinel: u32, off: usize) -> u32 {
        if id == 0 {
            sentinel
        } else {
            assert!(self.inputs.contains_key(&id), "a link to 0x{id:08X}, which is no node of the row");
            id + off as u32
        }
    }

    /// The port's node for a buffer.
    fn node(&self, address: u32) -> RegionNode {
        let mut b = self.inputs[&address].clone();
        for (off, sentinel) in [(LIVE, self.live), (PENDING, self.pending)] {
            for at in [off, off + 4] {
                let v = self.id_of(word(&b, at), sentinel, off);
                put(&mut b, at, v);
            }
        }
        RegionNode::from_bytes(&b).expect("a node buffer")
    }

    /// The bytes the exe's buffer should hold for the port's node at `address`. A link word that held no link and that the
    /// port did not write keeps the input's bytes; every other one is mapped back to an address.
    fn expect_node(&self, address: u32, node: &RegionNode) -> Vec<u8> {
        let input = &self.inputs[&address];
        let mut b = node.as_bytes().to_vec();
        for (off, sentinel) in [(LIVE, self.live), (PENDING, self.pending)] {
            for at in [off, off + 4] {
                let now = word(&b, at);
                let v = if now == NOT_A_LINK { word(input, at) } else { self.link_of(now, sentinel, off) };
                put(&mut b, at, v);
            }
        }
        b
    }

    /// The list whose sentinel words are `head` / `tail` in the table's input: walked from the head through the node
    /// buffers.
    fn list(&self, head: u32, sentinel: u32, off: usize, count: u32) -> RegionList {
        let mut list = RegionList { count, ..RegionList::default() };
        let mut link = head;
        while link != sentinel {
            let id = link.wrapping_sub(off as u32);
            let Some(b) = self.inputs.get(&id) else { break };
            assert!(list.nodes.len() < self.inputs.len(), "a list longer than its nodes");
            list.nodes.push_back(id);
            link = word(b, off);
        }
        list
    }

    /// The table's input bytes with the port's two lists and node in flight written over them.
    fn expect_table(&self, input: &[u8], reads: &RegionReads) -> Vec<u8> {
        let mut b = input.to_vec();
        for (at, list, sentinel, off) in [(0x20, &reads.live, self.live, LIVE), (0x30, &reads.pending, self.pending, PENDING)] {
            let head = list.nodes.front().copied().unwrap_or(0);
            let tail = list.nodes.back().copied().unwrap_or(0);
            put(&mut b, at, self.link_of(head, sentinel, off));
            put(&mut b, at + 4, self.link_of(tail, sentinel, off));
            put(&mut b, at + 0xC, list.count);
        }
        put(&mut b, 0x50, reads.in_flight);
        b
    }

    fn check_node(&self, c: &Case, output: usize, address: u32, reads: &RegionReads, io: &Io) {
        if address == 0 || !self.inputs.contains_key(&address) {
            return;
        }
        let node = reads.nodes.get(&address).or_else(|| io.destroyed.get(&address)).expect("the node is still known");
        assert_eq!(c.outputs[output], self.expect_node(address, node), "case {} node at 0x{address:08X}", c.index);
    }
}

/// The allocator object's ring at `+0x7C` with its pool bytes; `None` for a null allocator.
fn allocator(obj: &[u8], slots: &[u8]) -> Option<InstanceAllocator> {
    if obj.is_empty() {
        return None;
    }
    let cap = word(obj, 0x80) as i32;
    assert!((1..=8).contains(&cap), "ring capacity {cap}");
    Some(InstanceAllocator {
        free: Ring {
            count: word(obj, 0x7C) as i32,
            cap,
            full: obj[0x84],
            head: word(obj, 0x88) as i32,
            tail: word(obj, 0x8C) as i32,
            data: (0..slots.len() / 4).map(|i| word(slots, 4 * i)).collect(),
        },
        recycled: Ring::new(1),
        destroy_on_release: obj[0x128],
        live: u16::from_le_bytes([obj[0x130], obj[0x131]]),
        outstanding: 0,
    })
}

/// The allocator and slot bytes the exe should hold.
fn expect_allocator(obj: &[u8], slots: &[u8], alloc: &Option<InstanceAllocator>) -> (Vec<u8>, Vec<u8>) {
    let (mut obj, mut slots) = (obj.to_vec(), slots.to_vec());
    if let Some(a) = alloc {
        put(&mut obj, 0x7C, a.free.count as u32);
        obj[0x84] = a.free.full;
        put(&mut obj, 0x88, a.free.head as u32);
        put(&mut obj, 0x8C, a.free.tail as u32);
        obj[0x128] = a.destroy_on_release;
        obj[0x130..0x132].copy_from_slice(&a.live.to_le_bytes());
        for (i, w) in a.free.data.iter().enumerate().take(slots.len() / 4) {
            put(&mut slots, 4 * i, *w);
        }
    }
    (obj, slots)
}

fn reads(nodes: BTreeMap<u32, RegionNode>, live: RegionList, pending: RegionList, in_flight: u32, alloc: Option<InstanceAllocator>) -> RegionReads {
    RegionReads { nodes, live, pending, in_flight, alloc, pool_size: 0, pool_block: 0, pool_done: 0, pool_context: 0 }
}

/// Every row of the file returned.
fn all(v: &Vectors) -> Vec<&Case> {
    assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row returned");
    v.cases.iter().collect()
}

/// `0x833210`: [`RegionNode::construct`]; the node is compared whole.
#[test]
fn fn_00833210_region_node_construct() {
    let v = load(include_str!("fn_vectors/00833210.vec"), "0x00833210");
    for c in all(&v) {
        let mut node = RegionNode::from_bytes(&c.inputs[0]).expect("a node buffer");
        node.construct(c.input_u32(1));
        assert_eq!(c.outputs[0], node.as_bytes(), "case {} node", c.index);
    }
}

/// `0x8332B0`: [`RegionReads::append_pending`]; node, list and old tail compared whole.
#[test]
fn fn_008332b0_append_pending() {
    let v = load(include_str!("fn_vectors/008332b0.vec"), "0x008332b0");
    for c in all(&v) {
        let (node_in, list_in, tail_in) = (&c.inputs[0], &c.inputs[1], &c.inputs[2]);
        // The tail's link names itself; the list is the sentinel.
        let tail = word(tail_in, 0x1C);
        let sentinel = word(tail_in, 0x14);
        let id = word(&c.inputs[3], 0);
        let world = World::new(sentinel.wrapping_sub(0x30)).with(tail, tail_in).with(id, node_in);
        let mut r = reads(
            BTreeMap::from([(tail, world.node(tail)), (id, RegionNode::from_bytes(node_in).expect("a node buffer"))]),
            RegionList::default(),
            world.list(word(list_in, 0), sentinel, PENDING, word(list_in, 0xC)),
            0,
            None,
        );
        r.append_pending(id);
        assert_eq!(r.pending.nodes, [tail, id], "case {} the list's order", c.index);
        let new_link = id + PENDING as u32;
        let mut node = r.nodes[&id].as_bytes().to_vec();
        assert_eq!(word(&node, PENDING), 0, "case {} next is the sentinel", c.index);
        assert_eq!(word(&node, PENDING + 4), tail, "case {} prev is the tail", c.index);
        assert_eq!(word(&node, PENDING + 8), id, "case {} owner", c.index);
        put(&mut node, PENDING, sentinel);
        put(&mut node, PENDING + 4, tail + PENDING as u32);
        put(&mut node, PENDING + 8, id);
        assert_eq!(c.outputs[0], node, "case {} node", c.index);
        let mut list = list_in.clone();
        put(&mut list, 4, new_link);
        put(&mut list, 0xC, r.pending.count);
        assert_eq!(c.outputs[1], list, "case {} list", c.index);
        let mut tail_want = tail_in.clone();
        assert_eq!(word(r.nodes[&tail].as_bytes(), PENDING), id, "case {} the tail's next", c.index);
        put(&mut tail_want, PENDING, new_link);
        assert_eq!(c.outputs[2], tail_want, "case {} tail", c.index);
    }
}

/// `0x8332F0`: [`RegionReads::set_range`]; node, file record, table and old tail compared whole.
#[test]
fn fn_008332f0_set_range() {
    let v = load(include_str!("fn_vectors/008332f0.vec"), "0x008332f0");
    let (mut with_record, mut without) = (0, 0);
    for c in all(&v) {
        let (lo, hi, node_in, size, rec_in) = (c.input_u32(0), c.input_u32(1), &c.inputs[2], c.input_u32(3), &c.inputs[4]);
        let (table_in, tail_in, table) = (&c.inputs[5], &c.inputs[6], word(&c.inputs[7], 0));
        let tail = word(tail_in, 0x10);
        let (id, parent) = (word(&c.inputs[8], 0), word(&c.inputs[8], 4));
        assert_eq!(parent != 0, !rec_in.is_empty(), "case {} record pointer", c.index);
        let world = World::new(table).with(tail, tail_in).with(id, node_in);
        let mut r = reads(
            BTreeMap::from([(tail, world.node(tail)), (id, RegionNode::from_bytes(node_in).expect("a node buffer"))]),
            world.list(word(table_in, 0x20), world.live, LIVE, word(table_in, 0x2C)),
            RegionList::default(),
            0,
            None,
        );
        let mut refs = (!rec_in.is_empty()).then(|| u16::from_le_bytes([rec_in[4], rec_in[5]]));
        r.set_range(id, parent, refs.as_mut(), lo, hi, size);
        let mut node = r.nodes[&id].as_bytes().to_vec();
        assert_eq!((word(&node, LIVE), word(&node, LIVE + 4)), (0, tail), "case {} link", c.index);
        put(&mut node, LIVE, world.live);
        put(&mut node, LIVE + 4, tail + LIVE as u32);
        assert_eq!(c.outputs[0], node, "case {} node", c.index);
        if let Some(refs) = refs {
            let mut rec = rec_in.clone();
            rec[4..6].copy_from_slice(&refs.to_le_bytes());
            assert_eq!(c.outputs[1], rec, "case {} record", c.index);
            with_record += 1;
        } else {
            without += 1;
        }
        assert_eq!(c.outputs[2], world.expect_table_live(table_in, &r.live), "case {} table", c.index);
        let mut tail_want = tail_in.clone();
        assert_eq!(word(r.nodes[&tail].as_bytes(), LIVE), id, "case {} the tail's next", c.index);
        put(&mut tail_want, LIVE, id + LIVE as u32);
        assert_eq!(c.outputs[3], tail_want, "case {} tail", c.index);
    }
    assert!(with_record > 0 && without > 0, "{with_record} with a record, {without} without");
}

impl World {
    /// [`World::expect_table`] for a function that writes only the live list.
    fn expect_table_live(&self, input: &[u8], live: &RegionList) -> Vec<u8> {
        let mut b = input.to_vec();
        let head = live.nodes.front().copied().unwrap_or(0);
        let tail = live.nodes.back().copied().unwrap_or(0);
        put(&mut b, 0x20, self.link_of(head, self.live, LIVE));
        put(&mut b, 0x24, self.link_of(tail, self.live, LIVE));
        put(&mut b, 0x2C, live.count);
        b
    }
}

/// `0x833380`: [`RegionReads::release`]: the node, its two neighbours, the table, the allocator and the slots are
/// compared whole, with the destructor and record calls.
#[test]
fn fn_00833380_release() {
    let v = load(include_str!("fn_vectors/00833380.vec"), "0x00833380");
    let (mut kept, mut freed, mut destroyed, mut pooled, mut no_alloc) = (0, 0, 0, 0, 0);
    for (row, c) in all(&v).into_iter().enumerate() {
        let (node_in, tag, before_in, after_in) = (&c.inputs[0], c.input_u32(1), &c.inputs[2], &c.inputs[3]);
        let (table_in, alloc_in, slots_in, table) = (&c.inputs[6], &c.inputs[7], &c.inputs[8], word(&c.inputs[9], 0));
        let id = word(node_in, 0x10);
        let before = word(node_in, 0xC) - LIVE as u32;
        let after = word(node_in, 0x8) - LIVE as u32;
        let world = World::new(table).with(id, node_in).with(before, before_in).with(after, after_in);
        let count = word(table_in, 0x2C);
        let live = RegionList { nodes: [before, id, after].into(), count };
        let mut r = reads(
            [before, id, after].iter().map(|&a| (a, world.node(a))).collect(),
            live,
            RegionList::default(),
            0,
            allocator(alloc_in, slots_in),
        );
        let mut io = Io::default();
        let left = r.release(id, tag, &mut io);
        assert_eq!(u32::from(left), c.output_u32(0) & 0xFFFF, "case {} AX", c.index);
        world.check_node(c, 1, id, &r, &io);
        world.check_node(c, 2, before, &r, &io);
        world.check_node(c, 3, after, &r, &io);
        // The node is still on the live list when the exe's `before` still names its link as next.
        let listed = word(&c.outputs[2], LIVE) == id + LIVE as u32;
        let order = if listed { vec![before, id, after] } else { vec![before, after] };
        assert_eq!(r.live.nodes, order, "case {} the live list's order", c.index);
        let mut table_want = table_in.clone();
        put(&mut table_want, 0x2C, r.live.count);
        assert_eq!(c.outputs[4], table_want, "case {} table", c.index);
        let (alloc_want, slots_want) = expect_allocator(alloc_in, slots_in, &r.alloc);
        assert_eq!(c.outputs[5], alloc_want, "case {} allocator", c.index);
        assert_eq!(c.outputs[6], slots_want, "case {} slots", c.index);
        assert_calls(&v, row, 7, &io, c.index);
        if left != 0 {
            kept += 1;
        } else if r.alloc.is_none() {
            no_alloc += 1;
        } else {
            freed += 1;
            if io.destroyed.is_empty() {
                pooled += 1;
            } else {
                destroyed += 1;
            }
        }
    }
    assert!(kept > 0 && freed > 0 && destroyed > 0 && pooled > 0 && no_alloc > 0, "{kept} {freed} {destroyed} {pooled} {no_alloc}");
}

/// `0x82D4B0`: [`RegionReads::create`]: the pool pop and the range, with every buffer compared whole.
#[test]
fn fn_0082d4b0_create() {
    let v = load(include_str!("fn_vectors/0082d4b0.vec"), "0x0082d4b0");
    let (mut got, mut none) = (0, 0);
    for c in all(&v) {
        let (rec_in, lo, hi, size) = (&c.inputs[0], c.input_u32(1), c.input_u32(2), c.input_u32(3));
        let (alloc_in, slots_in, table_in, tail_in) = (&c.inputs[4], &c.inputs[5], &c.inputs[10], &c.inputs[11]);
        let table = word(&c.inputs[12], 0);
        let tail = word(tail_in, 0x10);
        let mut world = World::new(table).with(tail, tail_in);
        let slot_words: Vec<u32> = (0..4).map(|i| word(slots_in, 4 * i)).collect();
        for (i, &a) in slot_words.iter().enumerate() {
            world = world.with(a, &c.inputs[6 + i]);
        }
        let mut r = reads(
            world.inputs.keys().map(|&a| (a, world.node(a))).collect(),
            world.list(word(table_in, 0x20), world.live, LIVE, word(table_in, 0x2C)),
            RegionList::default(),
            0,
            allocator(alloc_in, slots_in),
        );
        let mut refs = (!rec_in.is_empty()).then(|| u16::from_le_bytes([rec_in[4], rec_in[5]]));
        let taken = c.output_u32(0);
        let parent = word(&c.inputs[14], 0);
        let id = r.create(parent, refs.as_mut(), lo, hi, size);
        assert_eq!(id, taken, "case {} node taken", c.index);
        let (alloc_want, slots_want) = expect_allocator(alloc_in, slots_in, &r.alloc);
        assert_eq!(c.outputs[1], alloc_want, "case {} allocator", c.index);
        assert_eq!(c.outputs[2], slots_want, "case {} slots", c.index);
        if !rec_in.is_empty() {
            let mut rec = rec_in.clone();
            if id != 0 {
                rec[4..6].copy_from_slice(&refs.expect("a record").to_le_bytes());
            }
            assert_eq!(c.outputs[3], rec, "case {} record", c.index);
        }
        let io = Io::default();
        for (i, &a) in slot_words.iter().enumerate() {
            world.check_node(c, 4 + i, a, &r, &io);
        }
        assert_eq!(c.outputs[8], world.expect_table_live(table_in, &r.live), "case {} table", c.index);
        world.check_node(c, 9, tail, &r, &io);
        if id == 0 {
            none += 1;
        } else {
            got += 1;
        }
    }
    assert!(got > 0 && none > 0, "{got} taken, {none} none");
}

/// `0x82D370`: [`RegionReads::request`] through its pump: the older node waiting is read before the new one.
#[test]
fn fn_0082d370_request() {
    let v = load(include_str!("fn_vectors/0082d370.vec"), "0x0082d370");
    let (mut busy, mut older, mut newer, mut drained, mut none) = (0, 0, 0, 0, 0);
    for (row, c) in all(&v).into_iter().enumerate() {
        let (table_in, rec_in, lo, hi, size) = (&c.inputs[0], &c.inputs[1], c.input_u32(2), c.input_u32(3), c.input_u32(4));
        let (waiting_in, fresh_in, alloc_in, slots_in) = (&c.inputs[5], &c.inputs[6], &c.inputs[7], &c.inputs[8]);
        let table = word(&c.inputs[12], 0);
        let waiting = word(waiting_in, 0x10);
        let fresh = word(slots_in, 0);
        let world = World::new(table).with(waiting, waiting_in).with(fresh, fresh_in);
        let mut r = reads(
            world.inputs.keys().map(|&a| (a, world.node(a))).collect(),
            world.list(word(table_in, 0x20), world.live, LIVE, word(table_in, 0x2C)),
            world.list(word(table_in, 0x30), world.pending, PENDING, word(table_in, 0x3C)),
            word(table_in, 0x50),
            allocator(alloc_in, slots_in),
        );
        let mut io = Io { table, ..Io::default() };
        let mut refs = u16::from_le_bytes([rec_in[4], rec_in[5]]);
        let parent = word(&c.inputs[14], 0);
        let was_busy = r.in_flight != 0;
        let id = r.request(parent, Some(&mut refs), lo, hi, size, &mut io);
        assert_eq!(id, c.output_u32(0), "case {} node", c.index);
        assert_eq!(c.outputs[1], world.expect_table(table_in, &r), "case {} table", c.index);
        let mut rec = rec_in.clone();
        rec[4..6].copy_from_slice(&refs.to_le_bytes());
        assert_eq!(c.outputs[2], rec, "case {} record", c.index);
        world.check_node(c, 3, waiting, &r, &io);
        world.check_node(c, 4, fresh, &r, &io);
        let (alloc_want, slots_want) = expect_allocator(alloc_in, slots_in, &r.alloc);
        assert_eq!(c.outputs[5], alloc_want, "case {} allocator", c.index);
        assert_eq!(c.outputs[6], slots_want, "case {} slots", c.index);
        assert_calls(&v, row, 7, &io, c.index);
        match io.calls.iter().find(|(n, _)| *n == "read") {
            _ if id == 0 => none += 1,
            _ if was_busy => busy += 1,
            Some((_, a)) if a[1] == waiting => older += 1,
            Some((_, a)) if a[1] == fresh => newer += 1,
            None => drained += 1,
            Some((_, a)) => panic!("case {}: a read of 0x{:08X}", c.index, a[1]),
        }
    }
    assert!(
        busy > 0 && older > 0 && newer > 0 && drained > 0 && none > 0,
        "{busy} busy, {older} older, {newer} newer, {drained} drained, {none} none"
    );
}

/// `0x82D370` on an idle table: both lists empty, the new node linked to each sentinel and read at once.
#[test]
fn fn_0082d370_empty_first_request() {
    let v = load(include_str!("fn_vectors/0082d370_empty.vec"), "0x0082d370");
    let (mut read, mut none) = (0, 0);
    for (row, c) in all(&v).into_iter().enumerate() {
        let (table_in, rec_in, lo, hi, size) = (&c.inputs[0], &c.inputs[1], c.input_u32(2), c.input_u32(3), c.input_u32(4));
        let (fresh_in, alloc_in, slots_in) = (&c.inputs[5], &c.inputs[6], &c.inputs[7]);
        let table = word(&c.inputs[9], 0);
        let fresh = word(slots_in, 0);
        let world = World::new(table).with(fresh, fresh_in);
        let mut r = reads(
            BTreeMap::from([(fresh, world.node(fresh))]),
            world.list(word(table_in, 0x20), world.live, LIVE, word(table_in, 0x2C)),
            world.list(word(table_in, 0x30), world.pending, PENDING, word(table_in, 0x3C)),
            word(table_in, 0x50),
            allocator(alloc_in, slots_in),
        );
        assert!(r.live.nodes.is_empty() && r.pending.nodes.is_empty(), "case {} lists", c.index);
        let mut io = Io { table, ..Io::default() };
        let mut refs = u16::from_le_bytes([rec_in[4], rec_in[5]]);
        let parent = word(&c.inputs[11], 0);
        let id = r.request(parent, Some(&mut refs), lo, hi, size, &mut io);
        assert_eq!(id, c.output_u32(0), "case {} node", c.index);
        assert_eq!(c.outputs[1], world.expect_table(table_in, &r), "case {} table", c.index);
        let mut rec = rec_in.clone();
        if id != 0 {
            rec[4..6].copy_from_slice(&refs.to_le_bytes());
        }
        assert_eq!(c.outputs[2], rec, "case {} record", c.index);
        world.check_node(c, 3, fresh, &r, &io);
        let (alloc_want, slots_want) = expect_allocator(alloc_in, slots_in, &r.alloc);
        assert_eq!(c.outputs[4], alloc_want, "case {} allocator", c.index);
        assert_eq!(c.outputs[5], slots_want, "case {} slots", c.index);
        assert_calls(&v, row, 6, &io, c.index);
        if id == 0 {
            none += 1;
        } else {
            read += 1;
        }
    }
    assert!(read > 0 && none > 0, "{read} read, {none} none");
}

/// `0x82D500`: [`RegionReads::complete`] and the pump it ends in.
#[test]
fn fn_0082d500_complete() {
    let v = load(include_str!("fn_vectors/0082d500.vec"), "0x0082d500");
    for (row, c) in all(&v).into_iter().enumerate() {
        let (table_in, flying_in, waiting_in) = (&c.inputs[0], &c.inputs[1], &c.inputs[2]);
        let (alloc_in, slots_in, table) = (&c.inputs[4], &c.inputs[5], word(&c.inputs[8], 0));
        let flying = word(table_in, 0x50);
        let waiting = word(waiting_in, 0x10);
        let world = World::new(table).with(flying, flying_in).with(waiting, waiting_in);
        let mut r = reads(
            world.inputs.keys().map(|&a| (a, world.node(a))).collect(),
            world.list(word(table_in, 0x20), world.live, LIVE, word(table_in, 0x2C)),
            world.list(word(table_in, 0x30), world.pending, PENDING, word(table_in, 0x3C)),
            flying,
            allocator(alloc_in, slots_in),
        );
        let mut io = Io { table, ..Io::default() };
        r.complete(&mut io);
        assert_eq!(c.outputs[0], world.expect_table(table_in, &r), "case {} table", c.index);
        world.check_node(c, 1, flying, &r, &io);
        world.check_node(c, 2, waiting, &r, &io);
        let (alloc_want, slots_want) = expect_allocator(alloc_in, slots_in, &r.alloc);
        assert_eq!(c.outputs[3], alloc_want, "case {} allocator", c.index);
        assert_eq!(c.outputs[4], slots_want, "case {} slots", c.index);
        assert_calls(&v, row, 5, &io, c.index);
    }
}

/// [`RegionReads::pump`] on a row of either pump file. Returns (returned at once, read queued, list only drained).
fn check_pump(text: &str, clear_in_flight: bool) -> [usize; 3] {
    let v = load(text, "0x0082d3b0");
    let mut paths = [0usize; 3];
    for (row, c) in all(&v).into_iter().enumerate() {
        let (table_in, first_in, second_in) = (&c.inputs[0], &c.inputs[1], &c.inputs[2]);
        let (alloc_in, slots_in, table) = (&c.inputs[4], &c.inputs[5], word(&c.inputs[8], 0));
        let first = word(first_in, 0x10);
        let second = word(second_in, 0x10);
        let world = World::new(table).with(first, first_in).with(second, second_in);
        let mut r = reads(
            world.inputs.keys().map(|&a| (a, world.node(a))).collect(),
            world.list(word(table_in, 0x20), world.live, LIVE, word(table_in, 0x2C)),
            world.list(word(table_in, 0x30), world.pending, PENDING, word(table_in, 0x3C)),
            word(table_in, 0x50),
            allocator(alloc_in, slots_in),
        );
        let busy = r.in_flight != 0;
        let usable = [first_in, second_in].iter().any(|b| b[0x4C] == 0 && b[0x4D] == 0);
        paths[if busy { 0 } else if usable { 1 } else { 2 }] += 1;
        let mut io = Io { table, clear_in_flight, ..Io::default() };
        r.pump(&mut io);
        assert_eq!(c.outputs[0], world.expect_table(table_in, &r), "case {} table", c.index);
        world.check_node(c, 1, first, &r, &io);
        world.check_node(c, 2, second, &r, &io);
        let (alloc_want, slots_want) = expect_allocator(alloc_in, slots_in, &r.alloc);
        assert_eq!(c.outputs[3], alloc_want, "case {} allocator", c.index);
        assert_eq!(c.outputs[4], slots_want, "case {} slots", c.index);
        assert_calls(&v, row, 5, &io, c.index);
    }
    paths
}

/// `0x82D3B0`: [`RegionReads::pump`].
#[test]
fn fn_0082d3b0_pump() {
    let paths = check_pump(include_str!("fn_vectors/0082d3b0.vec"), false);
    assert!(paths.iter().all(|&n| n > 0), "busy/read/drained: {paths:?}");
}

/// `0x82D3B0` when the read call clears `+0x50` (`0x82D46A`): the node stays where it is.
#[test]
fn fn_0082d3b0_cleared_in_flight_by_the_read() {
    let paths = check_pump(include_str!("fn_vectors/0082d3b0_cleared.vec"), true);
    assert!(paths.iter().all(|&n| n > 0), "busy/read/drained: {paths:?}");
}

/// The allocator for the pool functions: the ring at `+0x7C`, `+0x128` and `+0x130`.
fn pool(alloc_in: &[u8], slots_in: &[u8]) -> RegionReads {
    reads(BTreeMap::new(), RegionList::default(), RegionList::default(), 0, allocator(alloc_in, slots_in))
}

/// `0x834850`: [`RegionReads::create_pool`] when the block can be had.
#[test]
fn fn_00834850_create_pool() {
    let [made, refused, _] = check_create_pool(include_str!("fn_vectors/00834850.vec"), 0x1000_0000);
    assert!(made > 0 && refused > 0, "{made} made, {refused} refused");
}

/// `0x834850` when the block allocator answers null.
#[test]
fn fn_00834850_nomem_create_pool() {
    let [made, _, no_block] = check_create_pool(include_str!("fn_vectors/00834850_nomem.vec"), 0);
    assert!(made == 0 && no_block > 0, "{made} made, {no_block} without a block");
}

/// [`RegionReads::create_pool`] on a row of either file. Returns (made, refused for the block already there, no block).
fn check_create_pool(text: &str, block: u32) -> [usize; 3] {
    let (mut made, mut refused, mut no_block) = (0, 0, 0);
    {
        let v = load(text, "0x00834850");
        for (row, c) in all(&v).into_iter().enumerate() {
            let alloc_in = &c.inputs[0];
            let size = u16::from_le_bytes([alloc_in[0x106], alloc_in[0x107]]);
            let slots_in = if block != 0 { c.inputs[1].clone() } else { Vec::new() };
            let mut r = if block != 0 {
                pool(alloc_in, &slots_in)
            } else {
                // The failure rows take no node: the ring is not captured.
                let a = InstanceAllocator {
                    free: Ring::new(1),
                    recycled: Ring::new(1),
                    destroy_on_release: alloc_in[0x128],
                    live: u16::from_le_bytes([alloc_in[0x130], alloc_in[0x131]]),
                    outstanding: 0,
                };
                reads(BTreeMap::new(), RegionList::default(), RegionList::default(), 0, Some(a))
            };
            assert!(size <= 4 || block == 0, "case {}: {size} nodes", c.index);
            r.pool_size = size;
            r.pool_block = word(alloc_in, 0x12C);
            let had_block = r.pool_block != 0;
            let mut io = Io { block, nodes: vec![0x00FC_4000, 0, 0x00FC_4100, 0x00FC_4200], ..Io::default() };
            if block != 0 {
                for (i, id) in [0x00FC_4000u32, 0x00FC_4100, 0x00FC_4200].into_iter().enumerate() {
                    io.contents.insert(id, c.inputs[2 + i].clone());
                }
            }
            let ok = r.create_pool(&mut io);
            assert_eq!(u32::from(ok), c.output_u32(0) & 0xFF, "case {} AL", c.index);
            let a = r.alloc.as_ref().expect("an allocator");
            let mut obj = alloc_in.clone();
            put(&mut obj, 0x12C, r.pool_block);
            obj[0x128] = a.destroy_on_release;
            obj[0x130..0x132].copy_from_slice(&a.live.to_le_bytes());
            if block != 0 {
                let (mut obj, slots) = expect_allocator(&obj, &slots_in, &r.alloc);
                put(&mut obj, 0x12C, r.pool_block);
                assert_eq!(c.outputs[1], obj, "case {} allocator", c.index);
                assert_eq!(c.outputs[2], slots, "case {} slots", c.index);
                for (i, id) in [0x00FC_4000u32, 0x00FC_4100, 0x00FC_4200].into_iter().enumerate() {
                    let want = r.nodes.get(&id).map_or_else(|| c.inputs[2 + i].clone(), |n| n.as_bytes().to_vec());
                    assert_eq!(c.outputs[3 + i], want, "case {} node {i}", c.index);
                }
                assert_calls(&v, row, 6, &io, c.index);
            } else {
                assert_eq!(c.outputs[1], obj, "case {} allocator", c.index);
                assert_calls(&v, row, 2, &io, c.index);
            }
            if ok {
                made += 1;
            } else if had_block {
                refused += 1;
            } else {
                no_block += 1;
            }
        }
    }
    [made, refused, no_block]
}

/// `0x834770`: [`RegionReads::destroy_pool`].
#[test]
fn fn_00834770_destroy_pool() {
    let v = load(include_str!("fn_vectors/00834770.vec"), "0x00834770");
    let (mut emptied, mut left_over, mut silent) = (0, 0, 0);
    for (row, c) in all(&v).into_iter().enumerate() {
        let (done, context, alloc_in, slots_in) = (c.input_u32(0), c.input_u32(1), &c.inputs[2], &c.inputs[3]);
        let mut r = pool(alloc_in, slots_in);
        r.pool_block = word(alloc_in, 0x12C);
        for i in 0..4 {
            let (address, bytes) = (word(slots_in, 4 * i), &c.inputs[4 + i]);
            if address != 0 && !bytes.is_empty() {
                r.nodes.insert(address, RegionNode::from_bytes(bytes).expect("a node buffer"));
            }
        }
        let mut io = Io::default();
        r.destroy_pool(done, context, &mut io);
        let (mut obj, slots) = expect_allocator(alloc_in, slots_in, &r.alloc);
        put(&mut obj, 0x12C, r.pool_block);
        put(&mut obj, 0x134, r.pool_done);
        put(&mut obj, 0x138, r.pool_context);
        assert_eq!(c.outputs[0], obj, "case {} allocator", c.index);
        assert_eq!(c.outputs[1], slots, "case {} slots", c.index);
        assert_calls(&v, row, 2, &io, c.index);
        if io.calls.iter().all(|(n, _)| *n != "free_block") {
            left_over += 1;
        } else if done == 0 {
            silent += 1;
        } else {
            emptied += 1;
        }
    }
    assert!(emptied > 0 && left_over > 0 && silent > 0, "{emptied} emptied, {left_over} with nodes out, {silent} without callback");
}

/// The port alone: three requests are read in the order they were asked for, whatever their file records, and only one is
/// in flight at a time.
#[test]
fn requests_are_read_one_at_a_time_in_request_order() {
    let alloc = InstanceAllocator { free: Ring::new(4), recycled: Ring::new(1), destroy_on_release: 0, live: 0, outstanding: 0 };
    let mut r = reads(BTreeMap::new(), RegionList::default(), RegionList::default(), 0, Some(alloc));
    r.pool_size = 4;
    let mut io = Io { block: 0x1000_0000, nodes: vec![10, 11, 12, 13], ..Io::default() };
    for id in 10..14 {
        io.contents.insert(id, vec![0; REGION_NODE_SIZE]);
    }
    assert!(r.create_pool(&mut io));
    io.calls.clear();
    let asked: Vec<u32> = [3u32, 2, 1].iter().map(|&record| r.request(record, None, 0, 0, 0x800, &mut io)).collect();
    let read_order = |io: &Io| io.calls.iter().filter(|(n, _)| *n == "read").map(|(_, a)| a[1]).collect::<Vec<_>>();
    assert_eq!(read_order(&io), asked[..1], "one in flight");
    r.complete(&mut io);
    assert_eq!(read_order(&io), asked[..2]);
    r.complete(&mut io);
    r.complete(&mut io);
    assert_eq!(read_order(&io), asked);
    assert_eq!((r.in_flight, r.pending.count), (0, 0));
}
