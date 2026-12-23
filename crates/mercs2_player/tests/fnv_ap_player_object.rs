//! The job ap_player_object's exe functions against the exe's own bytes: each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for one function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`: the exe's machine code
//! run in the emulator on the spec's cases), feeds the same inputs to the port's own item that does the function's work, and
//! compares every captured output.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --dump <memory dump> --out
//! tests/fn_vectors/<va>.vec` (the dump is `20261021_chris-jacobs-mid-mission.dmp`; only 006a0270 reads it).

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

    /// Every case of the file, all of which must have returned; there must be at least `at_least`.
    pub fn all_returned(v: &Vectors, at_least: usize) -> &[Case] {
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}: {}", c.index, c.detail);
        }
        assert!(v.cases.len() >= at_least, "the vectors file has {} cases, not {at_least}", v.cases.len());
        &v.cases
    }

    /// The little-endian word at byte `off` of a captured block.
    pub fn word_at(block: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(block[off..off + 4].try_into().expect("a word is 4 bytes"))
    }

    pub fn put(block: &mut [u8], off: usize, word: u32) {
        block[off..off + 4].copy_from_slice(&word.to_le_bytes());
    }

    /// The exe's float word against the port's, bit for bit.
    pub fn assert_float(exe: u32, port: f32, what: &str) {
        let port = port.to_bits();
        assert_eq!(exe, port, "{what}: exe 0x{exe:08X}, port 0x{port:08X}");
    }

    /// The recorded calls, each as its stub index and the bytes of its arguments; `sizes[stub]` is the byte length of one
    /// call's arguments (a word each, plus the bytes a `bytes:` argument records). The return address is left out.
    pub fn calls(block: &[u8], sizes: &[usize]) -> Vec<(u32, Vec<u8>)> {
        let n = word_at(block, 0);
        assert!(n <= 64, "a row records {n} calls");
        let mut at = 4;
        let mut out = Vec::new();
        for _ in 0..n {
            let stub = word_at(block, at);
            let len = sizes[stub as usize];
            out.push((stub, block[at + 8..at + 8 + len].to_vec()));
            at += 8 + len;
        }
        assert_eq!(at, block.len(), "the calls block is read to its end");
        out
    }
}

use mercs2_player::object::{DisguiseEntry, Mode, ModeClass, ModeEvent, PlayerDisguise, PlayerObject, SurvivalState};
use support::{assert_float, calls, put, word_at};

/// The port's class of a mode vtable the specs use.
fn class_of(vtable: u32) -> ModeClass {
    match vtable {
        0x00BB_3B08 => ModeClass::Minigame,
        0x00BC_E578 => ModeClass::SatelliteScan,
        0x00BC_E5D0 => ModeClass::FreeCam,
        0x00BC_E628 => ModeClass::Ui,
        0x00BC_E680 => ModeClass::PdaMap,
        0x00BC_E6D8 => ModeClass::Cinematic,
        0x00BC_E730 => ModeClass::Binoculars,
        0x00BC_E788 => ModeClass::Human,
        0x00BC_E7E0 => ModeClass::EnterSeat,
        0x00BC_E838 => ModeClass::Seated,
        0x00BC_E890 => ModeClass::Loading,
        other => panic!("no mode class with vtable 0x{other:08X}"),
    }
}

/// `0x0069F6A0`, the eight-entry array's element constructor: the 12 bytes it writes are the port's empty
/// [`DisguiseEntry`].
#[test]
fn fn_0069f6a0_disguise_entry_ctor() {
    let v = support::load(include_str!("fn_vectors/0069f6a0.vec"), "0x0069f6a0");
    for c in support::all_returned(&v, 40) {
        let (before, after) = (&c.inputs[0], &c.outputs[2]);
        let e = DisguiseEntry::default();
        let mut expected = before.clone();
        put(&mut expected, 0, e.guid);
        put(&mut expected, 4, e.score.to_bits());
        put(&mut expected, 8, e.timer.to_bits());
        assert_eq!(after, &expected, "case {}", c.index);
    }
}

