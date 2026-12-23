//! Job `ap_node_base`: the header every animation graph node starts with (who holds it, the slots it feeds, its pass marks)
//! and the composite nodes built on it, checked against the exe's own bytes. Each `fn_vectors/<va>.yaml` is run by
//! `mercs2_probe fn-vectors` on `mercs2_unpacked.exe`; the `.vec` file it wrote is read here, the port's own item is called
//! with the same inputs, and the words the exe wrote and the calls it made are compared with the port's.

mod support {
    use mercs2_anim::graph::{NodeHeader, NODE_OUTPUTS};
    use mercs2_formats::fn_vectors::{Case, End, RecordedCall, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file, check it is for `function` and the image above, that it has `rows` cases and that all returned.
    pub fn load(text: &str, function: &str, rows: usize) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert_eq!(v.cases.len(), rows, "the spec's cases");
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} ended {:?}", c.index, c.end);
        }
        v
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    pub fn half(b: &[u8], off: usize) -> u16 {
        u16::from_le_bytes([b[off], b[off + 1]])
    }

    /// The port's header of the node bytes at the start of `b`: `+0x08`, `+0x0C..+0x1B`, `+0x1C`.
    pub fn header(b: &[u8]) -> NodeHeader {
        NodeHeader {
            word_08: half(b, 0x08),
            outputs: std::array::from_fn::<u32, NODE_OUTPUTS, _>(|i| word(b, 0x0C + 4 * i)),
            byte_1c: b[0x1C],
            order: 0,
            owner: 0,
        }
    }

    /// The port's header equals the exe's node bytes after the call: the count word, the whole list and the byte `+0x1C`.
    pub fn same_header(what: &str, case: u32, node: &NodeHeader, exe: &[u8]) {
        let e = header(exe);
        assert_eq!(node.word_08, e.word_08, "case {case} {what}: word +0x08");
        assert_eq!(node.outputs, e.outputs, "case {case} {what}: the output list");
        assert_eq!(node.byte_1c, e.byte_1c, "case {case} {what}: byte +0x1C");
    }

    /// Bytes of `before` outside `written` are unchanged in `after`.
    pub fn only_written(case: u32, before: &[u8], after: &[u8], written: &[std::ops::Range<usize>]) {
        for (i, (a, b)) in before.iter().zip(after).enumerate() {
            if !written.iter().any(|r| r.contains(&i)) {
                assert_eq!(a, b, "case {case}: byte 0x{i:X} is not one the port's fields cover");
            }
        }
    }

    pub fn calls(v: &Vectors, c: &Case, output: usize) -> Vec<RecordedCall> {
        v.calls(c.index as usize, output).expect("the calls capture decodes")
    }

    /// The argument words of a call.
    pub fn words(c: &RecordedCall) -> Vec<u32> {
        c.args.iter().map(|a| a.word).collect()
    }
}

use mercs2_anim::graph::{
    AimTreeActor, AimTreeNode, AnimAsset, BonePose, ClipEvent, ClipEventQueue, EmoteNode, EmoteRow, NodeHeader, OrderList, Replaced, Sampler, SamplerClip, SamplerReference,
    NODE_EVALUATED,
};
use mercs2_formats::fn_vectors::RecordedCall;
use support::{calls, half, header, load, only_written, same_header, word, words};

const FN_736950: &str = include_str!("fn_vectors/00736950.vec");
const FN_7369E0: &str = include_str!("fn_vectors/007369e0.vec");
const FN_7369E0_SELF: &str = include_str!("fn_vectors/007369e0_self.vec");
const FN_736A80: &str = include_str!("fn_vectors/00736a80.vec");
const FN_736B30: &str = include_str!("fn_vectors/00736b30.vec");
const FN_736900: &str = include_str!("fn_vectors/00736900.vec");
const FN_745990: &str = include_str!("fn_vectors/00745990.vec");
const FN_736E10: &str = include_str!("fn_vectors/00736e10.vec");
const FN_736D00: &str = include_str!("fn_vectors/00736d00.vec");
const FN_745780: &str = include_str!("fn_vectors/00745780.vec");
const FN_745790: &str = include_str!("fn_vectors/00745790.vec");
const FN_745570: &str = include_str!("fn_vectors/00745570.vec");

/// The fixed addresses the specs put their inner nodes at.
const ONE_AT: u32 = 0x019F_0200;
const TWO_AT: u32 = 0x019F_0300;

/// `0x736950` unlink: the list, the count, the reference count, and whether the delete slot is called.
#[test]
fn fn_00736950_unlink() {
    let v = load(FN_736950, "0x00736950", 90);
    let (mut found, mut missed, mut deleted) = (0, 0, 0);
    for c in &v.cases {
        // Inputs: node, slot, vt. Outputs: node, calls.
        let mut node = header(&c.inputs[0]);
        let gone = node.unlink(word(&c.inputs[1], 0));
        same_header("node", c.index, &node, &c.outputs[0]);
        only_written(c.index, &c.inputs[0], &c.outputs[0], std::slice::from_ref(&(8..0x1D)));
        let cs = calls(&v, c, 1);
        assert_eq!(cs.len(), usize::from(gone), "case {}: the delete slot's calls", c.index);
        if gone {
            assert_eq!(cs[0].args[1].word, 1, "case {}: slot 1 with 1", c.index);
            deleted += 1;
        }
        if c.outputs[0] == c.inputs[0] {
            missed += 1;
        } else {
            found += 1;
        }
    }
    assert!(found > 0 && missed > 0 && deleted > 0, "{found} {missed} {deleted}");
}

/// `0x7369E0` connect with no replaced node and with another one (the old node's address in `[slot+4]`).
#[test]
fn fn_007369e0_connect() {
    let v = load(FN_7369E0, "0x007369e0", 85);
    let (mut fresh, mut replaced, mut deleted) = (0, 0, 0);
    for c in &v.cases {
        // Inputs: node, slot, old, vt. Outputs: node, slot, old, calls.
        let slot = word(&c.inputs[2], 0x0C);
        let had = word(&c.inputs[1], 4);
        let mut node = header(&c.inputs[0]);
        let mut old = header(&c.inputs[2]);
        let gone = if had == 0 {
            fresh += 1;
            node.connect(slot, Replaced::Nothing)
        } else {
            replaced += 1;
            node.connect(slot, Replaced::Other(&mut old))
        }
        .expect("a list with room");
        same_header("source", c.index, &node, &c.outputs[0]);
        same_header("old node", c.index, &old, &c.outputs[2]);
        assert_eq!(word(&c.outputs[1], 0), word(&c.inputs[1], 0), "case {}: the slot's first word stays", c.index);
        assert_ne!(word(&c.outputs[1], 4), 0, "case {}: the slot holds a source", c.index);
        let cs = calls(&v, c, 3);
        assert_eq!(cs.len(), usize::from(gone), "case {}: the delete slot's calls", c.index);
        if gone > 0 {
            assert_eq!(words(&cs[0]), [had, 1], "case {}: the old node is deleted", c.index);
            deleted += 1;
        }
    }
    assert!(fresh > 0 && replaced > 0 && deleted > 0, "{fresh} {replaced} {deleted}");
}

