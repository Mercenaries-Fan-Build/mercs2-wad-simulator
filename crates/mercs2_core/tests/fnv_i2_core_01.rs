//! The infill lane i2_core_01's exe functions against the exe's own bytes: each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for one function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`: the exe's
//! machine code run in the emulator on the spec's cases), feeds the same inputs to the port's own item that does the
//! function's work, and compares every captured output bit for bit.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<va>.vec`
//! (add `--dump <memory dump>` for a spec that asks for `slots: auto`).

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

    /// The cases that returned, and how many did not: the exe's `fault`, `limit`, `left` and `badstack` rows.
    pub fn returned(v: &Vectors) -> (Vec<&Case>, usize) {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        let other = v.cases.len() - ok.len();
        (ok, other)
    }

    /// The little-endian word at byte offset `o` of `b`.
    pub fn word(b: &[u8], o: usize) -> u32 {
        u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
    }
}

use mercs2_core::delete_queue::{DeleteQueue, DeleteRecord};
use mercs2_core::timestep::Time;

/// The exe's delete queue as its globals hold it: `head` = `[0x16E9730]` (the count) and `[0x16E9734]` (the u16 mask),
/// `pend` = the 16 pending counts from `0x16E9738`, `recs` = the 8-byte records from `0x16E9778` and `tags` = the u16
/// tags from `0x1709778`. Only the first `count` records and tags are the queue's.
fn queue_of(head: &[u8], pend: &[u8], recs: &[u8], tags: &[u8], consumer: u32, disabled: bool) -> DeleteQueue {
    let count = support::word(head, 0) as usize;
    let mut q = DeleteQueue {
        records: Vec::new(),
        mask: u16::from_le_bytes([head[4], head[5]]),
        pending: std::array::from_fn(|i| support::word(pend, 4 * i) as i32),
        disabled,
        consumer,
    };
    for i in 0..count {
        let record = DeleteRecord { guid: support::word(recs, 8 * i), bytes: [recs[8 * i + 4], recs[8 * i + 5], recs[8 * i + 6], recs[8 * i + 7]] };
        q.records.push((record, u16::from_le_bytes([tags[2 * i], tags[2 * i + 1]])));
    }
    q
}

/// Compare the queue the port holds with the exe's globals after the call: the count, the mask, the 16 pending counts,
/// and for each queued record its 8 bytes and its tag. The words past the new count are not the queue's; the exe's
/// compaction leaves them where they were, which is checked against the input.
fn assert_queue_bytes(c: &mercs2_formats::fn_vectors::Case, q: &DeleteQueue, head: &[u8], pend: &[u8], recs: &[u8], tags: &[u8], before: [&[u8]; 3]) {
    assert_eq!(support::word(head, 0) as usize, q.records.len(), "case {} [0x16E9730] count", c.index);
    assert_eq!(u16::from_le_bytes([head[4], head[5]]), q.mask, "case {} [0x16E9734] mask", c.index);
    assert_eq!(&head[6..8], &before[0][6..8], "case {} the pad word after the mask is untouched", c.index);
    for (i, p) in q.pending.iter().enumerate() {
        assert_eq!(support::word(pend, 4 * i), *p as u32, "case {} pending[{i}]", c.index);
    }
    for (i, (r, tag)) in q.records.iter().enumerate() {
        assert_eq!(support::word(recs, 8 * i), r.guid, "case {} record {i} guid", c.index);
        assert_eq!(&recs[8 * i + 4..8 * i + 8], &r.bytes, "case {} record {i} bytes", c.index);
        assert_eq!(u16::from_le_bytes([tags[2 * i], tags[2 * i + 1]]), *tag, "case {} tag {i}", c.index);
    }
    let n = q.records.len();
    assert_eq!(&recs[8 * n..], &before[1][8 * n..], "case {} the records past the count are untouched", c.index);
    assert_eq!(&tags[2 * n..], &before[2][2 * n..], "case {} the tags past the count are untouched", c.index);
}

