//! The exe's own bytes (`tests/fn_vectors/<va>.vec`, run by `mercs2_probe fn-vectors`) against the port's items.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }
    pub fn all_returned(v: &Vectors) -> Vec<&Case> {
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
        }
        v.cases.iter().collect()
    }
    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }
}

use mercs2_physics::hkp::broadphase::{BroadphaseHandle, FloatAabb};
use mercs2_physics::hkp::phantom::AabbPhantom;
use mercs2_physics::hkp::shape::{BoxShape, ChildShape, Convex, ListChild, ListShape};
use support::{all_returned, load, word};

/// `0x8C8830` (`FUN_008c8830`), container `+0x14` getChildShape of the list shape. The exe returns the first dword of record
/// `key` of the child table at `this+0x08` (records of 0x10 bytes; `[this+8] + key*16`). The port's item is
/// `ListShape::child` (`hkp/shape.rs`), which keeps its children as values: it has no address and no first dword to return.
/// So this test is PARTIAL (see the handover): it compares the exe's returned dword with the record the exe reads (the
/// harness's own record at `key*16`), and checks that the port's `child(key)` is the same record: each port child carries
/// the record's second dword as its `collision_filter_info`. The table pointer at `this+8` and the object (which the exe
/// does not write) have no port counterpart; the exe's leaving of the object is compared as bytes.
#[test]
fn fn_008c8830_list_child_record_selection() {
    let v = load(include_str!("fn_vectors/008c8830.vec"), "0x008c8830");
    let rows = all_returned(&v);
    assert_eq!(rows.len(), 207);
    for c in rows {
        let this = &c.inputs[0];
        let records = &c.inputs[3];
        // outputs: [0] = eax, [1] = this (the exe does not write the object)
        assert_eq!(c.outputs[1], *this, "case {} the exe leaves the object as it was", c.index);
        let key = c.input_u32(1);
        assert!(key <= 8, "case {} key {key} is inside the nine children the port builds", c.index);
        let rec = |k: usize| (word(records, 16 * k), word(records, 16 * k + 4));
        assert_eq!(c.output_u32(0), rec(key as usize).0, "case {} the exe returns the first dword of record {key}", c.index);
        let children: Vec<ListChild> = (0..9)
            .map(|k| ListChild {
                shape: ChildShape::Convex(Convex::Box(BoxShape::new([1.0, 1.0, 1.0, 0.0], 0.0))),
                collision_filter_info: rec(k).1,
            })
            .collect();
        let list = ListShape::new(children);
        assert_eq!(
            list.child(key).collision_filter_info,
            rec(key as usize).1,
            "case {} the port's child(key) is record {key}",
            c.index
        );
    }
}

/// `0x417600` (`FUN_00417600`), container `+0x0C` getNextKey of the list shape: eax = key + 1, returned while it is below the
/// child count (`[this+0x0C]`, signed), else -1. The port's item is `ListShape::next_key` (`hkp/shape.rs`); its count is the
/// children's length, which is the exe's count field (`+0x1C` of the list, `+0x0C` of its container at `+0x10`).
/// Both branches are reached: the vectors have rows returning -1 and rows returning key + 1 (checked below).
#[test]
fn fn_00417600_list_next_key() {
    let v = load(include_str!("fn_vectors/00417600.vec"), "0x00417600");
    let rows = all_returned(&v);
    assert_eq!(rows.len(), 161);
    let (mut past_end, mut below) = (0, 0);
    for c in rows {
        let count = word(&c.inputs[0], 0x0C) as i32;
        assert!((0..=16).contains(&count), "case {} count {count} is a child count", c.index);
        let key = c.input_u32(1);
        let children: Vec<ListChild> = (0..count)
            .map(|_| ListChild {
                shape: ChildShape::Convex(Convex::Box(BoxShape::new([1.0, 1.0, 1.0, 0.0], 0.0))),
                collision_filter_info: 0,
            })
            .collect();
        let list = ListShape::new(children);
        let want = c.output_u32(0);
        assert_eq!(list.next_key(key), want, "case {} next_key({}) with {count} children", c.index, key as i32);
        if want == u32::MAX {
            past_end += 1;
        } else {
            below += 1;
        }
        assert_eq!(c.outputs[1], c.inputs[0], "case {} the exe leaves the object as it was", c.index);
    }
    assert!(past_end > 0 && below > 0, "both branches are reached: {past_end} past the end, {below} below");
}

