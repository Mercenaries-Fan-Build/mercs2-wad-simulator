//! Lane `i1_anim_facefx`: the FaceFX player's exe functions checked against their own bytes. Each
//! `fn_vectors/<va>.yaml` is run by `mercs2_probe fn-vectors` on `mercs2_unpacked.exe`; the `.vec` file it wrote is
//! read here and fed to the port's own items, and every captured output is compared bit for bit.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// The null name's handle the specs poke at `[0x17CF0E0]`: the value Stop and the constructor store at the names.
    pub const NULL_NAME: u32 = 0x017C_F100;

    /// Parse a vectors file and check it is for `function` and for the image above.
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

    /// Every row must have returned: a `fault`, `left`, `limit` or `badstack` row would mean the spec is wrong.
    pub fn all_returned(cases: &[Case]) {
        for c in cases {
            assert_eq!(c.end, End::Returned, "case {} ended {:?}", c.index, c.end);
        }
    }

    /// The NaN an invalid operation gives (infinity minus infinity): `0xFFC00000` (f64 `0xFFF8000000000000`) on any x86
    /// processor and `0x7FC00000` (`0x7FF8000000000000`) on the arm64 machine the tests run on, for the same Rust
    /// (main, 2026-12-22). The port is not changed for it. The pair is exact: the exe's value against the port's, in
    /// that order, and nothing else.
    pub fn same_f32(what: &str, exe: u32, rust: u32) {
        if !(exe == 0xFFC0_0000 && rust == 0x7FC0_0000) {
            assert_eq!(exe, rust, "{what}");
        }
    }

    /// The f64 form of [`same_f32`].
    pub fn same_f64(what: &str, exe: u64, rust: u64) {
        if !(exe == 0xFFF8_0000_0000_0000 && rust == 0x7FF8_0000_0000_0000) {
            assert_eq!(exe, rust, "{what}");
        }
    }
}

use mercs2_anim::facefx::{player_state, FxPlayer};
use mercs2_formats::facefx::{Actor, Anim, Curve, Key};
use support::{all_returned, dword, load, same_f32, same_f64, word, NULL_NAME};

const FN_728EC0: &str = include_str!("fn_vectors/00728ec0.vec");
const FN_728E10: &str = include_str!("fn_vectors/00728e10.vec");
const FN_7295B0: &str = include_str!("fn_vectors/007295b0.vec");
const FN_72AF60: &str = include_str!("fn_vectors/0072af60.vec");
const FN_729320: &str = include_str!("fn_vectors/00729320.vec");
const FN_72AF60_NKEYS: &str = include_str!("fn_vectors/0072af60_nkeys.vec");

/// 0x728E10 against the exe: the constructor writes every word of the object but `+4`, and the vtable word `0xBD2484`
/// (the port has no vtable).
#[test]
fn fn_00728e10_constructor() {
    let v = load(FN_728E10, "0x00728e10");
    all_returned(&v.cases);
    for c in &v.cases {
        let (input, exe) = (&c.inputs[0], &c.outputs[0]);
        assert_eq!(word(exe, 0), 0x00BD_2484, "case {}: vtable", c.index);
        assert_eq!(exe[4..8], input[4..8], "case {}: +4 untouched", c.index);
        let p = FxPlayer::new();
        assert_eq!(word(exe, 8) != 0, p.actor.is_some(), "case {}: actor", c.index);
        assert_eq!(word(exe, 12), NULL_NAME, "case {}: group name is the null name", c.index);
        assert_eq!(word(exe, 16), NULL_NAME, "case {}: anim name is the null name", c.index);
        assert!(p.group_name.is_empty() && p.anim_name.is_empty());
        assert_eq!(word(exe, 0x14) != 0, p.anim.is_some(), "case {}: anim", c.index);
        assert_eq!(dword(exe, 0x18), p.start.to_bits(), "case {}: +0x18", c.index);
        assert_eq!(dword(exe, 0x20), p.time20.to_bits(), "case {}: +0x20", c.index);
        assert_eq!(dword(exe, 0x28), p.time28.to_bits(), "case {}: +0x28", c.index);
        assert_eq!(word(exe, 0x30), p.anim_time.to_bits(), "case {}: +0x30", c.index);
        assert_eq!(word(exe, 0x34), p.lead_in.to_bits(), "case {}: +0x34", c.index);
        assert_eq!([exe[0x38] != 0, exe[0x39] != 0, exe[0x3a] != 0], [p.started, p.looping, p.flag3a], "case {}: flags", c.index);
        assert_eq!(word(exe, 0x3c) as i32, p.state, "case {}: state", c.index);
    }
}