/// `0x7369E0` when the slot already holds the source: the call's own reference keeps it alive over the unlink.
#[test]
fn fn_007369e0_self_connect_again() {
    let v = load(FN_7369E0_SELF, "0x007369e0", 45);
    for c in &v.cases {
        // Inputs: node, slot, vt. Outputs: node, slot, calls.
        let slot = word(&c.inputs[0], 0x0C);
        let mut node = header(&c.inputs[0]);
        let gone = node.connect(slot, Replaced::Itself).expect("the slot's own entry makes room");
        same_header("node", c.index, &node, &c.outputs[0]);
        assert_eq!(calls(&v, c, 2).len(), usize::from(gone), "case {}: the delete slot's calls", c.index);
    }
}

const FN_736E60: &str = include_str!("fn_vectors/00736e60.vec");
const FN_735DB0: &str = include_str!("fn_vectors/00735db0.vec");

/// `0x736E60`: a composite's evaluated mark clears after that of the node inside it; without one nothing changes.
#[test]
fn fn_00736e60_reset_evaluated_through() {
    let v = load(FN_736E60, "0x00736e60", 25);
    let (mut with, mut without) = (0, 0);
    for c in &v.cases {
        // Inputs: node, child, vt. Outputs: node, calls.
        let mut node = header_short(&c.inputs[0]);
        let has_child = word(&c.inputs[0], 0x28) != 0;
        let mut reset = 0;
        node.reset_evaluated_through(has_child.then_some(|| reset += 1));
        assert_eq!(node.byte_1c, c.outputs[0][0x1C], "case {}: byte +0x1C", c.index);
        assert_eq!(calls(&v, c, 1).len(), reset, "case {}: the node inside is reset", c.index);
        only_written(c.index, &c.inputs[0], &c.outputs[0], std::slice::from_ref(&(0x1C..0x1D)));
        if has_child {
            with += 1;
        } else {
            without += 1;
        }
    }
    assert!(with > 0 && without > 0);
}

/// `0x735DB0`: the pass marks clear.
#[test]
fn fn_00735db0_clear_pass_marks() {
    let v = load(FN_735DB0, "0x00735db0", 26);
    for c in &v.cases {
        let mut node = header_short(&c.inputs[0]);
        node.clear_pass_marks();
        assert_eq!(node.byte_1c, c.outputs[0][0x1C], "case {}: byte +0x1C", c.index);
        only_written(c.index, &c.inputs[0], &c.outputs[0], std::slice::from_ref(&(0x1C..0x1D)));
    }
}

/// Both composites over two passes: the node inside is evaluated once per pass, and again after the graph's reset walk.
#[test]
fn composites_sample_again_after_the_reset_walk() {
    let reference = [BonePose { translation: [0.0; 4], rotation: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 4] }];
    let context = SamplerReference { bone_hashes: &[7], pose: &reference };
    let samples = std::cell::Cell::new(0);
    let sample = |_: u32, _: f32| {
        samples.set(samples.get() + 1);
        Ok(Vec::new())
    };
    let mut emote = emote(5, 1, clip_sampler(2.0));
    let mut tree = aim_tree(0);
    let mut taken = Vec::new();
    for reset in [false, false, true] {
        if reset {
            emote.reset_evaluated();
            tree.reset_evaluated();
        }
        samples.set(0);
        emote.evaluate(Some(&context), sample).expect("evaluates");
        let by_emote = samples.replace(0);
        tree.evaluate(&context, sample).expect("evaluates");
        taken.push((by_emote, samples.get()));
    }
    assert_eq!(taken, [(1, 3), (0, 0), (1, 3)]);
}

/// `0x736A80` advance: the inputs first, each once per pass, then the node, then the mark.
#[test]
fn fn_00736a80_advance() {
    let v = load(FN_736A80, "0x00736a80", 69);
    let (mut walked, mut done) = (0, 0);
    for c in &v.cases {
        // Inputs: node, dt, vt, links, one, two. Outputs: node, one, two, calls.
        let dt = c.input_f32(1);
        let mut root = header_short(&c.inputs[0]);
        let mut one = header_short(&c.inputs[4]);
        let mut two = header_short(&c.inputs[5]);
        let log = std::cell::RefCell::new(Vec::new());
        root.advance(
            dt,
            |dt| {
                one.advance(dt, |_| {}, |d| log.borrow_mut().push((ONE_AT, d.to_bits())));
                two.advance(dt, |_| {}, |d| log.borrow_mut().push((TWO_AT, d.to_bits())));
            },
            |d| log.borrow_mut().push((0, d.to_bits())),
        );
        let exe: Vec<(u32, u32)> = calls(&v, c, 3)
            .iter()
            .filter(|k| k.stub == "advance")
            .map(|k| {
                let this = k.args[0].word;
                (if this == ONE_AT || this == TWO_AT { this } else { 0 }, k.args[1].word)
            })
            .collect();
        assert_eq!(*log.borrow(), exe, "case {}: who advances, in order, with dt", c.index);
        assert_eq!(root.byte_1c, c.outputs[0][0x1C], "case {}: the node's byte", c.index);
        assert_eq!(one.byte_1c, c.outputs[1][0x1C], "case {}: the first source's byte", c.index);
        assert_eq!(two.byte_1c, c.outputs[2][0x1C], "case {}: the second source's byte", c.index);
        if exe.is_empty() {
            done += 1;
        } else {
            walked += 1;
        }
    }
    assert!(walked > 0 && done > 0);
}

/// A header of a buffer that holds only the fields up to `+0x1C`.
fn header_short(b: &[u8]) -> NodeHeader {
    NodeHeader { byte_1c: b[0x1C], ..NodeHeader::default() }
}

/// `0x736B30`: the advanced mark clears on the node and on its source.
#[test]
fn fn_00736b30_reset_advanced() {
    let v = load(FN_736B30, "0x00736b30", 34);
    for c in &v.cases {
        // Inputs: node, vt, links, one. Outputs: node, one, calls.
        let mut root = header_short(&c.inputs[0]);
        let mut one = header_short(&c.inputs[3]);
        one.reset_advanced();
        root.reset_advanced();
        assert_eq!(root.byte_1c, c.outputs[0][0x1C], "case {}: the node's byte", c.index);
        assert_eq!(one.byte_1c, c.outputs[1][0x1C], "case {}: the source's byte", c.index);
        only_written(c.index, &c.inputs[0], &c.outputs[0], std::slice::from_ref(&(0x1C..0x1D)));
        only_written(c.index, &c.inputs[3], &c.outputs[1], std::slice::from_ref(&(0x1C..0x1D)));
    }
}

/// `0x736900`: the evaluated mark clears, after the walk of the one input that has a source.
#[test]
fn fn_00736900_reset_evaluated() {
    let v = load(FN_736900, "0x00736900", 23);
    for c in &v.cases {
        // Inputs: node, vt, links, one. Outputs: node, calls.
        let mut root = header_short(&c.inputs[0]);
        root.reset_evaluated();
        assert_eq!(root.byte_1c, c.outputs[0][0x1C], "case {}: the node's byte", c.index);
        let reset: Vec<u32> = calls(&v, c, 1).iter().filter(|k| k.stub == "reset").map(|k| k.args[0].word).collect();
        assert_eq!(reset, [ONE_AT], "case {}: only the input with a source is walked", c.index);
    }
}

