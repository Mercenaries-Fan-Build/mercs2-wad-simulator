//! Job `ap_face_component`: the face component (`vt 0xBCD970`) and the actor instance's node writes, checked against
//! the exe's own bytes. The pose (`0x686ce0`) is tested in `facefx.rs`.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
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

    /// The recorded calls of output `output`: per call the stub's index and its argument words; `layout[stub][k]`
    /// is the number of bytes recorded behind argument `k`, which are returned after the word.
    pub fn calls(c: &Case, output: usize, layout: &[&[usize]]) -> Vec<(usize, Vec<u32>)> {
        let b = &c.outputs[output];
        let count = word(b, 0) as usize;
        assert!(count <= 8, "case {}: {count} calls", c.index);
        let mut at = 4;
        let mut out = Vec::new();
        for _ in 0..count {
            let stub = word(b, at) as usize;
            at += 8;
            let mut words = Vec::new();
            for &bytes in layout[stub] {
                words.push(word(b, at));
                at += 4;
                for k in 0..bytes / 4 {
                    words.push(word(b, at + 4 * k));
                }
                at += bytes;
            }
            out.push((stub, words));
        }
        assert_eq!(at, b.len(), "case {}: calls output", c.index);
        out
    }
}

use mercs2_anim::facefx::{player_state, UNSET_TIME_F32};
use mercs2_anim::facefx_actor::{FxActorInstance, UserValue};
use mercs2_anim::facefx_component::{FaceActor, FaceComponent};
use mercs2_anim::facefx_graph::NodeWords;
use mercs2_anim::graph::BoneTable;
use mercs2_formats::facefx::{Actor, Anim, AnimGroup, Bone, MasterBone, Node, NodeKind};
use mercs2_formats::hash::pandemic_hash_m2;
use support::{calls, float, load, word};

const FN_7274C0: &str = include_str!("fn_vectors/007274c0_delta.vec");
const FN_7276F0: &str = include_str!("fn_vectors/007276f0.vec");
const FN_7278F0: &str = include_str!("fn_vectors/007278f0_nodes.vec");
const FN_686A60: &str = include_str!("fn_vectors/00686a60.vec");
const FN_686C60: &str = include_str!("fn_vectors/00686c60.vec");
const FN_687890: &str = include_str!("fn_vectors/00687890.vec");

fn node(name: String, kind: NodeKind) -> Node {
    Node { class: String::new(), name, min: 0.0, max: 1.0, input_operation: 0, links: vec![], properties: vec![], kind }
}

fn actor_of(nodes: Vec<Node>, master: Vec<String>, groups: Vec<AnimGroup>) -> Actor {
    let master_bones = master
        .into_iter()
        .map(|name| MasterBone { bone: Bone { name, position: [0.0; 3], rotation: [1.0, 0.0, 0.0, 0.0], scale: [1.0; 3] }, index: 0, weight: None })
        .collect();
    Actor { name: String::new(), master_bones, nodes, groups, names: vec![], phoneme_map: None }
}

fn node_words(b: &[u8]) -> NodeWords {
    NodeWords { value: float(b, 0x0C), track: float(b, 0x10), user: float(b, 0x1C), user_op: word(b, 0x20) as i32, previous: float(b, 0x50) }
}

/// The five words of a node against the port's, and every other byte of the node unchanged.
fn same_node(case: u32, i: usize, exe: &[u8], input: &[u8], w: &NodeWords) {
    let got = [w.value.to_bits(), w.track.to_bits(), w.user.to_bits(), w.user_op as u32, w.previous.to_bits()];
    let at = [0x0C, 0x10, 0x1C, 0x20, 0x50];
    assert_eq!(got, at.map(|o| word(exe, o)), "case {case}: node {i} words");
    for o in (0..exe.len()).step_by(4).filter(|o| !at.contains(o)) {
        assert_eq!(word(exe, o), word(input, o), "case {case}: node {i} +{o:#x}");
    }
}

