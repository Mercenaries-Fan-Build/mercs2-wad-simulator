//! Job `c_fades`: the fade machine of the sound categories (the slots, their fades and steps, the queue's drain and swap)
//! against the exe's own bytes. Each test reads the vectors file `mercs2_probe fn-vectors` wrote for the function's spec
//! (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), builds the port's items from the same input buffers, runs the port's item and
//! compares every word of every captured buffer.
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

    /// Every case, each of which must have returned.
    pub fn returned(v: &Vectors) -> &[Case] {
        assert!(!v.cases.is_empty() && v.cases.iter().all(|c| c.end == End::Returned), "every case returns");
        &v.cases
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    pub fn put(b: &mut [u8], off: usize, w: u32) {
        b[off..off + 4].copy_from_slice(&w.to_le_bytes());
    }

    fn is_nan(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0
    }

    pub fn is_snan(bits: u32) -> bool {
        is_nan(bits) && bits & 0x0040_0000 == 0
    }

    /// Whether two float words agree. Two allowances only (BRIEF_LANE.md): on a row with a signalling-NaN float input, the
    /// emulator keeps the signalling bit through `fld m32` where a processor quiets it, so the top mantissa bit of every NaN
    /// is set on both sides; and an x86 invalid operation gives `0xFFC00000` where arm64 gives `0x7FC00000`.
    pub fn floats_agree(row_has_snan: bool, exe: u32, port: u32) -> bool {
        let quiet = |b: u32| if row_has_snan && is_nan(b) { b | 0x0040_0000 } else { b };
        quiet(exe) == quiet(port) || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }

    /// Compare two buffers word by word: the offsets `float` names under [`floats_agree`], every other word bit for bit.
    pub fn same(case: u32, what: &str, exe: &[u8], port: &[u8], row_has_snan: bool, float: &dyn Fn(usize) -> bool) {
        assert_eq!(exe.len(), port.len(), "case {case}: {what} length");
        assert_eq!(exe.len() % 4, 0, "case {case}: {what} is not whole words");
        for at in (0..exe.len()).step_by(4) {
            let (e, p) = (word(exe, at), word(port, at));
            let agree = if float(at) { floats_agree(row_has_snan, e, p) } else { e == p };
            assert!(agree, "case {case}: {what}+{at:#X} exe {e:#010X} port {p:#010X}");
        }
    }
}

use mercs2_audio::categories::{
    CategoryRecord, CategorySlot, CategoryTable, PendingEntry, PendingQueue, CATEGORY_SLOT_BYTES, CATEGORY_SLOT_COUNT,
    PENDING_BUFFER_CAPACITY,
};
use mercs2_formats::fn_vectors::Case;
use support::{is_snan, load, put, returned, same, word};

/// Words of a slot that hold floats: `+4`, `+8`, `+0x18`, `+0x1C`, `+0x20`, `+0x24`.
const SLOT_FLOATS: [usize; 6] = [1, 2, 6, 7, 8, 9];
/// Bytes of the slots object: a word, then the 32 slots.
const SLOTS_BYTES: usize = 4 + CATEGORY_SLOT_BYTES * CATEGORY_SLOT_COUNT;

fn slot_at(b: &[u8], at: usize) -> CategorySlot {
    let mut words = [0u32; CATEGORY_SLOT_BYTES / 4];
    for (w, slot_word) in words.iter_mut().enumerate() {
        *slot_word = word(b, at + 4 * w);
    }
    CategorySlot { words }
}

/// A table with the exe's records at `base` and the given slots.
fn table(recs: &[u8], base: u32, slots: Vec<CategorySlot>) -> CategoryTable {
    let records = (0..recs.len() / 16)
        .map(|i| {
            let r = &recs[16 * i..16 * i + 16];
            let parent = word(r, 0);
            CategoryRecord {
                parent: (parent != 0).then(|| (parent.wrapping_sub(base) / 16) as usize),
                volume: f32::from_bits(word(r, 4)),
                pitch: f32::from_bits(word(r, 8)),
                word3: word(r, 12),
            }
        })
        .collect();
    CategoryTable { db: None, db_table: None, records, record_base: base, slots }
}

