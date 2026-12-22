//! The job ap_player_fixes' exe functions against the exe's own bytes: each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for one function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`: the exe's machine code
//! run in the emulator on the spec's cases), feeds the same inputs to the port's own item that does the function's work, and
//! compares every captured output.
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

    /// The cases that returned, and how many did not.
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

use mercs2_player::object::PlayerObject;
use mercs2_player::pda::{disengage_map_mode, engage_map_mode, PdaMapModeRequest};
use mercs2_player::profile::{PlayerProfile, RECORD_COUNT};
use support::word_at;

/// The stub indexes of `006a1ec0.yaml`, in the spec's order.
const MAKE_READY: u32 = 0;
const SET_CENTRE: u32 = 1;
const PRE_FREE: u32 = 2;
const FREE_OBJ: u32 = 3;

/// The calls a `006a1ec0` row recorded: the stub index of each and, for `set_centre`, the three floats `ecx` pointed at. The layout is
/// the vectors file's: a count, then per call the stub index, the return address and the stub's arguments (a word each, and for
/// `set_centre`'s first one the 12 bytes behind it).
fn calls_of(calls: &[u8]) -> Vec<(u32, Option<[u32; 3]>)> {
    let mut out = Vec::new();
    let mut at = 4;
    for _ in 0..word_at(calls, 0) {
        let idx = word_at(calls, at);
        at += 8;
        match idx {
            SET_CENTRE => {
                let c = [word_at(calls, at + 4), word_at(calls, at + 8), word_at(calls, at + 12)];
                out.push((idx, Some(c)));
                at += 4 + 12 + 4;
            }
            MAKE_READY => out.push((idx, None)),
            PRE_FREE => {
                out.push((idx, None));
                at += 4;
            }
            FREE_OBJ => {
                out.push((idx, None));
                at += 8;
            }
            other => panic!("a stub index the spec does not have: {other}"),
        }
    }
    out
}

