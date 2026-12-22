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
use mercs2_player::boundary::{is_boundary_death, BoundarySet};
use mercs2_player::object::{BoundaryState, PlayerMode, PlayerObject};
use support::word_at;

/// The port's shape for an exe handle. The exe stores its `shape` argument as an opaque word in the record's second word,
/// and the port keeps a [`LineShape`] there; this one carries the handle (as two 16-bit halves, each exact in an `f32`) so
/// the test can tell which handle a record was given: the shape of the record at slot `i` is `shape_for` the word the exe
/// holds at that slot.
fn shape_for(handle: u32) -> LineShape {
    LineShape {
        kind: 2,
        points: vec![[(handle & 0xFFFF) as f32, (handle >> 16) as f32]],
        min_x: 0.0,
        max_x: 0.0,
        min_z: 0.0,
        max_z: 0.0,
        placed: true,
    }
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
            assert!(set.push(key, shape_for(0), false), "record {i} fits, case {}", c.index);
        }
        let port = set.inclusion_keys();
        let exe_eax = word_at(&c.outputs[0], 0) as usize;
        let exe_keys: Vec<u32> = (0..exe_eax).map(|i| word_at(&c.outputs[1], 4 * i)).collect();
        assert_eq!(exe_eax, port.len(), "the exe's returned count, case {}", c.index);
        assert_eq!(exe_keys, port, "the keys copied, case {}", c.index);
    }
    assert!(seen.iter().all(|&s| s), "every count from 0 to 16 has a case: {seen:?}");
}

/// `0x005DD040` (`Player.IsBoundaryDeath`), the decision and its push: the exe pushes a Lua boolean, which must be the
/// port's [`is_boundary_death`] of the player the spec builds (`+0x30` the join id, `+0x58` the remote byte, `+0x66` the
/// step, the camera's `+0x4F5` out byte) and of the life the spec gives (the byte at `+0x3F0`). The three callees that
/// read other state are replaced in the spec by stubs that hand the call site those values: the Lua argument reader
/// `0x59FF50`, the roster lookup `0x6CDB70` and the life `0x6A1850`. Not compared: the argument reading (no argument, a
/// non-handle), the roster lookup, the health row, a player with no camera, and the stack check's refusal.
#[test]
fn fn_005dd040_is_boundary_death() {
    let text = include_str!("fn_vectors/005dd040.vec");
    let v = support::load(text, "0x005dd040");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    assert!(!ok.is_empty(), "the vectors file has cases");
    let (mut trues, mut falses) = (0, 0);
    for c in ok {
        // The inputs in the spec's order: L, ci, stk, player, cam, the global's word.
        let (l_in, stk_in, player, cam) = (&c.inputs[0], &c.inputs[2], &c.inputs[3], &c.inputs[4]);
        assert_eq!((l_in.len(), stk_in.len(), player.len(), cam.len()), (0x30, 0x110, 0x400, 0x500), "the spec's blocks");
        let p = PlayerObject {
            viewport: word_at(player, 0x30) as i32,
            remote: player[0x58] != 0,
            mode: PlayerMode(player[0x66]),
            boundary: BoundaryState { out_of_bounds: cam[0x4F5] != 0, in_warning_zone: false },
            ..PlayerObject::default()
        };
        let port = is_boundary_death(&p, player[0x3F0] != 0);
        trues += usize::from(port);
        falses += usize::from(!port);
        let (eax, l_out, stk_out) = (&c.outputs[0], &c.outputs[1], &c.outputs[2]);
        assert_eq!(word_at(eax, 0), 1, "the exe returns one value, case {}", c.index);
        // One boolean pushed at the old top (stk + 8): its value, then its tag 1 (LUA_TBOOLEAN); the top moved by 8.
        assert_eq!(word_at(stk_out, 8), u32::from(port), "the boolean pushed, case {}", c.index);
        assert_eq!(word_at(stk_out, 12), 1, "its tag, case {}", c.index);
        let mut expected_stk = stk_in.clone();
        expected_stk[8..12].copy_from_slice(&u32::from(port).to_le_bytes());
        expected_stk[12..16].copy_from_slice(&1u32.to_le_bytes());
        assert_eq!(stk_out, &expected_stk, "the whole Lua stack, case {}", c.index);
        let mut expected_l = l_in.clone();
        expected_l[8..12].copy_from_slice(&(word_at(l_in, 8) + 8).to_le_bytes());
        assert_eq!(l_out, &expected_l, "the whole lua_State block, case {}", c.index);
    }
    assert!(trues >= 50 && falses >= 50, "both answers are reached: {trues} true, {falses} false");
}

/// `0x006A4850` (`FUN_006a4850`, 119 bytes), the append to a player's inclusion list (flag byte 0) or exclusion list
/// (any other flag byte) while the list is under its capacity. The port's item is [`BoundarySet::push`]. The exe's
/// record at the list's count gets the key and the shape handle; the test compares the key, the new count, the return
/// value (1 added, 0 full) and the other list's count, and checks the stored keys and shape handles of both lists
/// against the exe's words (the handle is the port's shape, see `shape_for`).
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
            assert!(set.push(support::word_at(rec, 608 + 8 * i), shape_for(support::word_at(rec, 612 + 8 * i)), false), "record {i} fits");
        }
        for i in 0..exc_in as usize {
            assert!(set.push(support::word_at(rec, 752 + 8 * i), shape_for(support::word_at(rec, 756 + 8 * i)), true), "record {i} fits");
        }
        let handle = support::word_at(&c.inputs[2], 0);
        let port_added = set.push(key, shape_for(handle), exclusion);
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
        // The shape handles: the exe's word beside each key, and the port's shape in the same record.
        let got_shapes: Vec<LineShape> = got_list.records().iter().map(|r| r.shape.clone()).collect();
        let exe_shapes: Vec<LineShape> = (0..want_n).map(|i| shape_for(support::word_at(out, exe_base + 4 + 8 * i))).collect();
        assert_eq!(got_shapes, exe_shapes, "the list's shapes, case {}", c.index);
        let other_list = if exclusion { &set.inclusion } else { &set.exclusion };
        let (other_base, other_n) = if exclusion { (608, inc_in) } else { (752, exc_in) };
        let other_exe: Vec<LineShape> = (0..other_n as usize).map(|i| shape_for(support::word_at(out, other_base + 4 + 8 * i))).collect();
        let other_got: Vec<LineShape> = other_list.records().iter().map(|r| r.shape.clone()).collect();
        assert_eq!(other_got, other_exe, "the other list's shapes, case {}", c.index);
        if port_added {
            assert_eq!(support::word_at(out, exe_base + 4 + 8 * n), handle, "the exe stored the handle at the new slot, case {}", c.index);
        }
    }
    assert!(seen.iter().all(|list| list.iter().all(|&s| s)), "every count 0..=16 in both lists: {seen:?}");
}
