//! Job `ap_facefx_actor`: the FaceFX actor instance's exe functions checked against their own bytes. Each
//! `fn_vectors/<va>.yaml` is run by `mercs2_probe fn-vectors` on `mercs2_unpacked.exe`; the `.vec` file it wrote is
//! read here and fed to the port's own items, and every captured output is compared bit for bit.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// The null name's handle the specs poke at `[0x17CF0E0]`.
    pub const NULL_NAME: u32 = 0x017C_F100;

    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    pub fn dword(b: &[u8], off: usize) -> u64 {
        u64::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3], b[off + 4], b[off + 5], b[off + 6], b[off + 7]])
    }

    pub fn all_returned(cases: &[Case]) {
        for c in cases {
            assert_eq!(c.end, End::Returned, "case {} ended {:?}", c.index, c.end);
        }
    }

    fn is_snan32(w: u32) -> bool {
        (w & 0x7F80_0000) == 0x7F80_0000 && (w & 0x007F_FFFF) != 0 && (w & 0x0040_0000) == 0
    }

    fn is_snan64(d: u64) -> bool {
        (d & 0x7FF0_0000_0000_0000) == 0x7FF0_0000_0000_0000 && (d & 0x000F_FFFF_FFFF_FFFF) != 0 && (d & 0x0008_0000_0000_0000) == 0
    }

    /// Whether any float word of the row's inputs is a signalling NaN (`words` are f32 words, `dwords` f64 words).
    pub fn snan_row(words: &[u32], dwords: &[u64]) -> bool {
        words.iter().any(|&w| is_snan32(w)) || dwords.iter().any(|&d| is_snan64(d))
    }

    /// Compare an f32 word of the exe with the port's. The harness's emulator keeps a signalling NaN's bits through
    /// `fld m32`, a processor quiets it (main, 2026-12-21; the port follows the processor): on a row with a signalling
    /// NaN input, the top mantissa bit of every NaN output is set on both sides before comparing. The NaN an invalid
    /// operation gives is `0xFFC00000` on x86 and `0x7FC00000` on the arm64 machine the tests run on (main,
    /// 2026-12-22): that exact pair, the exe's value first, compares equal. Nothing else is loosened.
    pub fn same_f32(snan: bool, what: &str, exe: u32, rust: u32) {
        let quiet = |w: u32| if snan && (w & 0x7F80_0000) == 0x7F80_0000 && (w & 0x007F_FFFF) != 0 { w | 0x0040_0000 } else { w };
        let (e, r) = (quiet(exe), quiet(rust));
        if !(e == 0xFFC0_0000 && r == 0x7FC0_0000) {
            assert_eq!(e, r, "{what}");
        }
    }
}

use mercs2_anim::facefx::{player_state, FaceRig, FxPlayer, UNSET_TIME_F32};
use mercs2_anim::facefx_actor::{FxActorInstance, UserValue};
use mercs2_anim::facefx_graph::FaceGraphState;
use mercs2_formats::facefx::{Actor, Anim, Curve, Key};
use support::{all_returned, dword, load, same_f32, snan_row, word, NULL_NAME};

const FN_7278F0: &str = include_str!("fn_vectors/007278f0.vec");
const FN_727BD0: &str = include_str!("fn_vectors/00727bd0.vec");
const FN_727320: &str = include_str!("fn_vectors/00727320.vec");
const FN_7273A0: &str = include_str!("fn_vectors/007273a0.vec");

fn empty_actor() -> Actor {
    Actor { name: String::new(), master_bones: vec![], nodes: vec![], groups: vec![], names: vec![], phoneme_map: None }
}

/// An anim whose start and end are the two key times of its one curve.
fn anim_spanning(start: f32, end: f32) -> Anim {
    Anim {
        name: String::new(),
        curves: vec![Curve { name: "c".into(), interpolation: 1, keys: vec![Key([start, 0.0, 0.0, 0.0]), Key([end, 0.0, 0.0, 0.0])] }],
        f20: 0.0,
        f24: 0.0,
        bone_weights: vec![],
        s38: String::new(),
        s44: String::new(),
        u50: None,
    }
}

