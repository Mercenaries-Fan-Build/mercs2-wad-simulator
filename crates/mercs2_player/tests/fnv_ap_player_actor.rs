//! The job ap_player_actor's exe functions against the exe's own bytes: each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for one function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the same
//! inputs to the port's own item, and compares every captured output bit for bit.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};
    use mercs2_player::system::{RecordQueue, RECORD_QUEUE_SLOTS};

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
        assert_eq!(ok.len(), v.cases.len(), "every case must return");
        assert!(!ok.is_empty(), "the vectors file has cases");
        ok
    }

    pub fn word_at(block: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(block[off..off + 4].try_into().expect("a word is 4 bytes"))
    }

    pub fn words<const N: usize>(block: &[u8]) -> [i32; N] {
        std::array::from_fn(|i| word_at(block, 4 * i) as i32)
    }

    /// The 128 bytes at `0x12761D8` as the queue's 8 records.
    pub fn records(block: &[u8]) -> [[u8; 16]; RECORD_QUEUE_SLOTS] {
        std::array::from_fn(|i| block[16 * i..16 * i + 16].try_into().expect("a record is 16 bytes"))
    }

    pub fn flatten(records: &[[u8; 16]; RECORD_QUEUE_SLOTS]) -> Vec<u8> {
        records.iter().flatten().copied().collect()
    }

    /// The queue the cases' globals describe, the ones a case does not give being zero.
    pub fn queue() -> RecordQueue {
        RecordQueue::default()
    }
}

use mercs2_core::glam::Vec3;
use mercs2_player::locomotion::{has_nan, stamp_seconds};
use mercs2_player::system::RecordQueue;
use support::{flatten, queue, records, returned, word_at, words};

/// `0x00423E70` (28 bytes): the seconds since a stamp of the actor. The port's item is [`stamp_seconds`]; the clock
/// word is the one the stamp's pointer (`+4`) points to, a null pointer gives 0. Every row's `xmm0` low word is compared.
#[test]
fn fn_00423e70_stamp_seconds() {
    let v = support::load(include_str!("fn_vectors/00423e70.vec"), "0x00423e70");
    let (mut nulls, mut wraps) = (0, 0);
    for c in returned(&v) {
        let (stamp, clock) = (&c.inputs[0], &c.inputs[1]);
        let null = word_at(stamp, 4) == 0;
        let start = word_at(stamp, 0) as i32;
        let now = (!null).then(|| word_at(clock, 0) as i32);
        let got = stamp_seconds(start, now);
        assert_eq!(got.to_bits(), c.output_u32(0), "xmm0, case {}", c.index);
        nulls += usize::from(null);
        wraps += usize::from(now.is_some_and(|n| n.checked_sub(start).is_none()));
    }
    assert!(nulls > 0 && wraps > 0, "null pointers ({nulls}) and wrapping differences ({wraps}) are reached");
}

/// `0x0041F030` (89 bytes): whether a 3-float vector holds a NaN. The port's item is [`has_nan`]; `al` is compared on every
/// row. The exe's `_isnan` import ran as the dump's `msvcr80.dll` has it (`libraries:` in the spec).
#[test]
fn fn_0041f030_has_nan() {
    let v = support::load(include_str!("fn_vectors/0041f030.vec"), "0x0041f030");
    let (mut yes, mut no, mut per_lane) = (0, 0, [false; 3]);
    for c in returned(&v) {
        let b = &c.inputs[0];
        let lane = |i: usize| f32::from_bits(word_at(b, 4 * i));
        let got = has_nan(Vec3::new(lane(0), lane(1), lane(2)));
        assert_eq!(u32::from(got), c.output_u32(0) & 0xFF, "al, case {}", c.index);
        if got {
            yes += 1;
            per_lane[(0..3).find(|&i| lane(i).is_nan()).expect("a NaN lane")] = true;
        } else {
            no += 1;
        }
    }
    assert!(yes > 0 && no > 0 && per_lane.iter().all(|&l| l), "NaN rows {yes}, clean rows {no}, first NaN lane {per_lane:?}");
}

/// `0x00423C70` (44 bytes): registers a client. The port's item is [`RecordQueue::claim_client`]; the result and the
/// client byte are compared on every row.
#[test]
fn fn_00423c70_claim_client() {
    let v = support::load(include_str!("fn_vectors/00423c70.vec"), "0x00423c70");
    let (mut full, mut found) = (0, [false; 8]);
    for c in returned(&v) {
        let mut q = queue();
        q.clients = c.inputs[0][0];
        let got = q.claim_client();
        assert_eq!(got as u32, c.output_u32(0), "eax, case {}", c.index);
        assert_eq!(q.clients, c.outputs[1][0], "the client byte, case {}", c.index);
        if got == 0 {
            full += 1;
        } else {
            found[(!got) as usize] = true;
        }
    }
    assert!(full > 0 && found.iter().all(|&f| f), "a full byte ({full}) and every bit {found:?} are reached");
}