/// 0x7295B0 (guard), the hop at 0x4F831E and 0x7295BB (tail) against the exe: with an actor everything is reset, without
/// one nothing is written.
#[test]
fn fn_007295b0_stop() {
    let v = load(FN_7295B0, "0x007295b0");
    all_returned(&v.cases);
    let (mut with, mut without) = (0, 0);
    for c in &v.cases {
        let input = &c.inputs[0];
        let actor = empty_actor();
        let mut p = player_from(input, (word(input, 8) != 0).then_some(&actor), None);
        p.anim = (word(input, 0x14) != 0).then_some(&ANIM_STUB);
        if p.actor.is_some() {
            with += 1;
        } else {
            without += 1;
        }
        p.stop();
        same_player(c.index, &c.outputs[0], input, &p);
    }
    assert!(with > 0 && without > 0, "rows with an actor {with}, without {without}");
}

/// The name the spec's table gives an address: `N_k` = `0x17CF200 + 0x10 * k` is "n<k>".
fn spec_name(addr: u32) -> String {
    format!("n{}", (addr - 0x017C_F200) / 0x10)
}

/// 0x729320 against the exe: the search order (the empty list, the array, then the default group), the first anim of the
/// name, the names kept, the state by the loop flag, the stop before, and an unfound group or anim. The list of groups
/// at `actor+0x68` is empty in every row: the port has no such list.
#[test]
fn fn_00729320_start() {
    let v = load(FN_729320, "0x00729320");
    all_returned(&v.cases);
    let (mut found, mut missing, mut none) = (0, 0, 0);
    let mut by_array_group = 0;
    for c in &v.cases {
        let (input, actor_buf, groups_buf) = (&c.inputs[0], &c.inputs[3], &c.inputs[5]);
        let (anim_arg, group_arg) = (word(&c.inputs[1], 0), word(&c.inputs[2], 0));
        // Group 0 is the default group (actor+0x48), then the array: its anims are the argument buffers a0, a1, a2.
        let anims_of = |buf: &[u8], count: u32| -> Vec<Anim> {
            (0..count as usize).map(|j| Anim { name: spec_name(word(buf, 4 + 0x58 * j)), ..anim_spanning(0.0, 1.0) }).collect()
        };
        let mut groups = Vec::new();
        if word(input, 8) != 0 {
            groups.push(mercs2_formats::facefx::AnimGroup { name: spec_name(word(actor_buf, 0x4c)), anims: anims_of(&c.inputs[6], word(actor_buf, 0x58)) });
            for i in 0..word(actor_buf, 0x64) as usize {
                groups.push(mercs2_formats::facefx::AnimGroup {
                    name: spec_name(word(groups_buf, 4 + 0x14 * i)),
                    anims: anims_of(&c.inputs[7 + i], word(groups_buf, 0x10 + 0x14 * i)),
                });
            }
        }
        let actor = Actor { groups, ..empty_actor() };
        let mut p = player_from(input, (word(input, 8) != 0).then_some(&actor), None);
        p.anim = (word(input, 0x14) != 0).then_some(&ANIM_STUB);
        let ok = p.start(&spec_name(anim_arg), &spec_name(group_arg));
        let exe = &c.outputs[1];
        assert_eq!(c.output_u32(0) & 0xff, u32::from(ok), "case {}: returned", c.index);
        if word(input, 8) == 0 {
            none += 1;
            assert_eq!(exe[..], input[..], "case {}: no actor, nothing written", c.index);
            continue;
        }
        if ok {
            found += 1;
            let (g, a) = actor
                .groups
                .iter()
                .enumerate()
                .find_map(|(g, grp)| grp.anims.iter().position(|x| std::ptr::eq(x, p.anim.expect("found"))).map(|a| (g, a)))
                .expect("the anim is one of the actor's");
            by_array_group += usize::from(g > 0);
            let base = if g == 0 { word(actor_buf, 0x50) } else { word(groups_buf, 0x14 * (g - 1) + 8) };
            assert_eq!(word(exe, 0x14), base + 0x58 * a as u32, "case {}: the anim the exe plays", c.index);
            assert_eq!([word(exe, 12), word(exe, 16)], [group_arg, anim_arg], "case {}: names kept", c.index);
            assert_eq!([p.group_name.clone(), p.anim_name.clone()], [spec_name(group_arg), spec_name(anim_arg)]);
        } else {
            missing += 1;
            assert_eq!([word(exe, 12), word(exe, 16), word(exe, 0x14)], [NULL_NAME, NULL_NAME, 0], "case {}: stopped", c.index);
        }
        same_player(c.index, exe, input, &p);
    }
    assert!(found > 0 && missing > 0 && none > 0 && by_array_group > 0, "{found} {missing} {none} {by_array_group}");
}

