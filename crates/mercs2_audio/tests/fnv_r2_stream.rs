//! Exe functions of the audio crate's job `r2_stream` against the exe's own bytes: each test reads the vectors file
//! `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the same inputs
//! to the port's item that does the function's work, and compares every captured output bit for bit.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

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

    /// The little-endian word at `off` of a captured buffer.
    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// A captured `calls` output: `u32 count`, then per call `u32 stub index, u32 return address` and one word for each
    /// argument the stub declares (`words`, the same for every stub of the spec). Each call is `(stub, return, args)`.
    pub fn calls(b: &[u8], words: usize) -> Vec<(u32, u32, Vec<u32>)> {
        let n = word(b, 0) as usize;
        let mut at = 4;
        let mut out = Vec::new();
        for _ in 0..n {
            let (stub, ret) = (word(b, at), word(b, at + 4));
            let args = (0..words).map(|i| word(b, at + 8 + 4 * i)).collect();
            at += 8 + 4 * words;
            out.push((stub, ret, args));
        }
        assert_eq!(at, b.len(), "the calls output holds exactly its calls");
        out
    }
}

use mercs2_audio::stream::{create_request, insert_index, ReadArgs, ReadDescriptor, ReadNode};
use std::collections::VecDeque;
use support::{calls, load, returned, word};

/// The value the spec's allocator stub (`0x008445B0`) answers.
const ALLOC_ANSWER: u32 = 0x1234_5600;

/// The queue the specs build: three nodes in the order of the list.
fn queue_of(inputs: &[Vec<u8>]) -> VecDeque<ReadNode> {
    inputs.iter().map(|b| ReadNode::from_bytes(b).expect("a node is 0x38 bytes")).collect()
}

/// What `FUN_00826F90` does to the list words, given where the port puts the node (`at`) and the node's own link address:
/// the new node's link is `{succ, pred, owner}`, the predecessor's next word and the successor's prev word point at it,
/// and the head's count word goes up by one. `q`, `n0`, `n1`, `n2` are the buffers before the call; returns them after.
fn relink(at: usize, new_link: u32, q: &[u8], n: [&[u8]; 3]) -> (Vec<u8>, [Vec<u8>; 3], u32, u32) {
    // The links as addresses: the head's next word is node 0's link, node 0's next is node 1's, node 1's is node 2's, and
    // node 2's next is the head's own link.
    let node_links = [word(q, 8), word(n[0], 0x2C), word(n[1], 0x2C)];
    let head = word(n[2], 0x2C);
    let (mut qo, mut no) = (q.to_vec(), [n[0].to_vec(), n[1].to_vec(), n[2].to_vec()]);
    let succ = if at < 3 { node_links[at] } else { head };
    let pred = if at == 0 { head } else { node_links[at - 1] };
    // The predecessor's next word: the head's (q +8) for the first place, else node `at - 1`'s `+0x2C`.
    if at == 0 {
        qo[8..12].copy_from_slice(&new_link.to_le_bytes());
    } else {
        no[at - 1][0x2C..0x30].copy_from_slice(&new_link.to_le_bytes());
    }
    // The successor's prev word: node `at`'s `+0x30`, or the head's (q +0x0C) for the last place.
    if at < 3 {
        no[at][0x30..0x34].copy_from_slice(&new_link.to_le_bytes());
    } else {
        qo[0x0C..0x10].copy_from_slice(&new_link.to_le_bytes());
    }
    let count = word(&qo, 0x14).wrapping_add(1);
    qo[0x14..0x18].copy_from_slice(&count.to_le_bytes());
    (qo, no, succ, pred)
}