/// The port's player from the 0x40 bytes of the exe's player (at instance `+0x10`); a name is the empty (null) name when
/// its word is 0 or the null name's handle.
fn set_player<'a>(p: &mut FxPlayer<'a>, b: &[u8], actor: Option<&'a Actor>, anim: Option<&'a Anim>) {
    let name = |off| if word(b, off) == 0 || word(b, off) == NULL_NAME { String::new() } else { "name".to_string() };
    p.actor = actor;
    p.group_name = name(12);
    p.anim_name = name(16);
    p.anim = anim;
    p.start = f64::from_bits(dword(b, 0x18));
    p.time20 = f64::from_bits(dword(b, 0x20));
    p.time28 = f64::from_bits(dword(b, 0x28));
    p.anim_time = f32::from_bits(word(b, 0x30));
    p.lead_in = f32::from_bits(word(b, 0x34));
    p.started = b[0x38] != 0;
    p.looping = b[0x39] != 0;
    p.flag3a = b[0x3a] != 0;
    p.state = word(b, 0x3c) as i32;
}

/// The player's 0x40 bytes after the call, every word of them, against the port's player.
fn same_player(case: u32, snan: bool, exe: &[u8], input: &[u8], p: &FxPlayer) {
    let at = |what: &str| format!("case {case}: {what}");
    assert_eq!(exe[..8], input[..8], "{}", at("player vtable and +4 unchanged"));
    assert_eq!(word(exe, 8) != 0, p.actor.is_some(), "{}", at("actor"));
    for (off, n, what) in [(12, &p.group_name, "group name"), (16, &p.anim_name, "anim name")] {
        let null = word(exe, off) == 0 || word(exe, off) == NULL_NAME;
        assert_eq!(null, n.is_empty(), "{}", at(what));
        if n.is_empty() && word(exe, off) != word(input, off) {
            assert_eq!(word(exe, off), NULL_NAME, "{}", at(what));
        }
    }
    assert_eq!(word(exe, 0x14) != 0, p.anim.is_some(), "{}", at("anim"));
    let d64 = |what: &str, e: u64, r: u64| {
        let quiet = |w: u64| if snan && (w & 0x7FF0_0000_0000_0000) == 0x7FF0_0000_0000_0000 && (w & 0x000F_FFFF_FFFF_FFFF) != 0 { w | 0x0008_0000_0000_0000 } else { w };
        let (e, r) = (quiet(e), quiet(r));
        if !(e == 0xFFF8_0000_0000_0000 && r == 0x7FF8_0000_0000_0000) {
            assert_eq!(e, r, "{}", at(what));
        }
    };
    d64("start +0x18", dword(exe, 0x18), p.start.to_bits());
    d64("+0x20", dword(exe, 0x20), p.time20.to_bits());
    d64("+0x28", dword(exe, 0x28), p.time28.to_bits());
    same_f32(snan, &at("anim time +0x30"), word(exe, 0x30), p.anim_time.to_bits());
    same_f32(snan, &at("lead-in +0x34"), word(exe, 0x34), p.lead_in.to_bits());
    assert_eq!(exe[0x38] != 0, p.started, "{}", at("started"));
    assert_eq!(exe[0x39] != 0, p.looping, "{}", at("looping"));
    assert_eq!(exe[0x3a] != 0, p.flag3a, "{}", at("flag3a"));
    assert_eq!(word(exe, 0x3c) as i32, p.state, "{}", at("state"));
}

fn f(b: &[u8], off: usize) -> f32 {
    f32::from_bits(word(b, off))
}

/// The port's register from a `0x28`-byte record of the exe.
fn record(b: &[u8]) -> UserValue {
    UserValue {
        node: word(b, 0) as usize,
        value: f(b, 4),
        from: f(b, 8),
        to: f(b, 12),
        pending: f(b, 16),
        out: f(b, 20),
        rate: f(b, 24),
        pending_rate: f(b, 28),
        start: f(b, 32),
        word24: word(b, 36),
    }
}

