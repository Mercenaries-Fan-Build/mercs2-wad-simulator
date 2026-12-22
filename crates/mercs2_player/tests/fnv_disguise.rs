//! Vectors of the vehicle-disguise machine against the exe's own bytes (`mercs2_probe fn-vectors`).

mod support {
    use mercs2_formats::fn_vectors::Vectors;
    use mercs2_player::disguise::DisguiseHost;
    use mercs2_player::object::{DisguiseEntry, PlayerDisguise};

    /// The sha256 of the exe image the vectors were run on (the header's `image_sha256`).
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// The NaN an invalid operation gives on x86 (the exe) and on the arm64 the tests run on (the port).
    /// Only that pair compares equal; any other NaN payload is a difference.
    pub fn same_bits(exe: u32, port: u32) -> bool {
        exe == port || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }

    pub fn word_at(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(b[off..off + 4].try_into().expect("a word is 4 bytes"))
    }

    pub fn put_word(b: &mut [u8], off: usize, v: u32) {
        b[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }

    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("the vectors parse");
        assert_eq!(v.header("function"), Some(function));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        assert!(!v.cases.is_empty(), "the vectors file has rows");
        v
    }

    /// The disguise object's bytes as the port's state.
    pub fn object_from(b: &[u8]) -> PlayerDisguise {
        let f = |off| f32::from_bits(word_at(b, off));
        let flags = b[0x90];
        let mut p = PlayerDisguise {
            base: u64::from(word_at(b, 0)),
            threshold: f(4),
            ramp_up: f(8),
            ramp_down: f(0xC),
            hold: f(0x10),
            level: f(0x14),
            timer: f(0x18),
            list_count: word_at(b, 0x7C) as i32,
            rate: f(0x80),
            field_84: f(0x84),
            has_disguised: b[0xA0] != 0,
            flag_bit0: flags & 1 != 0,
            flag_bit1: flags & 2 != 0,
            flag_bit2: flags & 4 != 0,
            flag_bit3: flags & 8 != 0,
            ..Default::default()
        };
        for (k, e) in p.list.iter_mut().enumerate() {
            let o = 0x1C + 12 * k;
            *e = DisguiseEntry { guid: word_at(b, o), score: f(o + 4), timer: f(o + 8) };
        }
        p
    }

    /// The port's state written over a copy of the input block: only the fields the port models are written.
    pub fn bytes_from(input: &[u8], p: &PlayerDisguise) -> Vec<u8> {
        let mut b = input.to_vec();
        put_word(&mut b, 0x10, p.hold.to_bits());
        put_word(&mut b, 0x14, p.level.to_bits());
        put_word(&mut b, 0x18, p.timer.to_bits());
        for (k, e) in p.list.iter().enumerate() {
            let o = 0x1C + 12 * k;
            put_word(&mut b, o, e.guid);
            put_word(&mut b, o + 4, e.score.to_bits());
            put_word(&mut b, o + 8, e.timer.to_bits());
        }
        put_word(&mut b, 0x7C, p.list_count as u32);
        put_word(&mut b, 0x80, p.rate.to_bits());
        b[0x90] = (b[0x90] & 0xF0)
            | u8::from(p.flag_bit0)
            | u8::from(p.flag_bit1) << 1
            | u8::from(p.flag_bit2) << 2
            | u8::from(p.flag_bit3) << 3;
        b[0xA0] = u8::from(p.has_disguised);
        b
    }

    /// The host the vectors' state describes: no character resolves, no player is joined, no callback is stored, and
    /// the awareness record is the default one (low byte `0x20`).
    pub struct VectorHost {
        pub path_a: bool,
    }