/// Where the slots of a slots buffer start: a lone slot at 0, or the 32 of the slots object from `+4`.
fn slot_offsets(len: usize) -> Vec<usize> {
    if len == CATEGORY_SLOT_BYTES {
        vec![0]
    } else {
        assert_eq!(len, SLOTS_BYTES, "a slots buffer");
        (0..CATEGORY_SLOT_COUNT).map(|k| 4 + CATEGORY_SLOT_BYTES * k).collect()
    }
}

fn table_of(slots: &[u8], recs: &[u8], base: u32) -> CategoryTable {
    table(recs, base, slot_offsets(slots.len()).into_iter().map(|at| slot_at(slots, at)).collect())
}

fn float_slot_word(at: usize, len: usize) -> bool {
    let first = if len == CATEGORY_SLOT_BYTES { 0 } else { 4 };
    at >= first && SLOT_FLOATS.contains(&((at - first) % CATEGORY_SLOT_BYTES / 4))
}

fn float_record_word(at: usize) -> bool {
    at % 16 == 4 || at % 16 == 8
}

fn has_snan(b: &[u8], float: &dyn Fn(usize) -> bool) -> bool {
    (0..b.len() / 4).any(|w| float(4 * w) && is_snan(word(b, 4 * w)))
}

/// Compare the port's slots and records with the two buffers the exe left.
fn check(c: &Case, t: &CategoryTable, slots_in: &[u8], slots_out: &[u8], recs_in: &[u8], recs_out: &[u8], scalar_snan: bool) {
    let len = slots_in.len();
    let snan = scalar_snan || has_snan(slots_in, &|at| float_slot_word(at, len)) || has_snan(recs_in, &float_record_word);
    let mut slots = slots_in.to_vec();
    for (at, slot) in slot_offsets(len).into_iter().zip(&t.slots) {
        for (w, slot_word) in slot.words.iter().enumerate() {
            put(&mut slots, at + 4 * w, *slot_word);
        }
    }
    let mut recs = recs_in.to_vec();
    for (i, r) in t.records.iter().enumerate() {
        put(&mut recs, 16 * i + 4, r.volume.to_bits());
        put(&mut recs, 16 * i + 8, r.pitch.to_bits());
    }
    same(c.index, "slots", slots_out, &slots, snan, &|at| float_slot_word(at, len));
    same(c.index, "records", recs_out, &recs, snan, &float_record_word);
}

/// `0x8301E0` ([`CategoryTable::fade_slot`]).
#[test]
fn fn_008301e0_fade_slot() {
    let v = load(include_str!("fn_vectors/008301e0.vec"), "0x008301e0");
    let mut states = [0usize; 5];
    for c in returned(&v) {
        let record = c.input_u32(1);
        let mut t = table_of(&c.inputs[0], &c.inputs[5], record.wrapping_sub(0x10));
        let (guid, level, length) = (c.input_u32(2), c.input_f32(3), c.input_f32(4));
        states[word(&c.inputs[0], 0xC).min(4) as usize] += 1;
        t.fade_slot(0, 1, guid, level, length);
        let snan = is_snan(level.to_bits()) || is_snan(length.to_bits());
        check(c, &t, &c.inputs[0], &c.outputs[0], &c.inputs[5], &c.outputs[1], snan);
    }
    assert!(states.iter().all(|&n| n > 0), "every slot state: {states:?}");
}