/// Every word of a register against the exe's record.
fn same_record(case: u32, snan: bool, i: usize, exe: &[u8], r: &UserValue) {
    let at = |w: &str| format!("case {case}: record {i} {w}");
    assert_eq!(word(exe, 0) as usize, r.node, "{}", at("node"));
    for (off, v, what) in [
        (4, r.value, "+4"),
        (8, r.from, "from"),
        (12, r.to, "to"),
        (16, r.pending, "pending"),
        (20, r.out, "out"),
        (24, r.rate, "rate"),
        (28, r.pending_rate, "pending rate"),
        (32, r.start, "start"),
    ] {
        same_f32(snan, &at(what), word(exe, off), v.to_bits());
    }
    assert_eq!(word(exe, 36), r.word24, "{}", at("+0x24"));
}

/// 0x7278F0 against the exe: the register blend (every branch the spec's comments name), the player's update through
/// 0x728EC0 and the stopped state. The spec gives the actor no nodes, so the graph's loops run zero times;
/// `fnv_ap_face_component.rs` runs them on nodes.
#[test]
fn fn_007278f0_update() {
    let v = load(FN_7278F0, "0x007278f0");
    all_returned(&v.cases);
    let (mut swaps, mut hermite, mut to_end, mut from_start, mut copy, mut skipped, mut set_start) = (0, 0, 0, 0, 0, 0, 0);
    let (mut stopped_inactive, mut stopped_active, mut playing, mut nan_rows) = (0, 0, 0, 0);
    for c in &v.cases {
        let (input, anim_time, clock) = (&c.inputs[0], c.input_f32(1), c.input_f64(2));
        let recs_in = &c.inputs[6];
        let nregs = word(input, 100) as usize;
        let mut words = vec![anim_time.to_bits()];
        for i in 0..nregs {
            for j in 1..9 {
                words.push(word(recs_in, 40 * i + 4 * j));
            }
        }
        let snan = snan_row(&words, &[clock.to_bits()]);
        nan_rows += usize::from(words.iter().any(|&w| f32::from_bits(w).is_nan()) || clock.is_nan());

        let inst_actor = empty_actor();
        let player_actor = empty_actor();
        let a = &c.inputs[5];
        let anim = anim_spanning(f32::from_bits(word(a, 0x18)), f32::from_bits(word(a, 0x1c)));
        let mut inst = FxActorInstance::new();
        inst.actor = (word(input, 8) != 0).then_some(&inst_actor);
        inst.active = input[12] != 0;
        set_player(
            &mut inst.player,
            &input[0x10..0x50],
            (word(input, 0x18) != 0).then_some(&player_actor),
            (word(input, 0x24) != 0).then_some(&anim),
        );
        inst.user_values = (0..nregs).map(|i| record(&recs_in[40 * i..40 * i + 40])).collect();
        let before = inst.user_values.clone();
        let state_in = inst.player.state;

        let rig = FaceRig::new(&player_actor).expect("a graph of no nodes");
        let mut graph = FaceGraphState::new(&player_actor);
        let got = inst.update(&mut graph, &rig, anim_time, clock);
        assert_eq!(got, c.output_u32(0) as i32, "case {}: returned state", c.index);

        let (exe_self, exe_recs) = (&c.outputs[1], &c.outputs[2]);
        assert_eq!(exe_self[..0x10], input[..0x10], "case {}: instance words before the player", c.index);
        assert_eq!(exe_self[0x50..], input[0x50..], "case {}: arrays untouched", c.index);
        same_player(c.index, snan, &exe_self[0x10..0x50], &input[0x10..0x50], &inst.player);
        for i in 0..nregs {
            same_record(c.index, snan, i, &exe_recs[40 * i..40 * i + 40], &inst.user_values[i]);
        }
        assert_eq!(exe_recs[40 * nregs..], recs_in[40 * nregs..], "case {}: records past the count untouched", c.index);

        for (b, r) in before.iter().zip(&inst.user_values) {
            if b.to == UNSET_TIME_F32 {
                skipped += 1;
            } else if b.rate == 0.0 {
                set_start += usize::from(b.start == UNSET_TIME_F32);
                copy += 1;
            } else {
                set_start += usize::from(b.start == UNSET_TIME_F32);
                if r.pending == UNSET_TIME_F32 && b.pending != UNSET_TIME_F32 {
                    swaps += 1;
                } else if r.out.to_bits() == r.from.to_bits() {
                    from_start += 1;
                } else if r.out.to_bits() == r.to.to_bits() {
                    to_end += 1;
                } else {
                    hermite += 1;
                }
            }
        }
        if state_in == player_state::STOPPED {
            if inst.active {
                stopped_active += 1;
            } else {
                stopped_inactive += 1;
            }
        } else {
            playing += 1;
        }
    }
    assert!(
        swaps > 0 && hermite > 0 && to_end > 0 && from_start > 0 && copy > 0 && skipped > 0 && set_start > 0,
        "{swaps} {hermite} {to_end} {from_start} {copy} {skipped} {set_start}"
    );
    assert!(stopped_inactive > 0 && stopped_active > 0 && playing > 0 && nan_rows > 0, "{stopped_inactive} {stopped_active} {playing} {nan_rows}");
}