/// `0x4F31B0`, `DeleteQueue::clear_consumer` (and `DeleteQueue::unregister`, which adds the compaction call): reads
/// `[0x1175D2C]` (the handle, `~index`), the mask `[0x16E9734]`, the pending count `[0x16E9738 + 4i]`, the record count
/// `[0x16E9730]` and the tags from `0x1709778`; writes the mask, the tags, the pending count and the handle, and calls
/// the compaction `0x4F3310` when a tag is 0. The compaction is a recording stub in the spec (the harness cannot run its
/// native body `0x6C74B0` on a case's tags: see the spec), so the test compares the queue as the exe leaves it before
/// the compaction with the port's after `clear_consumer`, and the stub's call count with the port's answer. The
/// compaction itself is `DeleteQueue::compact` (0x4F3310), whose row is not this one's. The spec reaches every branch
/// (handle 0, pending 0, count 0 with pending set, a tag that becomes 0, no tag that does) and bounds the handle to 0 and
/// `~i` for `i` in 0..15, which is what the registration body `0x5006B0` gives. All 313 cases return.
#[test]
fn fn_004f31b0_clear_consumer() {
    let v = support::load(include_str!("fn_vectors/004f31b0.vec"), "0x004f31b0");
    let (ok, other) = support::returned(&v);
    assert_eq!((ok.len(), other), (313, 0));
    let (mut compactions, mut kept) = (0, 0);
    for c in ok {
        let (reg, head, pend, recs, tags) = (&c.inputs[0], &c.inputs[1], &c.inputs[2], &c.inputs[3], &c.inputs[4]);
        let mut q = queue_of(head, pend, recs, tags, support::word(reg, 0), false);
        let due = q.clear_consumer();
        let calls = support::word(&c.outputs[4], 0);
        assert_eq!(c.outputs[4].len(), 4 + 8 * calls as usize, "case {} the recorded calls are the count and a stub index and return address each", c.index);
        assert_eq!(calls, u32::from(due), "case {} calls of the compaction", c.index);
        compactions += usize::from(due);
        kept += usize::from(!due && support::word(reg, 0) != 0);
        assert_eq!(support::word(&c.outputs[0], 0), q.consumer, "case {} [0x1175D2C]", c.index);
        assert_queue_bytes(c, &q, &c.outputs[1], &c.outputs[1][8..], &c.outputs[2], &c.outputs[3], [head, recs, tags]);
    }
    assert!(compactions > 0 && kept > 0, "the cases reach both the compaction and the plain return");
}

/// `0x4F3230`, `DeleteQueue::push_out_of_bounds`: four stack arguments, of which the guid and the height (the scene
/// handle's frame, which the spec supplies as the bits of argument 4) matter. The exe asks `0x69FD30(guid)` only when the
/// height is outside +-2048 (an unordered compare is inside), and queues `{guid, 0}` through `0x4F30D0` when that answers
/// with AL = 0. The spec replaces the three callees (see it): the test compares the exe's count of `0x69FD30` calls with
/// the port's calls of its `exempt` closure (which answers with the spec's AL), and the stub's recorded record (the
/// 8 bytes behind `esi`) with the port's queued record. 175 rows, 16 of which push.
#[test]
fn fn_004f3230_push_out_of_bounds() {
    let v = support::load(include_str!("fn_vectors/004f3230.vec"), "0x004f3230");
    let (ok, other) = support::returned(&v);
    assert_eq!((ok.len(), other), (175, 0));
    let (mut pushed, mut exempt_seen, mut asked_rows) = (0, 0, 0);
    for c in ok {
        assert_eq!(support::word(&c.inputs[4], 4), 0, "case {} the call counter starts at 0", c.index);
        let guid = c.input_u32(0);
        let y = c.input_f32(3);
        let answer = support::word(&c.inputs[4], 0);
        let mut q = DeleteQueue::default();
        let mut asked = 0u32;
        q.push_out_of_bounds(guid, y, |g| {
            assert_eq!(g, guid, "case {} the guid asked about", c.index);
            asked += 1;
            answer & 0xFF != 0
        });
        assert_eq!(asked, support::word(&c.outputs[0], 0), "case {} calls of 0x69FD30", c.index);
        let calls = &c.outputs[1];
        let n = support::word(calls, 0) as usize;
        assert_eq!(calls.len(), 4 + 20 * n, "case {} recorded calls: a count, then stub, return address, esi and 8 bytes each", c.index);
        assert_eq!(q.records.len(), n, "case {} records queued", c.index);
        if n == 1 {
            let rec = &calls[16..24];
            assert_eq!(support::word(rec, 0), q.records[0].0.guid, "case {} queued guid", c.index);
            assert_eq!(&rec[4..8], &q.records[0].0.bytes, "case {} queued bytes", c.index);
            pushed += 1;
        }
        exempt_seen += usize::from(asked == 1 && n == 0);
        asked_rows += usize::from(asked == 1);
    }
    assert!(pushed > 0 && exempt_seen > 0 && asked_rows > pushed, "the cases reach the push, the exempt answer and the in-range return");
}

