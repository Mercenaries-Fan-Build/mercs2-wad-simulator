//! Exe functions of the audio crate's list `r2_voice` (the instance allocator's ring FIFOs and the release / recycle that
//! use them) against the exe's own bytes: each test reads the vectors file `mercs2_probe fn-vectors` wrote for the
//! function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the same inputs to the port's item, and compares
//! every captured output bit for bit.

mod support {
    use mercs2_audio::voice::Ring;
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

    pub fn put_word(b: &mut [u8], off: usize, v: u32) {
        b[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }

    /// The ring whose base (`count` word) is at `base` of `obj`, with the slot words of `slots`.
    pub fn ring_at(obj: &[u8], base: usize, slots: &[u8]) -> Ring {
        Ring {
            count: word(obj, base) as i32,
            cap: word(obj, base + 4) as i32,
            full: obj[base + 8],
            head: word(obj, base + 0xC) as i32,
            tail: word(obj, base + 0x10) as i32,
            data: (0..slots.len() / 4).map(|i| word(slots, i * 4)).collect(),
        }
    }

    /// Write a ring's fields back over `obj` (not the data pointer) and its slots over `slots`.
    pub fn store_ring(ring: &Ring, obj: &mut [u8], base: usize, slots: &mut [u8]) {
        put_word(obj, base, ring.count as u32);
        put_word(obj, base + 4, ring.cap as u32);
        obj[base + 8] = ring.full;
        put_word(obj, base + 0xC, ring.head as u32);
        put_word(obj, base + 0x10, ring.tail as u32);
        for (i, w) in ring.data.iter().enumerate() {
            put_word(slots, i * 4, *w);
        }
    }

    /// Which of the pop's three paths a ring takes.
    pub fn pop_path(r: &Ring) -> usize {
        if r.full != 0 {
            0
        } else if r.tail == r.head {
            1
        } else {
            2
        }
    }
}

use mercs2_audio::voice::{InstanceAllocator, Ring};
use support::{load, pop_path, put_word, returned, ring_at, store_ring, word};

/// A ring pop through a vectors file whose first argument holds the ring at `base` and whose second is the slots: eax, the
/// object and the slots are compared whole. Returns how many cases took each path (full, empty, plain).
fn check_pop(text: &str, function: &str, base: usize) -> [usize; 3] {
    let v = load(text, function);
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let mut paths = [0usize; 3];
    for c in ok {
        let mut obj = c.inputs[0].clone();
        let mut slots = c.inputs[1].clone();
        let mut ring = ring_at(&obj, base, &slots);
        paths[pop_path(&ring)] += 1;
        let got = ring.pop();
        store_ring(&ring, &mut obj, base, &mut slots);
        assert_eq!(got, c.output_u32(0), "case {} popped value", c.index);
        assert_eq!(c.outputs[1], obj, "case {} object", c.index);
        assert_eq!(c.outputs[2], slots, "case {} slots", c.index);
    }
    assert!(paths.iter().all(|&n| n > 0), "paths full/empty/plain: {paths:?}");
    paths
}

/// `0x8344F0`: the ring at `+4` of the allocator, popped.
#[test]
fn fn_008344f0_ring_pop_at_4() {
    check_pop(include_str!("fn_vectors/008344f0.vec"), "0x008344f0", 4);
}

/// `0x834520`: the ring at `+0x4C`, popped.
#[test]
fn fn_00834520_ring_pop_at_4c() {
    check_pop(include_str!("fn_vectors/00834520.vec"), "0x00834520", 0x4C);
}

/// `0x834610`: the ring at `+0x94`, popped.
#[test]
fn fn_00834610_ring_pop_at_94() {
    check_pop(include_str!("fn_vectors/00834610.vec"), "0x00834610", 0x94);
}

/// `0x834720`: the ring at `+0xC4`, popped.
#[test]
fn fn_00834720_ring_pop_at_c4() {
    check_pop(include_str!("fn_vectors/00834720.vec"), "0x00834720", 0xC4);
}

/// `0x834550`: the region node ring at `+0x7C` popped through [`InstanceAllocator::pop_free`]; the allocator's other fields stay
/// as the exe left them (compared whole).
#[test]
fn fn_00834550_pop_free() {
    let v = load(include_str!("fn_vectors/00834550.vec"), "0x00834550");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let mut paths = [0usize; 3];
    for c in ok {
        let mut obj = c.inputs[0].clone();
        let mut slots = c.inputs[1].clone();
        let free = ring_at(&obj, 0x7C, &slots);
        paths[pop_path(&free)] += 1;
        let mut alloc = InstanceAllocator {
            free,
            recycled: Ring::new(1),
            destroy_on_release: obj[0x128],
            live: u32::from_le_bytes([obj[0x130], obj[0x131], 0, 0]) as u16,
            outstanding: word(&obj, 0x148),
        };
        let got = alloc.pop_free();
        store_ring(&alloc.free, &mut obj, 0x7C, &mut slots);
        assert_eq!(got, c.output_u32(0), "case {} popped value", c.index);
        assert_eq!(c.outputs[1], obj, "case {} allocator", c.index);
        assert_eq!(c.outputs[2], slots, "case {} slots", c.index);
    }
    assert!(paths.iter().all(|&n| n > 0), "paths full/empty/plain: {paths:?}");
}

/// `0x834930`: the ring push; the dropped slot, the object and the slots are compared whole.
#[test]
fn fn_00834930_ring_push() {
    let v = load(include_str!("fn_vectors/00834930.vec"), "0x00834930");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let (mut dropped, mut plain, mut met) = (0, 0, 0);
    for c in ok {
        let mut obj = c.inputs[0].clone();
        let mut slots = c.inputs[1].clone();
        let value = word(&c.inputs[2], 0);
        let mut ring = ring_at(&obj, 0, &slots);
        let was_full = ring.full != 0;
        let got = ring.push(value);
        if was_full {
            dropped += 1;
        } else {
            plain += 1;
        }
        if ring.full != 0 {
            met += 1;
        }
        store_ring(&ring, &mut obj, 0, &mut slots);
        assert_eq!(got, c.output_u32(0), "case {} dropped value", c.index);
        assert_eq!(c.outputs[1], obj, "case {} ring", c.index);
        assert_eq!(c.outputs[2], slots, "case {} slots", c.index);
    }
    assert!(dropped > 0 && plain > 0 && met > 0, "{dropped} dropping, {plain} plain, {met} ending full");
}

/// The calls a stub recorded: per call the stub index, the return address, then one word per declared argument.
fn calls(raw: &[u8], args_per_call: usize) -> Vec<Vec<u32>> {
    let n = word(raw, 0) as usize;
    let stride = 8 + 4 * args_per_call;
    (0..n)
        .map(|i| {
            let at = 4 + i * stride;
            (0..args_per_call).map(|a| word(raw, at + 8 + 4 * a)).collect()
        })
        .collect()
}

/// `0x8345C0`: [`InstanceAllocator::release`]: the region node is destroyed (the exe's vtable-slot-0 call with 1, the
/// closure here) and `live` drops by one, or it goes onto the region node ring. The allocator and slots are compared
/// whole, and the stub's recorded calls are the closure's.
#[test]
fn fn_008345c0_release() {
    let v = load(include_str!("fn_vectors/008345c0.vec"), "0x008345c0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let (mut null, mut destroyed, mut pushed) = (0, 0, 0);
    for c in ok {
        let mut obj = c.inputs[0].clone();
        let mut slots = c.inputs[1].clone();
        let instance = word(&obj, 0x140);
        let mut alloc = InstanceAllocator {
            free: ring_at(&obj, 0x7C, &slots),
            recycled: Ring::new(1),
            destroy_on_release: obj[0x128],
            live: u16::from_le_bytes([obj[0x130], obj[0x131]]),
            outstanding: word(&obj, 0x148),
        };
        let mut destroyed_with = Vec::new();
        alloc.release(instance, &mut |i| destroyed_with.push(i));
        store_ring(&alloc.free, &mut obj, 0x7C, &mut slots);
        obj[0x130..0x132].copy_from_slice(&alloc.live.to_le_bytes());
        assert_eq!(c.outputs[0], obj, "case {} allocator", c.index);
        assert_eq!(c.outputs[1], slots, "case {} slots", c.index);
        let exe_calls = calls(&c.outputs[2], 2);
        let want: Vec<Vec<u32>> = destroyed_with.iter().map(|&i| vec![i, 1]).collect();
        assert_eq!(exe_calls, want, "case {} destroy calls", c.index);
        if instance == 0 {
            null += 1;
        } else if !destroyed_with.is_empty() {
            destroyed += 1;
        } else {
            pushed += 1;
        }
    }
    assert!(null > 0 && destroyed > 0 && pushed > 0, "{null} null, {destroyed} destroyed, {pushed} pushed");
}

/// `0x8346E0`, the allocator's half: [`InstanceAllocator::recycle`]. The allocator (`outstanding` and the ring at
/// `+0xAC`) and the slots are compared whole. The node's own list unlink (`+0x24` cleared, `prev +4 = next`, `next +0 =
/// prev`) is the node's memory, not the port's: the test checks the exe did it exactly when `recycle` says to unlink,
/// and left node, prev and next untouched otherwise.
#[test]
fn fn_008346e0_recycle_allocator_half() {
    let v = load(include_str!("fn_vectors/008346e0.vec"), "0x008346e0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let (mut null, mut unlinked, mut kept) = (0, 0, 0);
    for c in ok {
        let mut obj = c.inputs[0].clone();
        let mut slots = c.inputs[2].clone();
        let node = word(&obj, 0x14C);
        let mut alloc = InstanceAllocator {
            free: Ring::new(1),
            recycled: ring_at(&obj, 0xAC, &slots),
            destroy_on_release: 0,
            live: 0,
            outstanding: word(&obj, 0x148),
        };
        let unlink = alloc.recycle(node);
        store_ring(&alloc.recycled, &mut obj, 0xAC, &mut slots);
        put_word(&mut obj, 0x148, alloc.outstanding);
        assert_eq!(c.outputs[0], obj, "case {} allocator", c.index);
        assert_eq!(c.outputs[2], slots, "case {} slots", c.index);
        if node == 0 {
            null += 1;
            continue;
        }
        let (mut want_node, mut want_prev, mut want_next) = (c.inputs[1].clone(), c.inputs[3].clone(), c.inputs[4].clone());
        if unlink {
            let (prev, next) = (word(&want_node, 0x1C), word(&want_node, 0x20));
            put_word(&mut want_node, 0x24, 0);
            put_word(&mut want_prev, 4, next);
            put_word(&mut want_next, 0, prev);
            unlinked += 1;
        } else {
            kept += 1;
        }
        assert_eq!(c.outputs[1], want_node, "case {} node", c.index);
        assert_eq!(c.outputs[3], want_prev, "case {} prev", c.index);
        assert_eq!(c.outputs[4], want_next, "case {} next", c.index);
    }
    assert!(null > 0 && unlinked > 0 && kept > 0, "{null} null, {unlinked} unlinked, {kept} kept");
}
