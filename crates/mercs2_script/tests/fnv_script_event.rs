//! The event-record functions of job `script_event` against the exe's own bytes: each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for one exe function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`) and compares
//! what the exe returned with what the port's item returns, row by row.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<va>.vec`.

mod support {
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file, check it is for `function` and for the image above, and that every row returned.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row of {function} must return");
        v
    }

    /// The little-endian word at byte `off` of a captured block.
    pub fn word_at(block: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(block[off..off + 4].try_into().expect("a word is 4 bytes"))
    }

    /// What `0x5F8390` answers for the filter records these specs build: a record whose byte `+0x22` has bit 6 set
    /// answers bit 7 of that byte (`0x5F8396..0x5F83A0`, the tested value is not read); every other record the specs
    /// build is zero in the bytes and words the rest of `0x5F8390` reads (`+0x8`, `+0xC`, `+0x10`, `+0x1E`, `+0x1F`),
    /// and answers false (`0x5F83ED`).
    pub fn filter_answer(record: &[u8]) -> bool {
        let b = record[0x22];
        b & 0x40 != 0 && b & 0x80 != 0
    }
}

use mercs2_script::bindings::event::{
    animation_event_matches, health_less_than_matches, pair_matches, tow_mask_of_hash, tow_matches, winch_mask_of_word,
    winch_matches, FilterSlot, TOW_WORD_ATTACH, TOW_WORD_DETACH,
};

/// `0x005F4AF0`: the AnimationEvent registration's test. Arguments: the record (`this`, words at `+0x20` and `+0x24`),
/// the unused first stack word, the message (words at `+0x00` and `+0x08`). The exe leaves the bool in `al`.
#[test]
fn fn_005f4af0_animation_event_test_agrees() {
    let v = support::load(include_str!("fn_vectors/005f4af0.vec"), "0x005f4af0");
    assert_eq!(v.header("captures"), Some("eax"));
    assert!(v.cases.len() >= 90);
    for case in &v.cases {
        let (record, message) = (&case.inputs[0], &case.inputs[2]);
        let got = animation_event_matches(
            support::word_at(record, 0x20),
            support::word_at(record, 0x24),
            [support::word_at(message, 0), support::word_at(message, 4), support::word_at(message, 8)],
        );
        assert_eq!(u32::from(got), case.output_u32(0) & 0xFF, "row {}", case.index);
    }
}

/// The answer of the filter in `slot` for the vectors' records: input 3 holds the record at `+0x20`, input 4 the one at
/// `+0x24`.
fn slot_answer(case: &mercs2_formats::fn_vectors::Case, slot: FilterSlot) -> bool {
    support::filter_answer(&case.inputs[match slot {
        FilterSlot::At20 => 3,
        FilterSlot::At24 => 4,
    }])
}

/// A port test of a registration: the mask, the message's kind word, and the filter's answer per (slot, message word).
type PortTest = fn(u32, u32, &mut dyn FnMut(FilterSlot, usize) -> bool) -> bool;

/// The answers of the winch/tow test (`0x5F2070`, `0x5F2170`) on the vectors with the real filter `0x5F8390`: input 0 is
/// the record (mask at `+0x28`), 2 the message.
fn check_winch_rows(text: &str, function: &str, matches: PortTest) {
    let v = support::load(text, function);
    assert_eq!(v.header("captures"), Some("eax"));
    let mut shared = 0;
    for case in &v.cases {
        let (record, message) = (&case.inputs[0], &case.inputs[2]);
        let got = matches(support::word_at(record, 0x28), support::word_at(message, 8), &mut |slot, _| slot_answer(case, slot));
        assert_eq!(u32::from(got), case.output_u32(0) & 0xFF, "row {}", case.index);
        shared += usize::from(got);
    }
    assert!(shared > 5 && shared < v.cases.len(), "the rows reach both answers ({shared} true)");
}

/// `0x005F2070`: the ObjectWinched registration's test.
#[test]
fn fn_005f2070_object_winched_test_agrees() {
    check_winch_rows(include_str!("fn_vectors/005f2070.vec"), "0x005f2070", |m, k, f| winch_matches(m, k, f));
}

/// `0x005F2170`: the ObjectTowed registration's test.
#[test]
fn fn_005f2170_object_towed_test_agrees() {
    check_winch_rows(include_str!("fn_vectors/005f2170.vec"), "0x005f2170", |m, k, f| tow_matches(m, k, f));
}

/// `0x005F47D0`: the `Event.Player` registration's test on the vectors with the real filter.
#[test]
fn fn_005f47d0_player_event_test_agrees() {
    let v = support::load(include_str!("fn_vectors/005f47d0.vec"), "0x005f47d0");
    assert_eq!(v.header("captures"), Some("eax"));
    let mut shared = 0;
    for case in &v.cases {
        let got = pair_matches(|slot, _| slot_answer(case, slot));
        assert_eq!(u32::from(got), case.output_u32(0) & 0xFF, "row {}", case.index);
        shared += usize::from(got);
    }
    assert!(shared > 0 && shared < v.cases.len(), "the rows reach both answers ({shared} true)");
}

