//! The job ap_player_script's exe functions against the exe's own bytes: each test reads the vectors file that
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

    /// The number of calls a spec's `calls` capture recorded (its first word).
    pub fn call_count(calls: &[u8]) -> u32 {
        word_at(calls, 0)
    }
}

use mercs2_player::object::{PlayerObject, ScopeObject};
use mercs2_player::profile::PlayerProfile;
use mercs2_player::roster::PlayerRoster;
use support::{call_count, word_at};

/// `0x005DD830` (`Player.IsCoopMultiplayer`): the Lua boolean the exe pushes is the port's [`PlayerRoster::both_joined`] of the
/// roster the spec builds (a player record for each slot whose pointer the spec gives, with that block's join id at `+0x30`).
/// `0x6CDAF0` is replaced in the spec by a lookup of the two pointers. Not compared: a stack check that refuses.
#[test]
fn fn_005dd830_is_coop_multiplayer() {
    let text = include_str!("fn_vectors/005dd830.vec");
    let v = support::load(text, "0x005dd830");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    assert!(!ok.is_empty(), "the vectors file has cases");
    let (mut trues, mut falses, mut absent) = (0, 0, 0);
    for c in &ok {
        // The inputs in the spec's order: L, ci, stk, p0, p1, gp, present.
        let (l_in, stk_in, blocks, present) = (&c.inputs[0], &c.inputs[2], [&c.inputs[3], &c.inputs[4]], &c.inputs[6]);
        let mut roster = PlayerRoster::new();
        for (slot, block) in blocks.iter().enumerate() {
            if word_at(present, 4 * slot) != 0 {
                roster.create(slot as u32, || slot as u64 + 1);
                roster.get_mut(slot as u32).expect("just created").viewport = word_at(block, 0x30) as i32;
            } else {
                absent += 1;
            }
        }
        let port = roster.both_joined();
        trues += usize::from(port);
        falses += usize::from(!port);
        let (eax, l_out, stk_out) = (&c.outputs[0], &c.outputs[1], &c.outputs[2]);
        assert_eq!(word_at(eax, 0), 1, "the exe returns one value, case {}", c.index);
        let mut expected_stk = stk_in.clone();
        expected_stk[8..12].copy_from_slice(&u32::from(port).to_le_bytes());
        expected_stk[12..16].copy_from_slice(&1u32.to_le_bytes());
        assert_eq!(stk_out, &expected_stk, "the whole Lua stack: one boolean pushed at the old top, case {}", c.index);
        let mut expected_l = l_in.clone();
        expected_l[8..12].copy_from_slice(&(word_at(l_in, 8) + 8).to_le_bytes());
        assert_eq!(l_out, &expected_l, "the whole lua_State block, case {}", c.index);
    }
    assert!(trues >= 20 && falses >= 20, "both answers are reached: {trues} true, {falses} false");
    assert!(absent >= 2, "a missing player is reached: {absent}");
}

/// `0x006345B0` (the profile's flag reset): the dirty byte `+0x11` and the server byte `+0x10` of the port's profile are the exe's
/// bytes after the call, the exe wrote nothing else outside `+0x12`..`+0x16` and `+0xA867` (which the port does not hold), and
/// the exe ran `0x00634990` once. Only those two bytes are the port's; the other six are not compared with anything.
#[test]
fn fn_006345b0_reset_flags_part() {
    let text = include_str!("fn_vectors/006345b0.vec");
    let v = support::load(text, "0x006345b0");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    assert_eq!(ok.len(), 6, "the vectors file has its cases");
    for c in ok {
        let (before, after, calls) = (&c.inputs[0], &c.outputs[0], &c.outputs[1]);
        let mut p = PlayerProfile { dirty: before[0x11] != 0, server_online: before[0x10], ..PlayerProfile::default() };
        p.reset_flags();
        assert_eq!(after[0x11], u8::from(p.dirty), "+0x11 dirty, case {}", c.index);
        assert_eq!(after[0x10], p.server_online, "+0x10 server, case {}", c.index);
        let mut rest = after.clone();
        for off in [0x10usize, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0xA867] {
            rest[off] = before[off];
        }
        assert_eq!(&rest, before, "no other byte of the profile is written, case {}", c.index);
        assert_eq!(
            [after[0x12], after[0x13], after[0x14], after[0x15], after[0x16], after[0xA867]],
            [0, 1, 0, 0, 0, 0],
            "the bytes the port does not hold, case {}",
            c.index
        );
        assert_eq!(call_count(calls), 1, "0x00634990 runs once, case {}", c.index);
    }
}