/// `0x006A1EC0` (`Player.SetPDAMapMode`'s work), the existence rule: the object at `player+0x1A8` is made by an engage that finds none and
/// freed by a teardown that finds one; every other combination does nothing. The exe's stores into the object (radius at `+0x24`, the
/// minigame byte at `+0x4A`, the zoom range in the widget block) are in a block the harness does not capture and are not compared; the
/// centre is compared through the `0x006A92C0` call that stores it. Not compared: the allocator's failure.
#[test]
fn fn_006a1ec0_map_mode_existence_and_centre() {
    let text = include_str!("fn_vectors/006a1ec0.vec");
    let v = support::load(text, "0x006a1ec0");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    assert_eq!(ok.len(), 6, "the vectors file has its cases");
    let (mut made, mut freed, mut ignored, mut idle, mut centre_null) = (0, 0, 0, 0, 0);
    for c in ok {
        let (before, on, centre_in) = (&c.inputs[0], word_at(&c.inputs[1], 0) & 0xFF, &c.inputs[2]);
        let (radius_in, mini) = (&c.inputs[3], word_at(&c.inputs[6], 0) & 0xFF);
        let (after, calls, object) = (&c.outputs[0], calls_of(&c.outputs[1]), &c.outputs[2]);
        let mut p = PlayerObject::joined_local(0, 0x2);
        p.pda_map.exists = word_at(before, 0x1A8) != 0;
        p.pda_map.active = p.pda_map.exists;
        let was = p.pda_map.exists;
        let state_before = p.pda_map;
        if on != 0 {
            // A NULL centre is a fresh object's zero centre (`0x011766F0`..: the exe never stores one).
            let f = |i: usize| if centre_in.is_empty() { 0.0 } else { f32::from_bits(word_at(centre_in, 4 * i)) };
            let radius = if radius_in.is_empty() { 0.0 } else { f32::from_bits(word_at(radius_in, 0)) };
            engage_map_mode(&mut p, PdaMapModeRequest { centre: [f(0), f(1), f(2)], radius, zoom_below: 0.0, zoom_above: 0.0, minigame: mini != 0 });
        } else {
            disengage_map_mode(&mut p);
        }
        assert_eq!(word_at(after, 0x1A8) != 0, p.pda_map.exists, "[player+0x1A8] != 0, case {}", c.index);
        let (mut a, mut b) = (after.clone(), before.clone());
        a[0x1A8..0x1AC].fill(0);
        b[0x1A8..0x1AC].fill(0);
        assert_eq!(a, b, "no other byte of the player block is written, case {}", c.index);
        let seq: Vec<u32> = calls.iter().map(|c| c.0).collect();
        match (was, p.pda_map.exists) {
            (false, true) => {
                made += 1;
                assert_eq!(word_at(object, 0x24), p.pda_map.radius.to_bits(), "+0x24 of the object is the radius, case {}", c.index);
                assert_eq!(object[0x4A] != 0, p.pda_map.minigame, "+0x4A of the object is the minigame byte (the port keeps a bool), case {}", c.index);
                let centre_given = !centre_in.is_empty();
                if centre_given {
                    assert_eq!(seq, vec![MAKE_READY, SET_CENTRE], "case {}", c.index);
                    let stored = calls[1].1.expect("the centre bytes");
                    assert_eq!(stored.map(f32::from_bits), p.pda_map.centre, "the centre the exe stores, case {}", c.index);
                } else {
                    centre_null += 1;
                    assert_eq!(seq, vec![MAKE_READY], "case {}", c.index);
                }
            }
            (true, false) => {
                freed += 1;
                assert_eq!(seq, vec![PRE_FREE, FREE_OBJ], "the teardown calls, case {}", c.index);
                assert_eq!(p.pda_map, mercs2_player::object::PdaMapMode::default(), "the freed object takes its payload with it, case {}", c.index);
            }
            (true, true) => {
                ignored += 1;
                assert!(seq.is_empty(), "an engage with the object present writes nothing, case {}", c.index);
                assert_eq!(p.pda_map, state_before, "the port keeps the first view too, case {}", c.index);
            }
            (false, false) => {
                idle += 1;
                assert!(seq.is_empty(), "a teardown with no object does nothing, case {}", c.index);
                assert_eq!(p.pda_map, state_before, "case {}", c.index);
            }
        }
    }
    assert!(made >= 2 && freed >= 1 && ignored >= 1 && idle >= 1, "made {made}, freed {freed}, ignored {ignored}, idle {idle}");
    assert!(centre_null >= 1, "an engage with a NULL centre is reached: {centre_null}");
}

/// The offset of record `i`'s flag byte in the profile: `+0x3820 + 0x90 * i`.
fn flag_offset(i: usize) -> usize {
    0x3820 + 0x90 * i
}

/// The port's profile with the table's flag bytes read from the exe's profile block.
fn profile_with_flags(block: &[u8]) -> PlayerProfile {
    let mut p = PlayerProfile::default();
    for i in 0..RECORD_COUNT {
        p.record_flags[i] = block[flag_offset(i)];
    }
    p
}

/// `0x006346B0`: the exe's count of non-zero record flag bytes is the port's [`PlayerProfile::flagged_record_count`] of the profile
/// the spec builds, and the case set reaches counts of zero, all eleven spec bytes, and in between.
#[test]
fn fn_006346b0_flagged_record_count() {
    let text = include_str!("fn_vectors/006346b0.vec");
    let v = support::load(text, "0x006346b0");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    assert!(ok.len() >= 9, "the vectors file has its cases");
    let (mut zero, mut some) = (0, 0);
    for c in ok {
        let (block, eax) = (&c.inputs[0], &c.outputs[0]);
        let port = profile_with_flags(block).flagged_record_count();
        assert_eq!(word_at(eax, 0), port as u32, "the count, case {}", c.index);
        if port == 0 {
            zero += 1;
        } else {
            some += 1;
        }
    }
    assert!(zero >= 1 && some >= 4, "both outcomes are reached: {zero} zero, {some} non-zero");
}