/// `0x0069F6C0`, the constructor of the object at `player+0x3A8`: the fields the port holds that it writes are
/// [`PlayerDisguise::construct`]'s. `+0x04..+0x0F` (threshold and ramp times) are not written; `+0x94`, `+0x98`, `+0x9C`
/// are zeroed and not held.
#[test]
fn fn_0069f6c0_disguise_ctor() {
    let v = support::load(include_str!("fn_vectors/0069f6c0.vec"), "0x0069f6c0");
    let port = PlayerDisguise::construct();
    for c in support::all_returned(&v, 30) {
        let (before, after) = (&c.inputs[0], &c.outputs[3]);
        let i = c.index;
        let mut expected = before.clone();
        for (k, e) in port.list.iter().enumerate() {
            put(&mut expected, 0x1C + 12 * k, e.guid);
            put(&mut expected, 0x20 + 12 * k, e.score.to_bits());
            put(&mut expected, 0x24 + 12 * k, e.timer.to_bits());
        }
        put(&mut expected, 0x7C, port.list_count as u32);
        put(&mut expected, 0x80, port.rate.to_bits());
        put(&mut expected, 0x84, port.field_84.to_bits());
        put(&mut expected, 0x88, port.field_430);
        put(&mut expected, 0x8C, port.field_434);
        let bits = u8::from(port.flag_bit0) | u8::from(port.flag_bit1) << 1 | u8::from(port.flag_bit2) << 2 | u8::from(port.flag_bit3) << 3;
        expected[0x90] = (before[0x90] & 0xF0) | bits;
        put(&mut expected, 0x10, port.hold.to_bits());
        put(&mut expected, 0x14, port.level.to_bits());
        put(&mut expected, 0x18, port.timer.to_bits());
        put(&mut expected, 0x94, 0);
        put(&mut expected, 0x98, 0);
        expected[0x9C] = 0;
        expected[0xA0] = u8::from(port.has_disguised);
        // The base guid +0x00 is compared as unwritten.
        assert_eq!(after, &expected, "case {i}");
    }
}

/// `0x0069F760`, slot `+0x40` of the PDA-map, satellite-scan and binocular modes: the two words it writes.
#[test]
fn fn_0069f760_reticle_place() {
    let v = support::load(include_str!("fn_vectors/0069f760.vec"), "0x0069f760");
    for c in support::all_returned(&v, 1) {
        for class in [ModeClass::PdaMap, ModeClass::SatelliteScan, ModeClass::Binoculars] {
            let place = class.reticle_place().expect("these classes use 0x0069F760");
            // The spec's 16-byte output block starts as 0xCD.
            let mut expected = vec![0xCD; 16];
            put(&mut expected, 0, place[0].to_bits());
            put(&mut expected, 4, place[1].to_bits());
            assert_eq!(c.outputs[2], expected, "case {}", c.index);
        }
    }
}

/// `0x0069F860`, slot `+0x28` of the UI mode: the x87 value it leaves, against [`Mode::slot_28`] of a UI mode with the
/// block's `+0x18`.
#[test]
fn fn_0069f860_ui_mode_slot_28() {
    let v = support::load(include_str!("fn_vectors/0069f860.vec"), "0x0069f860");
    let (mut set, mut clear) = (0, 0);
    for c in support::all_returned(&v, 30) {
        let byte_18 = c.inputs[0][0x18] != 0;
        set += usize::from(byte_18);
        clear += usize::from(!byte_18);
        let port = Mode { id: 1, class: ModeClass::Ui, owner: 0, byte_18 }.slot_28();
        // st0 as the 80-bit value: 0.0 is all zero, 1.0 is mantissa 1 << 63 and exponent 0x3FFF.
        let expected: [u8; 10] = if port.to_bits() == 0 {
            [0; 10]
        } else {
            assert_eq!(port.to_bits(), 1.0f32.to_bits(), "case {}", c.index);
            [0, 0, 0, 0, 0, 0, 0, 0x80, 0xFF, 0x3F]
        };
        assert_eq!(c.outputs[0], expected, "st0, case {}", c.index);
    }
    assert!(set >= 1 && clear >= 1, "both branches: {set} set, {clear} clear");
}