/// `0x671BD0`, `GuidMap::remove_unbound_runtime_scene`: four stack arguments (the key, two unread words, the record
/// whose `+0x30` model instance and `+0x34` render object are read). The exe calls the container's `+0x64` method
/// (`FUN_00649410`, a recording stub in the spec) once with `this` = `0xDF9C90` and the key, exactly when both words are 0.
/// The port holds a record for the key with the case's two words; it is removed exactly when the exe makes the call.
/// 83 rows, 16 of which make the call.
#[test]
fn fn_00671bd0_remove_unbound_runtime_scene() {
    use mercs2_core::guidmap::{GuidMap, RuntimeSceneObject};
    let v = support::load(include_str!("fn_vectors/00671bd0.vec"), "0x00671bd0");
    let (ok, other) = support::returned(&v);
    assert_eq!((ok.len(), other), (83, 0));
    let (mut removed, mut kept) = (0, 0);
    for c in ok {
        let key = c.input_u32(0);
        let rec = &c.inputs[3];
        let record = RuntimeSceneObject {
            pos: [0.0; 3],
            stamp: 0,
            quat: [0.0; 4],
            wake_radius: 0,
            model_instance: support::word(rec, 0x30),
            render_object: support::word(rec, 0x34),
            render_countdown: 0,
        };
        let mut map = GuidMap::new();
        map.insert_runtime_scene(key, record);
        let gone = map.remove_unbound_runtime_scene(key, &record);
        let calls = &c.outputs[0];
        let n = support::word(calls, 0) as usize;
        assert_eq!(calls.len(), 4 + 16 * n, "case {} recorded calls: a count, then stub, return address, this and key each", c.index);
        assert_eq!(usize::from(gone), n, "case {} calls of the container's +0x64", c.index);
        assert_eq!(map.runtime_scene(key).is_none(), gone, "case {} the record is gone exactly when removed", c.index);
        if n == 1 {
            assert_eq!(support::word(calls, 16), key, "case {} the key the exe passes", c.index);
            removed += 1;
        } else {
            kept += 1;
        }
    }
    assert!(removed > 0 && kept > 0, "the cases reach both the call and the return");
}

/// `DeleteQueue::unregister` is the exe's `0x4F31B0` whole: `clear_consumer` then the compaction `0x4F3310`
/// (`DeleteQueue::compact`, the records whose tag is not 0 stay in order), checked on the first case that empties a tag.
#[test]
fn unregister_is_clear_consumer_then_compact() {
    let mut q = DeleteQueue::default();
    for guid in [1, 2, 3] {
        q.push(DeleteRecord { guid, bytes: [0; 4] });
    }
    q.records[1].1 = 3;
    q.pending[0] = 3;
    q.unregister();
    assert_eq!(q.records.iter().map(|(r, t)| (r.guid, *t)).collect::<Vec<_>>(), vec![(2, 2)]);
    assert_eq!((q.mask, q.consumer, q.pending[0]), (0, 0, 0));
}