/// The overlap array's entries as the port holds them. The exe's dword is the collidable's identity, so each word maps to the
/// handle `Entity(word)`: an injective map on the 32-bit word, so equal words are equal handles and the comparison loses nothing.
fn handle(word: u32) -> BroadphaseHandle {
    BroadphaseHandle::Entity(word as usize)
}

/// A phantom whose overlap array holds `entries` in order, built through the port's own add.
fn phantom_with(entries: &[u32]) -> AabbPhantom {
    let mut p = AabbPhantom::new(&FloatAabb { min: [0.0; 4], max: [0.0; 4] }, 0);
    for &e in entries {
        p.add_overlapping_collidable(handle(e));
    }
    p
}

/// `0x8DEB40` (`FUN_008deb40`), hkpAabbPhantom isOverlappingCollidableAdded: writes the byte 1 to `*out` when one of the `count`
/// entries (`[this+0xC0]` is the array, `[this+0xC4]` the count) equals the collidable, else 0. The port's item is
/// `AabbPhantom::is_overlapping_collidable_added` (`hkp/phantom.rs`). `eax` (the out pointer on return) is the exe's register:
/// no port item returns it, so it is not compared.
#[test]
fn fn_008deb40_is_overlapping_collidable_added() {
    let v = load(include_str!("fn_vectors/008deb40.vec"), "0x008deb40");
    let rows = all_returned(&v);
    assert_eq!(rows.len(), 368);
    let (mut found, mut absent) = (0, 0);
    for c in rows {
        // inputs: [0] = the object, [1] = out (no bytes), [2] = the collidable; outputs: [0] = the bool, [1] = eax, [2] = the object
        let obj = &c.inputs[0];
        let count = word(obj, 0xC4) as usize;
        let entries: Vec<u32> = (0..count).map(|i| word(obj, 0x100 + 4 * i)).collect();
        let p = phantom_with(&entries);
        let got = p.is_overlapping_collidable_added(handle(word(&c.inputs[2], 0)));
        assert_eq!(c.outputs[0], vec![u8::from(got)], "case {} the bool at out", c.index);
        if got {
            found += 1;
        } else {
            absent += 1;
        }
        assert_eq!(c.outputs[2], *obj, "case {} the exe leaves the object as it was", c.index);
    }
    assert!(found > 0 && absent > 0, "both results are reached: {found} found, {absent} absent");
}

/// `0x8DEB80` (`FUN_008deb80`), hkpAabbPhantom addOverlappingCollidable: the veto `0x8DF200` runs (no listeners in these rows: it
/// accepts); on accept the collidable is stored at index count of the array and count goes up by one. The port's item is
/// `AabbPhantom::add_overlapping_collidable` (no veto, no grow). NOT covered: the grow through `0x88CF20` (count equal to the
/// capacity; the spec fixes capacity above count) and the veto with listeners (the port has no listener list). `eax` is the
/// exe's register (the masked capacity on accept), not compared.
#[test]
fn fn_008deb80_add_overlapping_collidable() {
    let v = load(include_str!("fn_vectors/008deb80.vec"), "0x008deb80");
    let rows = all_returned(&v);
    assert_eq!(rows.len(), 368);
    for c in rows {
        // inputs: [0] = the object, [1] = the collidable; outputs: [0] = eax, [1] = the object after the call
        let obj = &c.inputs[0];
        let count = word(obj, 0xC4) as usize;
        let entries: Vec<u32> = (0..count).map(|i| word(obj, 0x100 + 4 * i)).collect();
        let mut p = phantom_with(&entries);
        p.add_overlapping_collidable(handle(word(&c.inputs[1], 0)));
        let after = &c.outputs[1];
        let exe_count = word(after, 0xC4) as usize;
        let exe_entries: Vec<BroadphaseHandle> = (0..exe_count).map(|i| handle(word(after, 0x100 + 4 * i))).collect();
        assert_eq!(exe_count, count + 1, "case {} the exe's count goes up by one", c.index);
        assert_eq!(p.overlapping_collidables(), exe_entries.as_slice(), "case {} the overlap array", c.index);
        // the exe writes only the count (0xC4) and the new entry at index count: every other byte is as it was
        let slot = 0x100 + 4 * count;
        for off in 0..obj.len() {
            if (0xC4..0xC8).contains(&off) || (slot..slot + 4).contains(&off) {
                continue;
            }
            assert_eq!(after[off], obj[off], "case {} byte {off:#x} the exe leaves as it was", c.index);
        }
    }
}