static ANIM_STUB: Anim = Anim {
    name: String::new(),
    curves: Vec::new(),
    f20: 0.0,
    f24: 0.0,
    bone_weights: Vec::new(),
    s38: String::new(),
    s44: String::new(),
    u50: None,
};

/// 0x72AF60 against the exe: the gate (`t > end` returns false, a NaN `t` evaluates), the value written to the curve's
/// node, Hermite and linear. A NaN `t` writes the node in the exe by 0x7341A0's unordered compares; the port logs
/// `[unported] 0x7341a0` and hands nothing on, so on those rows the node is not compared.
#[test]
fn fn_0072af60_evaluate() {
    use mercs2_anim::facefx::evaluate_anim;
    let v = load(FN_72AF60, "0x0072af60");
    all_returned(&v.cases);
    let (mut past, mut within, mut nan, mut hermite, mut linear) = (0, 0, 0, 0, 0);
    for c in &v.cases {
        let t = c.input_f32(1);
        let (curve, keys, node) = (&c.inputs[2], &c.inputs[3], &c.inputs[4]);
        let key = |i: usize| Key(std::array::from_fn(|j| f32::from_bits(word(keys, i * 20 + j * 4))));
        let end = f32::from_bits(word(&c.inputs[0], 28));
        assert_eq!(end, 3.0, "the spec's end is the last key's time");
        let anim = Anim {
            curves: vec![Curve { name: "c".into(), interpolation: word(curve, 28) as i32, keys: vec![key(0), key(1), key(2)] }],
            ..anim_spanning(0.5, 3.0)
        };
        let mut wrote = None;
        let got = evaluate_anim(&anim, t, |_, x| wrote = Some(x)).expect("hermite or linear");
        assert_eq!(c.output_u32(0) & 0xff, u32::from(got), "case {}: returned bool", c.index);
        let exe_node = &c.outputs[1];
        assert_eq!(exe_node[..0x10], node[..0x10], "case {}: node before +0x10", c.index);
        assert_eq!(exe_node[0x14..], node[0x14..], "case {}: node after +0x10", c.index);
        if t.is_nan() {
            nan += 1;
            assert_eq!(wrote, None, "case {}", c.index);
        } else {
            match wrote {
                Some(x) => assert_eq!(word(exe_node, 0x10), x.to_bits(), "case {}: node +0x10 (t = {t})", c.index),
                None => assert_eq!(exe_node[0x10..0x14], node[0x10..0x14], "case {}: node untouched", c.index),
            }
            if got {
                within += 1;
                if word(curve, 28) == 0 { hermite += 1 } else { linear += 1 }
            } else {
                past += 1;
            }
        }
    }
    assert!(past > 0 && within > 0 && nan > 0 && hermite > 0 && linear > 0, "{past} {within} {nan} {hermite} {linear}");
}

