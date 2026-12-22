//! Job `r2_soundbank`: exe functions of the sound source holder and of a track's playback, against the exe's own bytes.
//! Each test reads the vectors file `mercs2_probe fn-vectors` wrote for the function's spec
//! (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the same inputs to the port's own item and compares every captured
//! output the port holds bit for bit.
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

    /// The little-endian word at `off` of a captured buffer.
    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }
}

use mercs2_audio::emitter::Holder;
use mercs2_audio::engine::CueHandle;
use mercs2_audio::playback::TrackPlayback;
use mercs2_core::glam::Vec3;
use support::{load, returned, word};

/// The words of the holder object the port holds: the position at `+0x2C` and the velocity at `+0x5C`.
fn held_words(h: &Holder) -> [(usize, u32); 6] {
    [
        (0x2C, h.position.x.to_bits()),
        (0x30, h.position.y.to_bits()),
        (0x34, h.position.z.to_bits()),
        (0x5C, h.velocity.x.to_bits()),
        (0x60, h.velocity.y.to_bits()),
        (0x64, h.velocity.z.to_bits()),
    ]
}

/// `0x8381E0`, the holder's reset, on the words the port's [`Holder`] holds (position `+0x2C`, velocity `+0x5C`): the
/// holder starts as the row's input words and every held word of the exe's output must equal the port's. The exe's other
/// writes (flag bytes, `+0x24`, `+0x38`..`+0x58`, `+0x68`.., `+0x70` = -1.0, `+0x78`/`+0x7C` = 0.1, `+0x8C`) have no field
/// in the port: they are not compared here.
#[test]
fn fn_008381e0_holder_reset_held_words() {
    let v = load(include_str!("fn_vectors/008381e0.vec"), "0x008381e0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (62, 0));
    for c in ok {
        let (inp, out) = (&c.inputs[0], &c.outputs[3]);
        let mut h = Holder {
            position: Vec3::new(
                f32::from_bits(word(inp, 0x2C)),
                f32::from_bits(word(inp, 0x30)),
                f32::from_bits(word(inp, 0x34)),
            ),
            velocity: Vec3::new(
                f32::from_bits(word(inp, 0x5C)),
                f32::from_bits(word(inp, 0x60)),
                f32::from_bits(word(inp, 0x64)),
            ),
        };
        h.reset();
        for (off, bits) in held_words(&h) {
            assert_eq!(word(out, off), bits, "case {} word +{off:#x}", c.index);
        }
        for (from, to) in [(0usize, 0x24usize), (0x28, 0x2C), (0x84, 0x8C), (0x94, 0xA0)] {
            assert_eq!(out[from..to], inp[from..to], "case {} bytes {from:#x}..{to:#x} the reset leaves alone", c.index);
        }
        exe_only_words_of_the_reset(out, c.index);
    }
}

/// The words `0x8381E0` writes that the port's [`Holder`] has no field for, as constants: the exe's output is checked against
/// the values read from the exe's bytes (`0xDFDB5C` = -1.0, `0xB92B58` = 0.1), so a change in the vectors shows here too.
fn exe_only_words_of_the_reset(out: &[u8], index: u32) {
    for off in [0x24usize, 0x38, 0x3C, 0x40, 0x44, 0x48, 0x4C, 0x50, 0x54, 0x58, 0x68, 0x6C, 0x74, 0x80] {
        assert_eq!(word(out, off), 0, "case {index} word +{off:#x}");
    }
    assert_eq!(word(out, 0x70), 0xBF80_0000, "case {index} +0x70");
    assert_eq!((word(out, 0x78), word(out, 0x7C)), (0x3DCC_CCCD, 0x3DCC_CCCD), "case {index} +0x78/+0x7C");
    assert_eq!(word(out, 0x8C), 0xFFFF_FFFF, "case {index} +0x8C");
    assert_eq!(out[0x90..0x94], [1, 0, 1, 0], "case {index} flag bytes");
}

/// `0x838110`, the holder's constructor, on the same held words: [`Holder::construct`] against the exe's output object,
/// for every state argument the spec gives. The vtable, type word, list head, `+0x84`/`+0x88`, flag bytes and `+0x98` have
/// no field in the port: they are not compared here.
#[test]
fn fn_00838110_holder_construct_held_words() {
    let v = load(include_str!("fn_vectors/00838110.vec"), "0x00838110");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (69, 0));
    for c in ok {
        let out = &c.outputs[3];
        let h = Holder::construct();
        for (off, bits) in held_words(&h) {
            assert_eq!(word(out, off), bits, "case {} word +{off:#x}", c.index);
        }
        // The words the constructor writes that the port has no field for, as the exe's constants: the vtable `0xBE21C4`,
        // the type word 7 at `+0x04`, the list head at `+0x14`/`+0x18` pointing at itself (an address, not compared), the
        // state argument at `+0x98` and the reset's words.
        assert_eq!(word(out, 0), 0xBE21C4, "case {} vtable", c.index);
        assert_eq!(out[4..6], [7, 0], "case {} type word", c.index);
        assert_eq!(word(&c.inputs[1], 0), word(out, 0x98), "case {} state word", c.index);
        let inp = &c.inputs[0];
        for off in [0x08usize, 0x0C, 0x10, 0x1C, 0x20, 0x28, 0x84, 0x88] {
            assert_eq!(word(out, off), 0, "case {} word +{off:#x}", c.index);
        }
        assert_eq!(out[0x94], 0, "case {} byte +0x94", c.index);
        assert_eq!(word(out, 0x14), word(out, 0x18), "case {} list head points at itself", c.index);
        assert_ne!(word(out, 0x14), 0, "case {} list head address", c.index);
        for (from, to) in [(6usize, 8usize), (0x9C, 0xA0)] {
            assert_eq!(out[from..to], inp[from..to], "case {} bytes {from:#x}..{to:#x} the constructor leaves alone", c.index);
        }
        exe_only_words_of_the_reset(out, c.index);
    }
}

