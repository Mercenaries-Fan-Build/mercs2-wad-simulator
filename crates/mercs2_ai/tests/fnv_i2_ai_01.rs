//! The lane i2_ai_01's public items against the exe's own bytes: each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the same
//! inputs to the port's item, and compares what the exe captured bit for bit.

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

use mercs2_ai::actions::alarm_spot_after;
use mercs2_ai::road_graph::{RoadGraph, RoadNode};
use support::{load, returned, word};

/// `0x4FE450`: the node nearest each of two points. The exe's graph is 0x1CE9A bytes (118 KB a case in the vectors file), so the
/// file holds four hand-made cases (no nodes; six nodes with equal truncated distances and nodes nearer later; an infinite
/// x, a huge z and a NaN, whose sums the `fistp` turns into the integer indefinite; finite sums over 16 bits, whose low word
/// is what is compared). Input 0 is `from` (ecx), 1 `to` (edx), 2 the
/// graph (`+0x1CE98` the count, `+0x1389C + 0x20 i` a node's x, `+0x138A4 + 0x20 i` its z); output 0 is the word nearest
/// `to` (`out1`), output 1 the word nearest `from` (`out2`).
#[test]
fn fn_004fe450_nearest_nodes() {
    let v = load(include_str!("fn_vectors/004fe450.vec"), "0x004fe450");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (4, 0));
    for c in ok {
        let (from, to, graph) = (&c.inputs[0], &c.inputs[1], &c.inputs[2]);
        let fl = |b: &[u8], o: usize| f32::from_bits(word(b, o));
        let count = usize::from(u16::from_le_bytes([graph[0x1CE98], graph[0x1CE99]]));
        let nodes = (0..count)
            .map(|i| RoadNode { pos: [fl(graph, 0x1389C + 0x20 * i), 0.0, fl(graph, 0x138A4 + 0x20 * i)], ..RoadNode::default() })
            .collect();
        let g = RoadGraph { nodes, ..RoadGraph::default() };
        let (near_from, near_to) = g.nearest_nodes([fl(from, 0), 0.0, fl(from, 8)], [fl(to, 0), 0.0, fl(to, 8)]);
        let word16 = |o: &[u8]| u16::from_le_bytes([o[0], o[1]]);
        assert_eq!((near_to, near_from), (word16(&c.outputs[0]), word16(&c.outputs[1])), "case {}", c.index);
    }
}

/// `0x54E760`: the comparator of `humanTriggerAlarm`'s four spots. Every branch is reached: `a > b` (falls through to
/// `eax = 1`), `a <= b` and the unordered rows (NaN on either side, `comiss` sets CF, `jbe` is taken).
#[test]
fn fn_0054e760_alarm_spot_order() {
    let v = load(include_str!("fn_vectors/0054e760.vec"), "0x0054e760");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (237, 0));
    let (mut after, mut not_after) = (0, 0);
    for c in ok {
        let a = f32::from_bits(word(&c.inputs[0], 0xC));
        let b = f32::from_bits(word(&c.inputs[1], 0xC));
        let got = alarm_spot_after(a, b);
        assert_eq!(u32::from(got), c.output_u32(0), "case {}: a {:#x} b {:#x}", c.index, a.to_bits(), b.to_bits());
        if got {
            after += 1;
        } else {
            not_after += 1;
        }
    }
    assert!(after > 10 && not_after > 10, "after {after} not_after {not_after}");
}