/// `0x006A1650`: the value in `xmm0` and the clock `+0x194` against [`SurvivalState::advance_pulse`]; no other byte of the
/// block is written.
#[test]
fn fn_006a1650_advance_pulse() {
    let v = support::load(include_str!("fn_vectors/006a1650.vec"), "0x006a1650");
    let mut zero = 0;
    for c in support::all_returned(&v, 100) {
        let dt = word_at(&c.inputs[0], 0);
        let pulse = word_at(&c.inputs[1], 0x194);
        let mut s = SurvivalState { pulse: f32::from_bits(pulse), ..SurvivalState::default() };
        let port = s.advance_pulse(f32::from_bits(dt));
        zero += usize::from(port == 0.0);
        let i = c.index;
        assert_float(word_at(&c.outputs[0], 0), port, &format!("xmm0, case {i}"));
        assert_float(word_at(&c.outputs[1], 0x194), s.pulse, &format!("+0x194, case {i}"));
        let mut rest = c.outputs[1].clone();
        put(&mut rest, 0x194, pulse);
        assert_eq!(rest, c.inputs[1], "only +0x194 is written, case {i}");
    }
    assert!(zero >= 3, "the period's end is reached: {zero}");
}

/// `0x006A16C0`: the player's `+0x194`, the view's `+0x618` and the light's `+0x34` against
/// [`PlayerObject::survival_effect`]; nothing else of the three blocks is written.
#[test]
fn fn_006a16c0_survival_effect() {
    let v = support::load(include_str!("fn_vectors/006a16c0.vec"), "0x006a16c0");
    let (mut views_written, mut lights_written, mut no_view) = (0, 0, 0);
    for c in support::all_returned(&v, 25) {
        // Inputs in the spec's order: dt, player, root, a, b, light, views, view.
        let i = c.index;
        let dt = word_at(&c.inputs[0], 0);
        let (player, light_in, view_in) = (&c.inputs[1], &c.inputs[5], &c.inputs[7]);
        let level = word_at(player, 0x190);
        let pulse = word_at(player, 0x194);
        let mut p = PlayerObject {
            slot: u8::try_from(word_at(player, 0x2C)).expect("case: a slot"),
            viewport: word_at(player, 0x30) as i32,
            remote: player[0x58] != 0,
            survival: SurvivalState { enabled: player[0x180] != 0, level: f32::from_bits(level), pulse: f32::from_bits(pulse), secondary: player[0x198] != 0 },
            ..PlayerObject::default()
        };
        let Some(index) = p.effect_view() else {
            assert_eq!((&c.outputs[0], &c.outputs[2]), (player, view_in), "no view: nothing written, case {i}");
            assert_eq!(&c.outputs[1], light_in, "no view: the light is not written, case {i}");
            // The port's item returns there too: the view value and the light handed to it (not 0, so that going on
            // would change them) and the pulse clock stay.
            let (mut view, mut light) = (0.5f32, 123.0f32);
            p.survival_effect(f32::from_bits(dt), &mut view, &mut light);
            assert_eq!((view.to_bits(), light.to_bits()), (0.5f32.to_bits(), 123.0f32.to_bits()), "no view, case {i}");
            assert_eq!(p.survival.pulse.to_bits(), pulse, "no view: the clock, case {i}");
            no_view += 1;
            continue;
        };
        let offset = usize::try_from(0x20 + 0x620 * index + 0x618).expect("index is at least -1");
        assert!(offset + 4 <= view_in.len(), "case {i}: view {index} outside the block");
        let view_before = word_at(view_in, offset);
        let no_light = light_in.is_empty();
        let light_before = if no_light { 0 } else { word_at(light_in, 0x34) };
        let mut view = f32::from_bits(view_before);
        let mut light = f32::from_bits(light_before);
        // The exe returns on a null light before anything; the port's caller then has no light to hand over.
        if !no_light {
            p.survival_effect(f32::from_bits(dt), &mut view, &mut light);
        }
        assert_float(word_at(&c.outputs[0], 0x194), p.survival.pulse, &format!("+0x194, case {i}"));
        assert_float(word_at(&c.outputs[2], offset), view, &format!("the view's +0x618, case {i}"));
        views_written += usize::from(word_at(&c.outputs[2], offset) != view_before);
        if no_light {
            assert!(c.outputs[1].is_empty(), "case {i}");
        } else {
            assert_float(word_at(&c.outputs[1], 0x34), light, &format!("the light's +0x34, case {i}"));
            lights_written += usize::from(word_at(&c.outputs[1], 0x34) != light_before);
            let mut rest = c.outputs[1].clone();
            put(&mut rest, 0x34, light_before);
            assert_eq!(&rest, light_in, "only the light's +0x34, case {i}");
        }
        let mut rest = c.outputs[0].clone();
        put(&mut rest, 0x194, pulse);
        assert_eq!(&rest, player, "only +0x194 of the player, case {i}");
        let mut rest = c.outputs[2].clone();
        put(&mut rest, offset, view_before);
        assert_eq!(&rest, view_in, "only the view's +0x618, case {i}");
    }
    assert!(views_written >= 8 && lights_written >= 8, "both writes are reached: {views_written}, {lights_written}");
    assert!(no_view >= 1, "the view index's bound is reached");
}