/// `0x8300A0` ([`CategoryTable::step_slot`]).
#[test]
fn fn_008300a0_step_slot() {
    let v = load(include_str!("fn_vectors/008300a0.vec"), "0x008300a0");
    let (mut held, mut freed, mut moved) = (0, 0, 0);
    for c in returned(&v) {
        let base = word(&c.inputs[0], 0).wrapping_sub(0x10);
        let mut t = table_of(&c.inputs[0], &c.inputs[2], base);
        let dt = c.input_f32(1);
        let before = t.slots[0].words[3];
        t.step_slot(0, dt);
        match (before, t.slots[0].words[3]) {
            (0, 3) => held += 1,
            (1, 2) => freed += 1,
            (0, 0) | (1, 1) => moved += 1,
            _ => {}
        }
        check(c, &t, &c.inputs[0], &c.outputs[0], &c.inputs[2], &c.outputs[1], is_snan(dt.to_bits()));
    }
    assert!(held > 0 && freed > 0 && moved > 0, "{held} arrived, {freed} released, {moved} still moving");
}

/// `0x830350` ([`CategoryTable::release_slot`]).
#[test]
fn fn_00830350_release_slot() {
    let v = load(include_str!("fn_vectors/00830350.vec"), "0x00830350");
    let (mut started, mut kept) = (0, 0);
    for c in returned(&v) {
        let base = word(&c.inputs[0], 0).wrapping_sub(0x10);
        let mut t = table_of(&c.inputs[0], &c.inputs[2], base);
        let length = c.input_f32(1);
        let before = t.slots[0].words[3];
        t.release_slot(0, length);
        if t.slots[0].words[3] == 1 && before != 1 {
            started += 1;
        } else {
            kept += 1;
        }
        check(c, &t, &c.inputs[0], &c.outputs[0], &c.inputs[2], &c.outputs[1], is_snan(length.to_bits()));
    }
    assert!(started > 0 && kept > 0, "{started} released, {kept} left");
}

/// `0x8303C0` ([`CategoryTable::set_slot_level`]).
#[test]
fn fn_008303c0_set_slot_level() {
    let v = load(include_str!("fn_vectors/008303c0.vec"), "0x008303c0");
    let (mut freed, mut saved) = (0, 0);
    for c in returned(&v) {
        let base = word(&c.inputs[0], 0).wrapping_sub(0x10);
        let mut t = table_of(&c.inputs[0], &c.inputs[2], base);
        let level = c.input_f32(1);
        t.set_slot_level(0, level);
        if t.slots[0].words[0] == 0 {
            freed += 1;
        } else {
            saved += 1;
        }
        check(c, &t, &c.inputs[0], &c.outputs[0], &c.inputs[2], &c.outputs[1], is_snan(level.to_bits()));
    }
    assert!(freed > 0 && saved > 0, "{freed} freed, {saved} saved");
}

/// `0x82FA80` / `0x82FB30`: find the slot and hand it the request. Returns which slots changed over all cases.
fn fade_record_test(text: &str, function: &str, pitch: bool) -> std::collections::BTreeSet<Option<usize>> {
    let v = load(text, function);
    let mut chosen = std::collections::BTreeSet::new();
    for c in returned(&v) {
        let base = c.input_u32(0).wrapping_sub(0x10);
        let mut t = table_of(&c.inputs[1], &c.inputs[6], base);
        let before = t.slots.clone();
        let (guid, level, length) = (c.input_u32(3), c.input_f32(4), c.input_f32(5));
        if pitch {
            t.fade_record_pitch(1, guid, level, length);
        } else {
            t.fade_record_volume(1, guid, level, length);
        }
        chosen.insert(before.iter().zip(&t.slots).position(|(a, b)| a != b));
        let snan = is_snan(level.to_bits()) || is_snan(length.to_bits());
        check(c, &t, &c.inputs[1], &c.outputs[0], &c.inputs[6], &c.outputs[1], snan);
    }
    chosen
}

/// `0x82FA80` ([`CategoryTable::fade_record_volume`]).
#[test]
fn fn_0082fa80_fade_record_volume() {
    let chosen = fade_record_test(include_str!("fn_vectors/0082fa80.vec"), "0x0082fa80", false);
    assert_eq!(chosen, [None, Some(0), Some(2), Some(7), Some(15)].into());
}

/// `0x82FB30` ([`CategoryTable::fade_record_pitch`]).
#[test]
fn fn_0082fb30_fade_record_pitch() {
    let chosen = fade_record_test(include_str!("fn_vectors/0082fb30.vec"), "0x0082fb30", true);
    assert_eq!(chosen, [None, Some(16), Some(18), Some(23), Some(31)].into());
}

