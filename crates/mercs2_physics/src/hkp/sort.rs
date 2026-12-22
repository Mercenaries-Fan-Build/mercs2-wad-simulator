//! The Hoare quicksort the executable has six times, each with the same control flow and a different
//! key: `FUN_008F21A0` (`FUN_008EF520`'s {min.x, index} rank pairs, unsigned u32 key), `FUN_00928B00`
//! (`FUN_00926900`'s 0x20-byte child records by min.x, unsigned u32 key), `FUN_009369E0` (the
//! broadphase batch add's new endpoints by their u16 value, `ushort` compares), `FUN_008F8360`
//! (the deferred pairs, through a comparator function pointer: `0x8F6AF0`), `FUN_0092F040` (island
//! pointers through a comparator function pointer: the dirty list with `0x6B1C40`, the finish's new
//! islands with `0x8F6F30`; gated against its listing in `n9_islands_gate`) and `0x93FBF0` (the
//! executor's deferred island merges with `0x8F84D0`).
//!
//! The shared shape, read in each listing (`FUN_008F8360` at `0x8F8370`..`0x8F8452`): the pivot is a
//! copy of item `(lo + hi) >> 1` (`sar`), taken once per pass; i from lo while less(item[i], pivot)
//! and j from hi while less(pivot, item[j]); j < i (signed) ends the pass; i = j exchanges nothing,
//! otherwise items i and j are exchanged whole; then j−−, i++, repeated while i ≤ j; recursion on
//! (lo, j) when lo < j, then the loop on (i, hi) when i < hi. Equal keys keep the order this exchange
//! leaves them in, so the sort is not stable.

/// The quicksort on `items[lo..=hi]` with the strict order `less`.
pub fn hoare_quicksort<T: Clone>(items: &mut [T], less: &impl Fn(&T, &T) -> bool, mut lo: i32, hi: i32) {
    loop {
        let (mut i, mut j) = (lo, hi);
        let pivot = items[((lo + hi) >> 1) as usize].clone();
        loop {
            while less(&items[i as usize], &pivot) {
                i += 1;
            }
            while less(&pivot, &items[j as usize]) {
                j -= 1;
            }
            if j < i {
                break;
            }
            if j != i {
                items.swap(i as usize, j as usize);
            }
            j -= 1;
            i += 1;
            if i > j {
                break;
            }
        }
        if lo < j {
            hoare_quicksort(items, less, lo, j);
        }
        if i < hi {
            lo = i;
        } else {
            return;
        }
    }
}

#[cfg(test)]
mod fn_vectors {
    use super::hoare_quicksort;
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe` (PC v1.0), the image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// The little-endian word at `off` of a captured buffer.
    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// `0x93FBF0(items, lo, hi, cmp)`, cdecl: the Hoare quicksort of 20-byte items with the comparator `cmp`
    /// (`0x9387E0`: the f32 at +0x10 of a is below that of b). Spec `tests/fn_vectors/0093fbf0.yaml`: inputs `[0]` the
    /// items, `[1]` lo, `[2]` hi (inclusive), `[3]` the comparator's address. Output `[0]` the items after the sort. The
    /// port's `hoare_quicksort` sorts the same items with the key at +0x10 and must leave the same bytes. The gift-wrap
    /// merge's angle sort (`geometry.rs` `merge`) is this call with this comparator.
    #[test]
    fn fn_0093fbf0_quicksort_20byte() {
        const VEC: &str = include_str!("../../tests/fn_vectors/0093fbf0.vec");
        let v = Vectors::parse(VEC).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x0093fbf0"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            assert_eq!(word(&c.inputs[3], 0), 0x0093_87E0, "case {}: the comparator is 0x9387E0", c.index);
            let lo = word(&c.inputs[1], 0) as i32;
            let hi = word(&c.inputs[2], 0) as i32;
            let mut items: Vec<[u8; 20]> =
                c.inputs[0].chunks(20).map(|b| b.try_into().expect("an item is 20 bytes")).collect();
            let key = |b: &[u8; 20]| f32::from_bits(word(b, 0x10));
            hoare_quicksort(&mut items, &|a: &[u8; 20], b: &[u8; 20]| key(a) < key(b), lo, hi);
            assert_eq!(items.concat(), c.outputs[0], "case {} (lo {lo}, hi {hi}): exe and port differ", c.index);
        }
    }
}
