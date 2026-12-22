//! Job `ap_facefx_graph2`: the FaceFX face graph as the exe runs it, checked against the exe's own bytes. The three
//! node classes' `GetValue` (`0x729B80`, `0x731220`, `0x7348A0`) against [`FaceRig::node_value`], and the player's
//! update on an actor with a graph (`0x728EC0`) against [`FxPlayer::update_graph`].

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} ended {:?}", c.index, c.end);
        }
        v
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    pub fn float(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }

    fn is_snan(w: u32) -> bool {
        w & 0x7F80_0000 == 0x7F80_0000 && w & 0x003F_FFFF != 0 && w & 0x0040_0000 == 0
    }

    /// Whether any aligned word of the case's input buffers is a signalling NaN.
    pub fn has_snan(c: &Case) -> bool {
        c.inputs.iter().any(|b| b.as_chunks::<4>().0.iter().any(|w| is_snan(u32::from_le_bytes(*w))))
    }

    /// Compare an exe float word with the port's. Two differences of the test machine are let through, and no other:
    ///
    /// * an invalid operation gives `0xFFC00000` on x86 and `0x7FC00000` on the arm64 machine the tests run on, for
    ///   the same Rust (main, 2026-12-22);
    /// * on a row with a signalling NaN input the emulator keeps the signalling bit through an x87 load, which a
    ///   processor clears (main, 2026-12-21): the quiet bit of a NaN is set on both sides.
    pub fn same(what: &str, snan: bool, exe: u32, port: u32) {
        let quiet = |w: u32| if snan && f32::from_bits(w).is_nan() { w | 0x0040_0000 } else { w };
        let (exe, port) = (quiet(exe), quiet(port));
        if !(exe == 0xFFC0_0000 && port == 0x7FC0_0000) {
            assert_eq!(exe, port, "{what}: exe {exe:08x}, port {port:08x}");
        }
    }

    /// The ten bytes `st0` holds after `fld dword` of the f32 with bits `w`.
    pub fn ext80(w: u32) -> [u8; 10] {
        let (sign, exp, frac) = ((w >> 31) as u16, (w >> 23) & 0xFF, u64::from(w & 0x007F_FFFF));
        let (e, m) = match (exp, frac) {
            (0xFF, _) => (0x7FFF, (1u64 << 63) | (frac << 40)),
            (0, 0) => (0, 0),
            (0, _) => {
                // A denormal is normalised: frac * 2^-149.
                let shift = frac.leading_zeros();
                ((16383 + 63 - 149 - shift as i32) as u16, frac << shift)
            }
            _ => ((exp as i32 - 127 + 16383) as u16, (1u64 << 63) | (frac << 40)),
        };
        let mut out = [0; 10];
        out[..8].copy_from_slice(&m.to_le_bytes());
        out[8..].copy_from_slice(&(e | (sign << 15)).to_le_bytes());
        out
    }
}

use mercs2_anim::facefx::{player_state, FaceRig, FxPlayer};
use mercs2_anim::facefx_graph::{FaceGraphState, NodeWords};
use mercs2_formats::facefx::{Actor, Anim, Bone, Curve, Key, Link, MasterBone, Node, NodeKind};
use mercs2_formats::fn_vectors::Case;
use support::{ext80, float, has_snan, load, same, word};

const FN_729B80: &str = include_str!("fn_vectors/00729b80.vec");
const FN_731220: &str = include_str!("fn_vectors/00731220.vec");
const FN_7348A0: &str = include_str!("fn_vectors/007348a0.vec");
const FN_728EC0: &str = include_str!("fn_vectors/00728ec0_graph.vec");

/// The vtables of the three node classes whose `GetValue` differ.
const BASE_VTABLE: u32 = 0x00BD_24B4;
const DELTA_VTABLE: u32 = 0x00BD_2690;
const CURRENT_TIME_VTABLE: u32 = 0x00BD_2B9C;

fn actor_of(nodes: Vec<Node>, master_bones: Vec<MasterBone>) -> Actor {
    Actor { name: String::new(), master_bones, nodes, groups: vec![], names: vec![], phoneme_map: None }
}

