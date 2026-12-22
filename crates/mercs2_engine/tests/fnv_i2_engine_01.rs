//! Exe functions of `game_world.rs`'s neighbourhood against the exe's own bytes: each test reads the vectors file
//! `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the same
//! inputs to the port's item that does the function's work, and compares what the exe wrote.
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

    /// The little-endian halfword at `off` of a captured buffer.
    pub fn half(b: &[u8], off: usize) -> u16 {
        u16::from_le_bytes([b[off], b[off + 1]])
    }
}

use mercs2_core::guidmap::{GuidMap, SceneRow, SCENE_18_PRIORITY};
use support::{half, load, returned};

/// One SceneObject-row case of the two HibernationControl state slots: the row of `key` as the spec laid it out (stride
/// `0x20`, block 0, row `key`), its `+0x18` word before and after, and every other byte of the 128-byte block.
fn state_case(c: &mercs2_formats::fn_vectors::Case, run: impl Fn(&mut GuidMap, u32)) {
    let key = c.input_u32(0);
    let at = key as usize * 0x20 + 0x18;
    let (rows_in, rows_out) = (&c.inputs[4], &c.outputs[0]);
    let before = half(rows_in, at);
    let after = half(rows_out, at);
    // the exe writes the row word and nothing else of the block
    for (i, (a, b)) in rows_in.iter().zip(rows_out.iter()).enumerate() {
        if !(at..at + 2).contains(&i) {
            assert_eq!(a, b, "case {} byte {i:#x} outside the row word", c.index);
        }
    }
    // the port: the row's state is bits 12..13 of the word, bit 14 is `SceneBits::word_18`
    let mut guids = GuidMap::new();
    guids.set_scene(key, SceneRow { pos: [0.0; 3], quat: [0.0, 0.0, 0.0, 1.0], template: 0, state: ((before >> 12) & 3) as u8 });
    assert_eq!(guids.or_scene_bits(key, 0, before & SCENE_18_PRIORITY), Ok(true), "case {} bit 14", c.index);
    let bits_before = guids.scene_bits(key);
    run(&mut guids, key);
    assert_eq!(u16::from(guids.state(key).expect("the row is live")), (after >> 12) & 3, "case {} state bits 12..13", c.index);
    // the other bits of the word are kept by the exe and by the port's separate fields
    assert_eq!(after & 0xCFFF, before & 0xCFFF, "case {} the exe keeps the other 14 bits", c.index);
    assert_eq!(guids.scene_bits(key), bits_before, "case {} the port keeps bit 14", c.index);
}

/// `0x66AA60`, the HibernationControl listener's begin slot (vtable `0xBCC9AC` `+0x0C`): the SceneObject row's `+0x18` state
/// bits become 1 (waking), whatever they were, the other 14 bits kept. The port's begin walk
/// (`game_world.rs` `Activator::begin_tree`) does it with [`GuidMap::set_state`]`(key, 1)`.
#[test]
fn fn_0066aa60_hibernation_begin_state_1() {
    let v = load(include_str!("fn_vectors/0066aa60.vec"), "0x0066aa60");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (140, 0));
    for c in ok {
        state_case(c, |g, k| g.set_state(k, 1));
    }
}

/// `0x66AAC0`, the same listener's deactivate slot (vtable `0xBCC9AC` `+0x1C`): the state bits become 0 (asleep), the other
/// 14 bits kept. The port's deactivate (`game_world.rs` `Activator::deactivate`, `StreamingWorld::delete_deactivate`) does it
/// with [`GuidMap::set_state`]`(key, 0)`.
#[test]
fn fn_0066aac0_hibernation_deactivate_state_0() {
    let v = load(include_str!("fn_vectors/0066aac0.vec"), "0x0066aac0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (140, 0));
    for c in ok {
        state_case(c, |g, k| g.set_state(k, 0));
    }
}