/// `0x00423E00` (93 bytes): compacts the queue. The port's item is [`RecordQueue::compact`]; the count, the 8 record
/// slots and the 8 masks are compared whole on every row.
#[test]
fn fn_00423e00_compact() {
    let v = support::load(include_str!("fn_vectors/00423e00.vec"), "0x00423e00");
    let (mut dropped, mut moved, mut empty) = (0, 0, 0);
    for c in returned(&v) {
        let mut q = queue();
        q.len = word_at(&c.inputs[0], 0) as i32;
        q.records = records(&c.inputs[1]);
        q.masks = c.inputs[2][..8].try_into().expect("8 masks");
        let before = q.clone();
        q.compact();
        assert_eq!(q.len, word_at(&c.outputs[0], 0) as i32, "the count, case {}", c.index);
        assert_eq!(flatten(&q.records), c.outputs[1], "the records, case {}", c.index);
        assert_eq!(q.masks.to_vec(), c.outputs[2], "the masks, case {}", c.index);
        dropped += usize::from(q.len < before.len.clamp(0, 8));
        moved += usize::from(q.records != before.records);
        empty += usize::from(before.len <= 0);
    }
    assert!(dropped > 0 && moved > 0 && empty > 0, "dropped {dropped}, moved {moved}, empty {empty}");
}

/// `0x00423B70` (252 bytes): a client takes its next record. The port's item is [`RecordQueue::take`]; the result, the
/// buffer, the closed byte, the reader word, the count, the pending counts, the records and the masks are compared on every row
/// (the compaction `0x00423E00` it calls runs in the exe as it is).
#[test]
fn fn_00423b70_take() {
    let v = support::load(include_str!("fn_vectors/00423b70.vec"), "0x00423b70");
    let (mut closed, mut idle, mut got, mut emptied, mut miss, mut zero_len) = (0, 0, 0, 0, 0, 0);
    for c in returned(&v) {
        let handle = word_at(&c.inputs[0], 0) as i32;
        let mut q = queue();
        q.closed = c.inputs[3][0];
        q.reader = word_at(&c.inputs[4], 0);
        q.len = word_at(&c.inputs[5], 0) as i32;
        q.pending = words::<8>(&c.inputs[6]);
        q.records = records(&c.inputs[7]);
        q.masks = c.inputs[8][..8].try_into().expect("8 masks");
        let before = q.clone();
        let mut out = [0xCD; 16];
        let n = q.take(handle, word_at(&c.inputs[2], 8), &mut out);
        let i = c.index;
        assert_eq!(n as u32, c.output_u32(0), "eax, case {i}");
        assert_eq!(out.to_vec(), c.outputs[1], "the buffer, case {i}");
        assert_eq!(q.closed, c.outputs[2][0], "the closed byte, case {i}");
        assert_eq!(q.reader, word_at(&c.outputs[2], 4), "the reader word, case {i}");
        assert_eq!(q.len, word_at(&c.outputs[3], 0) as i32, "the count, case {i}");
        assert_eq!(q.pending, words::<8>(&c.outputs[4]), "the pending counts, case {i}");
        assert_eq!(flatten(&q.records), c.outputs[5], "the records, case {i}");
        assert_eq!(q.masks.to_vec(), c.outputs[6], "the masks, case {i}");
        if before.closed != 0 {
            closed += 1;
        } else if n == 1 {
            got += 1;
            emptied += usize::from(q.len < before.len);
        } else if before.pending[(!handle) as usize] <= 0 {
            idle += 1;
        } else {
            miss += 1;
            zero_len += usize::from(before.len <= 0);
        }
    }
    assert!(closed > 0 && idle > 0 && got > 0 && emptied > 0 && miss > 0 && zero_len > 0, "closed {closed}, idle {idle}, got {got}, emptied {emptied}, miss {miss}, zero_len {zero_len}");
}

