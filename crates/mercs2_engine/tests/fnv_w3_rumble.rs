//! `mercs2_engine::rumble` against the exe's own bytes (`fn_vectors/*.vec`, made by `mercs2_probe fn-vectors` from
//! the specs beside them on `mercs2_unpacked.exe`). Every returned row of every file is compared: every word the
//! function writes, and every call it makes to the pads.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file");
        assert_eq!(v.header("function"), Some(function));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(!v.cases.is_empty(), "no cases");
        v
    }

    /// Every case of these specs returns.
    pub fn returned(v: &Vectors) -> impl Iterator<Item = &Case> {
        v.cases.iter().inspect(|c| assert_eq!(c.end, End::Returned, "case {}: {}", c.index, c.detail))
    }

    pub fn word(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(b[at..at + 4].try_into().expect("a word"))
    }

    pub fn float(b: &[u8], at: usize) -> f32 {
        f32::from_bits(word(b, at))
    }

    /// Every word of `after` outside `written` equals `before`'s.
    pub fn assert_unwritten(before: &[u8], after: &[u8], written: &[usize], case: u32) {
        assert_eq!(before.len(), after.len(), "case {case}");
        for at in (0..before.len()).step_by(4) {
            if !written.contains(&at) {
                assert_eq!(word(before, at), word(after, at), "case {case}: the word at +0x{at:X} changed");
            }
        }
    }
}

use mercs2_engine::rumble::*;
use mercs2_formats::fn_vectors::RecordedCall;
use support::*;

const LIST_HEAD: u32 = 0x014C_A16C;

fn request(b: &[u8]) -> Request {
    [word(b, 0), word(b, 4), word(b, 8), word(b, 12)]
}

/// The requests in a run of queue slots.
fn requests(b: &[u8]) -> impl Iterator<Item = Request> + '_ {
    b.as_chunks::<16>().0.iter().map(|s| request(s))
}

fn queue(count: i32, mask: u8) -> RequestQueue {
    RequestQueue { count, mask: u16::from(mask), ..Default::default() }
}

/// The 24 slots and flags, the count, mask and pending counts the queue specs set.
fn queue_from(state: &[u8], slots: &[u8], flags: &[u8], gate: u8) -> RequestQueue {
    let mut q = queue(word(state, 0) as i32, state[4]);
    for k in 0..8 {
        q.pending[k] = word(state, 8 + 4 * k) as i32;
    }
    for (i, slot) in requests(slots).enumerate() {
        q.slots[i] = slot;
    }
    for (i, f) in flags.iter().enumerate() {
        q.flags[i] = u16::from(*f);
    }
    q.gate = gate != 0;
    q
}

fn assert_queue(q: &RequestQueue, state_in: &[u8], state: &[u8], slots: &[u8], flags: &[u8], case: u32) {
    assert_eq!(q.count, word(state, 0) as i32, "case {case}: count");
    assert_eq!(q.mask, u16::from(state[4]), "case {case}: mask");
    assert_eq!(&state[5..8], &state_in[5..8], "case {case}: the mask's padding");
    for k in 0..8 {
        assert_eq!(q.pending[k], word(state, 8 + 4 * k) as i32, "case {case}: pending {k}");
    }
    for (i, slot) in requests(slots).enumerate() {
        assert_eq!(q.slots[i], slot, "case {case}: slot {i}");
    }
    for (i, f) in flags.iter().enumerate() {
        assert_eq!(q.flags[i], u16::from(*f), "case {case}: flag {i}");
    }
}

#[test]
fn fn_0050cd00_constructs_the_manager() {
    let v = load(include_str!("fn_vectors/0050cd00.vec"), "0x0050cd00");
    for c in returned(&v) {
        let (before, after) = (&c.inputs[0], &c.outputs[1]);
        let mut m = RumbleManager {
            flags_04: before[4],
            handle: word(before, 0x10),
            effects: vec![Effect::default()],
            motors_on: word(before, 0x28),
            lane_gate: word(before, 0x2C),
        };
        m.construct();
        assert_eq!(c.output_u32(0), 0x014C_A158, "case {}: eax", c.index);
        assert_eq!(word(after, 0), 0x00BB_33C4, "case {}: vtable", c.index);
        assert_eq!(m.flags_04, after[4], "case {}", c.index);
        assert_eq!(&after[5..8], &before[5..8], "case {}", c.index);
        assert_eq!(m.handle, word(after, 0x10), "case {}", c.index);
        assert!(m.effects.is_empty(), "case {}", c.index);
        assert_eq!((word(after, 0x14), word(after, 0x18), word(after, 0x1C), word(after, 0x24)), (LIST_HEAD, LIST_HEAD, 0, 0), "case {}: the empty list", c.index);
        assert_eq!(m.motors_on, word(after, 0x28), "case {}", c.index);
        assert_eq!(m.lane_gate, word(after, 0x2C), "case {}", c.index);
        assert_unwritten(before, after, &[0, 4, 0x10, 0x14, 0x18, 0x1C, 0x24, 0x28, 0x2C], c.index);
    }
}