/// 0x727BD0 against the exe: a node with a register is refused, any other is appended as a record of zeros whose
/// `+0x20` is -2^31, the count rising by one. The array never grows (capacity 6, count at most 5): the grow path of
/// 0x727EA0 is the allocator's and `Vec`'s.
#[test]
fn fn_00727bd0_add_user_value() {
    let v = load(FN_727BD0, "0x00727bd0");
    all_returned(&v.cases);
    let (mut added, mut refused) = (0, 0);
    for c in &v.cases {
        let (node, input, recs_in) = (c.input_u32(0), &c.inputs[1], &c.inputs[2]);
        let count = word(input, 100) as usize;
        let mut inst = FxActorInstance::new();
        inst.user_values = (0..count).map(|i| record(&recs_in[40 * i..40 * i + 40])).collect();
        let got = inst.add_user_value(node as usize);
        assert_eq!(c.output_u32(0) & 0xff, u32::from(got), "case {}: returned", c.index);
        let (exe_self, exe_recs) = (&c.outputs[1], &c.outputs[2]);
        assert_eq!(word(exe_self, 100) as usize, inst.user_values.len(), "case {}: count", c.index);
        assert_eq!(exe_self[..100], input[..100], "case {}: the rest of the instance", c.index);
        for (i, r) in inst.user_values.iter().enumerate() {
            same_record(c.index, false, i, &exe_recs[40 * i..40 * i + 40], r);
        }
        let n = inst.user_values.len();
        assert_eq!(exe_recs[40 * n..], recs_in[40 * n..], "case {}: records past the count untouched", c.index);
        if got {
            added += 1;
            assert_eq!(inst.user_values[count], UserValue::new(node as usize), "case {}", c.index);
        } else {
            refused += 1;
        }
    }
    assert!(added > 0 && refused > 0, "{added} {refused}");
}

