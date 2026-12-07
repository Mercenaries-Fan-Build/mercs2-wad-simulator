//! Gate A19: `mercs2_anim::soldier::HandFixup::evaluate` on flag byte 0x04, the IK main body `0x747592..0x747CF5`, against the exe's
//! own code run in the notes emulator on the mid-mission capture's LIVE hand-fixup nodes (`gates/a19_hand_fixup_ik_emu.py`, notes
//! folder `npc_actors`; the capture's memory is read in place, the port buffers, the source nodes, the bones, the blocks and the
//! counter are the node's own).
//!
//! Tables (`gate_data/a19/`, numbers only): `a19_hand_fixup_ik04_fcw027F.tsv` (the exe with the flag byte set to 0x04),
//! `a19_hand_fixup_ik04s_fcw027F.tsv` (the same with the rotation write `0x747CAF..0x747CF5` skipped: a negative control),
//! `a19_hand_fixup_ik24_fcw027F.tsv` (the exe's real flag byte 0x24, reference rows for the sub-block), and the `007F` twins
//! (24-bit x87 precision). Each file: `case kind index w0..w11` for `parent` (w0 = the parent index, `0xFFFFFFFF` for a root),
//! `in0`, `in1`, `out` bone rows (twelve words: translation, rotation, scale), and `case node off before after` rows for the
//! node's 0x6D words. `a19_fill_report_fcw*.txt` records the stack fills and the uninitialised-stack-read probe per case.

use mercs2_anim::graph::BonePose;
use mercs2_anim::soldier::{sub_block_scaled, HandFixup, HandFixupBlock, HAND_FIXUP};
use std::collections::BTreeMap;
use std::path::Path;

const NODE_WORDS: usize = 0x1B4 / 4;

fn word(s: &str) -> u32 {
    u32::from_str_radix(s.strip_prefix("0x").unwrap_or(s), 16).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

fn bone(w: &[&str]) -> BonePose {
    let f = |i: usize| f32::from_bits(word(w[i]));
    BonePose {
        translation: [f(0), f(1), f(2), f(3)],
        rotation: [f(4), f(5), f(6), f(7)],
        scale: [f(8), f(9), f(10), f(11)],
    }
}

fn lanes(p: &BonePose) -> [u32; 12] {
    let mut out = [0u32; 12];
    for (i, v) in p.translation.iter().chain(&p.rotation).chain(&p.scale).enumerate() {
        out[i] = v.to_bits();
    }
    out
}

#[derive(Default)]
struct Case {
    parents: Vec<i16>,
    in0: Vec<BonePose>,
    in1: Vec<BonePose>,
    out: Vec<BonePose>,
    before: Vec<u32>,
    after: Vec<u32>,
}

fn load(file: &str) -> BTreeMap<String, Case> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/a19").join(file);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut cases: BTreeMap<String, Case> = BTreeMap::new();
    for line in text.lines().filter(|l| !l.starts_with('#') && !l.starts_with("case\t") && !l.is_empty()) {
        let v: Vec<&str> = line.split('\t').collect();
        let c = cases.entry(v[0].to_string()).or_default();
        match v[1] {
            "parent" => {
                let index: usize = v[2].parse().expect("parent index");
                assert_eq!(c.parents.len(), index, "{}: parents out of order", v[0]);
                c.parents.push(word(v[3]) as i32 as i16);
            }
            "node" => {
                let off = usize::from_str_radix(v[2], 16).expect("node offset");
                assert_eq!(c.before.len() * 4, off, "{}: node words out of order", v[0]);
                c.before.push(word(v[3]));
                c.after.push(word(v[4]));
            }
            kind => {
                let index: usize = v[2].parse().expect("bone index");
                let target = match kind {
                    "in0" => &mut c.in0,
                    "in1" => &mut c.in1,
                    "out" => &mut c.out,
                    k => panic!("{}: kind {k}", v[0]),
                };
                assert_eq!(target.len(), index, "{}: {kind} bones out of order", v[0]);
                target.push(bone(&v[3..]));
            }
        }
    }
    for (name, c) in &cases {
        assert_eq!(c.before.len(), NODE_WORDS, "{name}: node words");
        assert_eq!(c.parents.len(), c.in0.len(), "{name}: parents");
    }
    cases
}

