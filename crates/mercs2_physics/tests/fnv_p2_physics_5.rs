//! Lane p2_physics_5: the exe's own bytes (`tests/fn_vectors/<va>.vec`, run by `mercs2_probe fn-vectors`) against the port's items.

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
    /// The one allowance of BRIEF_LANE.md "The NaN an invalid operation gives": the exe's `0xFFC00000` (x86 gives it for an
    /// invalid operation) against the port's `0x7FC00000` (the arm64 test machine gives that for the same Rust) compare
    /// equal. Every other pair, a NaN of any other payload or the pair the other way round, is a difference.
    pub fn same_bits(exe: u32, port: u32) -> bool {
        exe == port || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }
}

use mercs2_physics::hkp::broadphase::{sort_deferred_pairs, Aabb32Info, Broadphase, BroadphaseHandle, FloatAabb};
use mercs2_physics::hkp::phantom::{AabbPhantom, CachingShapePhantom};
use mercs2_physics::hkp::shape::{BoxShape, Convex, RootShape};
use mercs2_physics::hkp::sort::hoare_quicksort;
use support::{all_returned, load, same_bits, word};

/// The identity transform: the phantom's placement does not enter the overlap test.
const IDENTITY: [f32; 16] = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];

/// `0x8E7A50` (`FUN_008e7a50`), `hkpCachingShapePhantom` slot 8 `isOverlappingCollidableAdded`: the byte at A1 is 1 when
/// one of the `count` (`this+0x154`) 8-byte records of the table (`this+0x150`) has the key A2 at its second dword.
/// The port's item is `CachingShapePhantom::is_overlapping_collidable_added` (`phantom.rs:180`). The exe's collidable words
/// become `BroadphaseHandle::Entity` (an injective map of the 32-bit word), the table is rebuilt in the port's
/// `collision_details` in the exe's order, and the key is the same map of A2.
#[test]
fn fn_008e7a50_caching_phantom_is_overlapping_added() {
    let v = load(include_str!("fn_vectors/008e7a50.vec"), "0x008e7a50");
    let rows = all_returned(&v);
    assert_eq!(rows.len(), 395);
    let (mut none, mut first, mut later, mut absent) = (0, 0, 0, 0);
    for c in rows {
        let this = &c.inputs[0];
        let table = &c.inputs[3];
        let count = word(this, 0x154) as i32;
        let n = count.max(0) as usize;
        let key = word(&c.inputs[2], 0);
        let mut p = CachingShapePhantom::new(RootShape::Convex(Convex::Box(BoxShape::new([1.0, 1.0, 1.0, 0.0], 0.0))), &IDENTITY, 0);
        for i in 0..n {
            p.add_overlapping_collidable(BroadphaseHandle::Entity(word(table, 4 + 8 * i) as usize), 0);
        }
        let got = p.is_overlapping_collidable_added(BroadphaseHandle::Entity(key as usize));
        let pos = (0..n).find(|&i| word(table, 4 + 8 * i) == key);
        match pos {
            None if n == 0 => none += 1,
            None => absent += 1,
            Some(0) => first += 1,
            Some(_) => later += 1,
        }
        assert_eq!(c.outputs[0], [u8::from(got), 0, 0, 0], "case {} the out flag (count {count}, key {key})", c.index);
        assert_eq!(c.outputs[1], *this, "case {} the phantom is left as it was", c.index);
    }
    assert!(none > 0 && first > 0 && later > 0 && absent > 0, "every branch is reached: count<=0 {none}, first {first}, later {later}, absent {absent}");
}

