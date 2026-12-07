//! Gate A17: `mercs2_anim::soldier::HandFixup::evaluate` (the bare path of Hand Fixup's Evaluate `0x746110`, vtable `0xBD3580`,
//! slot 2) against the exe's own code run in the notes emulator (`gates/a17_hand_fixup_emu.py`, notes folder `npc_actors`).
//!
//! Table `gate_data/a17/a17_hand_fixup_bare.tsv`, numbers only (floats as f32 bit patterns). Per case: a `count` row (bone count in
//! w0), a `flag` row (the node's `[this+0xE0]` byte in w0), `parent` rows (the skeleton's parent index per bone in w0, `0xFFFFFFFF`
//! for a root), the two inputs (`in0`, `in1`), the Evaluate's output from the exe (`out`) and a `state` row (the counter before in
//! w0, after in w1, `v_190` in w2..w4, `q_1a0` in w5..w8). Each bone row carries twelve words: translation x y z w, rotation
//! x y z w, scale x y z w.

use mercs2_anim::graph::BonePose;
use mercs2_anim::soldier::HandFixup;
use std::path::Path;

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
    count: usize,
    flag: u8,
    parents: Vec<i16>,
    in0: Vec<BonePose>,
    in1: Vec<BonePose>,
    out: Vec<BonePose>,
    counter_before: u32,
    counter_after: u32,
    v190: [u32; 3],
    q1a0: [u32; 4],
}