/// `0x83C430`, a track's stop flag: [`TrackPlayback::set_stop_flag`] against the exe on the byte it stores (`+0xD6`), on
/// the child it forwards to (`+0xCC`, -1 = none) and on the object's other bytes (untouched). The exe's calls are read from
/// the `calls` capture: `0x840310` (the track's sounds) first, with the flag on the stack, then `0x82EBC0` (the child cue)
/// with the flag, only when the child is not -1. Both take their object in a register, which the capture does not carry:
/// the child handle is compared from the object word, and the sounds' part is not done by the port (an `[unported]` line).
#[test]
fn fn_0083c430_track_set_stop_flag() {
    let v = load(include_str!("fn_vectors/0083c430.vec"), "0x0083c430");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (30, 0));
    let (mut with_child, mut without_child, mut flag_set, mut flag_clear) = (0, 0, 0, 0);
    for c in ok {
        let (inp, flag_in) = (&c.inputs[0], word(&c.inputs[1], 0));
        let (calls, out) = (&c.outputs[0], &c.outputs[1]);
        let child_word = word(inp, 0xCC);
        let mut t = TrackPlayback::new(0);
        t.child = if child_word == 0xFFFF_FFFF { None } else { Some(CueHandle(child_word)) };
        t.stop_flag = inp[0xD6] != 0;
        let forwarded = t.set_stop_flag(flag_in != 0);

        // The stored byte and every other byte of the object.
        assert_eq!(out[0xD6], u8::from(t.stop_flag), "case {} stop byte", c.index);
        let mut want = inp.clone();
        want[0xD6] = out[0xD6];
        assert_eq!(*out, want, "case {} other bytes", c.index);

        // The calls: count, then per call (stub index, return address, one flag word).
        let n = word(calls, 0) as usize;
        let call = |i: usize| (word(calls, 4 + 12 * i), word(calls, 12 + 12 * i));
        assert_eq!(calls.len(), 4 + 12 * n, "case {} calls blob", c.index);
        assert_eq!(call(0), (0, flag_in), "case {} sounds call", c.index);
        match forwarded {
            Some(handle) => {
                assert_eq!(n, 2, "case {} child call made", c.index);
                assert_eq!(call(1), (1, flag_in), "case {} child call", c.index);
                assert_eq!(handle.0, child_word, "case {} child", c.index);
                with_child += 1;
            }
            None => {
                assert_eq!((n, child_word), (1, 0xFFFF_FFFF), "case {} no child call", c.index);
                without_child += 1;
            }
        }
        if flag_in != 0 {
            flag_set += 1;
        } else {
            flag_clear += 1;
        }
    }
    assert!(with_child > 0 && without_child > 0 && flag_set > 0 && flag_clear > 0);
}