fn node(k: usize, kind: NodeKind, min: f32, max: f32, input_operation: i32, links: Vec<Link>) -> Node {
    Node { class: String::new(), name: format!("n{k}"), min, max, input_operation, links, properties: vec![], kind }
}

/// The port's node for an exe node buffer (`vt`, `+0x14`, `+0x18`, `+0x24`) and its links.
fn node_of(k: usize, b: &[u8], links: Vec<Link>) -> Node {
    let kind = match word(b, 0) {
        BASE_VTABLE => NodeKind::Combiner,
        DELTA_VTABLE => NodeKind::Delta,
        CURRENT_TIME_VTABLE => NodeKind::CurrentTime,
        v => panic!("node {k}: vtable {v:#x}"),
    };
    node(k, kind, float(b, 0x14), float(b, 0x18), word(b, 0x24) as i32, links)
}

/// The first `count` links of an exe link buffer: the input node found by its address in `addrs` (nodes 1, 2, ...), the
/// parameters from the link's buffer.
fn links_of(lk: &[u8], count: u32, addrs: &[u8], params: &[&[u8]]) -> Vec<Link> {
    assert!(count <= 3 && count as usize <= params.len(), "link count {count}");
    (0..count as usize)
        .map(|i| {
            let at = 0x28 * i;
            let input = word(lk, at + 0x0C);
            let k = (0..addrs.len() / 4).find(|&j| word(addrs, 4 * j) == input).expect("an input node") + 1;
            let n = word(lk, at + 0x20);
            assert!(n <= 2, "parameter count {n}");
            Link { input: format!("n{k}"), function: "linear".into(), params: (0..n as usize).map(|p| float(params[i], 4 * p)).collect() }
        })
        .collect()
}

fn words_of(b: &[u8]) -> NodeWords {
    let previous = if b.len() >= 0x54 { float(b, 0x50) } else { NodeWords::new().previous };
    NodeWords { value: float(b, 0x0C), track: float(b, 0x10), user: float(b, 0x1C), user_op: word(b, 0x20) as i32, previous }
}

/// Every word of an exe node after the call: the five the port holds, and the others as they were.
fn same_node(at: &str, snan: bool, before: &[u8], after: &[u8], port: &NodeWords) {
    same(&format!("{at} +0x0C"), snan, word(after, 0x0C), port.value.to_bits());
    same(&format!("{at} +0x10"), snan, word(after, 0x10), port.track.to_bits());
    same(&format!("{at} +0x1C"), snan, word(after, 0x1C), port.user.to_bits());
    assert_eq!(word(after, 0x20), port.user_op as u32, "{at} +0x20");
    let mut held = vec![0x0C, 0x10, 0x1C];
    if before.len() >= 0x54 {
        same(&format!("{at} +0x50"), snan, word(after, 0x50), port.previous.to_bits());
        held.push(0x50);
    }
    for off in (0..before.len()).step_by(4) {
        if !held.contains(&off) {
            assert_eq!(word(after, off), word(before, off), "{at} +{off:#x} unchanged");
        }
    }
}

/// Run `node_value` on node 0 and compare `st0` and every node with the exe's. `nodes` are the input buffers and
/// their captures.
fn check_get_value(c: &Case, actor: &Actor, nodes: &[(&[u8], &[u8])]) -> f32 {
    let snan = has_snan(c);
    let rig = FaceRig::new(actor).unwrap_or_else(|e| panic!("case {}: {e}", c.index));
    let mut graph = FaceGraphState::new(actor);
    for (w, (before, _)) in graph.nodes.iter_mut().zip(nodes) {
        *w = words_of(before);
    }
    let got = rig.node_value(0, &mut graph).expect("node 0");
    let result = word(nodes[0].1, 0x0C);
    assert_eq!(c.outputs[0][..], ext80(result)[..], "case {}: st0 is the node's value", c.index);
    same(&format!("case {}: returned value", c.index), snan, result, got.to_bits());
    for (k, (before, after)) in nodes.iter().enumerate() {
        same_node(&format!("case {}: node {k}", c.index), snan, before, after, &graph.nodes[k]);
    }
    got
}