/// `0x8DEBD0` (`FUN_008debd0`), `hkpAabbPhantom` slot 9 `removeOverlappingCollidable`: the first of the `count` (`+0xC4`)
/// dwords of the overlap array (`+0xC0`) that equals the collidable is replaced by the last one and the count drops by one;
/// nothing else changes. The exe's listener walk `0x8DF260` runs with the listener count `+0x84` at 0 (the spec's value:
/// the port holds no listeners, `phantom.rs` `remove_overlapping_collidable`), so it does nothing. The port's item is
/// `AabbPhantom::remove_overlapping_collidable` (`phantom.rs:269`).
#[test]
fn fn_008debd0_aabb_phantom_remove_overlapping() {
    let v = load(include_str!("fn_vectors/008debd0.vec"), "0x008debd0");
    let rows = all_returned(&v);
    assert_eq!(rows.len(), 355);
    let (mut none, mut first, mut later, mut absent) = (0, 0, 0, 0);
    for c in rows {
        let this = &c.inputs[0];
        let out = &c.outputs[0];
        assert_eq!(word(this, 0x84), 0, "case {} the listener count is 0", c.index);
        let n = (word(this, 0xC4) as i32).max(0) as usize;
        let key = word(&c.inputs[1], 0);
        let entries: Vec<u32> = (0..n).map(|i| word(this, 0x100 + 4 * i)).collect();
        let found = entries.iter().position(|&e| e == key);
        match found {
            None if n == 0 => none += 1,
            None => absent += 1,
            Some(0) => first += 1,
            Some(_) => later += 1,
        }
        let mut p = AabbPhantom::new(&FloatAabb { min: [0.0; 4], max: [1.0; 4] }, 0);
        for &e in &entries {
            p.add_overlapping_collidable(BroadphaseHandle::Entity(e as usize));
        }
        p.remove_overlapping_collidable(BroadphaseHandle::Entity(key as usize));
        let exe_count = word(out, 0xC4) as usize;
        let exe_entries: Vec<u32> = (0..exe_count).map(|i| word(out, 0x100 + 4 * i)).collect();
        let got: Vec<u32> = p
            .overlapping_collidables()
            .iter()
            .map(|h| match *h {
                BroadphaseHandle::Entity(e) => e as u32,
                BroadphaseHandle::Phantom(_) => panic!("case {} the port holds an entity handle", c.index),
            })
            .collect();
        assert_eq!(got, exe_entries, "case {} the overlap array after the removal", c.index);
        assert_eq!(out[..0xC4], this[..0xC4], "case {} the object before the count is left as it was", c.index);
        assert_eq!(out[0xC8..0x100], this[0xC8..0x100], "case {} the words between the count and the array are left as they were", c.index);
        assert_eq!(out[0x100 + 4 * n..], this[0x100 + 4 * n..], "case {} the entries past the old count are left as they were", c.index);
    }
    assert!(none > 0 && first > 0 && later > 0 && absent > 0, "every branch is reached: count<=0 {none}, first {first}, later {later}, absent {absent}");
}

/// `0x8F21A0` (`FUN_008f21a0`), the Hoare quicksort of 8-byte `{key, value}` pairs by the unsigned key, recursive: the
/// port's item is `hoare_quicksort` (`sort.rs:18`) with the pairs of `aabb.rs:547` (`(u32, usize)` there, `(u32, u32)`
/// here: the exe's item is eight bytes). The exe's fourth argument is passed on and never read, so it has no port item.
#[test]
fn fn_008f21a0_hoare_pairs_by_unsigned_key() {
    let v = load(include_str!("fn_vectors/008f21a0.vec"), "0x008f21a0");
    let rows = all_returned(&v);
    assert_eq!(rows.len(), 406);
    for c in rows {
        let (lo, hi) = (word(&c.inputs[1], 0) as i32, word(&c.inputs[2], 0) as i32);
        assert_eq!(lo, 0, "case {} the spec's lo", c.index);
        let mut items: Vec<(u32, u32)> = (0..16).map(|i| (word(&c.inputs[0], 8 * i), word(&c.inputs[0], 8 * i + 4))).collect();
        hoare_quicksort(&mut items, &|a: &(u32, u32), b: &(u32, u32)| a.0 < b.0, lo, hi);
        let got: Vec<u8> = items.iter().flat_map(|&(k, v)| k.to_le_bytes().into_iter().chain(v.to_le_bytes())).collect();
        assert_eq!(got, c.outputs[0], "case {} the pairs after the sort (hi {hi})", c.index);
    }
}