/// `0x826E60`: the node filled from its six stack words and the buffer register, the buffer allocated when none is given.
/// The port's [`ReadNode::init`] runs on the exe's node bytes; the node is compared whole, and the allocator is called
/// (with the same size) exactly when the exe calls its allocator.
#[test]
fn fn_00826e60_read_node_init() {
    let v = load(include_str!("fn_vectors/00826e60.vec"), "0x00826e60");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let (mut given, mut allocated, mut low_bits, mut flag_other) = (0, 0, 0, 0);
    for c in ok {
        let buffer = c.input_u32(0);
        let mut node = ReadNode::from_bytes(&c.inputs[1]).expect("node");
        let args = ReadArgs {
            handle: c.input_u32(2),
            offset_lo: c.input_u32(3),
            offset_hi: c.input_u32(4),
            size: c.input_u32(5),
            priority: c.input_u32(6) as u8,
            flag: c.input_u32(7) as u8,
        };
        let mut asked = Vec::new();
        node.init(buffer, &args, |size| {
            asked.push(size);
            ALLOC_ANSWER
        });
        assert_eq!(node.as_bytes().as_slice(), c.outputs[0].as_slice(), "case {} node", c.index);
        let exe_calls = calls(&c.outputs[2], 1);
        let exe_sizes: Vec<u32> = exe_calls.iter().map(|(_, _, a)| a[0]).collect();
        assert_eq!(asked, exe_sizes, "case {} allocator calls", c.index);
        if buffer == 0 {
            allocated += 1;
            if args.offset_lo & 0x7FF != 0 {
                low_bits += 1;
            }
        } else {
            given += 1;
        }
        if c.inputs[1][0x21] & 0xFE != 0 {
            flag_other += 1;
        }
    }
    assert!(given > 0 && allocated > 0 && low_bits > 0 && flag_other > 0, "{given} given, {allocated} allocated, {low_bits} low bits, {flag_other} flag bytes with other bits");
}

/// `0x826F90`: where the node goes in the queue and the list words it writes. The port's [`insert_index`] on the exe's
/// three queued nodes gives the place; the exe's captured list words (the node's link, the predecessor's next word, the
/// successor's prev word, the count) are those of that place, and the node is otherwise as it came in with its clock word 0.
#[test]
fn fn_00826f90_insert_by_priority() {
    let v = load(include_str!("fn_vectors/00826f90.vec"), "0x00826f90");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let mut places = [0usize; 4];
    for c in ok {
        let (new_in, q, n0, n1, n2) = (&c.inputs[0], &c.inputs[1], &c.inputs[2], &c.inputs[3], &c.inputs[4]);
        let new = ReadNode::from_bytes(new_in).expect("node");
        let queue = queue_of(&[n0.clone(), n1.clone(), n2.clone()]);
        let at = insert_index(&queue, &new);
        places[at] += 1;
        let out_new = &c.outputs[0];
        let own = word(out_new, 0x34);
        let new_link = own.wrapping_add(0x2C);
        let (qo, no, succ, pred) = relink(at, new_link, q, [n0, n1, n2]);
        let mut want_new = new_in.clone();
        want_new[0x24..0x28].copy_from_slice(&0u32.to_le_bytes());
        want_new[0x2C..0x30].copy_from_slice(&succ.to_le_bytes());
        want_new[0x30..0x34].copy_from_slice(&pred.to_le_bytes());
        want_new[0x34..0x38].copy_from_slice(&own.to_le_bytes());
        assert_eq!(out_new, &want_new, "case {} new node (place {at})", c.index);
        assert_eq!(&c.outputs[1], &qo, "case {} head (place {at})", c.index);
        for (i, want) in no.iter().enumerate() {
            assert_eq!(&c.outputs[2 + i], want, "case {} node {i} (place {at})", c.index);
        }
        let exe_calls = calls(&c.outputs[5], 1);
        assert_eq!(exe_calls.len(), 1, "case {} wakes the worker once", c.index);
        assert_eq!((exe_calls[0].0, exe_calls[0].1, exe_calls[0].2[0]), (0, 0x0082_6FF6, 0x60C), "case {} event call", c.index);
    }
    assert!(places.iter().all(|&n| n > 0), "every place reached: {places:?}");
}