/// `0x82FAF0` / `0x82FBB0`: release the record's slot of one bank.
fn release_record_test(text: &str, function: &str, pitch: bool) -> std::collections::BTreeSet<Option<usize>> {
    let v = load(text, function);
    let mut chosen = std::collections::BTreeSet::new();
    for c in returned(&v) {
        let base = c.input_u32(2).wrapping_sub(0x10);
        let mut t = table_of(&c.inputs[0], &c.inputs[4], base);
        let before = t.slots.clone();
        let length = c.input_f32(3);
        if pitch {
            t.release_record_pitch(1, length);
        } else {
            t.release_record_volume(1, length);
        }
        chosen.insert(before.iter().zip(&t.slots).position(|(a, b)| a != b));
        check(c, &t, &c.inputs[0], &c.outputs[0], &c.inputs[4], &c.outputs[1], is_snan(length.to_bits()));
    }
    chosen
}

/// `0x82FAF0` ([`CategoryTable::release_record_volume`]).
#[test]
fn fn_0082faf0_release_record_volume() {
    let chosen = release_record_test(include_str!("fn_vectors/0082faf0.vec"), "0x0082faf0", false);
    assert_eq!(chosen, [None, Some(7), Some(15)].into());
}

/// `0x82FBB0` ([`CategoryTable::release_record_pitch`]).
#[test]
fn fn_0082fbb0_release_record_pitch() {
    let chosen = release_record_test(include_str!("fn_vectors/0082fbb0.vec"), "0x0082fbb0", true);
    assert_eq!(chosen, [None, Some(23), Some(31)].into());
}

/// `0x82FBF0` ([`CategoryTable::restore_slots`]): the restore flag is the low byte of its stack word.
#[test]
fn fn_0082fbf0_restore_slots() {
    let v = load(include_str!("fn_vectors/0082fbf0.vec"), "0x0082fbf0");
    let (mut restored, mut freed_only) = (0, 0);
    for c in returned(&v) {
        let base = word(&c.inputs[0], 4);
        let mut t = table_of(&c.inputs[0], &c.inputs[3], base);
        let restore = c.input_u32(2) & 0xFF != 0;
        t.restore_slots(restore);
        if restore {
            restored += 1;
        } else {
            freed_only += 1;
        }
        check(c, &t, &c.inputs[0], &c.outputs[0], &c.inputs[3], &c.outputs[1], false);
    }
    assert!(restored > 0 && freed_only > 0, "{restored} restoring, {freed_only} not");
}

/// `0x82FA40` ([`CategoryTable::step_fades`]).
#[test]
fn fn_0082fa40_step_fades() {
    let v = load(include_str!("fn_vectors/0082fa40.vec"), "0x0082fa40");
    let mut stepped = std::collections::BTreeSet::new();
    for c in returned(&v) {
        let base = word(&c.inputs[0], 4).wrapping_sub(0x10);
        let mut t = table_of(&c.inputs[0], &c.inputs[3], base);
        let before = t.slots.clone();
        let dt = c.input_f32(2);
        t.step_fades(dt);
        stepped.extend(before.iter().zip(&t.slots).enumerate().filter(|(_, (a, b))| a != b).map(|(i, _)| i));
        check(c, &t, &c.inputs[0], &c.outputs[0], &c.inputs[3], &c.outputs[1], is_snan(dt.to_bits()));
    }
    assert_eq!(stepped, [0, 1, 15, 16, 31].into(), "both banks are stepped");
}

fn entry_at(buf: &[u8], i: usize) -> PendingEntry {
    let at = 16 * i;
    PendingEntry {
        kind: word(buf, at),
        guid: word(buf, at + 4),
        value: f32::from_bits(word(buf, at + 8)),
        length: f32::from_bits(word(buf, at + 12)),
    }
}