#[test]
fn fn_0050cd50_subscribes_and_gates() {
    let v = load(include_str!("fn_vectors/0050cd50.vec"), "0x0050cd50");
    for c in returned(&v) {
        let (before, mask, ini) = (&c.inputs[0], &c.inputs[1], c.inputs[2][0]);
        let after = &c.outputs[0];
        let mut q = queue(0, mask[0]);
        let mut m = RumbleManager { handle: word(before, 0x10), lane_gate: word(before, 0x2C), ..Default::default() };
        m.init(&mut q, ini != 0);
        assert_eq!(m.handle, word(after, 0x10), "case {}", c.index);
        assert_eq!(m.lane_gate, word(after, 0x2C), "case {}", c.index);
        assert_eq!(q.mask, u16::from(c.outputs[1][0]), "case {}", c.index);
        assert_eq!(&c.outputs[1][1..], &mask[1..], "case {}", c.index);
        assert_unwritten(before, after, &[0x10, 0x2C], c.index);
    }
}

#[test]
fn fn_0050d4e0_takes_the_lowest_clear_bit() {
    let v = load(include_str!("fn_vectors/0050d4e0.vec"), "0x0050d4e0");
    for c in returned(&v) {
        let mut q = queue(0, c.inputs[0][0]);
        assert_eq!(q.subscribe(), c.output_u32(0), "case {}", c.index);
        assert_eq!(q.mask, u16::from(c.outputs[1][0]), "case {}", c.index);
        assert_eq!(&c.outputs[1][1..], &c.inputs[0][1..], "case {}", c.index);
    }
}

#[test]
fn fn_004b2600_posts_a_request() {
    let v = load(include_str!("fn_vectors/004b2600.vec"), "0x004b2600");
    for c in returned(&v) {
        let (message, state, slots, flags, gate) = (&c.inputs[1],&c.inputs[2], &c.inputs[3], &c.inputs[4], c.inputs[5][0]);
        let count = word(state, 0) as i32;
        assert!((0..=0x400).contains(&count), "case {}: count {count}", c.index);
        let mut q = queue_from(state, slots, flags, gate);
        // A count of 20 or less writes within the 24 slots and flags captured; 0x400 writes none.
        q.post(&self::request(message));
        assert_queue(&q, state, &c.outputs[0], &c.outputs[1], &c.outputs[2], c.index);
    }
}

#[test]
fn fn_0050d3d0_pops_sixteen_requests_at_most() {
    let v = load(include_str!("fn_vectors/0050d3d0.vec"), "0x0050d3d0");
    let (mut full, mut compacted) = (0, 0);
    for c in returned(&v) {
        let handle = c.input_u32(1);
        let (state, slots, flags, gate) = (&c.inputs[3], &c.inputs[4], &c.inputs[5], c.inputs[6][0]);
        let count = word(state, 0) as i32;
        assert!((0..=24).contains(&count), "case {}: count {count}", c.index);
        let mut q = queue_from(state, slots, flags, gate);
        let mut out = [[0xCDCD_CDCD_u32; 4]; REQUESTS_PER_POP];
        let n = q.pop(handle, &mut out).expect("a subscriber's handle");
        assert_eq!(n as u32, c.output_u32(0), "case {}: eax", c.index);
        for (i, slot) in requests(&c.outputs[1]).enumerate() {
            assert_eq!(out[i], slot, "case {}: out {i}", c.index);
        }
        assert_queue(&q, state, &c.outputs[2], &c.outputs[3], &c.outputs[4], c.index);
        full += u32::from(n == REQUESTS_PER_POP);
        compacted += u32::from(q.count < count);
    }
    assert!(full > 0 && compacted > 0, "the buffer's limit ({full}) and the compactor ({compacted}) are reached");
}

