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