/// `0x745990`: the marks, the byte and the two lists.
#[test]
fn fn_00745990_register() {
    let v = load(FN_745990, "0x00745990", 96);
    let (mut both, mut one, mut none) = (0, 0, 0);
    for c in &v.cases {
        // Inputs: node, unread, flag, first, always. Outputs: node, first, always.
        let n = |b: &[u8]| {
            let n = word(b, 0x80) as usize;
            assert!(n <= 32, "case {}: a list of {n}", c.index);
            (0..n).map(|i| word(b, 4 * i)).collect::<Vec<u32>>()
        };
        let mut node = NodeHeader { byte_1c: c.inputs[0][0x1C], order: word(&c.inputs[0], 0x20), ..NodeHeader::default() };
        let mut first = OrderList::from_nodes(n(&c.inputs[3])).expect("in capacity");
        let mut always = OrderList::from_nodes(n(&c.inputs[4])).expect("in capacity");
        let (exe_first, exe_always) = (n(&c.outputs[1]), n(&c.outputs[2]));
        // The node's address is the word the exe appended.
        let me = if exe_always.len() > always.nodes().len() { *exe_always.last().expect("appended") } else { 0 };
        let added = (first.nodes().len(), always.nodes().len());
        node.register(me, word(&c.inputs[2], 0) as u8, &mut first, &mut always).expect("in capacity");
        assert_eq!(node.byte_1c, c.outputs[0][0x1C], "case {}: byte +0x1C", c.index);
        assert_eq!(node.order, word(&c.outputs[0], 0x20), "case {}: the marks", c.index);
        assert_eq!(first.nodes(), exe_first, "case {}: the first list", c.index);
        assert_eq!(always.nodes(), exe_always, "case {}: the second list", c.index);
        only_written(c.index, &c.inputs[0], &c.outputs[0], &[0x1C..0x1D, 0x20..0x24]);
        match (first.nodes().len() > added.0, always.nodes().len() > added.1) {
            (true, true) => both += 1,
            (false, true) => one += 1,
            _ => none += 1,
        }
    }
    assert!(both > 0 && one > 0 && none > 0, "{both} {one} {none}");
}

/// `0x736E10`: a composite's ordering: the mark bit 0 gate, the flag bit, the call of the node inside, the marks.
#[test]
fn fn_00736e10_order_through() {
    let v = load(FN_736E10, "0x00736e10", 49);
    let mut skipped = 0;
    for c in &v.cases {
        // Inputs: node, a, flag, first, always, child, vt. Outputs: node, calls.
        let mut node = NodeHeader { byte_1c: c.inputs[0][0x1C], order: word(&c.inputs[0], 0x20), ..NodeHeader::default() };
        let mut ordered = 0;
        node.order_through(word(&c.inputs[2], 0) as u8, || {
            ordered += 1;
            Ok(())
        })
        .expect("the child orders");
        let cs = calls(&v, c, 1);
        assert_eq!(cs.len(), ordered, "case {}: calls of the node inside", c.index);
        for k in &cs {
            let passed: Vec<u32> = (1..5).map(|i| word(&c.inputs[i], 0)).collect();
            assert_eq!(&words(k)[1..], &passed[..], "case {}: the four words go through unchanged", c.index);
        }
        skipped += usize::from(ordered == 0);
        assert_eq!(node.byte_1c, c.outputs[0][0x1C], "case {}: byte +0x1C", c.index);
        assert_eq!(node.order, word(&c.outputs[0], 0x20), "case {}: the marks", c.index);
        only_written(c.index, &c.inputs[0], &c.outputs[0], &[0x1C..0x1D, 0x20..0x24]);
    }
    assert!(skipped > 0 && skipped < v.cases.len());
}

/// `0x736D00`: a composite's marks come from the node inside it.
#[test]
fn fn_00736d00_refresh_order() {
    let v = load(FN_736D00, "0x00736d00", 17);
    let mut bare = 0;
    for c in &v.cases {
        // Inputs: node, child, vt. Outputs: eax, node, calls.
        let mut node = NodeHeader { order: word(&c.inputs[0], 0x20), ..NodeHeader::default() };
        let child = (word(&c.inputs[0], 0x28) != 0).then_some(0x8_0005);
        bare += usize::from(child.is_none());
        let got = node.refresh_order(child);
        assert_eq!(got, word(&c.outputs[0], 0), "case {}: eax", c.index);
        assert_eq!(node.order, word(&c.outputs[1], 0x20), "case {}: the marks", c.index);
        assert_eq!(calls(&v, c, 2).len(), usize::from(child.is_some()), "case {}: calls", c.index);
    }
    assert!(bare > 0);
}

fn clip_sampler(duration: f32) -> Sampler {
    let mut s = Sampler::new();
    s.clip = Some(SamplerClip { hash: 0x51, duration, root_speed: 0.0, events: Vec::new(), track_bones: Vec::new() });
    s
}

/// `0x745780`: the wrapped bit.
#[test]
fn fn_00745780_wrapped() {
    let v = load(FN_745780, "0x00745780", 26);
    for c in &v.cases {
        let mut s = Sampler::new();
        s.flags = c.inputs[0][0x40];
        assert_eq!(u8::from(s.wrapped()), c.outputs[0][0], "case {}: al", c.index);
    }
}

/// `0x745790`: whether a step reaches the end.
#[test]
fn fn_00745790_ends_within() {
    let v = load(FN_745790, "0x00745790", 138);
    let mut reached = 0;
    for c in &v.cases {
        // Inputs: node, x, asset, anim. Outputs: eax.
        let mut s = clip_sampler(f32::from_bits(word(&c.inputs[3], 0x0C)));
        s.time = f32::from_bits(word(&c.inputs[0], 0x30));
        s.rate = f32::from_bits(word(&c.inputs[0], 0x34));
        let got = s.ends_within(c.input_f32(1)).expect("a clip");
        assert_eq!(u32::from(got), word(&c.outputs[0], 0), "case {}", c.index);
        reached += usize::from(got);
    }
    assert!(reached > 0 && reached < v.cases.len());
}

const FN_7437B0: &str = include_str!("fn_vectors/007437b0.vec");
const FN_7437B0_NOROW: &str = include_str!("fn_vectors/007437b0_norow.vec");
const FN_7437B0_NOASSET: &str = include_str!("fn_vectors/007437b0_noasset.vec");
const FN_7436F0: &str = include_str!("fn_vectors/007436f0.vec");
const FN_7436F0_BARE: &str = include_str!("fn_vectors/007436f0_bare.vec");
const FN_743690: &str = include_str!("fn_vectors/00743690.vec");
const FN_7436C0: &str = include_str!("fn_vectors/007436c0.vec");
const FN_743900: &str = include_str!("fn_vectors/00743900.vec");
const FN_7438C0: &str = include_str!("fn_vectors/007438c0.vec");

/// Where the bump allocator of the constructor specs starts.
const BUMP_AT: u32 = 0x0C00_0000;

fn clip_asset(hash: u32) -> AnimAsset {
    AnimAsset { kind: 2, clip: SamplerClip { hash, duration: 2.0, root_speed: 0.0, events: Vec::new(), track_bones: Vec::new() } }
}

/// A constructed node's `+0x08`, `+0x1C` and `+0x24` against the port's new header. Bit 7 of `+0x1C` is what the memory held
/// before the constructor (`AND 0x80`); the port's new node starts from zeros.
fn same_new_header(what: &str, case: u32, node: &NodeHeader, exe: &[u8]) {
    assert_eq!(node.word_08, half(exe, 0x08), "case {case} {what}: word +0x08");
    assert_eq!(node.byte_1c, exe[0x1C] & 0x7F, "case {case} {what}: byte +0x1C");
    assert_eq!(node.owner, word(exe, 0x24), "case {case} {what}: the owner");
}