fn load() -> Vec<(String, Case)> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/a17/a17_hand_fixup_bare.tsv");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut lines = text.lines().filter(|l| !l.starts_with('#') && !l.is_empty());
    let header: Vec<&str> = lines.next().expect("the table has a header").split('\t').collect();
    assert_eq!(header.len(), 15, "columns");
    let mut cases: Vec<(String, Case)> = Vec::new();
    for line in lines {
        let v: Vec<&str> = line.split('\t').collect();
        // a `state` row carries nine values (w0..w8), every other row twelve (w0..w11)
        assert_eq!(v.len(), if v[1] == "state" { 12 } else { 15 }, "{line}");
        if cases.last().map(|c| c.0.as_str()) != Some(v[0]) {
            cases.push((v[0].to_string(), Case::default()));
        }
        let c = &mut cases.last_mut().unwrap().1;
        match v[1] {
            "count" => c.count = word(v[3]) as usize,
            "flag" => c.flag = word(v[3]) as u8,
            "parent" => {
                let index: usize = v[2].parse().unwrap_or_else(|e| panic!("{}: parent {:?}: {e}", v[0], v[2]));
                assert_eq!(c.parents.len(), index, "{}: parents out of order", v[0]);
                c.parents.push(word(v[3]) as u16 as i16);
            }
            "state" => {
                c.counter_before = word(v[3]);
                c.counter_after = word(v[4]);
                c.v190 = [word(v[5]), word(v[6]), word(v[7])];
                c.q1a0 = [word(v[8]), word(v[9]), word(v[10]), word(v[11])];
            }
            kind => {
                let index: usize = v[2].parse().unwrap_or_else(|e| panic!("{}: bone {:?}: {e}", v[0], v[2]));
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
    cases
}

/// A node holding the state the exe's harness sets before the call: the Init'd counter (2) and the identity quaternion.
fn node(c: &Case) -> HandFixup {
    let mut h = HandFixup::constructed();
    h.b_e0 = c.flag;
    h.counter_19c = c.counter_before;
    h
}

/// Compares one Evaluate's result and the node's state with the exe's. `Err` names the first difference.
fn compare(h: &HandFixup, got: &[BonePose], c: &Case) -> Result<(), String> {
    if got.len() != c.out.len() {
        return Err(format!("{} bones, the exe's {}", got.len(), c.out.len()));
    }
    for (j, (g, w)) in got.iter().zip(&c.out).enumerate() {
        if lanes(g) != lanes(w) {
            return Err(format!("bone {j}: {:08X?} vs the exe's {:08X?}", lanes(g), lanes(w)));
        }
    }
    if h.counter_19c != c.counter_after {
        return Err(format!("counter {} vs the exe's {}", h.counter_19c, c.counter_after));
    }
    let v190: Vec<u32> = h.v_190.iter().map(|v| v.to_bits()).collect();
    if v190 != c.v190 {
        return Err(format!("v_190 {v190:08X?} vs the exe's {:08X?}", c.v190));
    }
    let q1a0: Vec<u32> = h.q_1a0.iter().map(|v| v.to_bits()).collect();
    if q1a0 != c.q1a0 {
        return Err(format!("q_1a0 {q1a0:08X?} vs the exe's {:08X?}", c.q1a0));
    }
    Ok(())
}

/// The bare path (flag bytes 0x00 and 0x80, which none of the block tests reads) equals the exe bit for bit: every bone, the
/// counter, `v_190` and `q_1a0`. Every case is compared, none skipped.
#[test]
fn the_bare_path_equals_the_exe() {
    let cases = load();
    assert_eq!(cases.len(), 16, "cases");
    let mut bones = 0;
    for (name, c) in &cases {
        assert!(c.flag == 0x00 || c.flag == 0x80, "{name}: flag 0x{:02X} is not a bare-path byte", c.flag);
        assert_eq!(c.in0.len(), c.count, "{name}: in0 bones");
        assert_eq!(c.parents.len(), c.count, "{name}: parents");
        let mut h = node(c);
        let got = h.evaluate(&c.parents, &c.in0, &c.in1).unwrap_or_else(|e| panic!("{name}: {e}"));
        compare(&h, &got, c).unwrap_or_else(|e| panic!("{name}: {e}"));
        bones += got.len();
    }
    // two flag bytes x two input kinds (unit, raw) x the bone counts 1, 3, 12, 60
    assert_eq!(bones, 2 * 2 * (1 + 3 + 12 + 60), "bones compared");
}

/// Negative controls, which must fail: the exe's output for the inputs exchanged (in1 in the port 0 slot) is not reproduced, and a
/// node whose counter was not advanced does not match the exe's state. The comparison can therefore tell the two apart.
#[test]
fn negative_controls_are_rejected() {
    let cases = load();
    for (name, c) in &cases {
        let mut h = node(c);
        let swapped = h.evaluate(&c.parents, &c.in1, &c.in0).unwrap_or_else(|e| panic!("{name}: swapped: {e}"));
        assert!(compare(&h, &swapped, c).is_err(), "{name}: the exchanged inputs reproduce the exe, so the gate cannot tell them apart");

        let mut h = node(c);
        let got = h.evaluate(&c.parents, &c.in0, &c.in1).unwrap_or_else(|e| panic!("{name}: {e}"));
        h.counter_19c = c.counter_before;
        assert!(compare(&h, &got, c).is_err(), "{name}: a node whose counter was not advanced matches the exe's state");
    }
}

/// Flag bytes with a block bit outside the IK main body (0x01, 0x02, 0x08, 0x10, 0x40) are hard errors naming the block, not a
/// bare-path result: those blocks are not ported. The byte 0x24 (the rifle class) takes the IK main body (flag 0x04) and then
/// its sub-block (flag 0x20), which is not ported: a hard error too. Byte 0x04 alone runs the IK main body (gate A19,
/// `tests/hand_fixup_ik_gates.rs`). The byte 0x20 has no block of its own and takes the bare path (INFERRED from the jump table).
#[test]
fn block_bytes_are_hard_errors() {
    let c = &load()[0].1;
    for byte in [0x01u8, 0x02, 0x08, 0x10, 0x24, 0x40, 0x44] {
        let mut h = node(c);
        h.b_e0 = byte;
        let err = h.evaluate(&c.parents, &c.in0, &c.in1).expect_err("a block byte is not ported");
        assert!(err.contains("is not ported"), "0x{byte:02X}: {err}");
    }
}