    impl DisguiseHost for VectorHost {
        fn path_a(&self) -> bool {
            self.path_a
        }
        fn character_exists(&mut self, _: u64) -> Option<bool> {
            Some(false)
        }
        fn scale_row(&mut self, _: u64) -> Option<bool> {
            Some(false)
        }
        fn blocked(&mut self, _: u64) -> Option<bool> {
            Some(false)
        }
        fn clear_record(&mut self, _: u64, default_when_missing: bool) -> Option<u8> {
            default_when_missing.then_some(0x20)
        }
        fn joined_players(&self) -> i32 {
            0
        }
        fn release_players(&mut self, _: u64) {}
        fn mark_players(&mut self) {}
        fn notify_list(&mut self, _: u64, _: u32, _: bool) {}
        fn changed_callback(&mut self, _: u64, _: f64, _: bool, _: bool) {}
        fn callback_stored(&self) -> bool {
            false
        }
        fn gate(&self) -> bool {
            false
        }
        fn mirror_other_player(&mut self, _: f32) {}
    }
}

use mercs2_player::disguise::{entry_below_threshold, set_synced, tick};
use support::*;

const VECTORS_6AC020: &str = include_str!("fn_vectors/006ac020.vec");
const VECTORS_6ABC00: &str = include_str!("fn_vectors/006abc00.vec");
const VECTORS_6AC6E0: &str = include_str!("fn_vectors/006ac6e0.vec");

/// `FUN_006ABC00`: the boolean in `al`, for a count of 0 to 4 entries.
#[test]
fn fn_006abc00_entry_below_threshold() {
    let v = load(VECTORS_6ABC00, "0x006abc00");
    for case in &v.cases {
        assert_eq!(case.end.name(), "returned", "row {} ended", case.index);
        let p = object_from(&case.inputs[0]);
        let exe = case.output_u32(0) & 0xFF;
        assert_eq!(u32::from(entry_below_threshold(&p)), exe, "row {}", case.index);
    }
}

/// `FUN_006AC6E0` with the state the spec gives (no player joined, no stored callback, an empty awareness table): the
/// object block after the call, every word, bit for bit. The `0x006AC610` the exe runs inside is the port's `set_state`.
#[test]
fn fn_006ac6e0_set_synced_with_no_player_and_no_callback() {
    let v = load(VECTORS_6AC6E0, "0x006ac6e0");
    for case in &v.cases {
        assert_eq!(case.end.name(), "returned", "row {} ended", case.index);
        let block = &case.inputs[2];
        let (on, level, rate) = (case.input_u32(4) & 0xFF != 0, case.input_f32(5), case.input_f32(6));
        let exe = &case.outputs[3];
        let mut p = object_from(block);
        set_synced(&mut p, &mut VectorHost { path_a: false }, on, level, rate);
        let port = bytes_from(block, &p);
        for off in (0..block.len()).step_by(4) {
            let (e, g) = (word_at(exe, off), word_at(&port, off));
            assert!(same_bits(e, g), "row {} +{off:#x}: exe {e:#010x} port {g:#010x}", case.index);
        }
    }
}

/// `FUN_006AC020` with the state the spec gives: no character resolves (so the resolvable-character branches of
/// `0x006AC550` are not run here and the function stays open for them), no player joined, no stored callback.
/// The function returns nothing, so the object block alone is compared, every word, bit for bit.
#[test]
fn fn_006ac020_tick_with_no_resolvable_character_part() {
    let v = load(VECTORS_6AC020, "0x006ac020");
    for case in &v.cases {
        assert_eq!(case.end.name(), "returned", "row {} ended", case.index);
        let (block, dt, path_a) = (&case.inputs[2], case.input_f32(5), case.inputs[6][0] != 0);
        let exe = &case.outputs[3];
        let mut p = object_from(block);
        tick(&mut p, &mut VectorHost { path_a }, dt);
        let port = bytes_from(block, &p);
        for off in (0..block.len()).step_by(4) {
            let (e, g) = (word_at(exe, off), word_at(&port, off));
            assert!(same_bits(e, g), "row {} +{off:#x}: exe {e:#010x} port {g:#010x} (dt {dt}, path A {path_a})", case.index);
        }
    }
}