#[test]
fn fn_0050d5c0_compacts() {
    let v = load(include_str!("fn_vectors/0050d5c0.vec"), "0x0050d5c0");
    for c in returned(&v) {
        let count = c.input_u32(0) as i32;
        assert!((-1..=24).contains(&count), "case {}: count {count}", c.index);
        let mut q = queue(count, 0);
        for (i, slot) in requests(&c.inputs[1]).enumerate() {
            q.slots[i] = slot;
        }
        for (i, f) in c.inputs[2].iter().enumerate() {
            q.flags[i] = u16::from(*f);
        }
        q.compact();
        assert_eq!(q.count, c.output_u32(0) as i32, "case {}", c.index);
        for (i, slot) in requests(&c.outputs[1]).enumerate() {
            assert_eq!(q.slots[i], slot, "case {}: slot {i}", c.index);
        }
        for (i, f) in c.outputs[2].iter().enumerate() {
            assert_eq!(q.flags[i], u16::from(*f), "case {}: flag {i}", c.index);
        }
    }
}

/// An effect's 0x44 bytes up to its list node.
fn effect_from(b: &[u8]) -> Effect {
    let curve = |at: usize| Curve { from: float(b, at), to: float(b, at + 4), from_tangent: float(b, at + 8), to_tangent: float(b, at + 12) };
    let clock = word(b, 4);
    assert!(clock == 0 || clock == 0x00DC_BAD4, "an effect's clock is {clock:#X}");
    Effect { start: word(b, 0), clocked: clock != 0, player: word(b, 8) as i32, seconds: float(b, 0xC), word_10: word(b, 0x10), low: curve(0x14), high: curve(0x24) }
}

/// An effect's words, so that a NaN compares by its bits.
fn words(e: &Effect) -> [u32; 13] {
    let c = |c: &Curve| [c.from.to_bits(), c.to.to_bits(), c.from_tangent.to_bits(), c.to_tangent.to_bits()];
    let (l, h) = (c(&e.low), c(&e.high));
    [e.start, u32::from(e.clocked), e.player as u32, e.seconds.to_bits(), e.word_10, l[0], l[1], l[2], l[3], h[0], h[1], h[2], h[3]]
}

/// The effects of the list from its head's `next`, over the effect blocks at their addresses.
fn walk<'a>(mut next: u32, blocks: &[(u32, &'a [u8])]) -> Vec<(u32, &'a [u8])> {
    let mut out = Vec::new();
    let mut prev = LIST_HEAD;
    while next != LIST_HEAD {
        assert!(out.len() < blocks.len(), "the list does not end");
        let &(base, bytes) = blocks.iter().find(|(a, _)| a + 0x34 == next).expect("a node of a known effect");
        assert_eq!(word(bytes, 0x38), prev, "effect {base:#X}: prev");
        assert_eq!(word(bytes, 0x3C), base, "effect {base:#X}: data");
        out.push((base, bytes));
        prev = next;
        next = word(bytes, 0x34);
    }
    out
}

#[derive(Debug, PartialEq)]
enum PadCall {
    Set(u32, u16, u16),
    Start(u32),
    Stop(u32),
}

/// The host the specs stand in for: a guid's player is the guid's own word, the cameras the case's.
#[derive(Default)]
struct Host {
    cameras: [Option<CameraRumble>; 2],
    calls: Vec<PadCall>,
}

impl RumbleHost for Host {
    fn player_of(&mut self, guid: u32) -> i32 {
        guid as i32
    }
    fn camera(&mut self, owner: usize) -> Option<CameraRumble> {
        self.cameras[owner]
    }
    fn set_state(&mut self, user: u32, low: u16, high: u16) {
        self.calls.push(PadCall::Set(user, low, high));
    }
    fn start_effect(&mut self, effect: u32) {
        self.calls.push(PadCall::Start(effect));
    }
    fn stop_effect(&mut self, effect: u32) {
        self.calls.push(PadCall::Stop(effect));
    }
}

/// A signalling NaN's quiet form: the emulator keeps a signalling NaN through `fld` where the processor quiets it
/// (BRIEF_LANE.md), so on a row whose seconds are one, both sides are compared quieted.
fn quieted(mut w: [u32; 13], signalling_row: bool) -> [u32; 13] {
    if signalling_row && f32::from_bits(w[3]).is_nan() {
        w[3] |= 0x0040_0000;
    }
    w
}