/// `0x606D70`: the descriptor's handle (through the file record), offset words, size and buffer become the arguments of the
/// request call `0x8273F0` (priority 0, flag 0, the stream system object first), and the node it answers goes to the table
/// object's `+0xF8`. The port's [`ReadDescriptor::args`] on the exe's descriptor gives the call's arguments; the exe's
/// table object is compared whole (only `+0xF8` changes) and [`ReadDescriptor::request`] queues the same read.
#[test]
fn fn_00606d70_read_request() {
    let v = load(include_str!("fn_vectors/00606d70.vec"), "0x00606d70");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    for c in ok {
        let (this, desc, record, system) = (&c.inputs[0], &c.inputs[1], &c.inputs[2], &c.inputs[3]);
        let d = ReadDescriptor {
            handle: word(record, 8),
            offset_lo: word(desc, 0x38),
            offset_hi: word(desc, 0x3C),
            size: word(desc, 0x44),
            buffer: word(desc, 0x48),
        };
        let (args, buffer) = d.args();
        let exe_calls = calls(&c.outputs[1], 8);
        assert_eq!(exe_calls.len(), 1, "case {} one request call", c.index);
        let want = [args.handle, word(system, 0), args.offset_lo, args.offset_hi, args.size, u32::from(args.priority), buffer, u32::from(args.flag)];
        assert_eq!(exe_calls[0].2, want, "case {} request arguments", c.index);
        assert_eq!(exe_calls[0].1, 0x0060_6DAD, "case {} returns after the call", c.index);
        let mut want_this = this.clone();
        want_this[0xF8..0xFC].copy_from_slice(&0x0C00_0000u32.to_le_bytes());
        assert_eq!(&c.outputs[0], &want_this, "case {} table object", c.index);
        let mut queue = VecDeque::new();
        let at = d.request(&mut queue, |_| ALLOC_ANSWER);
        assert_eq!((at, queue.len(), queue[0].handle()), (0, 1, d.handle & 0x7FFF_FFFF), "case {} queued read", c.index);
    }
}

/// `0x8273F0` with its tail `0x82742D`: the request made, filled and queued. The port's [`create_request`] on the exe's
/// queue gives the node (its bytes before the link words), its place and the list words; the exe's allocator, and for a
/// buffer of 0 `FUN_008445B0`, are called with the sizes the port's allocator closures are.
#[test]
fn fn_008273f0_create_request() {
    let v = load(include_str!("fn_vectors/008273f0.vec"), "0x008273f0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let mut places = [0usize; 4];
    for c in ok {
        let handle = c.input_u32(0);
        let (q, n0, n1, n2) = (&c.inputs[1], &c.inputs[8], &c.inputs[9], &c.inputs[10]);
        let args = ReadArgs {
            handle,
            offset_lo: c.input_u32(2),
            offset_hi: c.input_u32(3),
            size: c.input_u32(4),
            priority: c.input_u32(5) as u8,
            flag: c.input_u32(7) as u8,
        };
        let buffer = c.input_u32(6);
        let mut queue = queue_of(&[n0.clone(), n1.clone(), n2.clone()]);
        let mut asked = Vec::new();
        let at = create_request(&mut queue, &args, buffer, |size| {
            asked.push(size);
            ALLOC_ANSWER
        });
        places[at] += 1;
        assert_eq!(queue.len(), 4);
        let new_link = 0x0C00_0000 + 0x2C;
        let (qo, no, succ, pred) = relink(at, new_link, q, [n0, n1, n2]);
        let mut want_node = queue[at].as_bytes().to_vec();
        want_node[0x2C..0x30].copy_from_slice(&succ.to_le_bytes());
        want_node[0x30..0x34].copy_from_slice(&pred.to_le_bytes());
        want_node[0x34..0x38].copy_from_slice(&0x0C00_0000u32.to_le_bytes());
        assert_eq!(c.output_u32(0), 0x0C00_0000, "case {} the node the exe returns", c.index);
        assert_eq!(&c.outputs[5], &want_node, "case {} node (place {at})", c.index);
        assert_eq!(&c.outputs[1], &qo, "case {} head (place {at})", c.index);
        for (i, want) in no.iter().enumerate() {
            assert_eq!(&c.outputs[2 + i], want, "case {} node {i} (place {at})", c.index);
        }
        // Calls: stub 0 wakes the worker (one word), stub 1 is the buffer allocator (one word); the words differ in
        // number, so read the list by its own layout.
        let b = &c.outputs[6];
        let n = word(b, 0) as usize;
        let mut pos = 4;
        let (mut wakes, mut alloc_sizes) = (0, Vec::new());
        for _ in 0..n {
            let (stub, ret) = (word(b, pos), word(b, pos + 4));
            let arg = word(b, pos + 8);
            pos += 12;
            match stub {
                0 => {
                    assert_eq!((ret, arg), (0x0082_6FF6, 0x60C), "case {} event call", c.index);
                    wakes += 1;
                }
                1 => alloc_sizes.push(arg),
                other => panic!("case {} stub {other}", c.index),
            }
        }
        assert_eq!(pos, b.len());
        assert_eq!(wakes, 1, "case {} wakes the worker once", c.index);
        assert_eq!(alloc_sizes, asked, "case {} buffer allocator calls", c.index);
    }
    assert!(places.iter().all(|&n| n > 0), "every place reached: {places:?}");
}