/// 0x729B80 against the exe: the cached value, the track and user values without links, the sum or product of the
/// links with their one rounding per link, the clamp, and inputs of all three classes evaluated on the way.
#[test]
fn fn_00729b80_node_value() {
    let v = load(FN_729B80, "0x00729b80");
    let (mut cached, mut linked, mut unlinked, mut products, mut delta_in, mut time_in, mut wide) = (0, 0, 0, 0, 0, 0, 0);
    for c in &v.cases {
        let [n0, lk, _, p0, p1, p2, n1, lk1, n2, n3, addrs] = &c.inputs[..] else { panic!("case {}: inputs", c.index) };
        let count = word(n0, 0x30);
        let params: [&[u8]; 3] = [p0, p1, p2];
        // Node 1's own link reads node 3 with the parameters of p2.
        let inner: Vec<Link> = (0..word(n1, 0x30).min(1))
            .map(|_| {
                assert_eq!(word(lk1, 0x0C), word(addrs, 8), "case {}: node 1 links node 3", c.index);
                let n = word(lk1, 0x20);
                assert!(n <= 2, "parameter count {n}");
                Link { input: "n3".into(), function: "linear".into(), params: (0..n as usize).map(|p| float(p2, 4 * p)).collect() }
            })
            .collect();
        let actor = actor_of(
            vec![node_of(0, n0, links_of(lk, count, addrs, &params)), node_of(1, n1, inner), node_of(2, n2, vec![]), node_of(3, n3, vec![])],
            vec![],
        );
        let after = &c.outputs;
        let got = check_get_value(c, &actor, &[(n0, &after[1]), (n1, &after[2]), (n2, &after[3]), (n3, &after[4])]);
        if float(n0, 0x0C) != -2147483648.0 {
            cached += 1;
        } else if count == 0 {
            unlinked += 1;
        } else {
            linked += 1;
            products += usize::from(word(n0, 0x24) == 1);
            delta_in += usize::from(word(n1, 0) == DELTA_VTABLE);
            time_in += usize::from(word(n2, 0) == CURRENT_TIME_VTABLE && count >= 2);
            // Rows where rounding every operation to f32 would give another sum.
            if word(n0, 0x24) == 0 && float(n0, 0x10) == -2147483648.0 && float(n0, 0x1C) == -2147483648.0 && got.is_finite() {
                let mut narrow = 0.0f32;
                for l in &actor.nodes[0].links {
                    let k: usize = l.input[1..].parse().expect("n<k>");
                    let x = float(&after[1 + k], 0x0C);
                    narrow += match l.params[..] {
                        [a, b] => x * a + b,
                        [a] => x * a,
                        _ => x,
                    };
                }
                let narrow = narrow.min(actor.nodes[0].max).max(actor.nodes[0].min);
                wide += usize::from(narrow.to_bits() != got.to_bits());
            }
        }
    }
    assert!(cached > 0 && linked > 0 && unlinked > 0 && products > 0 && delta_in > 0 && time_in > 0 && wide > 0,
        "{cached} {linked} {unlinked} {products} {delta_in} {time_in} {wide}");
}

/// 0x731220 against the exe: the change of the first link's value since the last evaluation, 0 the first time, with no
/// clamp.
#[test]
fn fn_00731220_delta_value() {
    let v = load(FN_731220, "0x00731220");
    let (mut first, mut later, mut unclamped, mut cached) = (0, 0, 0, 0);
    for c in &v.cases {
        let [n0, lk, _, p0, n1, n2, addrs] = &c.inputs[..] else { panic!("case {}: inputs", c.index) };
        let params: [&[u8]; 3] = [p0, p0, p0];
        let links = links_of(lk, word(n0, 0x30), addrs, &params);
        let actor = actor_of(vec![node_of(0, n0, links), node_of(1, n1, vec![]), node_of(2, n2, vec![])], vec![]);
        let after = &c.outputs;
        let got = check_get_value(c, &actor, &[(n0, &after[1]), (n1, &after[2]), (n2, &after[3])]);
        if float(n0, 0x0C) != -2147483648.0 {
            cached += 1;
        } else if float(n0, 0x50) == -2147483648.0 {
            first += 1;
        } else {
            later += 1;
            unclamped += usize::from(got > float(n0, 0x18) || got < float(n0, 0x14));
        }
    }
    assert!(first > 0 && later > 0 && unclamped > 0 && cached > 0, "{first} {later} {unclamped} {cached}");
}