#[test]
fn fn_007276f0_write_node_words() {
    let v = load(FN_7276F0, "0x007276f0");
    let (mut unrolled, mut tail) = (0, 0);
    for c in &v.cases {
        let (this, ents, regs) = (&c.inputs[0], &c.inputs[1], &c.inputs[2]);
        let (ne, nr) = (word(this, 0x58) as usize, word(this, 0x64) as usize);
        assert!(ne <= 9 && nr <= 9, "case {}: counts {ne} {nr}", c.index);
        let mut inst = FxActorInstance::new();
        // The spec's pointers: entry `i` names node `i % 4`, register `i` node `(i + 1) % 4`.
        inst.nodes = (0..ne).map(|i| (i % 4, float(ents, 8 * i + 4))).collect();
        inst.user_values = (0..nr)
            .map(|i| {
                let mut u = UserValue::new((i + 1) % 4);
                u.out = float(regs, 40 * i + 20);
                u.word24 = word(regs, 40 * i + 36);
                u
            })
            .collect();
        let actor = actor_of((0..4).map(|i| node(format!("n{i}"), NodeKind::Delta)).collect(), vec![], vec![]);
        let mut face = FaceActor::new(&actor).expect("a graph of unlinked nodes");
        face.graph.nodes = (0..4).map(|i| node_words(&c.inputs[3 + i])).collect();

        inst.write_node_words(&mut face.graph);
        assert_eq!(&c.outputs[0], this, "case {}: the instance is not written", c.index);
        for i in 0..4 {
            same_node(c.index, i, &c.outputs[1 + i], &c.inputs[3 + i], &face.graph.nodes[i]);
        }
        unrolled += usize::from(ne >= 4 && nr >= 4);
        tail += usize::from(ne % 4 != 0 && nr % 4 != 0);
    }
    assert!(unrolled > 0 && tail > 0);
}

/// 0x7274C0 on an actor whose delta group holds nodes: the entry list at `+0x50` (the rest of the function is in
/// `fnv_ap_facefx_tests.rs`).
#[test]
fn fn_007274c0_set_actor_delta_entries() {
    let v = load(FN_7274C0, "0x007274c0");
    let mut longest = 0;
    for c in &v.cases {
        // actor, inst, groups, nodes, n0..n3, vt, isent.
        let (groups, nodes) = (&c.inputs[2], &c.inputs[3]);
        let (inst, heap) = (&c.outputs[1], &c.outputs[2]);
        let count = word(groups, 12) as usize;
        assert!(count <= 4, "case {}: group count {count}", c.index);
        let actor = actor_of((0..count).map(|i| node(format!("n{i}"), NodeKind::Delta)).collect(), vec![], vec![]);
        let mut face = FaceActor::new(&actor).expect("a graph of unlinked nodes");
        let mut port = FxActorInstance::new();
        port.set_actor(0, &actor, &mut face.runtime);

        assert_eq!(port.nodes.len(), word(inst, 0x58) as usize, "case {}: entry count", c.index);
        if count > 0 {
            let at = (word(inst, 0x50) - 0x0C00_0000) as usize;
            for (i, &(node, value)) in port.nodes.iter().enumerate() {
                assert_eq!(word(heap, at + 8 * i), word(nodes, 4 * node), "case {}: entry {i} node", c.index);
                assert_eq!(value.to_bits(), word(heap, at + 8 * i + 4), "case {}: entry {i} word", c.index);
            }
        }
        longest = longest.max(port.nodes.len());
    }
    assert_eq!(longest, 4);
}

#[test]
fn fn_007278f0_update_stopped_active_nodes() {
    let v = load(FN_7278F0, "0x007278f0");
    let (mut with_group, mut without, mut unrolled) = (0, 0, 0);
    for c in &v.cases {
        // self, anim_time, clock, actor, groups, nodearr, g0, g1, n0..n5.
        let (anim_time, clock, actor_in, groups) = (c.input_f32(1), c.input_f64(2), &c.inputs[3], &c.inputs[4]);
        let count = word(actor_in, 0x34) as usize;
        let gindex = word(actor_in, 0x44) as i32;
        assert!(count == 0 || (3..=6).contains(&count), "case {}: node count {count}", c.index);
        let time_nodes: Vec<usize> = match gindex {
            -1 => vec![],
            g => {
                assert!((0..2).contains(&g), "case {}: group {g}", c.index);
                let n = word(groups, 16 * g as usize + 12) as usize;
                assert!(n <= 5, "case {}: group count {n}", c.index);
                // The spec's group lists.
                [[2, 0, 1, 2, 0], [1, 2, 0, 1, 2]][g as usize][..n].to_vec()
            }
        };
        let actor = actor_of((0..count).map(|i| node(format!("n{i}"), NodeKind::Combiner)).collect(), vec![], vec![]);
        let mut face = FaceActor::new(&actor).expect("a graph of unlinked nodes");
        face.graph.nodes = (0..count).map(|i| node_words(&c.inputs[8 + i])).collect();
        face.graph.time_nodes = time_nodes;
        let mut inst = FxActorInstance::new();
        inst.actor = Some(&actor);
        inst.active = true;

        let got = inst.update(&mut face.graph, &face.rig, anim_time, clock);
        assert_eq!(got as u32, c.output_u32(0), "case {}: returned state", c.index);
        for i in 0..6 {
            if i < count {
                same_node(c.index, i, &c.outputs[1 + i], &c.inputs[8 + i], &face.graph.nodes[i]);
            }
        }
        // A node past the count is written only through the time-node group (none, with no nodes).
        for i in count..6 {
            let (exe, input) = (&c.outputs[1 + i], &c.inputs[8 + i]);
            assert_eq!(exe, input, "case {}: node {i} past the count", c.index);
        }
        with_group += usize::from(gindex != -1 && !face.graph.time_nodes.is_empty());
        without += usize::from(gindex == -1);
        unrolled += usize::from(count >= 4);
    }
    assert!(with_group > 0 && without > 0 && unrolled > 0);
}