/// The mode a 0x20-byte block of the spec stands for: its address is the word the spec puts at `+0x0C`.
fn mode_of(block: &[u8]) -> Mode {
    Mode { id: word_at(block, 0x0C), class: class_of(word_at(block, 0)), owner: word_at(block, 4), byte_18: block[0x18] != 0 }
}

/// The list the input blocks hold: `n1`, `n2`, `n3` up to the first one the spec leaves out.
fn list_of(blocks: &[Vec<u8>]) -> Vec<Mode> {
    blocks.iter().take_while(|b| !b.is_empty()).map(|b| mode_of(b)).collect()
}

/// `0x006A0610`: the order of the list after it, read from the blocks' next words, and the event it sends, against
/// [`PlayerObject::insert_mode`].
#[test]
fn fn_006a0610_insert_mode() {
    let v = support::load(include_str!("fn_vectors/006a0610.vec"), "0x006a0610");
    for c in support::all_returned(&v, 20) {
        // Inputs in the spec's order: player, mode, n1, n2, n3; outputs: the same five blocks, then the calls.
        let i = c.index;
        let guid = word_at(&c.inputs[0], 0x1C);
        let mode = mode_of(&c.inputs[1]);
        let mut p = PlayerObject { guid: u64::from(guid), modes: list_of(&c.inputs[2..5]), ..PlayerObject::default() };
        let event = p.insert_mode(mode);

        let blocks: Vec<&Vec<u8>> = c.outputs[1..5].iter().filter(|b| !b.is_empty()).collect();
        let mut at = word_at(&c.outputs[0], 4);
        let mut order = Vec::new();
        while at != 0 {
            assert!(order.len() < 4, "case {i}: the exe's list does not end");
            let b = blocks.iter().find(|b| word_at(b, 0x0C) == at).unwrap_or_else(|| panic!("case {i}: no block at 0x{at:08X}"));
            order.push(at);
            at = word_at(b, 8);
        }
        assert_eq!(p.modes.iter().map(|m| m.id).collect::<Vec<_>>(), order, "the list, case {i}");

        let sent = calls(&c.outputs[5], &[16]);
        assert_eq!(sent.len(), 1, "one event, case {i}");
        let words = &sent[0].1;
        let exe = ModeEvent { player: u64::from(word_at(words, 4)), mode: word_at(words, 8), event: word_at(words, 12) };
        assert_eq!(event, exe, "the event, case {i}");

        let mut expected_player = c.inputs[0].clone();
        put(&mut expected_player, 4, order[0]);
        assert_eq!(c.outputs[0], expected_player, "only +0x04 of the player, case {i}");
        // The mode's and the listed blocks: their next word +0x08 is what the order above reads; nothing else changes.
        for (k, (after, before)) in c.outputs[1..5].iter().zip(&c.inputs[1..5]).enumerate() {
            let mut rest = after.clone();
            if !before.is_empty() {
                put(&mut rest, 8, word_at(before, 8));
            }
            assert_eq!(&rest, before, "block {k} beyond +0x08, case {i}");
        }
    }
}

