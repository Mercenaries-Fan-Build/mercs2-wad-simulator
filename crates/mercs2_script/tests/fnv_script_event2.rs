//! Event record methods against the exe's own bytes: the tests of `Event.Player`, `Event.GameStateChange` and
//! `Event.TimerRelative`, and the timer's re-arm. The parses are tested inside `bindings/event.rs`.

use mercs2_script::bindings::event::{game_state_matches, player_event_matches, timer_relative_elapses, timer_relative_rearm};

mod support {
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row of {function} must return");
        v
    }

    pub fn word(block: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(block[off..off + 4].try_into().expect("a word is 4 bytes"))
    }

    pub fn float(block: &[u8], off: usize) -> f32 {
        f32::from_bits(word(block, off))
    }

    /// BRIEF_LANE.md, "The NaN an invalid operation gives": x86 makes `0xFFC00000`, arm64 `0x7FC00000` for the same
    /// operation; that pair, in that order, compares equal and nothing else does.
    pub fn same_float(exe: u32, port: f32) -> bool {
        exe == port.to_bits() || (exe == 0xFFC0_0000 && port.to_bits() == 0x7FC0_0000)
    }
}

use support::{float, load, same_float, word};

#[test]
fn fn_005f4730_player_test_agrees() {
    let v = load(include_str!("fn_vectors/005f4730.vec"), "0x005f4730");
    let mut hits = 0;
    for case in &v.cases {
        let (rec, msg) = (&case.inputs[0], &case.inputs[2]);
        let got = player_event_matches(
            word(rec, 0x20),
            word(rec, 0x24),
            word(rec, 0x28),
            [word(msg, 0), word(msg, 4), word(msg, 8)],
        );
        assert_eq!(u32::from(got), case.output_u32(0), "row {}", case.index);
        hits += u32::from(got);
    }
    assert!(hits >= 4 && hits < v.cases.len() as u32, "{hits} of {} rows matched", v.cases.len());
}

#[test]
fn fn_005f4660_game_state_test_agrees() {
    let v = load(include_str!("fn_vectors/005f4660.vec"), "0x005f4660");
    let mut hits = 0;
    for case in &v.cases {
        let (rec, msg) = (&case.inputs[0], &case.inputs[2]);
        let got = game_state_matches(word(rec, 0x20), word(rec, 0x24), [word(msg, 0), word(msg, 4), word(msg, 8)]);
        assert_eq!(u32::from(got), case.output_u32(0), "row {}", case.index);
        hits += u32::from(got);
    }
    assert!(hits >= 2 && hits < v.cases.len() as u32, "{hits} of {} rows matched", v.cases.len());
}

#[test]
fn fn_005f45d0_timer_rearm_agrees() {
    let v = load(include_str!("fn_vectors/005f45d0.vec"), "0x005f45d0");
    assert!(v.cases.len() >= 20);
    for case in &v.cases {
        let rec = &case.inputs[0];
        let got = timer_relative_rearm(float(rec, 0x24), float(rec, 0x20));
        let after = &case.outputs[0];
        assert!(same_float(word(after, 0x24), got), "row {}: {:#010x} != {:#010x}", case.index, word(after, 0x24), got.to_bits());
        // Nothing else of the record is written.
        assert_eq!(after[..0x24], rec[..0x24], "row {}", case.index);
        assert_eq!(after[0x28..], rec[0x28..], "row {}", case.index);
    }
}

#[test]
fn fn_005f4590_timer_test_agrees() {
    let v = load(include_str!("fn_vectors/005f4590.vec"), "0x005f4590");
    let (mut due, mut chosen) = (0, [0u32; 2]);
    for case in &v.cases {
        let rec = &case.inputs[0];
        // The flag byte picks the clock: `[0x00D26394]` (input 4) when set, `[0x01175A90]` (input 3) when not.
        let flag = rec[0x28] != 0;
        let step = float(&case.inputs[if flag { 4 } else { 3 }], 0);
        chosen[usize::from(flag)] += 1;
        let mut elapsed = float(rec, 0x24);
        let got = timer_relative_elapses(&mut elapsed, step, float(rec, 0x20));
        assert_eq!(u32::from(got), case.output_u32(0), "row {}: due", case.index);
        assert!(same_float(word(&case.outputs[1], 0x24), elapsed), "row {}: elapsed", case.index);
        due += u32::from(got);
    }
    assert!(due >= 4 && due < v.cases.len() as u32 && chosen[0] > 0 && chosen[1] > 0, "{due} due, {chosen:?}");
}