/// The bytes `0x00634645` zeroes in record `r` (the record's start): the dwords `+0`, `+4`, `+8`, `+0x10`, `+0x14`, the qwords
/// `+0x18`..`+0x37`, the eight bytes `+0x38`..`+0x3F`, the dwords `+0x40`, `+0x44`, the bytes `+0x48`..`+0x4B`.
fn record_zeroed(rel: usize) -> bool {
    matches!(rel, 0..=0x0B | 0x10..=0x4B)
}

/// `0x006A1FF0` (the work of `Player.SetSatelliteScanMode`, body `0x00526F40`): the object at `player+0x1AC` is made by an on that finds none
/// (the vec3 the exe's `0x006A9490` copies in is the port's position) and freed by an off that finds one; every other combination does
/// nothing. The exe's allocator failure is not compared.
#[test]
fn fn_006a1ff0_satellite_scan_object() {
    use mercs2_player::pda::set_satellite_scan_mode;
    let text = include_str!("fn_vectors/006a1ff0.vec");
    let v = support::load(text, "0x006a1ff0");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    assert_eq!(ok.len(), 7, "the vectors file has its cases");
    let (mut made, mut freed, mut kept, mut idle) = (0, 0, 0, 0);
    for c in ok {
        let (before, on, vec3) = (&c.inputs[0], word_at(&c.inputs[1], 0) & 0xFF, &c.inputs[2]);
        let (after, calls) = (&c.outputs[0], &c.outputs[1]);
        let mut p = PlayerObject::joined_local(0, 0x2);
        p.satellite.active = word_at(before, 0x1AC) != 0;
        let was = p.satellite.active;
        let position = [0usize, 1, 2].map(|i| f32::from_bits(word_at(vec3, 4 * i)));
        set_satellite_scan_mode(&mut p, on != 0, position);
        assert_eq!(word_at(after, 0x1AC) != 0, p.satellite.active, "[player+0x1AC] != 0, case {}", c.index);
        let (mut a, mut b) = (after.clone(), before.clone());
        a[0x1AC..0x1B0].fill(0);
        b[0x1AC..0x1B0].fill(0);
        assert_eq!(a, b, "no other byte of the player block is written, case {}", c.index);
        // The calls: `make_ready` (no argument), `free_obj` (two words).
        let mut seq = Vec::new();
        let mut at = 4;
        for _ in 0..word_at(calls, 0) {
            let idx = word_at(calls, at);
            at += 8;
            seq.push(idx);
            match idx {
                0 => {}
                1 => at += 8,
                other => panic!("a stub index the spec does not have: {other}"),
            }
        }
        let object = &c.outputs[2];
        match (was, p.satellite.active) {
            (false, true) => {
                made += 1;
                assert_eq!(seq, vec![0], "case {}", c.index);
                let stored = [word_at(object, 0x48), word_at(object, 0x4C), word_at(object, 0x50)];
                assert_eq!(stored, p.satellite.position.map(f32::to_bits), "+0x48/+0x4C/+0x50 of the object, case {}", c.index);
                assert_eq!(stored, [word_at(vec3, 0), word_at(vec3, 4), word_at(vec3, 8)], "the call's x, y, z, case {}", c.index);
            }
            (true, false) => {
                freed += 1;
                assert_eq!(seq, vec![1], "case {}", c.index);
                assert_eq!(p.satellite, mercs2_player::object::SatelliteScan::default());
            }
            (true, true) => {
                kept += 1;
                assert!(seq.is_empty(), "case {}", c.index);
            }
            (false, false) => {
                idle += 1;
                assert!(seq.is_empty(), "case {}", c.index);
            }
        }
    }
    assert!(made >= 2 && freed >= 1 && kept >= 1 && idle >= 1, "made {made}, freed {freed}, kept {kept}, idle {idle}");
}