#[test]
fn fn_00686a60_new() {
    let v = load(FN_686A60, "0x00686a60");
    let (mut no_actor, mut mapped, mut missed) = (0, 0, 0);
    for c in &v.cases {
        // self, entity, row, asset, model, skel, keys, values, bones, head, jaw, cafe, empty, nope, map.
        let (this_in, row, asset, skel) = (&c.inputs[0], &c.inputs[2], &c.inputs[3], &c.inputs[5]);
        let (keys, values) = (&c.inputs[6], &c.inputs[7]);
        let (this, map) = (&c.outputs[1], &c.outputs[2]);
        assert!(c.output_u32(0) != 0, "case {}: returns the component", c.index);
        for o in [4, 8, 0x0C, 0x84, 0x88] {
            assert_eq!(word(this, o), 0, "case {}: +{o:#x}", c.index);
        }
        let has_actor = word(row, 8) != 0;
        let count = word(asset, 0x30) as usize;
        assert!(count <= 5, "case {}: bone count {count}", c.index);
        let names: Vec<String> = c.inputs[9..14]
            .iter()
            .take(count)
            .map(|n| {
                let len = word(n, 20) as usize;
                assert!(len <= 8, "case {}: name length {len}", c.index);
                String::from_utf8(n[24..24 + len].to_vec()).expect("a UTF-8 name")
            })
            .collect();
        let actor = actor_of(vec![node("n".into(), NodeKind::Delta)], names, vec![]);
        let table = |b: &[u8]| (0..8).map(|i| word(b, 4 * i)).collect::<Vec<u32>>();
        let bones = BoneTable::new(table(keys), table(values), word(skel, 0x24)).expect("8 slots");

        let port = if has_actor {
            let mut face = FaceActor::new(&actor).expect("a graph of unlinked nodes");
            let port = FaceComponent::new(&mut face, 3, &bones);
            assert_eq!(face.runtime.instances, [3], "case {}: the instance takes the actor", c.index);
            assert_eq!(port.instance.nodes, [(0, UNSET_TIME_F32)], "case {}: the delta node's entry", c.index);
            assert!(port.instance.actor.is_some());
            let got: Vec<u32> = port.bone_map.iter().map(|&m| m as u32).collect();
            let want: Vec<u32> = (0..count).map(|i| word(map, 4 * i)).collect();
            assert_eq!(got, want, "case {}: bone map", c.index);
            mapped += usize::from(port.bone_map.iter().any(|&m| m as u32 != bones.lookup(0)));
            missed += usize::from(want.contains(&word(skel, 0x24)));
            (port.time.to_bits(), port.model, port.instance.active)
        } else {
            no_actor += 1;
            assert_eq!(word(this, 0x80), 0, "case {}: no map", c.index);
            let port = FaceComponent::without_actor();
            assert!(port.bone_map.is_empty() && port.instance.actor.is_none());
            (port.time.to_bits(), port.model, port.instance.active)
        };
        assert_eq!(map[4 * if has_actor { count } else { 0 }..], c.inputs[14][4 * if has_actor { count } else { 0 }..], "case {}: map past the count", c.index);
        assert_eq!(port, (word(this, 0x84), word(this, 0x88), false), "case {}: time, model, active", c.index);
        if has_actor {
            assert_eq!(this[0x24], 0, "case {}: +0x24", c.index);
        } else {
            assert_eq!(this[0x24], this_in[0x24], "case {}: +0x24 is not written without an actor", c.index);
        }
    }
    assert!(no_actor > 0 && mapped > 0 && missed > 0);
}