/// `0x006A05B0`: the count `+0x1BC` and the queued objects `+0x1C0..` against [`PlayerObject::queue_mode_removal`]; the
/// `+0x1E0` bits and every other byte stay.
#[test]
fn fn_006a05b0_queue_mode_removal() {
    let v = support::load(include_str!("fn_vectors/006a05b0.vec"), "0x006a05b0");
    let mut longest = 0;
    for c in support::all_returned(&v, 14) {
        // Inputs in the spec's order: player, mode (the pointer), m, n1, n2, n3.
        let i = c.index;
        let count = word_at(&c.inputs[0], 0x1BC) as usize;
        assert!(count <= 5, "case {i}: {count} entries already queued");
        let mode = mode_of(&c.inputs[2]);
        let filler = mercs2_player::object::ModeChange { mode, add: false };
        let mut p = PlayerObject { modes: list_of(&c.inputs[3..6]), mode_changes: vec![filler; count], ..PlayerObject::default() };
        p.queue_mode_removal(mode);
        assert!(p.mode_changes.len() <= 8, "case {i}: the exe's array holds 8");
        longest = longest.max(p.mode_changes.len() - count);

        let mut expected = c.inputs[0].clone();
        put(&mut expected, 0x1BC, p.mode_changes.len() as u32);
        for (k, change) in p.mode_changes.iter().enumerate().skip(count) {
            assert!(!change.add, "case {i}: a removal");
            put(&mut expected, 0x1C0 + 4 * k, change.mode.id);
        }
        assert_eq!(c.outputs[0], expected, "case {i}");
    }
    assert!(longest >= 4, "a mode with three owned ones is reached: {longest}");
}

/// The player an accessor's row holds: no mode when the head word is null, else one mode of the block's vtable.
fn accessor_player(mode: &[u8]) -> PlayerObject {
    let modes = if mode.is_empty() { Vec::new() } else { vec![Mode { id: 1, class: class_of(word_at(mode, 0)), owner: 0, byte_18: false }] };
    PlayerObject { modes, ..PlayerObject::default() }
}

/// `0x006A5960` / `0x006A5980` for every mode class but the seated one: `eax` against the port's answer, and no call of the
/// object's slot. The seated rows are not compared: there the port answers `None`.
fn accessor_value(text: &str, function: &str, port: impl Fn(&PlayerObject) -> Option<u32>) {
    let v = support::load(text, function);
    let (mut compared, mut seated) = (0, 0);
    for c in support::all_returned(&v, 13) {
        // Inputs in the spec's order: player, mode, object, ovt.
        let p = accessor_player(&c.inputs[1]);
        match port(&p) {
            Some(value) => {
                compared += 1;
                assert_eq!(word_at(&c.outputs[0], 0), value, "eax, case {}", c.index);
                assert!(calls(&c.outputs[1], &[0, 4]).iter().all(|(stub, _)| *stub == 0), "no object slot is called, case {}", c.index);
            }
            None => {
                seated += 1;
                assert_eq!(p.modes.first().map(|m| m.class), Some(ModeClass::Seated), "only the seated mode is left out, case {}", c.index);
            }
        }
    }
    assert!(compared >= 11 && seated >= 1, "{compared} compared, {seated} seated");
}

#[test]
fn fn_006a5960_head_mode_value_10_part() {
    accessor_value(include_str!("fn_vectors/006a5960.vec"), "0x006a5960", PlayerObject::head_mode_value_10);
}

#[test]
fn fn_006a5980_head_mode_value_14_part() {
    accessor_value(include_str!("fn_vectors/006a5980.vec"), "0x006a5980", PlayerObject::head_mode_value_14);
}

/// `0x006A59A0` for every mode class but the seated one: where the port does nothing (`Some`), the exe calls no object slot
/// and leaves the player alone.
#[test]
fn fn_006a59a0_tell_head_mode_part() {
    let v = support::load(include_str!("fn_vectors/006a59a0.vec"), "0x006a59a0");
    let (mut compared, mut seated) = (0, 0);
    for c in support::all_returned(&v, 14) {
        // Inputs in the spec's order: value, player, mode, object, ovt.
        let p = accessor_player(&c.inputs[2]);
        match p.tell_head_mode(word_at(&c.inputs[0], 0)) {
            Some(()) => {
                compared += 1;
                assert!(calls(&c.outputs[0], &[0, 12]).iter().all(|(stub, _)| *stub == 0), "no object slot is called, case {}", c.index);
                assert_eq!(c.outputs[1], c.inputs[1], "the player is not written, case {}", c.index);
            }
            None => seated += 1,
        }
    }
    assert!(compared >= 11 && seated >= 1, "{compared} compared, {seated} seated");
}