/// `0x00423CA0` (a jump through the SecuROM slot `0x245F9B8`, body `0x6B9CF0`): a client gives its handle back. The
/// port's item is [`RecordQueue::release_client`]; the handle word, the client byte, the count word, the pending counts
/// the masks and the 8 record slots are compared on every row. The slot's native body ran as the dump has it (`slots: auto`);
/// its continuation `0x6B9D6B` returns into the compaction `0x423E00` (the sum `[0x245A8D4] + [0x694219]`).
#[test]
fn fn_00423ca0_release_client() {
    let v = support::load(include_str!("fn_vectors/00423ca0.vec"), "0x00423ca0");
    let (mut none, mut idle, mut cleared, mut compacted) = (0, 0, 0, 0);
    for c in returned(&v) {
        let mut handle = word_at(&c.inputs[0], 0) as i32;
        let mut q = queue();
        q.clients = c.inputs[1][0];
        q.len = word_at(&c.inputs[2], 0) as i32;
        q.pending = words::<8>(&c.inputs[3]);
        q.masks = c.inputs[4][..8].try_into().expect("8 masks");
        q.records = records(&c.inputs[5]);
        let before = q.clone();
        q.release_client(&mut handle);
        let i = c.index;
        assert_eq!(handle, word_at(&c.outputs[0], 0) as i32, "the handle, case {i}");
        assert_eq!(q.clients, c.outputs[1][0], "the client byte, case {i}");
        assert_eq!(q.len, word_at(&c.outputs[2], 0) as i32, "the count, case {i}");
        assert_eq!(q.pending, words::<8>(&c.outputs[3]), "the pending counts, case {i}");
        assert_eq!(q.masks.to_vec(), c.outputs[4], "the masks, case {i}");
        assert_eq!(flatten(&q.records), c.outputs[5], "the records, case {i}");
        let h = word_at(&c.inputs[0], 0) as i32;
        if h == 0 {
            none += 1;
        } else if before.pending[(!h) as usize] == 0 {
            idle += 1;
        } else {
            cleared += 1;
            compacted += usize::from(q.records != before.records);
        }
    }
    assert!(none > 0 && idle > 0 && cleared > 0 && compacted > 0, "no handle {none}, nothing pending {idle}, pending cleared {cleared}, records moved by the compaction {compacted}");
}

/// `0x0041FDE0` (19 bytes): the probe's object registers a client when it has none. The port's item is
/// [`RecordQueue::open_client`]; the object's 0x20 bytes and the client byte are compared on every row.
#[test]
fn fn_0041fde0_open_client() {
    let v = support::load(include_str!("fn_vectors/0041fde0.vec"), "0x0041fde0");
    let (mut had, mut made, mut none_free) = (0, 0, 0);
    for c in returned(&v) {
        let mut obj = c.inputs[0].clone();
        let mut handle = word_at(&obj, 0x10) as i32;
        let mut q = queue();
        q.clients = c.inputs[1][0];
        q.open_client(&mut handle);
        obj[0x10..0x14].copy_from_slice(&handle.to_le_bytes());
        assert_eq!(obj, c.outputs[0], "the object, case {}", c.index);
        assert_eq!(q.clients, c.outputs[1][0], "the client byte, case {}", c.index);
        match (word_at(&c.inputs[0], 0x10), handle) {
            (0, 0) => none_free += 1,
            (0, _) => made += 1,
            _ => had += 1,
        }
    }
    assert!(had > 0 && made > 0 && none_free > 0, "had {had}, made {made}, none free {none_free}");
}

/// `0x0041FE00` (23 bytes): the probe's object gives its client back. The port's item is [`RecordQueue::close_client`];
/// the object's bytes, the client byte, the count, the pending counts and the masks are compared on every row (the slot
/// `0x423CA0` ran as the dump has it).
#[test]
fn fn_0041fe00_close_client() {
    let v = support::load(include_str!("fn_vectors/0041fe00.vec"), "0x0041fe00");
    let (mut none, mut held) = (0, 0);
    for c in returned(&v) {
        let mut obj = c.inputs[0].clone();
        let mut handle = word_at(&obj, 0x10) as i32;
        let mut q: RecordQueue = queue();
        q.clients = c.inputs[1][0];
        q.len = word_at(&c.inputs[2], 0) as i32;
        q.pending = words::<8>(&c.inputs[3]);
        q.masks = c.inputs[4][..8].try_into().expect("8 masks");
        q.close_client(&mut handle);
        obj[0x10..0x14].copy_from_slice(&handle.to_le_bytes());
        let i = c.index;
        assert_eq!(obj, c.outputs[0], "the object, case {i}");
        assert_eq!(q.clients, c.outputs[1][0], "the client byte, case {i}");
        assert_eq!(q.len, word_at(&c.outputs[2], 0) as i32, "the count, case {i}");
        assert_eq!(q.pending, words::<8>(&c.outputs[3]), "the pending counts, case {i}");
        assert_eq!(q.masks.to_vec(), c.outputs[4], "the masks, case {i}");
        if word_at(&c.inputs[0], 0x10) == 0 {
            none += 1;
        } else {
            held += 1;
        }
    }
    assert!(none > 0 && held > 0, "no handle {none}, a handle {held}");
}