#[test]
fn fn_0050d320_makes_an_effect() {
    let v = load(include_str!("fn_vectors/0050d320.vec"), "0x0050d320");
    let (mut made, mut none) = (0, 0);
    for c in returned(&v) {
        let (request, now, head_in, old_in, block_in) = (&c.inputs[0], c.input_u32(1), &c.inputs[2], &c.inputs[3], &c.inputs[4]);
        let request: Request = [word(request, 0), word(request, 4), word(request, 8), word(request, 12)];
        let signalling = request[2] & 0x7F80_0000 == 0x7F80_0000 && request[2] & 0x007F_FFFF != 0 && request[2] & 0x0040_0000 == 0;
        let mut m = RumbleManager::default();
        let linked = word(head_in, 0) != LIST_HEAD;
        if linked {
            m.effects.push(effect_from(old_in));
        }
        let mut host = Host::default();
        m.create(&request, now, &mut host);
        assert!(host.calls.is_empty());

        let calls: Vec<RecordedCall> = v.calls(c.index as usize, 0).expect("calls");
        let (block, head, old) = (&c.outputs[1], &c.outputs[2], &c.outputs[3]);
        if (request[0] as i32) < 0 {
            none += 1;
            assert!(calls.is_empty(), "case {}", c.index);
            assert_eq!(block, block_in, "case {}", c.index);
            assert_eq!(old, old_in, "case {}", c.index);
            assert_eq!(head[..], head_in[..0x14], "case {}", c.index);
            assert_eq!(m.effects.len(), usize::from(linked), "case {}", c.index);
            continue;
        }
        made += 1;
        assert_eq!(calls.len(), 1, "case {}", c.index);
        assert_eq!((calls[0].stub.as_str(), calls[0].args[0].word, calls[0].args[1].word), ("alloc", 0x44, 1), "case {}", c.index);
        assert_eq!(word(block, 4), 0x00DC_BAD4, "case {}: the clock", c.index);
        assert_eq!(word(block, 0x40), 0, "case {}: the node's key", c.index);
        assert_eq!(word(head, 0xC), 0x7FFF_FFFF, "case {}: the head's key", c.index);
        assert_eq!(word(head, 0x10), word(head_in, 0x10).wrapping_add(1), "case {}: count", c.index);
        assert_eq!(word(head, 8), word(head_in, 8), "case {}: the head's data", c.index);
        let list = walk(word(head, 0), &[(0x0150_0000, block), (0x0150_0100, old)]);
        assert_eq!(list.len(), m.effects.len(), "case {}", c.index);
        for ((_, bytes), effect) in list.iter().zip(&m.effects) {
            assert_eq!(quieted(words(&effect_from(bytes)), signalling), quieted(words(effect), signalling), "case {}", c.index);
        }
        assert_eq!(word(head, 4), list.last().expect("one effect").0 + 0x34, "case {}: the head's prev", c.index);
        if linked {
            assert_unwritten(old_in, old, &[0x34, 0x38], c.index);
        } else {
            assert_eq!(old, old_in, "case {}", c.index);
        }
    }
    assert!(made > 0 && none > 0);
}