/// 0x727320 against the exe: the vtable words, the null name at `+4`, no actor, inactive, the player as 0x728E10 makes it
/// and both arrays empty. The exe's `eax` (the object's address) is the emulator's and is not compared.
#[test]
fn fn_00727320_constructor() {
    let v = load(FN_727320, "0x00727320");
    all_returned(&v.cases);
    for c in &v.cases {
        let (input, exe) = (&c.inputs[0], &c.outputs[1]);
        let inst = FxActorInstance::new();
        assert_eq!(word(exe, 0), 0x00BD_2460, "case {}: vtable", c.index);
        assert_eq!(word(exe, 4), NULL_NAME, "case {}: +4 is the null name", c.index);
        assert_eq!(word(exe, 8) != 0, inst.actor.is_some(), "case {}: actor", c.index);
        assert_eq!(exe[12] != 0, inst.active, "case {}: active", c.index);
        assert_eq!(exe[13..16], input[13..16], "case {}: padding untouched", c.index);
        assert_eq!(word(exe, 0x10), 0x00BD_2484, "case {}: player vtable", c.index);
        assert_eq!(exe[0x14..0x18], input[0x14..0x18], "case {}: player +4 untouched", c.index);
        let p = &inst.player;
        assert_eq!(word(exe, 0x18) != 0, p.actor.is_some());
        assert_eq!([word(exe, 0x1c), word(exe, 0x20)], [NULL_NAME, NULL_NAME], "case {}: player names", c.index);
        assert!(p.group_name.is_empty() && p.anim_name.is_empty());
        assert_eq!(word(exe, 0x24) != 0, p.anim.is_some());
        assert_eq!(dword(exe, 0x28), p.start.to_bits());
        assert_eq!(dword(exe, 0x30), p.time20.to_bits());
        assert_eq!(dword(exe, 0x38), p.time28.to_bits());
        assert_eq!(word(exe, 0x40), p.anim_time.to_bits());
        assert_eq!(word(exe, 0x44), p.lead_in.to_bits());
        assert_eq!([exe[0x48] != 0, exe[0x49] != 0, exe[0x4a] != 0], [p.started, p.looping, p.flag3a]);
        assert_eq!(word(exe, 0x4c) as i32, p.state);
        assert_eq!(exe[0x4b], input[0x4b], "case {}: padding untouched", c.index);
        assert_eq!([word(exe, 0x50), word(exe, 0x54), word(exe, 0x58)], [0, 0, inst.nodes.len() as u32]);
        assert_eq!([word(exe, 0x5c), word(exe, 0x60), word(exe, 0x64)], [0, 0, inst.user_values.len() as u32]);
        assert_eq!(exe[0x68..], input[0x68..], "case {}: past the object", c.index);
    }
}

/// 0x7273A0 against the exe with no actor (the instance-list unlink is not run): both arrays freed and zeroed (the
/// words `+0x50..+0x64`), the player's names released (`+0x1C`, `+0x20`), the instance and player vtables set to the
/// base classes' (`0xBD256C`, `0xBD2484`). Handle words left by the name release are not compared: the port holds Strings.
#[test]
fn fn_007273a0_destructor_without_actor() {
    let v = load(FN_7273A0, "0x007273a0");
    all_returned(&v.cases);
    for c in &v.cases {
        let (input, exe) = (&c.inputs[0], &c.outputs[0]);
        let n = word(input, 88) as usize;
        let r = word(input, 100) as usize;
        let mut inst = FxActorInstance::new();
        inst.nodes = vec![(0, 0.0); n];
        inst.user_values = vec![UserValue::new(0); r];
        inst.player.group_name = "g".into();
        inst.player.anim_name = "a".into();
        inst.destroy(0, None);
        assert_eq!(word(exe, 0), 0x00BD_256C, "case {}: instance vtable", c.index);
        assert_eq!(word(exe, 0x10), 0x00BD_2484, "case {}: player vtable", c.index);
        assert_eq!(word(exe, 8), 0, "case {}: actor stays", c.index);
        assert_eq!([word(exe, 0x50), word(exe, 0x54), word(exe, 0x58)], [0, 0, inst.nodes.len() as u32], "case {}: entries", c.index);
        assert_eq!([word(exe, 0x5c), word(exe, 0x60), word(exe, 0x64)], [0, 0, inst.user_values.len() as u32], "case {}: registers", c.index);
        assert!(inst.player.group_name.is_empty() && inst.player.anim_name.is_empty());
        assert_eq!(exe[0x68..], input[0x68..]);
    }
}