#[test]
fn fn_00686c60_tick() {
    let v = load(FN_686C60, "0x00686c60");
    let (mut ran, mut skipped) = (0, 0);
    for c in &v.cases {
        let (this, dt) = (&c.inputs[0], c.input_f32(1));
        let (exe, recorded) = (&c.outputs[0], calls(c, 1, &[&[0, 0, 0, 0], &[0]]));
        let actor = actor_of(vec![], vec![], vec![]);
        let mut face = FaceActor::new(&actor).expect("an empty graph");
        let mut comp = FaceComponent::without_actor();
        comp.instance.active = this[0x24] != 0;
        comp.instance.player.state = word(this, 0x64) as i32;
        comp.time = float(this, 0x84);
        comp.model = word(this, 0x88);
        // A register with a target and no start takes the update's clock, so it shows whether and when the update ran.
        let mut probe = UserValue::new(0);
        probe.to = 1.0;
        probe.rate = 0.0;
        comp.instance.user_values = vec![probe];

        let update = recorded.iter().find(|(s, _)| *s == 0);
        let model = recorded.iter().find(|(s, _)| *s == 1).unwrap_or_else(|| panic!("case {}: no model call", c.index));
        comp.tick(&mut face, dt, 0x1234_5678);
        assert_eq!(model.1, [c.input_u32(2)], "case {}: 0x649f00 takes the entity", c.index);
        assert_eq!(comp.time.to_bits(), word(exe, 0x84), "case {}: time", c.index);
        assert_eq!(comp.model, word(exe, 0x88), "case {}: model", c.index);
        match update {
            Some((_, args)) => {
                ran += 1;
                let time = f32::from_bits(args[1]);
                let clock = f64::from_bits(u64::from(args[2]) | u64::from(args[3]) << 32);
                assert_eq!(comp.instance.user_values[0].start.to_bits(), (clock as f32).to_bits(), "case {}: clock", c.index);
                assert_eq!(time.to_bits(), comp.time.to_bits(), "case {}: anim time", c.index);
            }
            None => {
                skipped += 1;
                assert_eq!(comp.instance.user_values[0].start, UNSET_TIME_F32, "case {}: the update did not run", c.index);
            }
        }
    }
    assert!(ran > 0 && skipped > 0);
}

/// A set bound through `AddAnimGroup` (`0x726430`) is one the message handler finds, and unbinding it (`0x7265b0`)
/// stops the component playing it. No vectors: the three functions have their own.
#[test]
fn bound_set_plays_and_unbinding_stops_it() {
    let line = Anim {
        name: "line".into(),
        curves: vec![],
        f20: 0.0,
        f24: 0.0,
        bone_weights: vec![],
        s38: String::new(),
        s44: String::new(),
        u50: None,
    };
    let set = AnimGroup { name: "briefing".into(), anims: vec![line] };
    let actor = actor_of(vec![], vec!["jaw".into()], vec![]);
    let mut face = FaceActor::new(&actor).expect("an empty graph");
    let bones = BoneTable::of_skeleton(&[pandemic_hash_m2("jaw")]).expect("one bone");
    let mut comps = [FaceComponent::new(&mut face, 0, &bones)];
    let id = pandemic_hash_m2("line");

    comps[0].message(&face, id);
    assert_eq!(comps[0].instance.player.state, player_state::STOPPED, "not bound yet");
    assert!(face.runtime.add_anim_group(&set));
    comps[0].message(&face, id);
    assert_eq!((comps[0].instance.player.state, comps[0].instance.player.group_name.as_str()), (player_state::PLAYING, "briefing"));
    assert!(face.runtime.remove_anim_group(&mut comps, "briefing"));
    assert_eq!(comps[0].instance.player.state, player_state::STOPPED);
}