/// The calls the exe made to the filter `0x5F8390` in a row of an `_order` spec (capture 1, the stub's `calls`): per call
/// `u32 stub index, u32 return address, u32 record pointer, u32 value`. Each is `(slot, message word index)`, the slot by
/// the record pointer the registration held at `+0x20` or `+0x24` and the word by which message word (0 or 1) the value is.
fn exe_filter_calls(case: &mercs2_formats::fn_vectors::Case) -> Vec<(FilterSlot, usize)> {
    let (record, message, calls) = (&case.inputs[0], &case.inputs[2], &case.outputs[1]);
    let n = support::word_at(calls, 0) as usize;
    assert!(n <= calls.len().saturating_sub(4) / 16, "row {}: {n} calls do not fit the capture", case.index);
    (0..n)
        .map(|i| {
            let base = 4 + 16 * i;
            let (rec, value) = (support::word_at(calls, base + 8), support::word_at(calls, base + 12));
            let slot = if rec == support::word_at(record, 0x20) {
                FilterSlot::At20
            } else {
                assert_eq!(rec, support::word_at(record, 0x24), "row {}: a record the registration does not hold", case.index);
                FilterSlot::At24
            };
            let word = if value == support::word_at(message, 0) { 0 } else { 1 };
            assert_eq!(value, support::word_at(message, 4 * word), "row {}: a value that is no message word", case.index);
            (slot, word)
        })
        .collect()
}

/// Run the port's test with a filter that answers 1 and records which slot it was asked about and on which message word;
/// the exe's recorded calls must be the same list, in the same order, and the answers the same.
fn check_order_rows(text: &str, function: &str, run: PortTest) {
    let v = support::load(text, function);
    assert_eq!(v.header("captures"), Some("eax,calls"));
    for case in &v.cases {
        let (record, message) = (&case.inputs[0], &case.inputs[2]);
        let mut port = Vec::new();
        let got = run(support::word_at(record, 0x28), support::word_at(message, 8), &mut |slot, word| {
            port.push((slot, word));
            true
        });
        assert_eq!(port, exe_filter_calls(case), "row {}: the filter calls", case.index);
        assert_eq!(u32::from(got), case.output_u32(0) & 0xFF, "row {}", case.index);
    }
}

/// `0x005F2170`: the exe asks the filter at `+0x20` about message word 1, then the filter at `+0x24` about word 0.
#[test]
fn fn_005f2170_object_towed_filter_order_agrees() {
    check_order_rows(include_str!("fn_vectors/005f2170_order.vec"), "0x005f2170", |m, k, f| tow_matches(m, k, f));
}

/// `0x005F2070`: the exe asks the filter at `+0x24` about message word 1, then the filter at `+0x20` about word 0.
#[test]
fn fn_005f2070_object_winched_filter_order_agrees() {
    check_order_rows(include_str!("fn_vectors/005f2070_order.vec"), "0x005f2070", |m, k, f| winch_matches(m, k, f));
}

/// `0x005F47D0`: as `0x5F2070`, without the mask.
#[test]
fn fn_005f47d0_player_event_filter_order_agrees() {
    check_order_rows(include_str!("fn_vectors/005f47d0_order.vec"), "0x005f47d0", |_, _, f| pair_matches(f));
}

/// `0x005F14A0` (the part the vectors reach): a message guid that differs from the registration's is false; the same guid
/// with the exe's health read `0x5F12D0` finding nothing (its pools are empty in the spec) is true. The branch where the
/// read succeeds and the threshold is compared with the health is not in the vectors.
#[test]
fn fn_005f14a0_health_less_than_test_agrees_where_the_read_finds_nothing() {
    let v = support::load(include_str!("fn_vectors/005f14a0.vec"), "0x005f14a0");
    assert_eq!(v.header("captures"), Some("eax"));
    let mut matched = 0;
    for case in &v.cases {
        let (record, message) = (&case.inputs[0], &case.inputs[2]);
        let got = health_less_than_matches(
            support::word_at(record, 0x24),
            f32::from_bits(support::word_at(record, 0x20)),
            support::word_at(message, 0),
            None,
        );
        assert_eq!(u32::from(got), case.output_u32(0) & 0xFF, "row {}", case.index);
        matched += usize::from(got);
    }
    assert!(matched > 0 && matched < v.cases.len(), "the rows reach both answers ({matched} true)");
}

/// The word half of `0x005F1FC0`: the mask the parse leaves at `+0x28` from the third argument's string, read at
/// `0x5F2017..0x5F2054`. The words the shipped scripts pass, and the ones the review named. (The exe's run of the whole
/// parse is the in-file test `fn_005f1fc0_winch_parse_agrees_on_the_word`.)
#[test]
fn winch_mask_of_word_follows_the_exe_branches() {
    for (word, mask) in [
        ("any", 3),
        ("Any", 3),
        ("a", 1),
        ("A", 1),
        ("Attach", 1),
        ("attach", 1),
        ("an", 3),
        ("AN", 3),
        ("another", 3),
        ("Detach", 2),
        ("detach", 2),
        ("d", 2),
        ("zzz", 2),
        ("", 2),
        ("ba", 2),
    ] {
        assert_eq!(winch_mask_of_word(word.as_bytes()), mask, "word {word:?}");
    }
}

/// The word half of `0x005F20E0`: mask 1 for the hash `0x3FAB092A`, 2 for `0x6A75ED48`, 3 for any other hash; the two
/// hashes are `pandemic_hash_m2("Attach")` and `pandemic_hash_m2("Detach")`. (The exe's run of the whole parse is the
/// in-file test `fn_005f20e0_tow_parse_agrees_on_the_word`.)
#[test]
fn tow_mask_of_hash_follows_the_exe_branches() {
    let h = mercs2_formats::hash::pandemic_hash_m2;
    assert_eq!((h("Attach"), h("Detach")), (TOW_WORD_ATTACH, TOW_WORD_DETACH));
    assert_eq!(tow_mask_of_hash(TOW_WORD_ATTACH), 1);
    assert_eq!(tow_mask_of_hash(TOW_WORD_DETACH), 2);
    for other in [0, 1, h("any"), h("Tow"), TOW_WORD_ATTACH ^ 1, TOW_WORD_DETACH.wrapping_add(1), u32::MAX] {
        assert_eq!(tow_mask_of_hash(other), 3, "hash {other:#x}");
    }
}