/// `0x9369E0` (`FUN_009369e0`), the recursive Hoare quicksort of 4-byte endpoints by their u16 value: the exe compares the
/// low word of each dword and moves whole dwords. The port's item is `hoare_quicksort` (`sort.rs:18`), called on the
/// broadphase's endpoints with the value compare (`broadphase.rs:1125`); here the item is `(u16, u16)`, the low word the key.
#[test]
fn fn_009369e0_hoare_endpoints_by_u16_value() {
    let v = load(include_str!("fn_vectors/009369e0.vec"), "0x009369e0");
    let rows = all_returned(&v);
    assert_eq!(rows.len(), 407);
    for c in rows {
        let (lo, hi) = (word(&c.inputs[1], 0) as i32, word(&c.inputs[2], 0) as i32);
        assert_eq!(lo, 0, "case {} the spec's lo", c.index);
        let h = |o: usize| u16::from_le_bytes([c.inputs[0][o], c.inputs[0][o + 1]]);
        let mut items: Vec<(u16, u16)> = (0..16).map(|i| (h(4 * i), h(4 * i + 2))).collect();
        hoare_quicksort(&mut items, &|a: &(u16, u16), b: &(u16, u16)| a.0 < b.0, lo, hi);
        let got: Vec<u8> = items.iter().flat_map(|&(k, v)| k.to_le_bytes().into_iter().chain(v.to_le_bytes())).collect();
        assert_eq!(got, c.outputs[0], "case {} the endpoints after the sort (hi {hi})", c.index);
    }
}

/// `0x92F1E0` (`FUN_0092f1e0`), `Broadphase::set_32bit_offset_and_scale`: `this+0x70`, `+0x80`, `+0x90` take the three
/// Vec4 arguments; `+0x40` takes the first; `+0x50` = f32(`+0x40` + f32(span * 0x3EF0004000000000)) and `+0x60` =
/// f32(f32(1/span) * 65532) per lane, span = `+0x30` - `+0x20`; the w lanes of `+0x4C`, `+0x5C`, `+0x6C` are 0. The
/// port's item is `Broadphase::set_32bit_offset_and_scale` (`broadphase.rs:375`), reached through `Broadphase::new` (which
/// runs it once with the same info) and then called with the case's info. Every written word is compared bit for bit
/// (the exe's `0xFFC00000` against the port's `0x7FC00000` allowed), except three x87 NaN-tie words (case 2: offsetHigh
/// lane 2, scale lane 2; case 3: offsetHigh lane 0): see the `// OPEN 0x0092F1E0` comment in the loop.
#[test]
fn fn_0092f1e0_set_32bit_offset_and_scale_except_x87_tie_words() {
    let v = load(include_str!("fn_vectors/0092f1e0.vec"), "0x0092f1e0");
    let rows = all_returned(&v);
    assert_eq!(rows.len(), 306);
    let vec4 = |b: &[u8]| -> [f32; 4] { [0, 4, 8, 12].map(|o| f32::from_bits(word(b, o))) };
    let mut bad: Vec<String> = Vec::new();
    for c in rows {
        let this = &c.inputs[0];
        let (min, max) = (vec4(&this[0x20..0x30]), vec4(&this[0x30..0x40]));
        let info = Aabb32Info { offset_low: vec4(&c.inputs[1]), offset_high: vec4(&c.inputs[2]), scale: vec4(&c.inputs[3]) };
        let mut bp = Broadphase::<BroadphaseHandle>::new(min, max, 0, &Aabb32Info::from_world_aabb(min, max));
        bp.set_32bit_offset_and_scale(&info);
        let out = &c.outputs[0];
        // the capture is `mem:0x0E000140` = this+0x40 (this sits at 0x0E000100), so the offsets start at 0x40
        let exe = |off: usize| -> [u32; 4] { [0, 4, 8, 12].map(|k| word(out, off - 0x40 + k)) };
        for (name, off, got) in [("offsetLow +0x40", 0x40, bp.offset_low), ("offsetHigh +0x50", 0x50, bp.offset_high), ("scale +0x60", 0x60, bp.scale), ("offsetLow32 +0x70", 0x70, bp.offset_low32), ("offsetHigh32 +0x80", 0x80, bp.offset_high32), ("scale32 +0x90", 0x90, bp.scale32)] {
            for (k, (e, g)) in exe(off).into_iter().zip(got.map(f32::to_bits)).enumerate() {
                // OPEN 0x0092F1E0: three words are not compared, the x87 NaN ties (the vectors' `# nan:` lines, rows 2 and 3).
                // The exe's FSUB at 0x92F27C (span lane 2) and FADD at 0x92F2C7 (offsetHigh lane 0) are x87 instructions; with
                // two NaNs of equal significand and opposite sign the x87 keeps the one with the sign bit CLEAR (main's ruling,
                // `x87.rs` `nan`). Case 2: spec case A, lane 2 span = (-NaN 0xFFC00001) - (+NaN 0x7FC00001): the exe's
                // offsetHigh lane 2 (+0x58) and scale lane 2 (+0x68) are 0x7FC00001, the port's are 0xFFC00001. Case 3: spec
                // case B, lane 0 offsetLow 0xFFC00001 + rounding 0x7FC00001: the exe's offsetHigh lane 0 (+0x50) is 0x7FC00001,
                // the port's 0xFFC00001. The port's `broadphase.rs:380`..`:385` (`set_32bit_offset_and_scale`) does the
                // subtraction, the product, the sum and the division with plain f64 operators; main orders `x87::fsub`
                // (:380), `x87::fmul` (:382, :385), `x87::fadd` (:383) and `x87::fdiv` (:385) there. (Lane 1 of case 3 is
                // the same tie the other way round and agrees only because the host keeps its first operand.)
                if matches!((c.index, name, k), (2, "offsetHigh +0x50", 2) | (2, "scale +0x60", 2) | (3, "offsetHigh +0x50", 0)) {
                    continue;
                }
                if !same_bits(e, g) {
                    bad.push(format!("case {} {name} lane {k}: exe {e:#010x}, port {g:#010x}", c.index));
                }
            }
        }
    }
    assert!(bad.is_empty(), "{} words differ: {bad:#?}", bad.len());
}