/// 0x7348A0 against the exe: the track value joined by the user value, with no clamp.
#[test]
fn fn_007348a0_current_time_value() {
    let v = load(FN_7348A0, "0x007348a0");
    let mut operations = std::collections::BTreeSet::new();
    for c in &v.cases {
        let n0 = &c.inputs[0];
        let actor = actor_of(vec![node(0, NodeKind::CurrentTime, float(n0, 0x14), float(n0, 0x18), 0, vec![])], vec![]);
        check_get_value(c, &actor, &[(n0, &c.outputs[1])]);
        if float(n0, 0x0C) == -2147483648.0 && float(n0, 0x1C) != -2147483648.0 {
            operations.insert(word(n0, 0x20).min(3));
        }
    }
    assert_eq!(operations.into_iter().collect::<Vec<_>>(), [0, 1, 2, 3], "user operations");
}

/// The null name's handle the spec pokes at `[0x17CF0E0]`.
const NULL_NAME: u32 = 0x017C_F100;

/// 0x728EC0 against the exe on an actor with nodes, master bones, a current-time group and an anim with curves and bone
/// weights: the returned state, every word of the player, of every node and of every bone.
#[test]
fn fn_00728ec0_update_graph() {
    let v = load(FN_728EC0, "0x00728ec0");
    let (mut states, mut reached) = (std::collections::BTreeSet::new(), [0usize; 8]);
    for c in &v.cases {
        let snan = has_snan(c);
        let (player, anim_time, clock) = (&c.inputs[0], c.input_f32(1), c.input_f64(2));
        let (actor_b, groups, anim_b, curves, weights, bones, addrs) =
            (&c.inputs[3], &c.inputs[5], &c.inputs[8], &c.inputs[9], &c.inputs[12], &c.inputs[19], &c.inputs[25]);
        let node_in: Vec<&Vec<u8>> = (0..6).map(|k| &c.inputs[13 + k]).collect();
        let node_out: Vec<&Vec<u8>> = (0..6).map(|k| &c.outputs[2 + k]).collect();
        let (player_out, bones_out) = (&c.outputs[1], &c.outputs[8]);
        let has_actor = word(player, 8) != 0;
        let has_anim = word(player, 0x14) != 0;

        let node_at = |p: u32| (0..6).find(|&k| word(addrs, 4 * k) == p).expect("a node's address");
        let name_at = |p: u32| if p == 0 { String::new() } else { format!("w{}", (0..5).find(|&k| word(addrs, 24 + 4 * k) == p).expect("a name")) };

        let nnodes = if has_actor { word(actor_b, 0x34) as usize } else { 0 };
        let nbones = if has_actor { word(actor_b, 0x18) as usize } else { 0 };
        assert!(nnodes <= 6 && nbones <= 6, "case {}: counts", c.index);
        let actor = actor_of(
            (0..nnodes).map(|k| node(k, NodeKind::Combiner, 0.0, 1.0, 0, vec![])).collect(),
            (0..nbones)
                .map(|i| MasterBone {
                    bone: Bone { name: name_at(word(bones, 0x58 * i + 4)), position: [0.0; 3], rotation: [1.0, 0.0, 0.0, 0.0], scale: [1.0; 3] },
                    index: 0,
                    weight: Some(float(bones, 0x58 * i + 0x44)),
                })
                .collect(),
        );
        let anim = has_anim.then(|| {
            let ncurves = word(anim_b, 20) as usize;
            let nweights = word(anim_b, 48) as usize;
            assert!(ncurves <= 2 && nweights <= 5, "case {}: anim counts", c.index);
            let anim = Anim {
                name: String::new(),
                curves: (0..ncurves)
                    .map(|i| {
                        let keys = &c.inputs[10 + i];
                        Curve {
                            name: format!("n{}", node_at(word(curves, 36 * i + 32))),
                            interpolation: word(curves, 36 * i + 28) as i32,
                            keys: (0..2).map(|j| Key(std::array::from_fn(|w| float(keys, 20 * j + 4 * w)))).collect(),
                        }
                    })
                    .collect(),
                f20: 0.0,
                f24: 0.0,
                bone_weights: (0..nweights).map(|i| (name_at(word(weights, 8 * i)), float(weights, 8 * i + 4))).collect(),
                s38: String::new(),
                s44: String::new(),
                u50: None,
            };
            assert_eq!(anim.bounds(), (float(anim_b, 24), float(anim_b, 28)), "case {}: the anim's start and end", c.index);
            anim
        });
        let rig = FaceRig::new(&actor).expect("a graph of unlinked nodes");
        let mut graph = FaceGraphState::new(&actor);
        for (k, w) in graph.nodes.iter_mut().enumerate() {
            *w = words_of(node_in[k]);
        }
        for (i, b) in graph.bones.iter_mut().enumerate() {
            b.current = float(bones, 0x58 * i + 0x48);
        }
        let group = if has_actor { word(actor_b, 0x44) as i32 } else { -1 };
        graph.time_nodes = if group < 0 {
            vec![]
        } else {
            let g = group as usize;
            assert!(g < 2, "case {}: group index", c.index);
            let n = word(groups, 16 * g + 12) as usize;
            assert!(n <= 6, "case {}: group count", c.index);
            (0..n).map(|i| node_at(word(&c.inputs[6 + g], 4 * i))).collect()
        };

        let name = |off| if word(player, off) == 0 || word(player, off) == NULL_NAME { String::new() } else { "name".to_string() };
        let mut p = FxPlayer {
            actor: has_actor.then_some(&actor),
            group_name: name(12),
            anim_name: name(16),
            anim: anim.as_ref(),
            start: c_f64(player, 0x18),
            time20: c_f64(player, 0x20),
            time28: c_f64(player, 0x28),
            anim_time: float(player, 0x30),
            lead_in: float(player, 0x34),
            started: player[0x38] != 0,
            looping: player[0x39] != 0,
            flag3a: player[0x3a] != 0,
            state: word(player, 0x3c) as i32,
        };
        let was = p.state;
        states.insert(was);
        let got = p.update_graph(&mut graph, &rig, anim_time, clock);
        assert_eq!(got, c.output_u32(0) as i32, "case {}: returned state", c.index);

        let at = |what: &str| format!("case {}: {what}", c.index);
        assert_eq!(player_out[..8], player[..8], "{}", at("vtable and +4"));
        assert_eq!(word(player_out, 8) != 0, p.actor.is_some(), "{}", at("actor"));
        assert_eq!(word(player_out, 0x14) != 0, p.anim.is_some(), "{}", at("anim"));
        for (off, n) in [(12, &p.group_name), (16, &p.anim_name)] {
            assert_eq!(word(player_out, off) == 0 || word(player_out, off) == NULL_NAME, n.is_empty(), "{}", at("name"));
        }
        for (off, v) in [(0x18, p.start), (0x20, p.time20), (0x28, p.time28)] {
            let exe = u64::from(word(player_out, off)) | (u64::from(word(player_out, off + 4)) << 32);
            if !(exe == 0xFFF8_0000_0000_0000 && v.to_bits() == 0x7FF8_0000_0000_0000) {
                assert_eq!(exe, v.to_bits(), "{}", at("f64 time"));
            }
        }
        same(&at("anim time +0x30"), snan, word(player_out, 0x30), p.anim_time.to_bits());
        same(&at("lead-in +0x34"), snan, word(player_out, 0x34), p.lead_in.to_bits());
        assert_eq!(
            [player_out[0x38] != 0, player_out[0x39] != 0, player_out[0x3a] != 0],
            [p.started, p.looping, p.flag3a],
            "{}",
            at("flags")
        );
        assert_eq!(word(player_out, 0x3c) as i32, p.state, "{}", at("state"));

        for k in 0..6 {
            if k < nnodes {
                same_node(&at(&format!("node {k}")), snan, node_in[k], node_out[k], &graph.nodes[k]);
            } else {
                // Beyond the graph's count: the exe's node loop does not reach it.
                assert_eq!(node_out[k][0x0C..0x10], node_in[k][0x0C..0x10], "{}", at("a node beyond the count, +0x0C"));
                assert_eq!(node_out[k][0x1C..], node_in[k][0x1C..], "{}", at("a node beyond the count, +0x1C"));
            }
        }
        for i in 0..6 {
            let (b, a) = (&bones[0x58 * i..0x58 * (i + 1)], &bones_out[0x58 * i..0x58 * (i + 1)]);
            if i < nbones {
                same(&at("bone +0x44"), snan, word(a, 0x44), graph.bones[i].weight.to_bits());
                same(&at("bone +0x48"), snan, word(a, 0x48), graph.bones[i].current.to_bits());
            } else {
                assert_eq!(a[0x44..0x4C], b[0x44..0x4C], "{}", at("a bone beyond the count"));
            }
            // The exe gives a nameless bone it looks at the null name; the port's name is already empty.
            let (was_name, now_name) = (word(b, 4), word(a, 4));
            assert!(now_name == was_name || (was_name == 0 && now_name == NULL_NAME), "{}", at("bone name"));
            assert_eq!(a[..4], b[..4], "{}", at("bone +0"));
            assert_eq!(a[8..0x44], b[8..0x44], "{}", at("bone +8"));
            assert_eq!(a[0x4C..], b[0x4C..], "{}", at("bone +0x4C"));
        }

        if has_actor && has_anim {
            let curves_wrote = anim.as_ref().is_some_and(|a| !a.curves.is_empty()) && was == player_state::PLAYING;
            reached[0] += usize::from(nnodes >= 4);
            reached[1] += usize::from(nbones >= 4);
            reached[2] += usize::from(group >= 0 && !graph.time_nodes.is_empty());
            reached[3] += usize::from(group < 0);
            reached[4] += usize::from(was != player_state::PLAYING);
            reached[5] += usize::from(curves_wrote && graph.nodes.iter().any(|n| n.track != -2147483648.0));
            reached[6] += usize::from(curves_wrote && p.anim.is_none());
            reached[7] += usize::from(graph.bones.iter().any(|b| b.current != b.weight));
        }
    }
    assert!(reached.iter().all(|&n| n > 0), "branches reached: {reached:?}");
    assert_eq!(states.into_iter().collect::<Vec<_>>(), [0, 1, 2, 3, 4], "states entered");
}

