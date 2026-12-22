//! The job ap_player_loco's exe functions against the exe's own bytes: each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for one function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the same
//! inputs to the port's own item, and compares every captured output bit for bit.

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

    /// The little-endian half-word at byte `off` of a captured block.
    pub fn half_at(block: &[u8], off: usize) -> u16 {
        u16::from_le_bytes(block[off..off + 2].try_into().expect("a half-word is 2 bytes"))
    }
}

use mercs2_core::glam::Vec3;
use mercs2_core::RtHuman;
use mercs2_player::locomotion::PlayerController;
use support::{half_at, word_at};

/// `0x004270E0` (`FUN_004270e0`, 164 bytes), one aim record of the mapper against the human's row. The port's item is
/// [`PlayerController::aim_record`]. The spec stubs the pool row lookup `0x5857E0` (it hands back the row the spec
/// gives), so what is compared is the decision: the controller's `+0x19D` and `+0x1B0` bytes and the row's flag word
/// `+0x3E`, and that the rest of the row is untouched. The exe also memoizes the lookup in `+0x424` / `+0x428`; the
/// port's caller finds the row by the entity, so those two words are not port state and are not compared (the test
/// checks the exe's own rule for them: a miss stores the key `[store+0x48]` and the looked-up row).
#[test]
fn fn_004270e0_aim_record() {
    let text = include_str!("fn_vectors/004270e0.vec");
    let v = support::load(text, "0x004270e0");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    assert!(!ok.is_empty(), "the vectors file has cases");
    // Which of the paths the rows reach: kind 0..=3 and above, mode on / off, row bit 1, row absent, cache miss.
    let (mut kinds, mut modes, mut bit1s, mut absent, mut miss) = ([false; 5], [false; 2], [false; 2], 0, 0);
    for c in ok {
        let (esi_in, rec, store, row_in) = (&c.inputs[0], &c.inputs[1], &c.inputs[2], &c.inputs[3]);
        let (esi_out, row_out) = (&c.outputs[0], &c.outputs[1]);
        let kind = word_at(rec, 4);
        let cache_hit = word_at(esi_in, 0x424) == word_at(store, 0x48);
        let row_word = if cache_hit { word_at(esi_in, 0x428) } else { word_at(store, 0x50) };
        let present = row_word != 0;
        let mut pc = PlayerController::new(Vec3::ZERO);
        pc.aim_on = esi_in[0x19D] != 0;
        pc.aim_hold = esi_in[0x1B0] != 0;
        let mut row = RtHuman { facing: Vec3::ZERO, facing_0c: Vec3::ZERO, words_18: [0.0; 9], flags_3c: 0, flags_3e: if present { half_at(row_in, 0x3E) } else { 0 }, words_40: [0; 2] };
        let flags_before = row.flags_3e;
        pc.aim_record(kind, present.then_some(&mut row));
        assert_eq!(u8::from(pc.aim_on), esi_out[0x19D], "the mode byte +0x19D, case {}", c.index);
        assert_eq!(u8::from(pc.aim_hold), esi_out[0x1B0], "the byte +0x1B0, case {}", c.index);
        if present {
            assert_eq!(row.flags_3e, half_at(row_out, 0x3E), "the row's flag word +0x3E, case {}", c.index);
            let mut untouched = row_in.clone();
            untouched[0x3E..0x40].copy_from_slice(&row.flags_3e.to_le_bytes());
            assert_eq!(&untouched, row_out, "the rest of the row, case {}", c.index);
        } else {
            assert_eq!(row_in, row_out, "an absent row is never written, case {}", c.index);
            assert_eq!(row.flags_3e, flags_before, "the port's row is not touched without a lookup, case {}", c.index);
        }
        // The rest of the controller block is untouched except the bytes above and the memo words.
        for off in 0..esi_in.len() {
            if matches!(off, 0x19D | 0x1B0 | 0x424..=0x42B) {
                continue;
            }
            assert_eq!(esi_in[off], esi_out[off], "controller byte {off:#x} untouched, case {}", c.index);
        }
        if cache_hit {
            assert_eq!(word_at(esi_out, 0x424), word_at(esi_in, 0x424), "the hit keeps the key, case {}", c.index);
            assert_eq!(word_at(esi_out, 0x428), word_at(esi_in, 0x428), "the hit keeps the row, case {}", c.index);
        } else {
            miss += 1;
            assert_eq!(word_at(esi_out, 0x424), word_at(store, 0x48), "the miss stores the key, case {}", c.index);
            assert_eq!(word_at(esi_out, 0x428), word_at(store, 0x50), "the miss stores the looked-up row, case {}", c.index);
        }
        if !present {
            absent += 1;
        } else {
            kinds[(kind as usize).min(4)] = true;
            modes[usize::from(esi_in[0x19D] != 0)] = true;
            bit1s[usize::from(flags_before & 2 != 0)] = true;
        }
    }
    assert!(kinds.iter().all(|&k| k) && modes.iter().all(|&m| m) && bit1s.iter().all(|&b| b), "paths reached: {kinds:?} {modes:?} {bit1s:?}");
    assert!(absent > 0 && miss > 0, "rows with no row ({absent}) and with a cache miss ({miss})");
}
