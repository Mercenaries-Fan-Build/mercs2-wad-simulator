//! Job `w_voice_fifo`: the ring constructor `0x834988` (entered through the splice `0x834980`) and the sound instance
//! pop `0x834660` against the exe's bytes, and `VoicePool` handing slots out and taking them back through the `+0xAC`
//! instance ring as `0x834660` / `0x8346E0` do.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    pub fn returned(v: &Vectors) -> (Vec<&Case>, usize) {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        let other = v.cases.len() - ok.len();
        (ok, other)
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }
}

use mercs2_audio::voice::{InstanceAllocator, InstanceState, Ring, VoiceId, VoicePool, VoiceRequest};
use support::{load, returned, word};

fn put(b: &mut [u8], off: usize, v: u32) {
    b[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

/// `0x834980` -> `0x834988`: the ring the exe builds for a given capacity, compared field by field with `Ring::new`: count,
/// capacity, full byte, head, tail, the three padding bytes after `full` (untouched), the block's slots (0 for slots
/// `0..cap`, the fill byte beyond) and the one allocator call (size = cap * 4, align 0x10). Cases: caps 1, 2, 5, 8 and
/// the signed edge 0, -1, -3 (no slots written, cap kept).
#[test]
fn fn_00834980_ring_ctor() {
    let v = load(include_str!("fn_vectors/00834980.vec"), "0x00834980");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let mut caps = Vec::new();
    for c in ok {
        let cap = word(&c.inputs[0], 0) as i32;
        caps.push(cap);
        // `Ring::new` allocates `cap` words: a capacity past the captured block (16 slots) is a damaged row.
        assert!(cap <= (c.inputs[2].len() / 4) as i32, "case {} capacity {cap} past the block", c.index);
        let ring = Ring::new(cap);
        let obj = &c.outputs[1];
        assert_eq!(ring.count, word(obj, 0) as i32, "case {} count", c.index);
        assert_eq!(ring.cap, word(obj, 4) as i32, "case {} cap", c.index);
        assert_eq!(ring.full, obj[8], "case {} full", c.index);
        assert_eq!(&obj[9..12], &c.inputs[1][9..12], "case {} padding untouched", c.index);
        assert_eq!(ring.head, word(obj, 0xC) as i32, "case {} head", c.index);
        assert_eq!(ring.tail, word(obj, 0x10) as i32, "case {} tail", c.index);
        let blk = &c.outputs[2];
        for i in 0..blk.len() / 4 {
            let want = ring.data.get(i).copied().unwrap_or(word(&c.inputs[2], i * 4));
            assert_eq!(want, word(blk, i * 4), "case {} slot {}", c.index, i);
        }
        assert_eq!(ring.data.len(), cap.max(0) as usize, "case {} slot count", c.index);
        // calls: count, then (stub index, return address, size, align) per call
        let calls = &c.outputs[3];
        assert_eq!(word(calls, 0), 1, "case {} one allocator call", c.index);
        assert_eq!(word(calls, 12), (cap as u32).wrapping_mul(4), "case {} allocation size", c.index);
        assert_eq!(word(calls, 16), 0x10, "case {} allocation alignment", c.index);
    }
    assert_eq!(caps, vec![1, 2, 5, 8, 0, -1, -3]);
}

fn req() -> VoiceRequest {
    VoiceRequest::default()
}

/// `0x834660`, the allocator's half: [`InstanceAllocator::pop_instance`]. The popped value, the allocator (the ring at
/// `+0xAC` and `outstanding`) and the slots are compared whole. The instance's writes (`+0x84` = -1.0, its `+0x1C` list
/// node) and the list links are not the port's memory: the test checks the exe made them exactly when `pop_instance`
/// handed out a non-null instance, and left the instances and the list untouched otherwise.
#[test]
fn fn_00834660_pop_instance_allocator_half() {
    let v = load(include_str!("fn_vectors/00834660.vec"), "0x00834660");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let (mut full, mut empty, mut plain, mut null) = (0, 0, 0, 0);
    for c in ok {
        let mut obj = c.inputs[0].clone();
        let mut slots = c.inputs[1].clone();
        let cap = word(&obj, 0xB0) as i32;
        assert!(cap > 0 && cap as usize <= slots.len() / 4, "case {} capacity {cap} past the slots", c.index);
        let ring = Ring {
            count: word(&obj, 0xAC) as i32,
            cap,
            full: obj[0xB4],
            head: word(&obj, 0xB8) as i32,
            tail: word(&obj, 0xBC) as i32,
            data: (0..slots.len() / 4).map(|i| word(&slots, i * 4)).collect(),
        };
        let was_empty = ring.full == 0 && ring.head == ring.tail;
        match (ring.full != 0, was_empty) {
            (true, _) => full += 1,
            (false, true) => empty += 1,
            (false, false) => plain += 1,
        }
        let mut alloc = InstanceAllocator {
            free: Ring::new(0),
            recycled: ring,
            destroy_on_release: obj[0x128],
            live: u16::from_le_bytes([obj[0x130], obj[0x131]]),
            outstanding: word(&obj, 0x148),
        };
        let got = alloc.pop_instance();
        assert_eq!(got, c.output_u32(0), "case {} popped instance", c.index);

        let r = &alloc.recycled;
        put(&mut obj, 0xAC, r.count as u32);
        obj[0xB4] = r.full;
        put(&mut obj, 0xB8, r.head as u32);
        put(&mut obj, 0xBC, r.tail as u32);
        for (i, w) in r.data.iter().enumerate() {
            put(&mut slots, i * 4, *w);
        }
        put(&mut obj, 0x148, alloc.outstanding);

        let mut insts = c.inputs[2].clone();
        let mut inst2 = c.inputs[3].clone();
        let mut first = c.inputs[4].clone();
        if got != 0 {
            // The list head's address (`alloc + 0x13C`) is held at `+0x100` of the case's allocator.
            let list = word(&obj, 0x100);
            let node = got.wrapping_add(0x1C);
            // Which buffer holds the popped instance: slot 2's own, else 0x90 bytes per slot of `insts`.
            let (buf, at) = if got == word(&c.inputs[1], 8) {
                (&mut inst2, 0)
            } else {
                let slot = (0..8).find(|i| word(&c.inputs[1], i * 4) == got);
                (&mut insts, slot.expect("the popped instance is in a slot") * 0x90)
            };
            put(buf, at + 0x84, (-1.0f32).to_bits());
            put(buf, at + 0x1C, list);
            put(buf, at + 0x20, word(&obj, 0x140));
            put(buf, at + 0x24, got);
            put(&mut obj, 0x140, node);
            put(&mut first, 0, node);
        } else if !was_empty {
            null += 1;
        }
        assert_eq!(c.outputs[1], obj, "case {} allocator", c.index);
        assert_eq!(c.outputs[2], slots, "case {} slots", c.index);
        assert_eq!(c.outputs[3], insts, "case {} instances", c.index);
        // The null case passes no second instance buffer.
        if !inst2.is_empty() {
            assert_eq!(c.outputs[4], inst2, "case {} slot 2's instance", c.index);
        }
        assert_eq!(c.outputs[5], first, "case {} first list node", c.index);
    }
    assert!(full > 0 && empty > 0 && plain > 0 && null > 0, "{full} full, {empty} empty, {plain} plain, {null} null");
}

/// Stop a voice and tick until it is back on the instance ring (Stopping -> Detaching -> Reaped -> Free).
fn release(pool: &mut VoicePool, id: VoiceId) {
    pool.stop(id, false);
    for _ in 0..3 {
        pool.tick(0.01);
    }
}

/// The ids come out in the order they went in: the exe pops the `+0xAC` ring at its head (`0x834660`) and a released
/// instance goes to its tail (`0x8346E0`). Fresh pool: 0, 1, 2, 3 (`0x833E80` pushes the instances in creation order).
/// After slot 2 and then slot 0 are released, the next acquires are 2 then 0, not the lowest free index.
#[test]
fn pool_hands_out_in_release_order() {
    let mut pool = VoicePool::new(4);
    let ids: Vec<u32> = (0..4).map(|_| pool.acquire(&req()).map(|v| v.0).unwrap_or(u32::MAX)).collect();
    assert_eq!(ids, vec![0, 1, 2, 3]);
    release(&mut pool, VoiceId(2));
    release(&mut pool, VoiceId(0));
    assert_eq!(pool.acquire(&req()), Some(VoiceId(2)));
    assert_eq!(pool.acquire(&req()), Some(VoiceId(0)));
    // every slot is owned again: an equal-priority request is dropped
    assert_eq!(pool.acquire(&req()), None);
}

/// A `Free` slot is on the ring already, so a signal, a stop or a mutable borrow naming it must change nothing: taken
/// out of `Free` it would be reaped and pushed a second time (on a full ring that loses another slot, and two acquires
/// get the same one).
#[test]
fn free_slot_cannot_be_put_on_the_ring_twice() {
    type Poke = fn(&mut VoicePool);
    let pokes: [(&str, Poke); 4] = [
        ("mark_finished", |p| p.mark_finished(VoiceId(2))),
        ("mark_maxdist", |p| p.mark_maxdist(VoiceId(2))),
        // the write `AudioEngine::pause_sound` makes
        ("pause", |p| {
            if let Some(v) = p.get_mut(VoiceId(2)) {
                v.state = InstanceState::Paused;
            }
        }),
        ("stop", |p| p.stop(VoiceId(2), false)),
    ];
    for (name, poke) in pokes {
        let mut pool = VoicePool::new(4);
        poke(&mut pool);
        // a pause followed by a stop was the second way out of `Free`
        pool.stop(VoiceId(2), false);
        assert_eq!(pool.get(VoiceId(2)).map(|v| v.state), Some(InstanceState::Free), "{name}");
        for _ in 0..4 {
            pool.tick(0.01);
        }
        let got: Vec<_> = (0..5).map(|_| pool.acquire(&req()).map(|v| v.0)).collect();
        assert_eq!(got, vec![Some(0), Some(1), Some(2), Some(3), None], "{name}");
    }
}

/// A steal reuses the victim's own slot and leaves the ring alone: a slot released afterwards is the next one out.
#[test]
fn steal_does_not_touch_the_instance_ring() {
    let mut pool = VoicePool::new(2);
    let a = pool.acquire(&VoiceRequest { priority: 10, ..req() });
    let b = pool.acquire(&VoiceRequest { priority: 50, ..req() });
    assert_eq!((a, b), (Some(VoiceId(0)), Some(VoiceId(1))));
    // full: the lowest-priority voice (slot 0) is stolen
    assert_eq!(pool.acquire(&VoiceRequest { priority: 90, ..req() }), Some(VoiceId(0)));
    release(&mut pool, VoiceId(1));
    assert_eq!(pool.acquire(&VoiceRequest { priority: 1, ..req() }), Some(VoiceId(1)));
}

/// 200 steps of acquire / release against a model built from the exe-tested ring items: `Ring::new(cap)` filled by
/// `Ring::push` with 1..=cap in order (`0x833E80`'s loop), `Ring::pop` for each acquire (`0x834660`) and `Ring::push` for
/// each release (`0x8346E0`). The model stands in for the exe's pool because the exe's pool is not callable from a
/// vectors file (its instances come from `0x833720`); `Ring::push` is compared with the exe's bytes in `fnv_r2_voice`,
/// and the `+0xAC` pop above.
#[test]
fn pool_matches_ring_model_over_a_sequence() {
    let cap = 6usize;
    let mut pool = VoicePool::new(cap);
    let mut model = Ring::new(cap as i32);
    for i in 1..=cap as u32 {
        model.push(i);
    }
    let mut owned: Vec<VoiceId> = Vec::new();
    let mut state = 0x2545_F491_4F6C_DD1Du64;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let (mut acquires, mut releases) = (0, 0);
    for _ in 0..200 {
        let r = next();
        if owned.len() < cap && (owned.is_empty() || r % 2 == 0) {
            let want = model.pop();
            assert_ne!(want, 0, "model ring has a slot");
            let got = pool.acquire(&req()).expect("a free slot");
            assert_eq!(got.0 + 1, want, "acquire {acquires}");
            owned.push(got);
            acquires += 1;
        } else {
            let at = (next() % owned.len() as u64) as usize;
            let id = owned.remove(at);
            release(&mut pool, id);
            model.push(id.0 + 1);
            releases += 1;
        }
    }
    assert!(acquires > 50 && releases > 50, "{acquires} acquires, {releases} releases");
}
