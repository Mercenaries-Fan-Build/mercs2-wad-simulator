//! The functions of the infill lane `i1_engine_subq` (home file `subscriber_queue.rs`) against the exe's own bytes:
//! each test reads the vectors file that `mercs2_probe fn-vectors` wrote for the function's spec
//! (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`: the exe's machine code run in the emulator on the spec's cases) and
//! feeds the same inputs to the port's own item, comparing every captured output bit for bit.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<va>.vec`.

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

    /// A NaN in float bits: exponent all ones, mantissa not zero.
    pub fn is_nan_f32(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0
    }

    /// A signalling NaN in float bits: a NaN whose top mantissa bit is clear.
    pub fn is_snan_f32(bits: u32) -> bool {
        is_nan_f32(bits) && bits & 0x0040_0000 == 0
    }

    /// Two f32 words compared under the signalling-NaN rule of the lane brief (`BRIEF_LANE.md`): on a row with a
    /// signalling-NaN float input (`snan_row`) both NaN values get the top mantissa bit set first, because the emulator
    /// keeps a signalling NaN's bits through `fld m32` where the processor quiets them at the load (Intel's manual,
    /// INFERRED: nobody has run it on hardware). The port is never changed for it. Every other row compares bit for bit.
    pub fn same_f32(exe: u32, rust: u32, snan_row: bool) -> bool {
        let (mut e, mut r) = (exe, rust);
        if snan_row {
            if is_nan_f32(e) {
                e |= 0x0040_0000;
            }
            if is_nan_f32(r) {
                r |= 0x0040_0000;
            }
        }
        e == r
    }

    pub fn word(b: &[u8], o: usize) -> u32 {
        u32::from_le_bytes(b[o..o + 4].try_into().expect("four bytes"))
    }

    /// The cases that returned, and how many did not.
    pub fn returned(v: &Vectors) -> (Vec<&Case>, usize) {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        let other = v.cases.len() - ok.len();
        (ok, other)
    }

    /// Whether any float word of the first four `size`-byte slots in `bytes` (at the offsets `floats`) is a signalling NaN.
    pub fn window_has_snan(bytes: &[u8], size: usize, floats: &[usize]) -> bool {
        (0..4).any(|i| floats.iter().any(|&o| is_snan_f32(word(bytes, size * i + o))))
    }

    /// A slot's bytes compared word by word: the words at `floats` under [`same_f32`], the rest exactly.
    pub fn same_slot(exe: &[u8], rust: &[u8], floats: &[usize], snan_row: bool) -> Result<(), String> {
        assert_eq!(exe.len(), rust.len());
        for w in 0..exe.len() / 4 {
            let (e, r) = (word(exe, 4 * w), word(rust, 4 * w));
            let same = if floats.contains(&(4 * w)) { same_f32(e, r, snan_row) } else { e == r };
            if !same {
                return Err(format!("word {w}: exe {e:#010x} rust {r:#010x}"));
            }
        }
        Ok(())
    }
}

use mercs2_engine::subscriber_queue::{Knock, KnockQueue, Pump, PumpQueue, SubscriberQueue};

const KNOCK_FLOATS: [usize; 7] = [0x04, 0x08, 0x0C, 0x10, 0x14, 0x18, 0x1C];
const PUMP_FLOATS: [usize; 4] = [0x04, 0x08, 0x0C, 0x10];

/// The subscribe of an eight-bit queue: the exe's answer and its mask byte after the call, against the port's.
fn subscribe_rows<L: mercs2_engine::subscriber_queue::Layout>(text: &str, function: &str, rows: usize) {
    let v = support::load(text, function);
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0);
    assert_eq!(ok.len(), rows);
    let mut answers = std::collections::BTreeSet::new();
    for c in ok {
        let mut queue = SubscriberQueue::<L> { mask: u16::from(c.inputs[0][0]), ..Default::default() };
        let handle = queue.subscribe();
        answers.insert(handle);
        assert_eq!(c.output_u32(0), handle, "case {}: the handle for mask {:#04x}", c.index, c.inputs[0][0]);
        assert_eq!(c.outputs[1][0], queue.mask as u8, "case {}: the mask byte for mask {:#04x}", c.index, c.inputs[0][0]);
    }
    assert_eq!(answers.len(), 9, "every answer is reached: the complements of bits 0..7 and the full mask's 0: {answers:08x?}");
}