#[test]
fn fn_0050cd80_mixes_and_sends_the_levels() {
    let v = load(include_str!("fn_vectors/0050cd80.vec"), "0x0050cd80");
    let (mut sets, mut starts, mut stops, mut frees, mut allocs) = (0, 0, 0, 0, 0);
    for c in returned(&v) {
        let i = c.index;
        let dt = c.input_f32(0);
        let mgr = &c.inputs[2];
        let (a, b, block) = (&c.inputs[3], &c.inputs[4], &c.inputs[5]);
        let now = c.input_u32(6);
        let (queue, slot, flag) = (&c.inputs[7], &c.inputs[8], c.inputs[9][0]);

        let count = word(mgr, 0x24);
        assert!(count <= 2, "case {i}: count {count}");
        let before = if count == 0 { Vec::new() } else { walk(word(mgr, 0x14), &[(0x0150_0100, a), (0x0150_0200, b)]) };
        let mut m = RumbleManager {
            flags_04: 0,
            handle: word(mgr, 0x10),
            effects: before.iter().map(|(_, bytes)| effect_from(bytes)).collect(),
            motors_on: word(mgr, 0x28),
            lane_gate: word(mgr, 0x2C),
        };
        let waiting = word(queue, 0);
        assert!(waiting <= 1, "case {i}: {waiting} requests");
        let mut q = self::queue(waiting as i32, queue[4]);
        q.pending[0] = word(queue, 8) as i32;
        q.slots[0] = [word(slot, 0), word(slot, 4), word(slot, 8), word(slot, 12)];
        q.flags[0] = u16::from(flag);

        let mut host = Host::default();
        for (owner, (pointer, cam, levels)) in [(10, 13, 14), (11, 15, 16)].into_iter().enumerate() {
            if c.input_u32(pointer) != 0 {
                let (cam, levels) = (&c.inputs[cam], &c.inputs[levels]);
                host.cameras[owner] = Some(CameraRumble { active: word(cam, 0x24) != 0, followed: word(cam, 0x20), low: float(levels, 0), high: float(levels, 4) });
            }
        }
        let mut pads = Pads { count: c.input_u32(17) as i32, pads: [Pad::default(); PADS] };
        for (n, pad) in pads.pads.iter_mut().enumerate() {
            let b = &c.inputs[18 + n];
            let effect = word(b, 0);
            *pad = Pad { effect: (effect != 0).then_some(effect), user: word(b, 4) as i32, low: float(b, 0x18), high: float(b, 0x1C) };
        }

        m.update(dt, now, &mut q, &mut pads, &mut host).expect("the manager's handle");

        let calls = v.calls(i as usize, 0).expect("calls");
        let mut expected = Vec::new();
        let (mut freed, mut allocated) = (Vec::new(), 0);
        for call in &calls {
            match call.stub.as_str() {
                "setstate" => {
                    let s = &call.args[1].bytes;
                    expected.push(PadCall::Set(call.args[0].word, u16::from_le_bytes([s[0], s[1]]), u16::from_le_bytes([s[2], s[3]])));
                }
                "start" => {
                    assert_eq!((call.args[1].word, call.args[2].word), (1, 0), "case {i}: Start's arguments");
                    expected.push(PadCall::Start(call.args[0].word));
                }
                "stop" => expected.push(PadCall::Stop(call.args[0].word)),
                "free" => freed.push(call.args[0].word),
                "alloc" => allocated += 1,
                other => panic!("case {i}: a call of {other}"),
            }
        }
        assert_eq!(host.calls, expected, "case {i}: the calls to the pads");

        let out = &c.outputs[1];
        assert_eq!(m.handle, word(out, 0), "case {i}: handle");
        assert_eq!(m.effects.len() as u32, word(out, 0x14), "case {i}: count");
        assert_eq!(m.motors_on, word(out, 0x18), "case {i}: running");
        assert_eq!(m.lane_gate, word(out, 0x1C), "case {i}: gate");
        let blocks: [(u32, &[u8]); 3] = [(0x0150_0000, &c.outputs[2]), (0x0150_0100, &c.outputs[3]), (0x0150_0200, &c.outputs[4])];
        let after = if m.effects.is_empty() && word(out, 0x14) == 0 && count == 0 && allocated == 0 { Vec::new() } else { walk(word(out, 4), &blocks) };
        assert_eq!(after.len(), m.effects.len(), "case {i}: the list");
        for ((_, bytes), effect) in after.iter().zip(&m.effects) {
            assert_eq!(words(&effect_from(bytes)), words(effect), "case {i}: an effect");
        }
        let gone: Vec<u32> = before.iter().map(|e| e.0).filter(|a| after.iter().all(|e| e.0 != *a)).collect();
        assert_eq!(freed, gone, "case {i}: the effects freed");
        // An effect's words outside its links (and the data word an unlinked one loses) are not written again.
        for ((base, bytes), input) in blocks[1..].iter().zip([a, b]) {
            assert_unwritten(input, bytes, &[0x34, 0x38, 0x3C], i);
            assert_eq!(word(bytes, 0x3C), if freed.contains(base) { 0 } else { word(input, 0x3C) }, "case {i}");
        }
        if allocated == 0 {
            assert_eq!(&c.outputs[2], block, "case {i}");
        }

        for (n, pad) in pads.pads.iter().enumerate() {
            let (b, after) = (&c.inputs[18 + n], &c.outputs[5 + n]);
            assert_eq!(pad.low.to_bits(), word(after, 0x18), "case {i}: pad {n} low");
            assert_eq!(pad.high.to_bits(), word(after, 0x1C), "case {i}: pad {n} high");
            assert_unwritten(b, after, &[0x18, 0x1C], i);
        }
        let state = &c.outputs[9];
        assert_eq!(q.count, word(state, 0) as i32, "case {i}: queue count");
        assert_eq!(q.mask, u16::from(state[4]), "case {i}: queue mask");
        for k in 0..8 {
            assert_eq!(q.pending[k], word(state, 8 + 4 * k) as i32, "case {i}: pending {k}");
        }

        for call in &host.calls {
            match call {
                PadCall::Set(..) => sets += 1,
                PadCall::Start(_) => starts += 1,
                PadCall::Stop(_) => stops += 1,
            }
        }
        frees += freed.len();
        allocs += allocated;
    }
    assert!(sets > 0 && starts > 0 && stops > 0 && frees > 0 && allocs > 0, "{sets} {starts} {stops} {frees} {allocs}");
}