/// The EMOTE composite's constructor with a row: both sampler kinds, the Result node and the link.
#[test]
fn fn_007437b0_emote_new() {
    let v = load(FN_7437B0, "0x007437b0", 28);
    let (mut by_lookup, mut by_asset, mut no_handle) = (0, 0, 0);
    for c in &v.cases {
        // Inputs: owner, node, guid, row, asset, vt. Outputs: eax, node, the allocations, calls.
        let (owner, guid, row_bytes) = (word(&c.inputs[0], 0), word(&c.inputs[2], 0), &c.inputs[3]);
        let row = EmoteRow { handle: word(row_bytes, 0x1C), looping: row_bytes[0x20], by_lookup: row_bytes[0x22] };
        let cs = calls(&v, c, 3);
        let log = std::cell::RefCell::new(Vec::new());
        let e = EmoteNode::new(
            owner,
            guid,
            Some(row),
            |g, h| {
                log.borrow_mut().push(("lookup", vec![g, h]));
                (Some(clip_asset(h)), 1.0)
            },
            |h| {
                log.borrow_mut().push(("asset", vec![h]));
                Some(clip_asset(h))
            },
            |_, priority| log.borrow_mut().push(("acquire", vec![priority as u32])),
            |_, _| panic!("nothing is held yet"),
        )
        .expect("builds");
        let exe: Vec<(&str, Vec<u32>)> = cs
            .iter()
            .filter_map(|k| match k.stub.as_str() {
                "lookup" => Some(("lookup", vec![k.args[0].word, k.args[1].word])),
                "asset" => Some(("asset", vec![k.args[0].word])),
                "acquire" => Some(("acquire", vec![k.args[1].word])),
                _ => None,
            })
            .collect();
        assert_eq!(*log.borrow(), exe, "case {}: the calls, in order", c.index);
        assert_eq!((cs[0].stub.as_str(), words(&cs[0])), ("row", vec![0x017B_F428, guid]), "case {}: the pool's row", c.index);

        let (node, mem) = (&c.outputs[1], &c.outputs[2]);
        same_new_header("composite", c.index, &e.node, node);
        assert_eq!((e.guid, e.looping), (word(node, 0x2C), node[0x30]), "case {}: +0x2C and +0x30", c.index);
        let (result_at, child_at) = (word(node, 0x28), word(node, 0x34));
        assert_ne!(child_at, 0, "case {}: a sampler is made", c.index);
        let child = e.child.as_ref().expect("the port makes one too");
        let at = |a: u32| &mem[(a - BUMP_AT) as usize..];
        same_new_header("result", c.index, &e.result, at(result_at));
        let s = at(child_at);
        same_new_header("sampler", c.index, &child.node, s);
        assert_eq!(word(s, 0x0C), result_at + 0x28, "case {}: the sampler feeds the Result node's input", c.index);
        assert_eq!(child.node.output_count(), 1, "case {}: one output", c.index);
        assert_eq!(child.sampler.flags, s[0x40], "case {}: the sampler's flags", c.index);
        assert_eq!(child.sampler.clip.is_some(), word(s, 0x28) != 0, "case {}: the sampler's asset", c.index);
        if row.by_lookup != 0 {
            by_lookup += 1;
            no_handle += usize::from(row.handle == 0);
            assert_eq!((child.sampler.owner, child.sampler.handle), (word(s, 0x44), word(s, 0x48)), "case {}: +0x44 and +0x48", c.index);
        } else {
            by_asset += 1;
        }
    }
    assert!(by_lookup > 0 && by_asset > 0 && no_handle > 0, "{by_lookup} {by_asset} {no_handle}");
}

/// The constructor without a row: the composite's own fields only.
#[test]
fn fn_007437b0_norow_emote_new() {
    let v = load(FN_7437B0_NOROW, "0x007437b0", 12);
    for c in &v.cases {
        // Inputs: owner, node, guid. Outputs: eax, node, calls.
        let e = EmoteNode::new(word(&c.inputs[0], 0), word(&c.inputs[2], 0), None, |_, _| panic!("no lookup"), |_| panic!("no asset"), |_, _| panic!("no hold"), |_, _| panic!("no release"))
            .expect("builds");
        let node = &c.outputs[1];
        assert_eq!(word(node, 0), 0x00BD_32E0, "case {}: the vtable", c.index);
        assert_eq!(e.node.word_08, half(node, 0x08), "case {}: word +0x08", c.index);
        assert_eq!(e.node.byte_1c, node[0x1C] & 0x7F, "case {}: byte +0x1C", c.index);
        assert_eq!(node[0x1C], c.inputs[1][0x1C] & 0x80, "case {}: the exe masks the byte as it stands", c.index);
        assert_eq!(e.node.owner, word(node, 0x24), "case {}: the owner", c.index);
        assert_eq!((e.guid, e.looping), (word(node, 0x2C), node[0x30]), "case {}: +0x2C and +0x30", c.index);
        assert_eq!((word(node, 0x28), word(node, 0x34)), (0, 0), "case {}: no inner nodes", c.index);
        assert!(e.child.is_none());
    }
}

/// The constructor when the asset the row names is not found: no sampler, no Result node, the loop byte taken.
#[test]
fn fn_007437b0_noasset_emote_new() {
    let v = load(FN_7437B0_NOASSET, "0x007437b0", 12);
    for c in &v.cases {
        // Inputs: owner, node, guid, row. Outputs: eax, node, calls.
        let r = &c.inputs[3];
        let row = EmoteRow { handle: word(r, 0x1C), looping: r[0x20], by_lookup: r[0x22] };
        let asked = std::cell::Cell::new(None);
        let e = EmoteNode::new(
            word(&c.inputs[0], 0),
            word(&c.inputs[2], 0),
            Some(row),
            |_, _| panic!("no lookup"),
            |h| {
                asked.set(Some(h));
                None
            },
            |_, _| panic!("no hold"),
            |_, _| panic!("no release"),
        )
        .expect("builds");
        let node = &c.outputs[1];
        assert_eq!(calls(&v, c, 2).iter().filter(|k| k.stub == "asset").map(|k| k.args[0].word).collect::<Vec<_>>(), [asked.get().expect("asked")]);
        assert_eq!((e.guid, e.looping), (word(node, 0x2C), node[0x30]), "case {}: +0x2C and +0x30", c.index);
        assert_eq!((word(node, 0x28), word(node, 0x34)), (0, 0), "case {}: no inner nodes", c.index);
        assert!(e.child.is_none(), "case {}", c.index);
    }
}

/// An EMOTE composite with a sampler playing a clip, as the method tests need it.
fn emote(guid: u32, looping: u8, sampler: Sampler) -> EmoteNode {
    let mut e = EmoteNode::new(1, guid, Some(EmoteRow { handle: 9, looping, by_lookup: 0 }), |_, _| panic!("no lookup"), |h| Some(clip_asset(h)), |_, _| {}, |_, _| {})
        .expect("builds");
    e.child.as_mut().expect("a sampler").sampler = sampler;
    e
}

