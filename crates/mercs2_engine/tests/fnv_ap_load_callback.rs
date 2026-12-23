//! The `Pg` asset callback table against the exe's own bytes: the poll `0x5A28F0` and the registration
//! `0x5A2550` (`tests/fn_vectors/`), run with the Lua calls, the asset manager and the array grow stubbed.
//! [`mercs2_engine::asset_requests::AssetRequests`] must keep, cancel, free and call the same records, in
//! the same order, with the same success.

use std::path::Path;

use mercs2_engine::asset_requests::{AssetOp, AssetRecord, AssetRequests, AssetState, Scan};
use mercs2_formats::fn_vectors::{Case, End, Vectors};

const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";
/// The records of a case's table, at most (`records` is 0x78 bytes).
const SLOTS: usize = 3;
const RECORD: usize = 0x28;

fn vectors(name: &str, function: &str) -> Vectors {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fn_vectors").join(name);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let v = Vectors::parse(&text).unwrap_or_else(|e| panic!("{name}: {e}"));
    assert_eq!(v.header("function"), Some(function), "{name}");
    assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "{name}");
    assert!(!v.cases.is_empty(), "{name}");
    for c in &v.cases {
        assert_eq!(c.end, End::Returned, "{name} case {}: {}", c.index, c.detail);
    }
    v
}

fn word(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().expect("a word"))
}

fn half(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(b[at..at + 2].try_into().expect("a half"))
}

fn op(byte: u8) -> AssetOp {
    match byte {
        0 => AssetOp::Load,
        1 => AssetOp::Unload,
        other => panic!("op {other}"),
    }
}

fn count(case: &Case, mgr: &[u8]) -> usize {
    let n = word(mgr, 0xC28) as usize;
    assert!(n <= SLOTS, "case {}: count {n}", case.index);
    n
}

/// The port's table of a case's first `n` records; a record's callback is its mark (`+0x18`).
fn table(records: &[u8], n: usize) -> AssetRequests<u32> {
    let mut t = AssetRequests::default();
    for i in 0..n {
        let r = &records[i * RECORD..(i + 1) * RECORD];
        let record = (word(r, 0) != 0).then(|| AssetRecord {
            name_hash: word(r, 4),
            type_hash: word(r, 8),
            op: op(r[0x20]),
            callback: word(r, 0x18),
        });
        t.store(Scan::default(), record);
    }
    t
}

/// The callbacks the exe ran in a case: each record's mark and the success pushed for it.
fn exe_calls(v: &Vectors, i: usize, calls: usize, stack: usize) -> Vec<(u32, bool)> {
    let pushed = &v.cases[i].outputs[stack];
    v.calls(i, calls)
        .unwrap_or_else(|e| panic!("case {i}: {e}"))
        .iter()
        .filter(|c| c.stub == "call")
        .enumerate()
        .map(|(k, c)| {
            // With the references below 1 each call has pushed one value: a boolean.
            assert_eq!(word(pushed, k * 8 + 4), 1, "case {i}: push {k} is no boolean");
            (word(&c.args[1].bytes, 0), word(pushed, k * 8) != 0)
        })
        .collect()
}

/// Which slots are live, and in each live one the record's name, type, op and mark.
fn port_slots(t: &AssetRequests<u32>) -> Vec<Option<(u32, u32, u8, u32)>> {
    (0..SLOTS).map(|i| t.record(i).map(|r| (r.name_hash, r.type_hash, r.op as u8, r.callback))).collect()
}

fn exe_slots(records: &[u8]) -> Vec<Option<(u32, u32, u8, u32)>> {
    records.as_chunks::<RECORD>().0.iter().map(|r| (word(r, 0) != 0).then(|| (word(r, 4), word(r, 8), r[0x20], word(r, 0x18)))).collect()
}

fn asset(obj: &[u8]) -> AssetState {
    AssetState {
        state: half(obj, 0x14),
        holds: [half(obj, 0x0C), half(obj, 0x0E), half(obj, 0x10), half(obj, 0x12)],
        busy: half(obj, 0x16) & 7 != 0,
    }
}