#[test]
fn fn_00687890_message() {
    let v = load(FN_687890, "0x00687890");
    let (mut stops, mut starts, mut unknown, mut no_actor) = (0, 0, 0, 0);
    for c in &v.cases {
        // self, msg, actor, arr, sent, l0, l1, dan, aan0, aan1, lan0, lan1, gd, ga0, ga1, gl0, gl1, d0, d1, a0..a3, e0, e1.
        let (this, msg, actor_in, arr) = (&c.inputs[0], &c.inputs[1], &c.inputs[2], &c.inputs[3]);
        let (exe, recorded) = (&c.outputs[0], calls(c, 1, &[&[0], &[0, 4, 4]]));
        let id = word(msg, 4);
        let has_actor = word(this, 0x20) != 0;

        // A handle is the address of a name buffer; the records that point to it give each buffer its address.
        let text = |i: usize| {
            let b = &c.inputs[i];
            let len = word(b, 20) as usize;
            assert!(len <= 8, "case {}: name length {len}", c.index);
            String::from_utf8(b[24..24 + len].to_vec()).expect("a UTF-8 name")
        };
        let anim = |i: usize| Anim {
            name: text(i),
            curves: vec![],
            f20: 0.0,
            f24: 0.0,
            bone_weights: vec![],
            s38: String::new(),
            s44: String::new(),
            u50: None,
        };
        let group = |name: usize, anims: &[usize]| AnimGroup { name: text(name), anims: anims.iter().map(|&i| anim(i)).collect() };
        let (arrays, listed) = if has_actor { (word(actor_in, 0x64) as usize, word(actor_in, 0x6C) as usize) } else { (0, 0) };
        assert!(arrays <= 2 && listed <= 2, "case {}: group counts", c.index);
        let mut groups = vec![group(12, &[17, 18])];
        groups.extend([group(13, &[19, 20]), group(14, &[21, 22])].into_iter().take(arrays));
        let added: Vec<AnimGroup> = [group(15, &[23]), group(16, &[24])].into_iter().take(listed).collect();
        let actor = actor_of(vec![], vec![], groups);

        let mut comp = FaceComponent::without_actor();
        comp.instance.actor = has_actor.then_some(&actor);
        comp.instance.player.actor = has_actor.then_some(&actor);
        let no_graph = actor_of(vec![], vec![], vec![]);
        let mut face = FaceActor::new(&no_graph).expect("an empty graph");
        face.runtime.added_groups = added.iter().collect();
        comp.time = float(this, 0x84);
        // Playing, so that a stop shows.
        comp.instance.player.state = player_state::PLAYING;
        comp.instance.player.anim_name = "was".into();

        comp.message(&face, id);
        assert_eq!(comp.time.to_bits(), word(exe, 0x84), "case {}: time", c.index);
        let player = &comp.instance.player;
        match recorded.as_slice() {
            [] => {
                unknown += usize::from(has_actor);
                no_actor += usize::from(!has_actor);
                assert_eq!((player.anim_name.as_str(), player.state), ("was", player_state::PLAYING), "case {}", c.index);
            }
            [(0, _)] => {
                stops += 1;
                let want = if has_actor { ("", player_state::STOPPED) } else { ("was", player_state::PLAYING) };
                assert_eq!((player.anim_name.as_str(), player.state), want, "case {}: stopped", c.index);
            }
            [(1, args)] => {
                starts += 1;
                let (dan, aan0, aan1) = (&c.inputs[7], &c.inputs[8], &c.inputs[9]);
                let anims = [
                    word(dan, 4),
                    word(dan, 92),
                    word(aan0, 4),
                    word(aan0, 92),
                    word(aan1, 4),
                    word(aan1, 92),
                    word(&c.inputs[10], 4),
                    word(&c.inputs[11], 4),
                ];
                let names = [
                    word(actor_in, 0x4C),
                    word(arr, 4),
                    word(arr, 24),
                    word(&c.inputs[5], 4),
                    word(&c.inputs[6], 4),
                ];
                // `args`: the player, then each pointer with the handle behind it.
                let a = anims.iter().position(|&h| h == args[2]).unwrap_or_else(|| panic!("case {}: anim handle", c.index));
                let g = names.iter().position(|&h| h == args[4]).unwrap_or_else(|| panic!("case {}: group handle", c.index));
                assert_eq!(player.anim_name, text(17 + a), "case {}: anim", c.index);
                assert_eq!(player.group_name, text(12 + g), "case {}: group", c.index);
                assert_eq!(player.state, player_state::PLAYING, "case {}", c.index);
            }
            other => panic!("case {}: calls {other:?}", c.index),
        }
    }
    let reached = (stops, starts, unknown, no_actor);
    assert!(stops > 0 && starts >= 6 && unknown > 0 && no_actor > 0, "{reached:?}");
}