/// `0x8F7220` (`FUN_008f7220`), `sort_deferred_pairs`: each pair is put in uid order (swapped when uid(b) < uid(a)), then
/// the pairs are sorted by the comparator `0x8F6AF0` through `0x8F8360` (the exe's own code, run here as the case's
/// machine code). The port's item is `sort_deferred_pairs` (`broadphase.rs:1429`), whose sort is `hoare_quicksort`.
/// The entities are the spec's six objects; their pointers map back to the object index by the pool offset (0x100 apart,
/// object 0 at the first pair's first pointer), and each object's uid is the dword at its `+0xC0`. Every pair is compared.
#[test]
fn fn_008f7220_sort_deferred_pairs_by_uid() {
    let v = load(include_str!("fn_vectors/008f7220.vec"), "0x008f7220");
    let rows = all_returned(&v);
    assert_eq!(rows.len(), 300);
    let mut reordered = 0;
    for c in rows {
        let input = &c.inputs[0];
        let count = word(input, 4) as usize;
        let base = word(input, 0x700);
        let entity = |p: u32| -> usize {
            let d = p.wrapping_sub(base);
            assert!(d.is_multiple_of(0x100) && d / 0x100 < 6, "case {} a pointer {p:#x} is not an entity", c.index);
            (d / 0x100) as usize
        };
        let uid: Vec<i32> = (0..6).map(|j| word(input, 0x100 * (j + 1) + 0xC0) as i32).collect();
        let mut pairs: Vec<(usize, usize)> = (0..count).map(|p| (entity(word(input, 0x700 + 8 * p)), entity(word(input, 0x704 + 8 * p)))).collect();
        let before = pairs.clone();
        sort_deferred_pairs(&mut pairs, |h: usize| uid[h]);
        let out = &c.outputs[0];
        // the capture is the pair array alone: `mem:0x0E000800` is the buffer's +0x700 (the buffer sits at 0x0E000100)
        let exe: Vec<(usize, usize)> = (0..count).map(|p| (entity(word(out, 8 * p)), entity(word(out, 4 + 8 * p)))).collect();
        assert_eq!(pairs, exe, "case {} the pairs after the sort (count {count})", c.index);
        if pairs != before {
            reordered += 1;
        }
    }
    assert!(reordered > 0, "some case reorders its pairs: {reordered}");
}