/// `0x7436F0` with a sampler: the Result node is evaluated once per pass and its input's pose is the output.
#[test]
fn fn_007436f0_emote_evaluate() {
    let v = load(FN_7436F0, "0x007436f0", 10);
    let (mut ran, mut held) = (0, 0);
    let reference = [BonePose { translation: [1.0, 2.0, 3.0, 0.0], rotation: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 4] }];
    let context = SamplerReference { bone_hashes: &[7], pose: &reference };
    for c in &v.cases {
        // Inputs: node, pool, ctx, result, link, skel, vt. Outputs: link, result, calls.
        let f = c.inputs[3][0x1C];
        let mut e = emote(5, 1, clip_sampler(2.0));
        e.result.byte_1c = f;
        // A pass that has evaluated already holds the pose it made; one that has not samples the clip.
        if f & NODE_EVALUATED != 0 {
            e.result.byte_1c = 0;
            e.evaluate(Some(&context), |_, _| Ok(Vec::new())).expect("evaluates");
            e.result.byte_1c = f;
        }
        let sampled = std::cell::Cell::new(0);
        let pose = e
            .evaluate(Some(&context), |_, _| {
                sampled.set(sampled.get() + 1);
                Ok(Vec::new())
            })
            .expect("evaluates");
        assert!(pose.is_some(), "case {}", c.index);
        let evals = calls(&v, c, 2).len();
        assert_eq!(sampled.get(), evals, "case {}: the sampler runs when the Result node is evaluated", c.index);
        assert_eq!(e.result.byte_1c, c.outputs[1][0x1C], "case {}: the Result node's byte", c.index);
        assert_eq!(word(&c.outputs[0], 0), word(&c.inputs[3], 0x28), "case {}: the output is the Result node's input", c.index);
        ran += evals;
        held += usize::from(evals == 0);
    }
    assert!(ran > 0 && held > 0);
}

/// `0x7436F0` without a sampler: a copy of the reference pose, when the call gives a skeleton.
#[test]
fn fn_007436f0_bare_emote_evaluate() {
    let v = load(FN_7436F0_BARE, "0x007436f0", 25);
    let (mut copied, mut nothing) = (0, 0);
    for c in &v.cases {
        // Inputs: node, pool, ctx, skel, bones, buf, link, tls. Outputs: link, buf, pool.
        let has_context = c.inputs[2].len() == 8 && word(&c.inputs[2], 4) != 0;
        let n = word(&c.inputs[3], 0x10) as usize;
        assert!(n <= 3, "case {}: {n} bones", c.index);
        let lanes = |b: &[u8], bone: usize, at: usize| std::array::from_fn::<f32, 4, _>(|i| f32::from_bits(word(b, 0x30 * bone + at + 4 * i)));
        let pose: Vec<BonePose> = (0..n)
            .map(|b| BonePose { translation: lanes(&c.inputs[4], b, 0), rotation: lanes(&c.inputs[4], b, 0x10), scale: lanes(&c.inputs[4], b, 0x20) })
            .collect();
        let hashes = vec![0; n];
        let context = SamplerReference { bone_hashes: &hashes, pose: &pose };
        let mut e = EmoteNode::new(1, 2, None, |_, _| panic!("no lookup"), |_| panic!("no asset"), |_, _| {}, |_, _| {}).expect("builds");
        let got = e.evaluate(has_context.then_some(&context), |_, _| panic!("no sampler")).expect("evaluates");
        match got {
            Some(got) => {
                copied += 1;
                let exe = &c.outputs[1];
                for (b, p) in got.iter().enumerate() {
                    for (i, f) in p.translation.iter().chain(&p.rotation).chain(&p.scale).enumerate() {
                        assert_eq!(f.to_bits(), word(exe, 0x30 * b + 4 * i), "case {}: bone {b} word {i}", c.index);
                    }
                }
                assert_eq!(&exe[0x30 * got.len()..], &c.inputs[5][0x30 * got.len()..], "case {}: nothing past the bones", c.index);
                assert_ne!(word(&c.outputs[0], 0), 0, "case {}: the output slot takes the buffer", c.index);
            }
            None => {
                nothing += 1;
                assert_eq!(c.outputs[0], c.inputs[6], "case {}: the output slot is not written", c.index);
                assert_eq!(c.outputs[1], c.inputs[5], "case {}: no buffer is written", c.index);
            }
        }
    }
    assert!(copied > 0 && nothing > 0, "{copied} {nothing}");
}

/// `0x743690`: finished is the sampler's wrapped bit, for a node that does not loop and has a sampler.
#[test]
fn fn_00743690_emote_finished() {
    let v = load(FN_743690, "0x00743690", 47);
    let mut yes = 0;
    for c in &v.cases {
        // Inputs: node, child, vt. Outputs: eax.
        let mut s = clip_sampler(2.0);
        s.flags = c.inputs[1][0x40];
        let mut e = emote(5, c.inputs[0][0x30], s);
        if word(&c.inputs[0], 0x34) == 0 {
            e.child = None;
        }
        assert_eq!(u32::from(e.finished()), word(&c.outputs[0], 0), "case {}", c.index);
        yes += usize::from(e.finished());
    }
    assert!(yes > 0 && yes < v.cases.len());
}

/// `0x7436C0`: the same guards, then whether the step reaches the clip's end.
#[test]
fn fn_007436c0_emote_finishes_within() {
    let v = load(FN_7436C0, "0x007436c0", 142);
    let mut yes = 0;
    for c in &v.cases {
        // Inputs: node, x, child, asset, anim, vt. Outputs: eax.
        let mut s = clip_sampler(f32::from_bits(word(&c.inputs[4], 0x0C)));
        s.time = f32::from_bits(word(&c.inputs[2], 0x30));
        s.rate = f32::from_bits(word(&c.inputs[2], 0x34));
        let mut e = emote(5, c.inputs[0][0x30], s);
        if word(&c.inputs[0], 0x34) == 0 {
            e.child = None;
        }
        let got = e.finishes_within(c.input_f32(1)).expect("a clip");
        assert_eq!(u32::from(got), word(&c.outputs[0], 0), "case {}", c.index);
        yes += usize::from(got);
    }
    assert!(yes > 0 && yes < v.cases.len());
}

/// `0x743900`: the sampler advances with the node's flags and guid. The exe's recorded arguments, given to the port's
/// sampler advance, leave the sampler and the event queue as the node's update does.
#[test]
fn fn_00743900_emote_update() {
    let v = load(FN_743900, "0x00743900", 25);
    let (mut looped, mut once, mut bare) = (0, 0, 0);
    for c in &v.cases {
        // Inputs: node, dt, child, vt. Outputs: calls.
        let mut s = clip_sampler(2.0);
        s.time = 1.75;
        s.clip.as_mut().expect("a clip").events = vec![ClipEvent { time: 0.1, a: 11, b: 12 }, ClipEvent { time: 1.8, a: 13, b: 14 }];
        let guid = word(&c.inputs[0], 0x2C);
        let mut e = emote(guid, c.inputs[0][0x30], s.clone());
        let has_child = word(&c.inputs[0], 0x34) != 0;
        if !has_child {
            e.child = None;
        }
        let mut queue = ClipEventQueue::new();
        e.update(c.input_f32(1), &mut queue).expect("advances");
        let cs = calls(&v, c, 0);
        assert_eq!(cs.len(), usize::from(has_child), "case {}: the advance call", c.index);
        let mut want_queue = ClipEventQueue::new();
        for k in &cs {
            s.advance(f32::from_bits(k.args[1].word), k.args[2].word as u8, k.args[3].word, &mut want_queue).expect("advances");
            assert_eq!(k.args[1].word, word(&c.inputs[1], 0), "case {}: dt goes through", c.index);
            assert_eq!(k.args[3].word, guid, "case {}: the guid", c.index);
            if k.args[2].word & 1 != 0 {
                looped += 1;
            } else {
                once += 1;
            }
        }
        if let Some(child) = &e.child {
            assert_eq!(child.sampler, s, "case {}: the sampler", c.index);
        } else {
            bare += 1;
        }
        assert_eq!(queue.entries(), want_queue.entries(), "case {}: the queued events", c.index);
    }
    assert!(looped > 0 && once > 0 && bare > 0);
}