/// `0x006A2120` (the `+0x1B8` object's maker): the player's `+0x1B8` and the 0x30-byte block the exe writes are the port's
/// [`PlayerObject::make_scope_object`] on the player the spec builds. The exe's call of `0x006A0570` is the exe's own count (1
/// when the object is made, else 0); the port logs it. Not compared: the allocator's failure.
#[test]
fn fn_006a2120_make_scope_object() {
    let text = include_str!("fn_vectors/006a2120.vec");
    let v = support::load(text, "0x006a2120");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    assert!(!ok.is_empty(), "the vectors file has cases");
    let (mut made_rows, mut kept_rows) = (0, 0);
    for c in ok {
        // The inputs in the spec's order: player, flag, a, b, c, d, flag2, blk.
        let player_in = &c.inputs[0];
        let had_object = word_at(player_in, 0x1B8) != 0;
        let mut p = PlayerObject {
            viewport: word_at(player_in, 0x30) as i32,
            remote: player_in[0x58] != 0,
            scope_refcount: word_at(player_in, 0x19C) as i32,
            scope_object: had_object.then(ScopeObject::default),
            ..PlayerObject::default()
        };
        let before = p.clone();
        let params = [f32::from_bits(word_at(&c.inputs[2], 0)), f32::from_bits(word_at(&c.inputs[3], 0)), f32::from_bits(word_at(&c.inputs[4], 0))];
        let d = f32::from_bits(word_at(&c.inputs[5], 0));
        p.make_scope_object(c.inputs[1][0], params, d, c.inputs[6][0]);
        let (player_out, blk, calls) = (&c.outputs[0], &c.outputs[1], &c.outputs[2]);
        let exe_made = call_count(calls) == 1;
        assert_eq!(p.scope_object.is_some() && !had_object, exe_made, "the object is made, case {}", c.index);
        let mut expected_player = player_in.clone();
        if exe_made {
            made_rows += 1;
            assert_ne!(word_at(player_out, 0x1B8), 0, "+0x1B8 holds the block, case {}", c.index);
            expected_player[0x1B8..0x1BC].copy_from_slice(&player_out[0x1B8..0x1BC]);
            let s = p.scope_object.expect("made");
            assert_eq!(word_at(blk, 0), 0xBCE730, "the vtable, case {}", c.index);
            assert_eq!([word_at(blk, 0xC), word_at(blk, 0x14)], [0, 0], "the zero dwords, case {}", c.index);
            assert_eq!(blk[0x10], u8::from(s.enabled), "+0x10, case {}", c.index);
            assert_eq!(blk[0x11], s.flag, "+0x11, case {}", c.index);
            for (i, f) in s.params.iter().enumerate() {
                assert_eq!(word_at(blk, 0x1C + 4 * i), f.to_bits(), "+{:#x}, case {}", 0x1C + 4 * i, c.index);
            }
            assert_eq!(word_at(blk, 0x28), s.param_28.to_bits(), "+0x28, case {}", c.index);
            assert_eq!(blk[0x2C], s.flag_2c, "+0x2C, case {}", c.index);
            let mut untouched = blk.clone();
            for r in [0..4, 0xC..0x12, 0x14..0x18, 0x1C..0x2D] {
                untouched[r.clone()].copy_from_slice(&c.inputs[7][r]);
            }
            let written: Vec<usize> = (0..untouched.len()).filter(|&i| untouched[i] != c.inputs[7][i]).collect();
            assert!(written.is_empty(), "no other byte of the block is written, case {}: offsets {written:x?}", c.index);
        } else {
            kept_rows += 1;
            assert_eq!(blk, &c.inputs[7], "no block written, case {}", c.index);
            assert_eq!(p, before, "the port leaves the player alone, case {}", c.index);
        }
        assert_eq!(player_out, &expected_player, "the whole player block, case {}", c.index);
    }
    assert!(made_rows >= 10 && kept_rows >= 10, "both paths are reached: {made_rows} made, {kept_rows} kept");
}