/// The first entries of a queue buffer the spec maps; the rest of the port's ten are empty.
fn buffer(buf: &[u8]) -> [PendingEntry; PENDING_BUFFER_CAPACITY] {
    std::array::from_fn(|i| if 16 * i + 16 <= buf.len() { entry_at(buf, i) } else { entry_at(&[0; 16], 0) })
}

fn queue_of(owner: &[u8], first: &[u8], second: &[u8]) -> PendingQueue {
    PendingQueue {
        index: word(owner, 0x144),
        counts: [word(owner, 0x13C) as i32, word(owner, 0x140) as i32],
        buffers: [buffer(first), buffer(second)],
    }
}

/// The exe's database buffer as the port's key words.
fn keys(db: &[u8]) -> Vec<u32> {
    let n = usize::from(u16::from_le_bytes([db[0xA], db[0xB]]));
    assert!(n <= 4, "the spec bounds the key count");
    let off = word(db, 0x14) as usize;
    (0..n).map(|i| word(db, off + 8 * i)).collect()
}

/// `0x6079C0` ([`PendingQueue::drain`]): the whole loop, through the slot `[0x0244FEF0]`.
#[test]
fn fn_006079c0_drain() {
    let v = load(include_str!("fn_vectors/006079c0.vec"), "0x006079c0");
    let (mut empty, mut drained, mut second) = (0, 0, 0);
    let mut kinds = [0usize; 9];
    for c in returned(&v) {
        let (owner, mach, slots, recs) = (&c.inputs[0], &c.inputs[2], &c.inputs[3], &c.inputs[4]);
        let mut t = table_of(slots, recs, word(mach, 8));
        let count = word(mach, 0xC) as usize;
        assert!(count <= 5, "case {}: the spec bounds the record count", c.index);
        t.records.truncate(count);
        t.db = Some(keys(&c.inputs[5]));
        let queue = queue_of(owner, &c.inputs[6], &c.inputs[7]);
        let which = (queue.index & 1) as usize;
        let entries = queue.counts[which];
        assert!(entries <= 4, "case {}: the spec bounds the entry count", c.index);
        let mut snan = false;
        for e in queue.buffers[which].iter().take(entries.max(0) as usize) {
            kinds[e.kind.min(8) as usize] += 1;
            snan |= is_snan(e.value.to_bits()) || is_snan(e.length.to_bits());
        }
        queue.drain(&mut t);
        if entries <= 0 {
            empty += 1;
        } else {
            drained += 1;
            second += usize::from(which == 1);
        }
        same(c.index, "owner", &c.outputs[0], owner, false, &|_| false);
        // The port's records stop at the count; the exe's buffer holds them all.
        check(c, &t, slots, &c.outputs[1], recs, &c.outputs[2], snan);
    }
    assert!(empty > 0 && drained > 0 && second > 0, "{empty} empty, {drained} drained, {second} from the second buffer");
    assert!(kinds.iter().all(|&n| n > 0), "every kind 0..7 and above: {kinds:?}");
}

/// The queue part of `0x608110` ([`PendingQueue::swap`]): the drained count and the index. The word at `+0x1A8` (dt) is the
/// part of the function that is not the queue's and is left out of the comparison.
#[test]
fn fn_00608110_swap_queue_words() {
    let v = load(include_str!("fn_vectors/00608110.vec"), "0x00608110");
    let mut seen = [0usize; 2];
    for c in returned(&v) {
        let owner = &c.inputs[0];
        let mut queue = queue_of(owner, &[0; 16], &[0; 16]);
        seen[(queue.index & 1) as usize] += 1;
        queue.swap();
        let mut expected = owner.clone();
        put(&mut expected, 0x13C, queue.counts[0] as u32);
        put(&mut expected, 0x140, queue.counts[1] as u32);
        put(&mut expected, 0x144, queue.index);
        put(&mut expected, 0x1A8, word(&c.outputs[0], 0x1A8));
        same(c.index, "owner", &c.outputs[0], &expected, false, &|_| false);
    }
    assert!(seen[0] > 0 && seen[1] > 0, "both buffers: {seen:?}");
}