/// `0x7438C0`: the releases of the two inner nodes and the composite's own word.
#[test]
fn fn_007438c0_emote_release() {
    let v = load(FN_7438C0, "0x007438c0", 37);
    let (mut sampler_gone, mut result_gone) = (0, 0);
    for c in &v.cases {
        // Inputs: node, flags, result, sampler, vt. Outputs: node, result, sampler, calls.
        let mut e = emote(5, 0, clip_sampler(2.0));
        e.node.word_08 = half(&c.inputs[0], 0x08);
        e.result.word_08 = half(&c.inputs[2], 0x08);
        let child = e.child.as_mut().expect("a sampler");
        child.node.word_08 = half(&c.inputs[3], 0x08);
        if word(&c.inputs[0], 0x34) == 0 {
            assert_eq!(word(&c.inputs[0], 0x28), 0, "case {}: both or neither", c.index);
            e.child = None;
        }
        let gone = e.release_children();
        assert_eq!(e.node.word_08, half(&c.outputs[0], 0x08), "case {}: the composite's word", c.index);
        assert_eq!(e.result.word_08, half(&c.outputs[1], 0x08), "case {}: the Result node's word", c.index);
        if let Some(child) = &e.child {
            assert_eq!(child.node.word_08, half(&c.outputs[2], 0x08), "case {}: the sampler's word", c.index);
        }
        let deleted: Vec<u32> = calls(&v, c, 3).iter().filter(|k| k.stub == "delete").map(|k| k.args[0].word).collect();
        let want: Vec<u32> = [(gone[0], 0x019F_0100), (gone[1], 0x019F_0000)].iter().filter(|g| g.0).map(|g| g.1).collect();
        assert_eq!(deleted, want, "case {}: who is deleted, sampler first", c.index);
        sampler_gone += usize::from(gone[0]);
        result_gone += usize::from(gone[1]);
    }
    assert!(sampler_gone > 0 && result_gone > 0);
}

const FN_742D10: &str = include_str!("fn_vectors/00742d10.vec");
const FN_742D10_NONE: &str = include_str!("fn_vectors/00742d10_none.vec");
const FN_742CD0: &str = include_str!("fn_vectors/00742cd0.vec");
const FN_743230: &str = include_str!("fn_vectors/00743230.vec");
const FN_743050: &str = include_str!("fn_vectors/00743050.vec");

/// The invalid-operation NaN (main, 2026-12-22): the exe's `0xFFC00000` against the arm64 port's `0x7FC00000`, in that
/// order, compares equal; every other pair compares bit for bit.
fn same_bits(what: &str, case: u32, exe: u32, port: u32) {
    if !(exe == 0xFFC0_0000 && port == 0x7FC0_0000) {
        assert_eq!(port, exe, "case {case}: {what} (port {port:#010X}, exe {exe:#010X})");
    }
}

/// An aim tree made with an actor, as the method tests need it.
fn aim_tree(word_170: u32) -> AimTreeNode {
    let actor = AimTreeActor { kind: 1, word_170, ..AimTreeActor::default() };
    AimTreeNode::new(1, 2, Some(&actor), |_, h| (Some(clip_asset(h)), 1.0), |_, _| {}, |_, _| {}).expect("builds")
}

/// The constructor with an actor: the mode, the five samplers' handles and order, the mixer's tracks, the Subtract and
/// Result nodes and every link.
#[test]
fn fn_00742d10_aim_tree_new() {
    let v = load(FN_742D10, "0x00742d10", 19);
    let mut modes = [0; 4];
    for c in &v.cases {
        // Inputs: owner, node, guid, row, actor, asset, vt, avt. Outputs: eax, node, the allocations, calls.
        let (owner, guid) = (word(&c.inputs[0], 0), word(&c.inputs[2], 0));
        let actor = AimTreeActor { kind: 1, word_170: word(&c.inputs[4], 0x170), ..AimTreeActor::default() };
        let log = std::cell::RefCell::new(Vec::new());
        let t = AimTreeNode::new(
            owner,
            guid,
            Some(&actor),
            |g, h| {
                log.borrow_mut().push(("lookup", g, h));
                (Some(clip_asset(h)), 1.0)
            },
            |_, priority| log.borrow_mut().push(("acquire", priority as u32, 0)),
            |_, _| panic!("nothing is held yet"),
        )
        .expect("builds");
        let cs = calls(&v, c, 3);
        let exe: Vec<(&str, u32, u32)> = cs
            .iter()
            .filter_map(|k| match k.stub.as_str() {
                "lookup" => Some(("lookup", k.args[0].word, k.args[1].word)),
                "acquire" => Some(("acquire", k.args[1].word, 0)),
                _ => None,
            })
            .collect();
        assert_eq!(*log.borrow(), exe, "case {}: lookups and holds, in order", c.index);
        assert_eq!(words(&cs[0]), [0x017B_F888, guid], "case {}: the pool's row", c.index);

        let (node, mem) = (&c.outputs[1], &c.outputs[2]);
        same_new_header("composite", c.index, &t.node, node);
        assert_eq!((t.guid, t.mode), (word(node, 0x58), word(node, 0x64)), "case {}: +0x58 and the mode", c.index);
        assert_eq!((t.mix.to_bits(), t.hold.to_bits(), t.primed), (word(node, 0x5C), word(node, 0x60), node[0x68]), "case {}: +0x5C..+0x68", c.index);
        modes[t.mode as usize] += 1;

        let k = t.children.as_ref().expect("the inner nodes");
        let at = |a: u32| &mem[(a - BUMP_AT) as usize..];
        let sampler_at: [u32; 5] = std::array::from_fn(|i| word(node, 0x2C + 4 * i));
        let (subtract_at, blend_at, result_at) = (word(node, 0x40), word(node, 0x44), word(node, 0x28));
        let blend = at(blend_at);
        let tracks = word(blend, 0x28);
        let track_at: [u32; 4] = std::array::from_fn(|i| tracks + 0x24 * i as u32);
        // Who feeds what: every node's one output is the link slot the exe holds.
        let feeds = [track_at[0], track_at[1], track_at[2], subtract_at + 0x28, subtract_at + 0x30];
        for i in 0..5 {
            let s = at(sampler_at[i]);
            same_new_header("sampler", c.index, &k.sampler_nodes[i], s);
            assert_eq!((word(s, 0x0C), k.sampler_nodes[i].output_count()), (feeds[i], 1), "case {}: sampler {i} feeds", c.index);
            let p = &k.samplers[i];
            assert_eq!((p.owner, p.handle, p.flags), (word(s, 0x44), word(s, 0x48), s[0x40]), "case {}: sampler {i}", c.index);
            assert_eq!(word(at(sampler_at[i]), 0x28) != 0, p.clip.is_some(), "case {}: sampler {i} asset", c.index);
        }
        same_new_header("subtract", c.index, &k.subtract, at(subtract_at));
        assert_eq!(word(at(subtract_at), 0x0C), track_at[3], "case {}: the Subtract node feeds the fourth track", c.index);
        same_new_header("mixer", c.index, &k.blend_node, blend);
        assert_eq!(word(blend, 0x0C), result_at + 0x28, "case {}: the mixer feeds the Result node", c.index);
        same_new_header("result", c.index, &k.result, at(result_at));

        assert_eq!((blend[0x6C], blend[0x6D], word(blend, 0x70)), (4, 4, 0), "case {}: four tracks, no name", c.index);
        assert_eq!(k.blend.describe(), "Blend (null) max=4", "case {}", c.index);
        assert_eq!(k.blend.active(), [0, 1, 2, 3], "case {}", c.index);
        let sources = [sampler_at[0], sampler_at[1], sampler_at[2], subtract_at];
        for (i, slot) in k.blend.slots().iter().enumerate() {
            assert_eq!(word(blend, 0x2C + 4 * i), track_at[i], "case {}: active track {i}", c.index);
            let e = at(track_at[i]);
            assert_eq!(word(e, 4), sources[i], "case {}: track {i}'s source", c.index);
            assert_eq!(slot.source, Some(i as u32), "case {}: track {i}'s source in the port", c.index);
            let bits = [slot.progress, slot.rate, slot.eased, slot.weight].map(f32::to_bits);
            assert_eq!(bits, [8, 0x0C, 0x10, 0x14].map(|o| word(e, o)), "case {}: track {i}'s fade and weight", c.index);
            assert_eq!(slot.flags, e[0x1E], "case {}: track {i}'s flags", c.index);
        }
    }
    assert!(modes[1] > 0 && modes[2] > 0 && modes[3] > 0, "{modes:?}");
}