/// The node the exe ran on, from its words before the call (`node` rows, `before`): the flag byte is `byte` (0x04 for the IK
/// rows, the real 0x24 for the reference rows).
fn node(words: &[u32], byte: u8) -> HandFixup {
    let u = |k: usize| words[k / 4];
    let f = |k: usize| f32::from_bits(words[k / 4]);
    let block = |base: usize| HandFixupBlock {
        bones: [(u(base) & 0xFFFF) as u16, (u(base) >> 16) as u16, (u(base + 4) & 0xFFFF) as u16],
        v10: [f(base + 0x10), f(base + 0x14), f(base + 0x18), f(base + 0x1C)],
        f20: f(base + 0x20),
        v24: [f(base + 0x24), f(base + 0x28), f(base + 0x2C)],
        v30: [f(base + 0x30), f(base + 0x34), f(base + 0x38), f(base + 0x3C)],
    };
    HandFixup {
        bones_38: [u(0x38), u(0x3C), u(0x40), u(0x44)],
        w48: [u(0x48), u(0x4C)],
        w50: [u(0x50), u(0x54)],
        twist: [f(0x58), f(0x5C)],
        blocks: [block(0x60), block(0xA0)],
        b_e0: byte,
        v_e4: [f(0xE4), f(0xE8), f(0xEC)],
        counter_f0: u(0xF0),
        q_f4: [f(0xF4), f(0xF8), f(0xFC), f(0x100)],
        v_190: [f(0x190), f(0x194), f(0x198)],
        counter_19c: u(0x19C),
        q_1a0: [f(0x1A0), f(0x1A4), f(0x1A8), f(0x1AC)],
        b_1b0: [(u(0x1B0) & 0xFF) as u8, ((u(0x1B0) >> 8) & 0xFF) as u8],
        in1: HAND_FIXUP.1[1],
    }
}

/// The node words the port writes, from the node after the call: the block-0 target (`+0x90..0x9C`), the counter (`+0x19C`),
/// `v_190` (`+0x190..0x198`) and `q_1a0` (`+0x1A0..0x1AC`). Every other word the exe leaves as it was (checked below).
fn port_node_words(h: &HandFixup) -> Vec<(usize, u32)> {
    let mut out = Vec::new();
    for (i, v) in h.blocks[0].v30.iter().enumerate() {
        out.push((0x90 + 4 * i, v.to_bits()));
    }
    out.push((0x19C, h.counter_19c));
    for (i, v) in h.v_190.iter().enumerate() {
        out.push((0x190 + 4 * i, v.to_bits()));
    }
    for (i, v) in h.q_1a0.iter().enumerate() {
        out.push((0x1A0 + 4 * i, v.to_bits()));
    }
    out
}

/// The first difference between the port's bones and the exe's `out` rows, or the node fields the exe changed and the port does not.
fn compare(name: &str, h: &HandFixup, got: &[BonePose], c: &Case) -> Result<(), String> {
    if got.len() != c.out.len() {
        return Err(format!("{name}: {} bones, the exe's {}", got.len(), c.out.len()));
    }
    for (j, (g, w)) in got.iter().zip(&c.out).enumerate() {
        if lanes(g) != lanes(w) {
            return Err(format!("{name}: bone {j}: {:08X?} vs the exe's {:08X?}", lanes(g), lanes(w)));
        }
    }
    for (off, v) in port_node_words(h) {
        if c.after[off / 4] != v {
            return Err(format!("{name}: node +0x{off:03X} 0x{v:08X} vs the exe's 0x{:08X}", c.after[off / 4]));
        }
    }
    // every node word the exe changed is one the port writes (0x0E0 is the harness's own flag-byte overlay, excluded)
    let written: Vec<usize> = port_node_words(h).iter().map(|&(o, _)| o).collect();
    for k in 0..NODE_WORDS {
        let off = 4 * k;
        if c.after[k] != c.before[k] && off != 0xE0 && !written.contains(&off) {
            return Err(format!("{name}: the exe changes node +0x{off:03X}, which the port does not write"));
        }
    }
    Ok(())
}