/// The timer object's fields the port holds, read from the 0x30 bytes of a case's timer buffer: the step counts
/// `+0x10`/`+0x14`, the sim time `+0x18`, the sim dt `+0x1C`, the frame dt `+0x20` and the byte `+0x24`.
fn time_of(b: &[u8]) -> Time {
    Time {
        steps: support::word(b, 0x10) as i32,
        substeps: support::word(b, 0x14) as i32,
        elapsed: f32::from_bits(support::word(b, 0x18)),
        dt: f32::from_bits(support::word(b, 0x1C)),
        frame_dt: f32::from_bits(support::word(b, 0x20)),
        flag_24: b[0x24] != 0,
        ..Time::default()
    }
}

/// Compare every byte of the exe's timer buffer after a reset with the port's: the held fields word by word, the
/// controller word `+0x28` (0, which the port does not hold) and the bytes in between and after, which the exe leaves as
/// they were.
fn assert_reset_bytes(c: &mercs2_formats::fn_vectors::Case, before: &[u8], after: &[u8], t: &Time) {
    assert_eq!(after.len(), 0x30, "case {} the capture is the 0x30 bytes of the timer", c.index);
    assert_eq!(&after[0x00..0x10], &before[0x00..0x10], "case {} bytes +0x00..+0x10 are untouched", c.index);
    assert_eq!(support::word(after, 0x10), t.steps as u32, "case {} +0x10 steps", c.index);
    assert_eq!(support::word(after, 0x14), t.substeps as u32, "case {} +0x14 substeps", c.index);
    assert_eq!(support::word(after, 0x18), t.elapsed.to_bits(), "case {} +0x18 elapsed", c.index);
    assert_eq!(support::word(after, 0x1C), t.dt.to_bits(), "case {} +0x1C dt", c.index);
    assert_eq!(support::word(after, 0x20), t.frame_dt.to_bits(), "case {} +0x20 frame dt", c.index);
    assert_eq!(after[0x24], u8::from(t.flag_24), "case {} +0x24", c.index);
    assert_eq!(&after[0x25..0x28], &before[0x25..0x28], "case {} bytes +0x25..+0x28 are untouched", c.index);
    assert_eq!(support::word(after, 0x28), 0, "case {} +0x28 controller word cleared", c.index);
    assert_eq!(&after[0x2C..0x30], &before[0x2C..0x30], "case {} bytes +0x2C.. are untouched", c.index);
}

/// `0x4F5B30`, `Time::reset` (the timer vtable `+0x0C`): one straight path that writes the sim time 0, both step counts 1,
/// the sim dt `[0xBCD278]`, the frame dt `[0xB977F8]`, and clears the byte `+0x24` and the dword `+0x28`. Every case
/// reaches the whole body (13 of 13 instructions); the generated cases give the fields their edge values (zero, one,
/// negative, infinities, NaNs, a non-zero controller word and byte).
#[test]
fn fn_004f5b30_reset() {
    let v = support::load(include_str!("fn_vectors/004f5b30.vec"), "0x004f5b30");
    let (ok, other) = support::returned(&v);
    assert_eq!((ok.len(), other), (147, 0));
    for c in ok {
        let before = &c.inputs[0];
        let mut t = time_of(before);
        t.reset();
        assert_reset_bytes(c, before, &c.outputs[1], &t);
    }
}

/// `0x4F5B70`, `Time::release` (the timer vtable `+0x10`), null controller branch: the exe tears the controller at
/// `+0x28` down (`0x4F5960`, a stub in every capture) only when it is non-zero; the port holds no controller, and the
/// spec keeps `+0x28` at 0, so the branch the 143 cases reach is the straight reset. The function stays partly open: the
/// controller branch is not compared.
#[test]
fn fn_004f5b70_release_null_controller() {
    let v = support::load(include_str!("fn_vectors/004f5b70.vec"), "0x004f5b70");
    let (ok, other) = support::returned(&v);
    assert_eq!((ok.len(), other), (143, 0));
    for c in ok {
        let before = &c.inputs[0];
        assert_eq!(support::word(before, 0x28), 0, "case {} the spec keeps the controller word at 0", c.index);
        let mut t = time_of(before);
        t.release();
        assert_reset_bytes(c, before, &c.outputs[0], &t);
    }
}