/// The constructor without an actor of kind 1.
#[test]
fn fn_00742d10_none_aim_tree_new() {
    let v = load(FN_742D10_NONE, "0x00742d10", 11);
    for c in &v.cases {
        // Inputs: owner, node, guid, row, actor, vt. Outputs: eax, node, calls.
        let present = word(&c.inputs[3], 0) != 0;
        let actor = AimTreeActor { kind: 2, ..AimTreeActor::default() };
        let t = AimTreeNode::new(word(&c.inputs[0], 0), word(&c.inputs[2], 0), present.then_some(&actor), |_, _| panic!("no lookup"), |_, _| panic!("no hold"), |_, _| panic!("no release"))
            .expect("builds");
        let node = &c.outputs[1];
        assert_eq!(word(node, 0), 0x00BD_3288, "case {}: the vtable", c.index);
        assert_eq!(t.node.word_08, half(node, 0x08), "case {}: word +0x08", c.index);
        assert_eq!(t.node.byte_1c, node[0x1C] & 0x7F, "case {}: byte +0x1C", c.index);
        assert_eq!(t.node.owner, word(node, 0x24), "case {}: the owner", c.index);
        assert_eq!((t.guid, t.mode, t.primed), (word(node, 0x58), word(node, 0x64), node[0x68]), "case {}", c.index);
        assert_eq!((t.mix.to_bits(), t.hold.to_bits()), (word(node, 0x5C), word(node, 0x60)), "case {}", c.index);
        assert_eq!((word(node, 0x28), word(node, 0x2C)), (0, word(&c.inputs[1], 0x2C)), "case {}: no inner nodes are written", c.index);
        assert!(t.children.is_none());
    }
}

/// `0x742CD0`: the Result node is evaluated once per pass and its input's pose is the output.
#[test]
fn fn_00742cd0_aim_tree_evaluate() {
    let v = load(FN_742CD0, "0x00742cd0", 9);
    let (mut ran, mut held) = (0, 0);
    let reference = [BonePose { translation: [1.0, 2.0, 3.0, 0.0], rotation: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 4] }];
    let context = SamplerReference { bone_hashes: &[7], pose: &reference };
    for c in &v.cases {
        // Inputs: node, pool, ctx, result, link, skel, vt. Outputs: link, result, calls.
        let f = c.inputs[3][0x1C];
        let mut t = aim_tree(0);
        // A pass that has evaluated already holds the pose it made.
        if f & NODE_EVALUATED != 0 {
            t.evaluate(&context, |_, _| Ok(Vec::new())).expect("evaluates");
        }
        t.children.as_mut().expect("inner nodes").result.byte_1c = f;
        let sampled = std::cell::Cell::new(0);
        t.evaluate(&context, |_, _| {
            sampled.set(sampled.get() + 1);
            Ok(Vec::new())
        })
        .expect("evaluates");
        let evals = calls(&v, c, 2).len();
        assert_eq!(sampled.get() > 0, evals > 0, "case {}: samplers run when the Result node is evaluated", c.index);
        assert_eq!(t.children.as_ref().expect("inner nodes").result.byte_1c, c.outputs[1][0x1C], "case {}: the Result node's byte", c.index);
        assert_eq!(word(&c.outputs[0], 0), word(&c.inputs[3], 0x28), "case {}: the output is the Result node's input", c.index);
        ran += evals;
        held += usize::from(evals == 0);
    }
    assert!(ran > 0 && held > 0);
}