fn c_f64(b: &[u8], off: usize) -> f64 {
    f64::from_bits(u64::from(word(b, off)) | (u64::from(word(b, off + 4)) << 32))
}

/// A new actor's state: every node unset, the weights the archive's or 1.0 (`0x72F105`), the current-time nodes listed
/// by class. Not a row of the exe: the vectors above set these words from the exe's buffers.
#[test]
fn a_new_graph_state_holds_the_constructors_words() {
    let bone = Bone { name: "b".into(), position: [0.0; 3], rotation: [1.0, 0.0, 0.0, 0.0], scale: [1.0; 3] };
    let actor = actor_of(
        vec![node(0, NodeKind::Combiner, 0.0, 1.0, 0, vec![]), node(1, NodeKind::CurrentTime, 0.0, 1.0, 0, vec![])],
        vec![
            MasterBone { bone: bone.clone(), index: 0, weight: None },
            MasterBone { bone, index: 1, weight: Some(0.25) },
        ],
    );
    let graph = FaceGraphState::new(&actor);
    assert_eq!(graph.nodes, vec![NodeWords::new(); 2]);
    assert_eq!(graph.time_nodes, vec![1]);
    assert_eq!(graph.bones.iter().map(|b| [b.weight, b.current]).collect::<Vec<_>>(), [[1.0, 1.0], [0.25, 1.0]]);
}