/// The IK main body on the live nodes, at the x87 precision the port models (53 bits, the FCW 0x027F the main thread runs):
/// every bone of the Evaluate's output bit-equal, every node word the exe writes equal, for every node the gate ran.
#[test]
fn ik_body_equals_the_exe_on_the_live_nodes_at_53_bits() {
    let cases = load("a19_hand_fixup_ik04_fcw027F.tsv");
    assert_eq!(cases.len(), 7, "live nodes gated (the others are listed in a19_fill_report_fcw027F.txt with the reason)");
    let mut bones = 0;
    for (name, c) in &cases {
        let mut h = node(&c.before, 0x04);
        let got = h.evaluate(&c.parents, &c.in0, &c.in1).unwrap_or_else(|e| panic!("{name}: {e}"));
        compare(name, &h, &got, c).unwrap_or_else(|e| panic!("{e}"));
        bones += got.len();
    }
    assert_eq!(bones, 7 * 60, "bones compared");
}

/// Negative control: the inputs exchanged (pose B in the port 0 slot) do not reproduce the exe on any node. Asserted, not
/// assumed: the exe's output depends on the input order.
#[test]
fn exchanged_poses_do_not_reproduce_the_exe() {
    for (name, c) in &load("a19_hand_fixup_ik04_fcw027F.tsv") {
        let mut h = node(&c.before, 0x04);
        let swapped = h.evaluate(&c.parents, &c.in1, &c.in0).unwrap_or_else(|e| panic!("{name}: swapped: {e}"));
        assert!(
            compare(name, &h, &swapped, c).is_err(),
            "{name}: the exchanged poses reproduce the exe, so the gate cannot tell them apart"
        );
    }
}

/// Negative control: with the rotation write skipped in the exe (`0x747CAF..0x747CF5`), the exe's bone output changes on every node,
/// and the port's (which writes the rotation) does not match it.
#[test]
fn skipping_the_rotation_write_is_rejected() {
    let full = load("a19_hand_fixup_ik04_fcw027F.tsv");
    let skipped = load("a19_hand_fixup_ik04s_fcw027F.tsv");
    for (name, c) in &full {
        let s = &skipped[&format!("{name}s")];
        let mut h = node(&c.before, 0x04);
        let got = h.evaluate(&c.parents, &c.in0, &c.in1).unwrap_or_else(|e| panic!("{name}: {e}"));
        let differs = got.iter().zip(&s.out).any(|(g, w)| lanes(g) != lanes(w));
        assert!(differs, "{name}: the port matches the exe with the rotation write skipped");
    }
}

/// The x87 precision is observable on this path: the 24-bit exe (FCW 0x007F) gives other bits on some nodes. So the port's
/// 53-bit gate is a claim about the main thread's FCW, not a precision-free result. Which thread runs the soldier Evaluate is not
/// established (see the notes entry of this run).
#[test]
fn the_24_bit_exe_differs_from_the_port_on_some_node() {
    let c24 = load("a19_hand_fixup_ik04_fcw007F.tsv");
    let mut differing = 0;
    for (name, c) in &c24 {
        let mut h = node(&c.before, 0x04);
        let got = h.evaluate(&c.parents, &c.in0, &c.in1).unwrap_or_else(|e| panic!("{name}: {e}"));
        if compare(name, &h, &got, c).is_err() {
            differing += 1;
        }
    }
    assert!(differing > 0, "the 24-bit rows match the port on every node: the precision would not be observable here");
}