/// `0x006A0270`: the player's block after it, against [`PlayerObject::leave`] on the player the row builds. A mode's class
/// is the one of the field that points at it. Not ported, and replaced in the run by stubs or left empty: `0x004FB600`,
/// the two bit sets, the list at `+0x380`, `0x006A7A40`, and each freed mode's camera and exit.
#[test]
fn fn_006a0270_leave_part() {
    let v = support::load(include_str!("fn_vectors/006a0270.vec"), "0x006a0270");
    for c in support::all_returned(&v, 11) {
        // Inputs in the spec's order: player, n1, n2, n3, pend, mvt, road, rvt, two globals.
        let i = c.index;
        let b = &c.inputs[0];
        let field_class = |id: u32| match () {
            () if word_at(b, 0x1A8) == id => ModeClass::PdaMap,
            () if word_at(b, 0x1AC) == id => ModeClass::SatelliteScan,
            () if word_at(b, 0x1B4) == id => ModeClass::Cinematic,
            () if word_at(b, 0x1B8) == id => ModeClass::Binoculars,
            () => ModeClass::Human,
        };
        let mode_at = |id: u32| Mode { id, class: field_class(id), owner: 0, byte_18: false };
        let mut listed = Vec::new();
        let mut at = word_at(b, 4);
        while at != 0 {
            assert!(listed.len() < 3, "case {i}: the list does not end");
            let block = c.inputs[1..4].iter().find(|n| word_at(n, 0x0C) == at).unwrap_or_else(|| panic!("case {i}: no block at 0x{at:08X}"));
            listed.push(mode_at(at));
            at = word_at(block, 8);
        }
        let count = word_at(b, 0x1BC);
        assert!(count <= 1, "case {i}: {count} waiting changes");
        let waiting: Vec<_> = (0..count).map(|_| mercs2_player::object::ModeChange { mode: mode_at(word_at(b, 0x1C0)), add: true }).collect();
        let freed = listed.len() + waiting.len();

        let mut p = PlayerObject {
            local_id: word_at(b, 0x28) as i32,
            viewport: word_at(b, 0x30) as i32,
            remote: b[0x58] != 0,
            modes: listed,
            mode_changes: waiting,
            cinematic_depth: i32::from(word_at(b, 0x1B4) != 0),
            gps_path: (word_at(b, 0x38C) != 0).then(Default::default),
            ..PlayerObject::default()
        };
        p.pda_map.exists = word_at(b, 0x1A8) != 0;
        p.satellite.active = word_at(b, 0x1AC) != 0;
        p.scope_object = (word_at(b, 0x1B8) != 0).then(Default::default);
        p.leave();

        let out = &c.outputs[0];
        let mut expected = b.clone();
        put(&mut expected, 0x28, p.local_id as u32);
        put(&mut expected, 0x30, p.viewport as u32);
        expected[0x58] = u8::from(p.remote);
        // A pointer field stays while the port still holds its object, and is null once it does not.
        for (off, held) in [(0x1A8, p.pda_map.exists), (0x1AC, p.satellite.active), (0x1B4, p.cinematic_depth != 0), (0x1B8, p.scope_object.is_some()), (0x38C, p.gps_path.is_some())] {
            if !held {
                put(&mut expected, off, 0);
            }
        }
        // +0x1A0, +0x1A4 and +0x1B0 point at modes too (the exe nulls them); the port holds no field for them.
        for off in [0x1A0, 0x1A4, 0x1B0] {
            put(&mut expected, off, word_at(out, off));
        }
        assert_eq!(out, &expected, "the player block, case {i}");
        assert!(p.modes.is_empty() && p.mode_changes.is_empty(), "case {i}");
        let deleted = calls(&c.outputs[1], &[8, 4, 4, 8, 8, 4, 8]).iter().filter(|(stub, _)| *stub == 3).count();
        assert_eq!(deleted, freed, "every listed and waiting mode is deleted once, case {i}");
    }
}