/// `0x406350`: the knock queue's subscribe (`SubscriberQueue::<Knock>::subscribe`). The exe reads the eight-bit mask at
/// `0x011A4894`, takes the lowest clear bit `k` (sets it in memory) and answers `~k`, or answers 0 when all eight are set
/// and leaves the mask alone. Compared over every returned case: the answer and the mask byte after the call.
#[test]
fn fn_00406350_knock_subscribe() {
    subscribe_rows::<Knock>(include_str!("fn_vectors/00406350.vec"), "0x00406350", 205);
}

/// `0x406510`: the physics pump queue's subscribe (`SubscriberQueue::<Pump>::subscribe`), the same loop over the mask byte
/// at `0x011AECDC`. Compared over every returned case: the answer and the mask byte after the call.
#[test]
fn fn_00406510_pump_subscribe() {
    subscribe_rows::<Pump>(include_str!("fn_vectors/00406510.vec"), "0x00406510", 205);
}

/// `0x407170`: the knock queue's compactor (`SubscriberQueue::<Knock>::compact`): the slots whose flag byte is not 0 move
/// down in order (each through the x87 copy of its floats, so a signalling NaN comes back quiet), with their flags, and the
/// count becomes the number kept. Compared over every returned case: the count, the first four slots' 0x28 bytes (the
/// floats under the signalling-NaN rule in `support`) and their flags.
#[test]
fn fn_00407170_knock_compact() {
    let v = support::load(include_str!("fn_vectors/00407170.vec"), "0x00407170");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0);
    assert_eq!(ok.len(), 623);
    let mut snan_rows = 0;
    for c in ok {
        let (flags_in, slots_in) = (&c.inputs[1], &c.inputs[2]);
        let snan_row = support::window_has_snan(slots_in, 0x28, &KNOCK_FLOATS);
        snan_rows += usize::from(snan_row);
        let mut q = KnockQueue { count: support::word(&c.inputs[0], 0) as i32, ..Default::default() };
        for i in 0..4 {
            q.flags[i] = u16::from(flags_in[i]);
            q.slots[i].copy_from_slice(&slots_in[0x28 * i..0x28 * i + 0x28]);
        }
        q.compact();
        assert_eq!(support::word(&c.outputs[0], 0) as i32, q.count, "case {}: the count", c.index);
        for i in 0..4 {
            if let Err(e) = support::same_slot(&c.outputs[1][0x28 * i..0x28 * i + 0x28], &q.slots[i], &KNOCK_FLOATS, snan_row) {
                panic!("case {}: slot {i} {e}", c.index);
            }
            assert_eq!(u16::from(c.outputs[2][i]), q.flags[i], "case {}: flag {i}", c.index);
        }
    }
    assert!(snan_rows > 0, "a signalling NaN reached the copy: {snan_rows}");
}

/// `0x407200`: the physics pump queue's compactor (`SubscriberQueue::<Pump>::compact`), slots of 0x18 bytes. Compared over
/// every returned case: the count, the first four slots (the floats under the signalling-NaN rule) and their flags.
#[test]
fn fn_00407200_pump_compact() {
    let v = support::load(include_str!("fn_vectors/00407200.vec"), "0x00407200");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0);
    assert_eq!(ok.len(), 463);
    let mut snan_rows = 0;
    for c in ok {
        let (flags_in, slots_in) = (&c.inputs[1], &c.inputs[2]);
        let snan_row = support::window_has_snan(slots_in, 0x18, &PUMP_FLOATS);
        snan_rows += usize::from(snan_row);
        let mut q = PumpQueue { count: support::word(&c.inputs[0], 0) as i32, ..Default::default() };
        for i in 0..4 {
            q.flags[i] = u16::from(flags_in[i]);
            q.slots[i].copy_from_slice(&slots_in[0x18 * i..0x18 * i + 0x18]);
        }
        q.compact();
        assert_eq!(support::word(&c.outputs[0], 0) as i32, q.count, "case {}: the count", c.index);
        for i in 0..4 {
            if let Err(e) = support::same_slot(&c.outputs[1][0x18 * i..0x18 * i + 0x18], &q.slots[i], &PUMP_FLOATS, snan_row) {
                panic!("case {}: slot {i} {e}", c.index);
            }
            assert_eq!(u16::from(c.outputs[2][i]), q.flags[i], "case {}: flag {i}", c.index);
        }
    }
    assert!(snan_rows > 0, "a signalling NaN reached the copy: {snan_rows}");
}