/// Poll the port's table of a case and compare calls and freed slots. `of` answers the asset record of the
/// record in slot `i`.
fn poll(v: &Vectors, i: usize, records_in: &[u8], n: usize, of: impl Fn(usize) -> Option<AssetState>) {
    let case = &v.cases[i];
    let mut t = table(records_in, n);
    let marks: Vec<u32> = (0..n).map(|s| word(records_in, s * RECORD + 0x18)).collect();
    let mut ran = Vec::new();
    let mut from = 0;
    while let Some((slot, record, success)) = t.take_ready(from, |r| {
        of(marks.iter().position(|&m| m == r.callback).expect("the record's slot"))
    }) {
        ran.push((record.callback, success));
        from = slot + 1;
    }
    assert_eq!(ran, exe_calls(v, i, 0, 1), "case {i}: callbacks");
    // A record that waits keeps its slot; the exe may have rewritten its first word, never its others.
    let out = &case.outputs[2];
    for s in 0..n {
        assert_eq!(t.record(s).is_some(), word(out, s * RECORD) != 0, "case {i}: slot {s}");
    }
}

#[test]
fn fn_005a28f0_the_poll_calls_and_frees_the_completed_records() {
    let v = vectors("005a28f0.vec", "0x005a28f0");
    for (i, case) in v.cases.iter().enumerate() {
        // mgr, self, state, stack, records, obj0, obj1, obj2, gone
        let [mgr, _, _, _, records, obj0, obj1, obj2, gone] = &case.inputs[..] else { panic!("case {i}: inputs") };
        let objects = [obj0, obj1, obj2];
        let n = count(case, mgr);
        poll(&v, i, records, n, |slot| match op(records[slot * RECORD + 0x20]) {
            // A load reads the record's own asset (`0x01170100 + 0x20 * k`).
            AssetOp::Load => {
                let at = word(records, slot * RECORD);
                let k = (at.wrapping_sub(0x0117_0100) / 0x20) as usize;
                Some(asset(objects[k]))
            }
            // An unload looks the asset up again: the lookup stub answers `gone`'s address.
            AssetOp::Unload => Some(asset(gone)),
        });
    }
}

#[test]
fn fn_005a28f0_an_unload_whose_record_is_gone_succeeds() {
    let v = vectors("005a28f0_gone.vec", "0x005a28f0");
    for (i, case) in v.cases.iter().enumerate() {
        // mgr, self, state, stack, records
        let [mgr, _, _, _, records] = &case.inputs[..] else { panic!("case {i}: inputs") };
        let n = count(case, mgr);
        poll(&v, i, records, n, |_| None);
    }
}

#[test]
fn fn_005a2550_a_registration_cancels_the_other_op_and_takes_the_same_slot() {
    let v = vectors("005a2550.vec", "0x005a2550");
    for (i, case) in v.cases.iter().enumerate() {
        // mgr, name_ref, type_ref, cb_lo, cb_hi, op, name_hash, type_hash, state, stack, records, record, tvalue
        let [mgr, _, _, cb_lo, _, op_in, name, ty, _, _, records, _, _] = &case.inputs[..] else { panic!("case {i}: inputs") };
        let n = count(case, mgr);
        let (name, ty, op_in, mark) = (word(name, 0), word(ty, 0), op(op_in[0]), word(cb_lo, 0));
        let mut t = table(records, n);
        let mut scan = Scan::default();
        let mut ran = Vec::new();
        while let Some(old) = t.cancel_next(&mut scan, name, ty, op_in) {
            ran.push((old.callback, false));
        }
        t.store(scan, Some(AssetRecord { name_hash: name, type_hash: ty, op: op_in, callback: mark }));
        assert_eq!(ran, exe_calls(&v, i, 1, 2), "case {i}: cancelled callbacks");

        let grown: Vec<u32> =
            v.calls(i, 1).unwrap().iter().filter(|c| c.stub == "grow").map(|c| c.args[0].word).collect();
        let al = case.output_u32(0) & 0xFF;
        if t.len() > n {
            // The table needs one record more; the stubbed grow fails, so the exe writes nothing.
            assert_eq!((grown.as_slice(), al, t.len()), ([n as u32 + 1].as_slice(), 0, n + 1), "case {i}");
        } else {
            assert_eq!((grown.len(), al), (0, 1), "case {i}");
            let out = exe_slots(&case.outputs[3]);
            assert_eq!(port_slots(&t)[..n], out[..n], "case {i}: the table");
        }
    }
}
