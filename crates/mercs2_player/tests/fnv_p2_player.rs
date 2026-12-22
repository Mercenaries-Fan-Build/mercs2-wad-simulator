//! The lane p2_player's exe functions against the exe's own bytes: each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for one function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`: the exe's
//! machine code run in the emulator on the spec's cases), feeds the same inputs to the port's own item that does the
//! function's work, and compares every captured output bit for bit.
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

    /// The cases that returned, and how many did not: the exe's `fault`, `limit`, `left` and `badstack` rows.
    pub fn returned(v: &Vectors) -> (Vec<&Case>, usize) {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        let other = v.cases.len() - ok.len();
        (ok, other)
    }

    /// The little-endian word at byte `off` of a captured block.
    pub fn word_at(block: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(block[off..off + 4].try_into().expect("a word is 4 bytes"))
    }
}

use mercs2_formats::lineregion::LineShape;
use mercs2_player::boundary::BoundarySet;
use support::word_at;

/// The shape each record is given. The exe stores its `shape` argument as an opaque handle in the record's second word,
/// and the port keeps a [`LineShape`] there. The tests compare the keys, the counts and the return value, never the
/// shape, so any placeholder serves.
fn placeholder_shape() -> LineShape {
    LineShape::place(2, &[], 0.0, 0.0)
}

/// `0x006A53E0` (`FUN_006a53e0`, 60 bytes), the inclusion keys of a player's boundary set: copies the keys into the
/// caller's buffer and returns the count clamped to 0x40. The port's item is [`BoundarySet::inclusion_keys`].
///
/// The spec's record has the keys of records 0..15 at `+0x260 + 8i`, the default record at `+0x2E0` and the count at
/// `+0x2E8`. The port's list holds at most `REGION_SLOTS` (16) records (`push` refuses the seventeenth), so only the
/// counts 0..=16 are states the port can hold, and only those rows are compared. Rows with a count above 16 (the
/// exe's clamp to 0x40, and the exe reading keys past slot 15) and the negative count (the default-record branch at
/// `0x6A5409`) are not compared: the port has no state for them. The row count is checked below.
#[test]
fn fn_006a53e0_inclusion_keys() {
    let text = include_str!("fn_vectors/006a53e0.vec");
    let v = support::load(text, "0x006a53e0");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    assert!(!ok.is_empty(), "the vectors file has cases");
    let mut seen = [false; 17];
    for c in ok {
        let rec = &c.inputs[0];
        let count = word_at(rec, 744);
        if count > 16 {
            continue;
        }
        seen[count as usize] = true;
        let mut set = BoundarySet::default();
        for i in 0..count as usize {
            let key = word_at(rec, 608 + 8 * i);
            assert!(set.push(key, LineShape::place(2, &[], 0.0, 0.0), false), "record {i} fits, case {}", c.index);
        }
        let port = set.inclusion_keys();
        let exe_eax = word_at(&c.outputs[0], 0) as usize;
        let exe_keys: Vec<u32> = (0..exe_eax).map(|i| word_at(&c.outputs[1], 4 * i)).collect();
        assert_eq!(exe_eax, port.len(), "the exe's returned count, case {}", c.index);
        assert_eq!(exe_keys, port, "the keys copied, case {}", c.index);
    }
    assert!(seen.iter().all(|&s| s), "every count from 0 to 16 has a case: {seen:?}");
}

/// `0x006A4850` (`FUN_006a4850`, 119 bytes), the append to a player's inclusion list (flag byte 0) or exclusion list
/// (any other flag byte) while the list is under its capacity. The port's item is [`BoundarySet::push`]. The exe's
/// record at the list's count gets the key and the shape handle; the test compares the key, the new count, the return
/// value (1 added, 0 full) and the other list's count, and checks the stored keys of both lists against the exe's words.
/// The spec's capacities are 16, the port's `REGION_SLOTS`, so a list count above 16 is not a port state: those rows
/// (count 17, which the exe accepts with a return of 1 and no write) are not compared.
#[test]
fn fn_006a4850_push() {
    let text = include_str!("fn_vectors/006a4850.vec");
    let v = support::load(text, "0x006a4850");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    assert!(!ok.is_empty(), "the vectors file has cases");
    // Offsets of the two lists: inclusion count +0x2E8, keys +0x260; exclusion count +0x378, keys +0x2F0.
    let mut seen = [[false; 17]; 2];
    for c in ok {
        let rec = &c.inputs[0];
        let key = support::word_at(&c.inputs[1], 0);
        let exclusion = support::word_at(&c.inputs[3], 0) & 0xFF != 0;
        let count_off = if exclusion { 888 } else { 744 };
        let (inc_in, exc_in) = (support::word_at(rec, 744), support::word_at(rec, 888));
        if inc_in > 16 || exc_in > 16 {
            continue;
        }
        let n = support::word_at(rec, count_off) as usize;
        seen[usize::from(exclusion)][n] = true;
        let mut set = BoundarySet::default();
        for i in 0..inc_in as usize {
            assert!(set.push(support::word_at(rec, 608 + 8 * i), placeholder_shape(), false), "record {i} fits");
        }
        for i in 0..exc_in as usize {
            assert!(set.push(support::word_at(rec, 752 + 8 * i), placeholder_shape(), true), "record {i} fits");
        }
        let port_added = set.push(key, placeholder_shape(), exclusion);
        let exe_added = support::word_at(&c.outputs[0], 0) != 0;
        assert_eq!(port_added, exe_added, "the return value, case {}: excl {exclusion} n {n} inc {inc_in} exc {exc_in} eax {:#x} key {key:#x}", c.index, support::word_at(&c.outputs[0], 0));
        let out = &c.outputs[1];
        let want_n = n + usize::from(port_added);
        assert_eq!(support::word_at(out, count_off) as usize, want_n, "the list's count, case {}", c.index);
        let other_off = if exclusion { 744 } else { 888 };
        let want_other = if exclusion { inc_in } else { exc_in };
        assert_eq!(support::word_at(out, other_off), want_other, "the other list's count, case {}", c.index);
        let (got_list, exe_base) = if exclusion { (&set.exclusion, 752) } else { (&set.inclusion, 608) };
        let got: Vec<u32> = got_list.records().iter().map(|r| r.key).collect();
        let exe: Vec<u32> = (0..want_n).map(|i| support::word_at(out, exe_base + 8 * i)).collect();
        assert_eq!(got, exe, "the list's keys, case {}", c.index);
    }
    assert!(seen.iter().all(|list| list.iter().all(|&s| s)), "every count 0..=16 in both lists: {seen:?}");
}
