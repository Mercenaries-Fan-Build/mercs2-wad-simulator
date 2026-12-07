//! Gate A16: `mercs2_anim::graph::Subtract` against the exe's own code (`0x7459F0`, slot 2 of the Subtract vtable `0xBD3520`) run in
//! the notes emulator (`gates/a16_subtract_emu.py`, notes folder `npc_actors`).
//!
//! Table `gate_data/a16/a16_subtract_constructed.tsv`, numbers only (floats as f32 bit patterns). Per case: a `count` row (bone
//! count in w0), the two inputs (`in0`, `in1`), the Evaluate's output from the exe (`out`) and the output with the inputs exchanged
//! (`swap_out`). Each row carries one bone's twelve words: translation x y z w, rotation x y z w, scale x y z w.

use mercs2_anim::graph::{BonePose, Subtract};
use std::collections::BTreeMap;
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
    in0: Vec<BonePose>,
    in1: Vec<BonePose>,
    out: Vec<BonePose>,
    swap_out: Vec<BonePose>,
}

fn load() -> BTreeMap<usize, (String, Case)> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/a16/a16_subtract_constructed.tsv");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut lines = text.lines().filter(|l| !l.starts_with('#') && !l.is_empty());
    let header: Vec<&str> = lines.next().expect("the table has a header").split('\t').collect();
    assert_eq!(header.len(), 15, "columns");
    let mut cases: Vec<(String, Case)> = Vec::new();
    for line in lines {
        let v: Vec<&str> = line.split('\t').collect();
        assert_eq!(v.len(), 15, "{line}");
        if cases.last().map(|c| c.0.as_str()) != Some(v[0]) {
            cases.push((v[0].to_string(), Case::default()));
        }
        let c = &mut cases.last_mut().unwrap().1;
        if v[1] == "count" {
            c.count = word(v[3]) as usize;
            continue;
        }
        let index: usize = v[2].parse().unwrap_or_else(|e| panic!("{}: bone {:?}: {e}", v[0], v[2]));
        let target = match v[1] {
            "in0" => &mut c.in0,
            "in1" => &mut c.in1,
            "out" => &mut c.out,
            "swap_out" => &mut c.swap_out,
            k => panic!("{}: kind {k}", v[0]),
        };
        assert_eq!(target.len(), index, "{}: {} bones out of order", v[0], v[1]);
        target.push(bone(&v[3..]));
    }
    cases.into_iter().enumerate().collect()
}

/// The exe's Evaluate on every constructed case equals the port bit for bit, with the inputs as the port holds them and with
/// them exchanged. Negative control: exchanging the inputs does not reproduce the exe's output, so the comparison can fail.
#[test]
fn the_subtract_evaluate_equals_the_exe() {
    let cases = load();
    assert_eq!(cases.len(), 15, "cases");
    let mut bones = 0;
    let mut negative_controls = 0;
    for (name, c) in cases.values() {
        assert_eq!(c.in0.len(), c.count, "{name}: in0 bones");
        assert_eq!(c.in1.len(), c.count, "{name}: in1 bones");
        assert_eq!(c.out.len(), c.count, "{name}: out bones");
        let got = Subtract.evaluate(&c.in0, &c.in1).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(got.len(), c.out.len(), "{name}: bones");
        for (j, (g, w)) in got.iter().zip(&c.out).enumerate() {
            assert_eq!(lanes(g), lanes(w), "{name}: bone {j}");
        }
        let got_swapped = Subtract.evaluate(&c.in1, &c.in0).unwrap_or_else(|e| panic!("{name}: swapped: {e}"));
        assert_eq!(got_swapped.len(), c.swap_out.len(), "{name}: swapped bones");
        for (j, (g, w)) in got_swapped.iter().zip(&c.swap_out).enumerate() {
            assert_eq!(lanes(g), lanes(w), "{name}: swapped bone {j}");
        }
        if c.count > 0 {
            negative_controls += 1;
            let differs = got_swapped.iter().zip(&c.out).any(|(g, w)| lanes(g) != lanes(w));
            assert!(differs, "{name}: the exchanged inputs reproduce the exe's output, so the gate cannot tell the operands apart");
        }
        bones += got.len();
    }
    assert_eq!(bones, 228, "bones compared");
    assert_eq!(negative_controls, 12, "cases with a negative control");
}

/// Two poses of different bone counts are an error, not a truncated result.
#[test]
fn mismatched_bone_counts_are_an_error() {
    let one = [BonePose { translation: [0.0; 4], rotation: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 4] }];
    assert!(Subtract.evaluate(&one, &[]).is_err());
    assert!(Subtract.evaluate(&[], &one).is_err());
    assert_eq!(Subtract.evaluate(&[], &[]).expect("empty poses").len(), 0);
}