/// 0x72AF60 against the exe with the curve's key count 0..3 and every interpolation (`fn_vectors/0072af60_nkeys.vec`):
/// the node the exe writes is compared bit for bit on every row the port answers. The rows it does not answer are the
/// two `OPEN 0x7341A0` blocks below; on them the exe's own node value is asserted, so that the vectors file is what
/// carries the finding.
#[test]
fn fn_0072af60_evaluate_key_counts() {
    use mercs2_anim::facefx::evaluate_anim;
    let v = load(FN_72AF60_NKEYS, "0x0072af60");
    all_returned(&v.cases);
    let (mut compared, mut nan, mut other_interp) = (0, 0, 0);
    let mut counts = [0usize; 4];
    for c in &v.cases {
        let t = c.input_f32(1);
        let (curve, keys, node) = (&c.inputs[2], &c.inputs[3], &c.inputs[4]);
        let (nkeys, interp) = (word(curve, 20) as usize, word(curve, 28) as i32);
        let key = |i: usize| Key(std::array::from_fn(|j| f32::from_bits(word(keys, i * 20 + j * 4))));
        // The anim's end is the spec's 3.0: a second curve spans 0.5..3.0 (its own node is not written by the exe's one curve).
        let span = Curve { name: "span".into(), interpolation: 1, keys: vec![Key([0.5, 0.0, 0.0, 0.0]), Key([3.0, 0.0, 0.0, 0.0])] };
        let tested = Curve { name: "c".into(), interpolation: interp, keys: (0..nkeys).map(key).collect() };
        let anim = Anim { curves: vec![tested, span], ..anim_spanning(0.5, 3.0) };
        assert_eq!(anim.bounds().1, 3.0, "case {}: the anim's end is the spec's", c.index);
        let mut wrote = None;
        let outcome = evaluate_anim(&anim, t, |i, x| {
            if i == 0 {
                wrote = Some(x)
            }
        });
        let got = c.output_u32(0) & 0xff == 1;
        let exe_node = &c.outputs[1];
        assert_eq!(exe_node[..0x10], node[..0x10], "case {}: node before +0x10", c.index);
        assert_eq!(exe_node[0x14..], node[0x14..], "case {}: node after +0x10", c.index);
        let exe_value = f32::from_bits(word(exe_node, 0x10));
        if t > 3.0 {
            assert!(!got, "case {}: past the end", c.index);
            assert_eq!(exe_node[0x10..0x14], node[0x10..0x14], "case {}: node untouched past the end", c.index);
            assert_eq!(outcome, Ok(false), "case {}", c.index);
            continue;
        }
        assert!(got, "case {}: the exe evaluates", c.index);
        counts[nkeys] += 1;
        if t.is_nan() {
            // OPEN 0x7341A0 (a NaN time): the exe's compares are unordered, so its search ends on the last segment and the
            // arithmetic hands t's own NaN (quieted) on: nkeys >= 2 with interpolation 0 or 1 writes that NaN, one key its
            // value, no key 0, any other interpolation 0. The port's `curve_value` panics on a NaN, `evaluate_anim` logs
            // `[unported] 0x7341a0` and writes nothing.
            nan += 1;
            let want = match (nkeys, interp) {
                (0, _) => 0.0,
                (1, _) => key(0).value(),
                (_, 0 | 1) => f32::from_bits(t.to_bits() | 0x0040_0000),
                _ => 0.0,
            };
            assert_eq!(exe_value.to_bits(), want.to_bits(), "case {}: the exe's value at t = {t:?}", c.index);
            assert_eq!(wrote, None, "case {}: the port hands nothing on", c.index);
            continue;
        }
        match outcome {
            Ok(true) => {
                compared += 1;
                assert_eq!(word(exe_node, 0x10), wrote.expect("a curve with a node").to_bits(), "case {}: node +0x10 (t = {t})", c.index);
            }
            Ok(false) => panic!("case {}: the port says past the end at t = {t}", c.index),
            Err(_) => {
                // OPEN 0x7341A0 (interpolation other than 0 and 1 between two keys): the exe leaves 0 in XMM0 and writes
                // it; the port's `curve_value` answers Err.
                other_interp += 1;
                assert!(interp >= 2 && nkeys >= 2, "case {}: Err on interpolation {interp}, {nkeys} keys", c.index);
                assert_eq!(word(exe_node, 0x10), 0, "case {}: the exe writes 0", c.index);
            }
        }
    }
    assert!(compared > 0 && nan > 0 && other_interp > 0, "{compared} {nan} {other_interp}");
    assert!(counts.iter().all(|&n| n > 0), "rows by key count: {counts:?}");
}

fn empty_actor() -> Actor {
    Actor { name: String::new(), master_bones: vec![], nodes: vec![], groups: vec![], names: vec![], phoneme_map: None }
}

/// An anim whose start and end are the two key times of its one curve ([`Anim::bounds`]).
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

/// The port's player for a player buffer of the exe: a name is the empty (null) name when its word is 0 or the null
/// name's handle.
fn player_from<'a>(b: &[u8], actor: Option<&'a Actor>, anim: Option<&'a Anim>) -> FxPlayer<'a> {
    let name = |off| if word(b, off) == 0 || word(b, off) == NULL_NAME { String::new() } else { "name".to_string() };
    FxPlayer {
        actor,
        group_name: name(12),
        anim_name: name(16),
        anim,
        start: f64::from_bits(dword(b, 0x18)),
        time20: f64::from_bits(dword(b, 0x20)),
        time28: f64::from_bits(dword(b, 0x28)),
        anim_time: f32::from_bits(word(b, 0x30)),
        lead_in: f32::from_bits(word(b, 0x34)),
        started: b[0x38] != 0,
        looping: b[0x39] != 0,
        flag3a: b[0x3a] != 0,
        state: word(b, 0x3c) as i32,
    }
}