/// The real flag byte 0x24 (the rifle class) on the live nodes: the IK main body and the 0x20 sub-block `0x747CFC..0x747E40`
/// (with `0x879560`) equal the exe bit for bit, every bone and every node word the path writes, at 53 bits.
#[test]
fn the_rifle_byte_equals_the_exe_on_the_live_nodes_at_53_bits() {
    let cases = load("a19_hand_fixup_ik24_fcw027F.tsv");
    assert_eq!(cases.len(), 7, "live nodes gated (the others are listed in a19_fill_report_fcw027F.txt with the reason)");
    let mut bones = 0;
    for (name, c) in &cases {
        let mut h = node(&c.before, 0x24);
        let got = h.evaluate(&c.parents, &c.in0, &c.in1).unwrap_or_else(|e| panic!("{name}: {e}"));
        compare(name, &h, &got, c).unwrap_or_else(|e| panic!("{e}"));
        bones += got.len();
    }
    assert_eq!(bones, 7 * 60, "bones compared");
}

/// Whether the exe's own 0x24 bone rows differ from its 0x04 bone rows (the sub-block changes at least one bone).
fn exe_rows_differ(rifle: &Case, flag04: &Case) -> bool {
    rifle.out.len() != flag04.out.len() || rifle.out.iter().zip(&flag04.out).any(|(a, b)| lanes(a) != lanes(b))
}

/// Skip control, judged by the exe's own tables: where the exe's 0x24 bone rows differ from its 0x04 bone rows, the port's
/// 0x04-only output (the sub-block skipped) is rejected against the 0x24 rows; where they are equal, it matches them. The
/// counts are the observed ones (five differ; `n21739EE0` and `n2174A7A0` are equal), so a table change is noticed.
#[test]
fn skipping_the_sub_block_is_judged_by_the_exes_own_rows() {
    let rifle = load("a19_hand_fixup_ik24_fcw027F.tsv");
    let flag04 = load("a19_hand_fixup_ik04_fcw027F.tsv");
    assert_eq!(rifle.len(), 7, "live nodes gated");
    let (mut differ, mut equal) = (Vec::new(), Vec::new());
    for (name, c) in &rifle {
        let key04 = name.replace("_ik24", "_ik04");
        let exe04 = flag04.get(&key04).unwrap_or_else(|| panic!("{name}: no row {key04} in a19_hand_fixup_ik04_fcw027F.tsv"));
        let mut h = node(&c.before, 0x04);
        let got = h.evaluate(&c.parents, &c.in0, &c.in1).unwrap_or_else(|e| panic!("{name}: {e}"));
        let verdict = compare(name, &h, &got, c);
        if exe_rows_differ(c, exe04) {
            assert!(verdict.is_err(), "{name}: the exe's 0x24 and 0x04 rows differ, but the 0x04-only output matches the 0x24 rows");
            differ.push(name.clone());
        } else {
            assert!(verdict.is_ok(), "{name}: the exe's 0x24 and 0x04 rows are equal, but the 0x04-only output differs: {verdict:?}");
            equal.push(name.clone());
        }
    }
    assert_eq!(differ.len(), 5, "nodes where the exe's 0x24 and 0x04 rows differ: {differ:?}");
    assert_eq!(equal.len(), 2, "nodes where the exe's 0x24 and 0x04 rows are equal: {equal:?}");
}

/// Tampered control: the sub-block's angle-to-scale step with the twist term dropped (`(0 + angle) * K`, [`sub_block_scaled`]),
/// run on the 0x24 rows, is rejected on every live node.
#[test]
fn a_tampered_sub_block_scale_is_rejected_on_every_node() {
    fn twist_dropped(_twist0: f32, angle: f32) -> f32 {
        sub_block_scaled(0.0, angle)
    }
    let cases = load("a19_hand_fixup_ik24_fcw027F.tsv");
    assert_eq!(cases.len(), 7, "live nodes gated");
    for (name, c) in &cases {
        let mut h = node(&c.before, 0x24);
        let got = h
            .evaluate_with_sub_block_scale(&c.parents, &c.in0, &c.in1, twist_dropped)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(compare(name, &h, &got, c).is_err(), "{name}: the sub-block with the twist term dropped reproduces the 0x24 rows");
    }
}