/// `0x00634645`: after the exe's loop the flag byte of every record is the port's [`PlayerProfile::clear_records`] flag, and the exe
/// wrote exactly the bytes of [`record_zeroed`] in each of the 200 records, nothing else.
#[test]
fn fn_00634645_clear_records() {
    let text = include_str!("fn_vectors/00634645.vec");
    let v = support::load(text, "0x00634645");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    assert!(ok.len() >= 4, "the vectors file has its cases");
    let mut nonzero_before = 0;
    for c in ok {
        let (before, after) = (&c.inputs[1], &c.outputs[0]);
        let mut p = profile_with_flags(before);
        nonzero_before += usize::from(p.flagged_record_count() > 0);
        p.clear_records();
        for i in 0..RECORD_COUNT {
            assert_eq!(after[flag_offset(i)], p.record_flags[i], "record {i} flag, case {}", c.index);
        }
        let mut expected = before.clone();
        for i in 0..RECORD_COUNT {
            let start = 0x37E8 + 0x90 * i;
            for rel in 0..0x90 {
                if record_zeroed(rel) {
                    expected[start + rel] = 0;
                }
            }
        }
        assert_eq!(after, &expected, "the whole profile block, case {}", c.index);
    }
    assert!(nonzero_before >= 2, "flags that were set are cleared in {nonzero_before} cases");
}

/// `0x00635720` (the profile reset): the held fields (`+0x2C`, `+0x30`, `+0x62`, `+0x63`, `+0x25E`, `+0x25F`, `+0x30C`, `+0xA867`)
/// are the port's [`PlayerProfile::reset`] values; the bytes the port does not hold are the exe's zeros; no other byte is written; the
/// exe made the two calls `0x006357A0` then `0x006366C0`, which the port logs.
#[test]
fn fn_00635720_profile_reset_part() {
    let text = include_str!("fn_vectors/00635720.vec");
    let v = support::load(text, "0x00635720");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    assert!(ok.len() >= 5, "the vectors file has its cases");
    let (mut cleared, mut kept) = (0, 0);
    for c in ok {
        let (before, after, calls) = (&c.inputs[0], &c.outputs[0], &c.outputs[1]);
        let mut p = profile_with_flags(before);
        p.flag_a867 = before[0xA867];
        p.reset();
        let mut expected = before.clone();
        for (off, len) in [(0x28, 8), (0x30, 4), (0x38, 8), (0x40, 0x20), (0x60, 1), (0x64, 4), (0x68, 8)] {
            expected[off..off + len].fill(0);
        }
        expected[0x2C..0x30].copy_from_slice(&p.cash.to_le_bytes());
        expected[0x30..0x34].copy_from_slice(&p.fuel.to_le_bytes());
        expected[0x62] = p.upgrade;
        expected[0x63] = p.costume;
        expected[0x25E] = p.available_costumes;
        expected[0x25F] = u8::from(p.autosave_enabled);
        expected[0x30C..0x310].copy_from_slice(&p.fuel_capacity.to_le_bytes());
        expected[0xA867] = p.flag_a867;
        assert_eq!(after, &expected, "the whole profile block, case {}", c.index);
        assert_eq!(word_at(calls, 0), 2, "two calls, case {}", c.index);
        assert_eq!((word_at(calls, 4), word_at(calls, 16)), (0, 1), "0x006357A0 then 0x006366C0, case {}", c.index);
        if p.flagged_record_count() > 0 && before[0xA867] != 0 {
            cleared += 1;
        } else if before[0xA867] != 0 {
            kept += 1;
        }
    }
    assert!(cleared >= 1 && kept >= 1, "both branches of the count test are reached: {cleared} cleared, {kept} kept");
}