/// Compare a player with the exe's player buffer after the call, every word of it.
fn same_player(case: u32, exe: &[u8], input: &[u8], p: &FxPlayer) {
    let at = |what: &str| format!("case {case}: {what}");
    assert_eq!(exe[..8], input[..8], "{}", at("vtable and +4 unchanged"));
    assert_eq!(word(exe, 8) != 0, p.actor.is_some(), "{}", at("actor"));
    for (off, n, what) in [(12, &p.group_name, "group name"), (16, &p.anim_name, "anim name")] {
        let null = word(exe, off) == 0 || word(exe, off) == NULL_NAME;
        assert_eq!(null, n.is_empty(), "{}", at(what));
        if n.is_empty() && word(exe, off) != word(input, off) {
            assert_eq!(word(exe, off), NULL_NAME, "{}", at(what));
        }
    }
    assert_eq!(word(exe, 0x14) != 0, p.anim.is_some(), "{}", at("anim"));
    same_f64(&at("start +0x18"), dword(exe, 0x18), p.start.to_bits());
    same_f64(&at("+0x20"), dword(exe, 0x20), p.time20.to_bits());
    same_f64(&at("+0x28"), dword(exe, 0x28), p.time28.to_bits());
    same_f32(&at("anim time +0x30"), word(exe, 0x30), p.anim_time.to_bits());
    same_f32(&at("lead-in +0x34"), word(exe, 0x34), p.lead_in.to_bits());
    assert_eq!(exe[0x38] != 0, p.started, "{}", at("started"));
    assert_eq!(exe[0x39] != 0, p.looping, "{}", at("looping"));
    assert_eq!(exe[0x3a] != 0, p.flag3a, "{}", at("flag3a"));
    assert_eq!(word(exe, 0x3c) as i32, p.state, "{}", at("state"));
}

/// 0x728EC0 against the exe: every state of the machine and every branch the spec's comments name. The three graph
/// blocks of the exe are not in the port; the spec gives the actor no graph, so they do nothing in the exe either.
#[test]
fn fn_00728ec0_update_state_machine() {
    let v = load(FN_728EC0, "0x00728ec0");
    all_returned(&v.cases);
    let mut states = std::collections::BTreeSet::new();
    let mut reached = std::collections::BTreeSet::new();
    for c in &v.cases {
        let (input, anim_time, clock) = (&c.inputs[0], c.input_f32(1), c.input_f64(2));
        let actor = empty_actor();
        let anim = (word(input, 0x14) != 0).then(|| {
            let a = &c.inputs[4];
            anim_spanning(f32::from_bits(word(a, 0x18)), f32::from_bits(word(a, 0x1c)))
        });
        let mut p = player_from(input, (word(input, 8) != 0).then_some(&actor), anim.as_ref());
        states.insert(p.state);
        let (was, unset) = (p.state, p.start == mercs2_anim::facefx::UNSET_TIME);
        let got = p.update(anim_time, clock);
        assert_eq!(got, c.output_u32(0) as i32, "case {}: returned state", c.index);
        same_player(c.index, &c.outputs[1], input, &p);
        if was == player_state::PLAYING && p.actor.is_some() && anim.is_some() {
            reached.insert(("playing", got, p.state, unset && p.lead_in > 0.0, anim_time < 0.0, p.anim.is_none()));
        }
    }
    // The branches of the state-2 arm, each reached by some row: first frame with a lead-in, the first non-negative
    // time (returns 1), a looping end (state 3), Stop at the end (state 4 with no anim), explicit and clock modes.
    for (name, want) in [
        ("lead-in", reached.iter().any(|r| r.3)),
        ("first time returns 1", reached.iter().any(|r| r.1 == 1)),
        ("looping end", reached.iter().any(|r| r.2 == player_state::ENDING)),
        ("stop at the end", reached.iter().any(|r| r.2 == player_state::STOPPED && r.5)),
        ("clock mode", reached.iter().any(|r| r.4)),
        ("explicit mode", reached.iter().any(|r| !r.4)),
    ] {
        assert!(want, "no row reaches: {name}");
    }
    for s in [player_state::LOOP_START, player_state::AFTER_START, player_state::PLAYING, player_state::ENDING, player_state::STOPPED] {
        assert!(states.contains(&s), "no case enters in state {s}");
    }
}