/// `0x743230`: the two angles, the smoothing, the clip times, the mixer weights, the fourth sampler's advance and the
/// Result node's marks.
#[test]
fn fn_00743230_aim_tree_update() {
    let v = load(FN_743230, "0x00743230", 136);
    let (mut ran, mut still, mut smoothed, mut mode3, mut low_half, mut high_half) = (0, 0, 0, 0, 0, 0);
    for c in &v.cases {
        // Inputs: node, dt, row, actor, guard, result, s0..s3, t0..t3, a0..a2, n0..n2, vt, svt, rvt.
        // Outputs: node, t0..t3, result, guard, calls.
        let (node, dt) = (&c.inputs[0], c.input_f32(1));
        let actor_bytes = &c.inputs[3];
        let f = |at: usize| f32::from_bits(word(actor_bytes, at));
        let actor = AimTreeActor {
            kind: 1,
            word_170: 0,
            byte_2f4: actor_bytes[0x2F4],
            from: std::array::from_fn(|i| f(0x324 + 4 * i)),
            rotation: std::array::from_fn(|i| f(0x334 + 4 * i)),
            to: std::array::from_fn(|i| f(0x344 + 4 * i)),
        };
        let present = word(&c.inputs[2], 0) != 0;
        let mut t = aim_tree(0);
        t.guid = word(node, 0x58);
        t.mix = f32::from_bits(word(node, 0x5C));
        t.hold = f32::from_bits(word(node, 0x60));
        t.mode = word(node, 0x64);
        t.primed = node[0x68];
        let k = t.children.as_mut().expect("inner nodes");
        k.result.byte_1c = c.inputs[5][0x1C];
        for i in 0..3 {
            k.samplers[i].clip.as_mut().expect("a clip").duration = f32::from_bits(word(&c.inputs[17 + i], 0x0C));
        }
        let before = k.samplers.clone();
        // A fade left running on the second track moves only in the mixer's update `0x7386A0` (slot `+0x40` of its vtable
        // `0xBD2DA0`), which the exe reaches through the Result node's walk `0x736A80`. The vectors stop at the Result node.
        k.blend.slots_mut()[1].progress = 0.0;
        k.blend.slots_mut()[1].rate = 1.0;
        let mut queue = ClipEventQueue::new();
        t.update(dt, present.then_some(&actor), &mut queue).expect("updates");
        let k = t.children.as_ref().expect("inner nodes");
        let cs = calls(&v, c, 7);
        let faded = if present && actor.byte_2f4 != 0 { dt.min(1.0) } else { 0.0 };
        assert_eq!(k.blend.slots()[1].progress, faded, "case {}: the mixer is updated once, with dt", c.index);

        let out = &c.outputs[0];
        same_bits("mix +0x5C", c.index, word(out, 0x5C), t.mix.to_bits());
        same_bits("hold +0x60", c.index, word(out, 0x60), t.hold.to_bits());
        assert_eq!(t.primed, out[0x68], "case {}: +0x68", c.index);
        assert_eq!(k.result.byte_1c, c.outputs[5][0x1C], "case {}: the Result node's byte", c.index);

        let set: Vec<&RecordedCall> = cs.iter().filter(|k| k.stub == "set_time").collect();
        if !present || actor.byte_2f4 == 0 {
            assert!(set.is_empty(), "case {}", c.index);
            assert_eq!(k.samplers, before, "case {}: nothing moves", c.index);
            for i in 0..4 {
                assert_eq!(c.outputs[1 + i], c.inputs[10 + i], "case {}: track {i} is not written", c.index);
            }
            still += 1;
            continue;
        }
        ran += 1;
        mode3 += usize::from(t.mode == 3);
        smoothed += usize::from(node[0x68] != 0);
        assert_eq!(words(set[0])[0], word(node, 0x34), "case {}: +0x34 first", c.index);
        assert_eq!((words(set[1])[0], words(set[2])[0]), (word(node, 0x30), word(node, 0x2C)), "case {}: then +0x30, +0x2C", c.index);
        for (call, i) in set.iter().zip([2usize, 1, 0]) {
            let x = f32::from_bits(call.args[1].word);
            let p = &k.samplers[i];
            let duration = p.clip.as_ref().expect("a clip").duration;
            // The sampler's time after 0x745600 with the exe's argument and rate 1.
            same_bits(&format!("sampler {i} time"), c.index, if x > duration { duration.to_bits() } else { x.to_bits() }, p.time.to_bits());
        }
        for (i, slot) in k.blend.slots().iter().enumerate() {
            same_bits(&format!("track {i} weight"), c.index, word(&c.outputs[1 + i], 0x14), slot.weight.to_bits());
        }
        if f32::from_bits(word(out, 0x5C)) < 0.5 {
            low_half += 1;
        } else {
            high_half += 1;
        }
        let advance: Vec<&RecordedCall> = cs.iter().filter(|k| k.stub == "advance").collect();
        assert_eq!(advance.len(), 1, "case {}: only +0x38 advances", c.index);
        assert_eq!(advance[0].args[0].word, word(node, 0x38), "case {}", c.index);
        let mut want = before[3].clone();
        want.advance(f32::from_bits(advance[0].args[1].word), advance[0].args[2].word as u8, advance[0].args[3].word, &mut ClipEventQueue::new())
            .expect("advances");
        assert_eq!(advance[0].args[1].word, dt.to_bits(), "case {}: dt goes through", c.index);
        assert_eq!(advance[0].args[2].word, 1, "case {}: looping, no events", c.index);
        assert_eq!(k.samplers[3], want, "case {}: the sampler +0x38", c.index);
        assert_eq!(k.samplers[4], before[4], "case {}: the sampler +0x3C is held", c.index);
        assert_eq!(cs.iter().filter(|k| k.stub == "own").count(), 1, "case {}: the Result node is advanced", c.index);
        assert_eq!(word(&c.outputs[6], 0), 0xBF06_0A92, "case {}: the guarded constant is -30 degrees", c.index);
    }
    assert!(ran > 0 && still > 0 && smoothed > 0 && mode3 > 0 && low_half > 0 && high_half > 0, "{ran} {still} {smoothed} {mode3} {low_half} {high_half}");
}

/// `0x743050`: the releases of the eight inner nodes, in order, and the composite's own word.
#[test]
fn fn_00743050_aim_tree_release() {
    let v = load(FN_743050, "0x00743050", 35);
    let mut deleted_some = 0;
    for c in &v.cases {
        // Inputs: node, a28, a2c, a30, a34, a38, a3c, a40, a44, vt. Outputs: the same nine buffers, calls.
        let mut t = aim_tree(0);
        t.node.word_08 = half(&c.inputs[0], 0x08);
        let k = t.children.as_mut().expect("inner nodes");
        let word_of = |i: usize| half(&c.inputs[i], 0x08);
        for (i, buffer) in [2usize, 3, 4, 5, 6].into_iter().enumerate() {
            k.sampler_nodes[i].word_08 = word_of(buffer);
        }
        k.subtract.word_08 = word_of(7);
        k.blend_node.word_08 = word_of(8);
        k.result.word_08 = word_of(1);
        let gone = t.release_children().expect("inner nodes");
        let k = t.children.as_ref().expect("inner nodes");
        assert_eq!(t.node.word_08, half(&c.outputs[0], 0x08), "case {}: the composite's word", c.index);
        let ported = [
            k.result.word_08,
            k.sampler_nodes[0].word_08,
            k.sampler_nodes[1].word_08,
            k.sampler_nodes[2].word_08,
            k.sampler_nodes[3].word_08,
            k.sampler_nodes[4].word_08,
            k.subtract.word_08,
            k.blend_node.word_08,
        ];
        for (i, w) in ported.into_iter().enumerate() {
            assert_eq!(w, half(&c.outputs[1 + i], 0x08), "case {}: node buffer {i}", c.index);
        }
        // The exe's order: +0x34, +0x30, +0x2C, +0x38, +0x3C, +0x40, +0x44, +0x28.
        let order = [0x019F_00C0u32, 0x019F_0080, 0x019F_0040, 0x019F_0100, 0x019F_0140, 0x019F_0180, 0x019F_01C0, 0x019F_0000];
        let want: Vec<u32> = gone.iter().zip(order).filter(|(g, _)| **g).map(|(_, a)| a).collect();
        let deleted: Vec<u32> = calls(&v, c, 9).iter().map(|k| k.args[0].word).collect();
        assert_eq!(deleted, want, "case {}: who is deleted, in order", c.index);
        deleted_some += usize::from(!want.is_empty());
    }
    assert!(deleted_some > 0);
}

/// The header half of `0x745570` (the sampler constructor): [`NodeHeader::construct`] with the owner in `eax`.
#[test]
fn fn_00745570_header() {
    let v = load(FN_745570, "0x00745570", 38);
    for c in &v.cases {
        // Inputs: node (0x44), owner, asset. Outputs: eax, node.
        let (before, out) = (&c.inputs[0], &c.outputs[1]);
        let mut node = header(before);
        node.construct(word(&c.inputs[1], 0));
        assert_eq!(node.owner, word(out, 0x24), "case {}: the owner word", c.index);
        assert_eq!(node.word_08, half(out, 0x08), "case {}: word +0x08", c.index);
        assert_eq!(node.byte_1c, out[0x1C], "case {}: byte +0x1C", c.index);
        assert_eq!(&out[0x0C..0x1C], &before[0x0C..0x1C], "case {}: the output list is not written", c.index);
        assert_eq!(&out[0x20..0x24], &before[0x20..0x24], "case {}: the marks are not written", c.index);
    }
}