/// `0x4063F0`: the physics pump queue's pop (`PumpQueue::pop_one`), `eax` the handle, one slot of buffer, `ret 4`. Compared
/// over every returned case: the answer, the buffer's slot (untouched when nothing is taken), the count, the eight
/// subscriber counts, the flags and the four slots (the floats under the signalling-NaN rule). NOT compared: the word the
/// exe stores at `[0x011B5104]` from the thread block (`fs:[0x2C]`), which the port has no counterpart for, so the row of
/// the function is `ported-part`. The harness ran it with `thread.tls_array {0: block}`.
#[test]
fn fn_004063f0_pump_pop_all_but_the_thread_word() {
    let v = support::load(include_str!("fn_vectors/004063f0.vec"), "0x004063f0");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0);
    assert_eq!(ok.len(), 800);
    let (mut snan_rows, mut taken, mut gated, mut emptied) = (0, 0, 0, 0);
    for c in ok {
        let handle = support::word(&c.inputs[0], 0);
        let gate = c.inputs[2][0] != 0;
        let (pending_in, flags_in, slots_in) = (&c.inputs[4], &c.inputs[5], &c.inputs[6]);
        let snan_row = support::window_has_snan(slots_in, 0x18, &PUMP_FLOATS);
        snan_rows += usize::from(snan_row);
        let mut q = PumpQueue { count: support::word(&c.inputs[3], 0) as i32, gate, ..Default::default() };
        for (k, p) in q.pending.iter_mut().enumerate() {
            *p = support::word(pending_in, 4 * k) as i32;
        }
        for i in 0..4 {
            q.flags[i] = u16::from(flags_in[i]);
            q.slots[i].copy_from_slice(&slots_in[0x18 * i..0x18 * i + 0x18]);
        }
        let got = q.pop_one(handle).expect("a handle the subscribe answers");
        gated += usize::from(gate);
        taken += usize::from(got.is_some());
        emptied += usize::from(got.is_some() && flags_in.iter().zip(&q.flags).any(|(a, b)| *a != 0 && *b == 0));

        assert_eq!(c.output_u32(0), u32::from(got.is_some()), "case {}: the answer", c.index);
        let buffer_out = &c.outputs[1];
        match got {
            Some(slot) => {
                if let Err(e) = support::same_slot(buffer_out, &slot, &PUMP_FLOATS, snan_row) {
                    panic!("case {}: the buffer {e}", c.index);
                }
            }
            None => assert!(buffer_out.iter().all(|b| *b == 0xCD), "case {}: the buffer is untouched", c.index),
        }
        assert_eq!(support::word(&c.outputs[2], 0) as i32, q.count, "case {}: the count", c.index);
        for (k, p) in q.pending.iter().enumerate() {
            assert_eq!(support::word(&c.outputs[3], 4 * k) as i32, *p, "case {}: counts[{k}]", c.index);
        }
        for i in 0..4 {
            assert_eq!(u16::from(c.outputs[4][i]), q.flags[i], "case {}: flag {i}", c.index);
            if let Err(e) = support::same_slot(&c.outputs[5][0x18 * i..0x18 * i + 0x18], &q.slots[i], &PUMP_FLOATS, snan_row) {
                panic!("case {}: slot {i} {e}", c.index);
            }
        }
    }
    assert!(snan_rows > 0 && taken > 0 && gated > 0 && emptied > 0, "gate, a taken slot, an emptied flag and a signalling NaN reached: {gated} {taken} {emptied} {snan_rows}");
}
