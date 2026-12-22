//! Job u_widget_3: the exe's own machine code for the widget and minimap-objective functions this job names, run on the
//! vectors `mercs2_probe fn-vectors` wrote from each spec in `tests/fn_vectors/`, against the port's own items.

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

    /// The little-endian word at byte `off` of a captured buffer.
    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// Every byte of `output` outside `written` is the byte the object held on entry: the exe's function writes
    /// nothing else (read from its instructions), so a captured byte that differs is not what the exe produced.
    pub fn assert_untouched(case: u32, what: &str, input: &[u8], output: &[u8], written: std::ops::Range<usize>) {
        assert_eq!(input.len(), output.len(), "case {case} {what}: the object's size");
        for (i, (a, b)) in input.iter().zip(output).enumerate() {
            if !written.contains(&i) {
                assert_eq!(a, b, "case {case} {what}: byte {i:#x} outside the written range");
            }
        }
    }

    /// A signalling NaN: exponent all ones, mantissa not zero, top mantissa bit clear.
    pub fn is_signalling(bits: u32) -> bool {
        (bits & 0x7F80_0000) == 0x7F80_0000 && (bits & 0x007F_FFFF) != 0 && (bits & 0x0040_0000) == 0
    }

    /// The signalling-NaN rule (main, 2026-12-21): the harness keeps a signalling NaN's bits through `fld`, and a
    /// real x87 quiets it at the load (Intel's manual, INFERRED here; the port follows the processor). On a row
    /// with a signalling-NaN input, both sides get the top mantissa bit set on their NaN outputs before comparing.
    pub fn quieten(bits: u32) -> u32 {
        if f32::from_bits(bits).is_nan() {
            bits | 0x0040_0000
        } else {
            bits
        }
    }

    /// One output word against the port's, bit for bit, under the two NaN allowances main set (2026-12-21 and
    /// 2026-12-22): on a signalling-NaN row NaN outputs are quietened first; and the NaN an invalid operation gives
    /// is `0xFFC00000` on any x86 processor but `0x7FC00000` on the arm64 machine the tests run on, so the pair
    /// (exe `0xFFC00000`, port `0x7FC00000`) compares equal. Nothing else is loosened.
    pub fn same_bits(snan_row: bool, exe: u32, port: u32) -> bool {
        if exe == 0xFFC0_0000 && port == 0x7FC0_0000 {
            return true;
        }
        if snan_row {
            quieten(exe) == quieten(port)
        } else {
            exe == port
        }
    }

    /// How many calls a recording stub saw in a row: the first word of the calls capture.
    pub fn calls_made(calls: &[u8]) -> u32 {
        word(calls, 0)
    }

    /// The calls of a row in order: the stub's index and the words of its arguments. `argc` is the number of words each
    /// stub (by index) records, none of them with `bytes`: the capture is `u32 count`, then per call `u32 stub index,
    /// u32 return address` and the argument words.
    pub fn calls(capture: &[u8], argc: &[usize]) -> Vec<(u32, Vec<u32>)> {
        let mut out = Vec::new();
        let mut at = 4;
        for _ in 0..word(capture, 0) {
            let stub = word(capture, at);
            at += 8;
            let n = argc[stub as usize];
            out.push((stub, (0..n).map(|i| word(capture, at + 4 * i)).collect()));
            at += 4 * n;
        }
        assert_eq!(at, capture.len(), "the calls capture holds no more than its calls");
        out
    }

    /// Every byte of `output` outside the `written` ranges is the byte the object held on entry.
    pub fn assert_untouched_in(case: u32, what: &str, input: &[u8], output: &[u8], written: &[std::ops::Range<usize>]) {
        assert_eq!(input.len(), output.len(), "case {case} {what}: the object's size");
        for (i, (a, b)) in input.iter().zip(output).enumerate() {
            if !written.iter().any(|r| r.contains(&i)) {
                assert_eq!(a, b, "case {case} {what}: byte {i:#x} outside the written ranges");
            }
        }
    }
}

use mercs2_ui::objectives::{AlphaAnim, Anim, AnimKind, ObjectiveArgs, Objective, Objectives, SizeAnim};
use mercs2_ui::widget::{ViewportSlot, ViewportTable, WidgetKind, WidgetTree};
use support::{is_signalling, same_bits, word};

/// The node of the exe's lists as the port holds it, with the name `+0x24` and the flags `+0x40` given.
fn objective(name: u32, flags: u8, anims: Vec<Anim>) -> Objective {
    Objective { colour: 0, pos: [0.0; 3], size: [0.0; 2], angle: 0.0, screen: [0.0; 2], name, texture: 0, guid: 0, layer: 7, anims, flags }
}

/// The animation an exe animation node (`+0x00` the vtable, the saved words behind) is in the port: the size
/// animation `0xBBC900` saves the node's size in `+0x30`, `+0x34`; the alpha animation `0xBBC90C` saves the four colour
/// dwords `+0x24..+0x30`.
fn anim_of(node: &[u8]) -> Anim {
    let kind = match word(node, 0) {
        0x00BB_C900 => AnimKind::Size(SizeAnim { min: [0.0; 2], max: [0.0; 2], speed: [0.0; 2], one_way: false, saved: [f32::from_bits(word(node, 0x30)), f32::from_bits(word(node, 0x34))] }),
        0x00BB_C90C => AnimKind::Alpha(AlphaAnim { min: 0.0, max: 0.0, speed: 0.0, one_way: false, saved: [word(node, 0x24), word(node, 0x28), word(node, 0x2C), word(node, 0x30)], alpha: 0.0 }),
        other => panic!("an animation node with the vtable {other:#x}"),
    };
    Anim { duration: 0.0, kind }
}

/// `0x0061F410`, every animation of a node ended (`Objective::end_all_anims`). The exe walks the node's list from `+0x3C`
/// (the next read before each destructor), runs each destructor with 1 (a size animation puts its saved size into the
/// owner's `+0x10`, `+0x14`; an alpha animation puts its four saved dwords, shifted and ORed, into the owner's `+0`; each
/// frees itself once) and clears `+0x3C`. Per row the port's node takes the same animations, in the list's order, and
/// ends with the exe's colour word and size words (a signalling NaN in a saved size is quietened by the exe's `fld` and
/// kept by the port's copy: the signalling-NaN rule), no animation left, and one free per animation.
#[test]
fn fn_0061f410_end_all_anims() {
    let text = include_str!("fn_vectors/0061f410.vec");
    let v = support::load(text, "0x0061f410");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every row of the vectors returns");
    assert!(ok.len() >= 100, "the explicit rows and the seeded rows");
    let mut by_len = [0usize; 4];
    for c in ok {
        let (obj, nodes) = (&c.inputs[0], [&c.inputs[1], &c.inputs[2], &c.inputs[3]]);
        let mut anims = Vec::new();
        let mut snan_row = false;
        let mut linked = word(obj, 0x3C) != 0;
        for node in nodes {
            if !linked {
                break;
            }
            anims.push(anim_of(node));
            snan_row |= is_signalling(word(node, 0x30)) || is_signalling(word(node, 0x34));
            linked = word(node, 4) != 0;
        }
        let mut objective = Objective { colour: word(obj, 0), size: [f32::from_bits(word(obj, 0x10)), f32::from_bits(word(obj, 0x14))], ..objective(0, 0, Vec::new()) };
        let count = anims.len();
        objective.anims = anims;
        objective.end_all_anims();
        let out = &c.outputs[0];
        support::assert_untouched_in(c.index, "node", obj, out, &[0..4, 0x10..0x18, 0x3C..0x40]);
        assert_eq!(word(out, 0x3C), 0, "case {}: the exe clears the list head", c.index);
        assert!(objective.anims.is_empty(), "case {}: the port's node has no animation left", c.index);
        assert_eq!(objective.colour, word(out, 0), "case {} colour", c.index);
        for (k, off) in [(0usize, 0x10usize), (1, 0x14)] {
            assert!(
                same_bits(snan_row, word(out, off), objective.size[k].to_bits()),
                "case {} size word {off:#x}: exe {:#010x} port {:#010x}",
                c.index,
                word(out, off),
                objective.size[k].to_bits()
            );
        }
        assert_eq!(support::calls_made(&c.outputs[1]) as usize, count, "case {}: one free per animation", c.index);
        by_len[count] += 1;
    }
    assert!(by_len.iter().all(|&n| n > 0), "lists of 0, 1, 2 and 3 animations are reached: {by_len:?}");
}

/// `0x006209F0`, the Minimap's objectives destroyed (`Objectives::clear`). The row's drawn list is `a1`, `a2` and its
/// pending list `p1`, `p2` as far as their `+0x34` links and the heads reach; `a1` may hold the animations `x1`, `x3` and
/// `p2` the animation `x2`. The port ends with both lists empty as the exe's heads end 0; the exe's calls are, per node in
/// the order drawn then pending, the name table's removal with the node's name (`ECX`), a free for each animation and a
/// free for the node; that sequence is checked against the list structure the port was given.
#[test]
fn fn_006209f0_objectives_clear() {
    let text = include_str!("fn_vectors/006209f0.vec");
    let v = support::load(text, "0x006209f0");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every row of the vectors returns");
    assert!(ok.len() >= 30, "the explicit rows and the seeded rows");
    let (mut with_anims, mut with_both) = (0, 0);
    for c in ok {
        let map = &c.inputs[0];
        let (a1, a2, p1, p2) = (&c.inputs[1][..], &c.inputs[2][..], &c.inputs[3][..], &c.inputs[4][..]);
        let (x1, x3, x2) = (&c.inputs[5][..], &c.inputs[6][..], &c.inputs[7][..]);
        let chain = |head: u32, nodes: &[&[u8]]| -> Vec<usize> {
            let mut out = Vec::new();
            let mut linked = head != 0;
            for (i, n) in nodes.iter().enumerate() {
                if !linked {
                    break;
                }
                out.push(i);
                linked = word(n, 0x34) != 0;
            }
            out
        };
        let drawn_nodes = chain(word(map, 0x7E4), &[a1, a2]);
        let pending_nodes = chain(word(map, 0x7E8), &[p1, p2]);
        let node_anims = |node: &[u8], list: &[&[u8]]| -> Vec<Anim> {
            let mut out = Vec::new();
            let mut linked = word(node, 0x3C) != 0;
            for a in list {
                if !linked {
                    break;
                }
                out.push(anim_of(a));
                linked = word(a, 4) != 0;
            }
            out
        };
        let mut expect_calls: Vec<(u32, Vec<u32>)> = Vec::new();
        let mut objectives = Objectives::default();
        for (list, nodes, anims_of) in [(&drawn_nodes, [a1, a2], [Some(&[x1, x3][..]), None]), (&pending_nodes, [p1, p2], [None, Some(&[x2][..])])] {
            for &i in list {
                let node = nodes[i];
                let anims = anims_of[i].map_or_else(Vec::new, |l| node_anims(node, l));
                expect_calls.push((0, vec![word(node, 0x24)]));
                expect_calls.extend(anims.iter().map(|_| (1u32, Vec::new())));
                expect_calls.push((1, Vec::new()));
                let target = if std::ptr::eq(list, &drawn_nodes) { &mut objectives.active } else { &mut objectives.pending };
                target.push(objective(word(node, 0x24), 0, anims));
            }
        }
        with_anims += usize::from(objectives.active.iter().chain(&objectives.pending).any(|o| !o.anims.is_empty()));
        with_both += usize::from(!objectives.active.is_empty() && !objectives.pending.is_empty());
        objectives.clear();
        assert!(objectives.active.is_empty() && objectives.pending.is_empty(), "case {}: both port lists are empty", c.index);
        let out = &c.outputs[0];
        assert_eq!((word(out, 0x7E4), word(out, 0x7E8)), (0, 0), "case {}: the exe's heads end 0", c.index);
        support::assert_untouched(c.index, "map", map, out, 0x7E4..0x7EC);
        assert_eq!(support::calls(&c.outputs[1], &[1, 0]), expect_calls, "case {}: the exe's removals and frees, in order", c.index);
    }
    assert!(with_anims > 0 && with_both > 0, "rows with animations ({with_anims}) and with both lists ({with_both})");
}

/// A tree with a viewport table, `count` Container widgets and the draw list holding `bystander`: the bystander is
/// activated, a tick later it is on the draw list, then it is marked for deactivation by the byte alone.
fn tree_for_release(count: usize, bystander: u64) -> WidgetTree {
    let mut tree = WidgetTree::new();
    tree.set_viewports(ViewportTable { slots: vec![ViewportSlot { left: 0, top: 0, right: 1600, bottom: 900 }], primary: 0, aspect: 1.0, layout: 1 }).expect("viewports");
    for _ in 0..count {
        tree.create(WidgetKind::Container);
    }
    tree.activate(bystander, true).expect("activation");
    tree.update_pass_end();
    assert_eq!(tree.active_list(), &[bystander], "the bystander is on the draw list");
    tree.get_mut(bystander).expect("bystander").deactivating = true;
    tree
}

/// `0x00618CF0`, the slot release (`WidgetTree::release_slot`). Per row the widget `w` (id `+0x18` 0..2, the slot array
/// holds it at every index) is the port's widget of that slot: the exe's `+0x64` after the call is the released widget's
/// `deactivating`, every other byte of it but the id `+0x18` (-1) is as it was, the slot is cleared (the port's slot is
/// gone while another widget's stays), the link `0x0060A1A0` is not called (the deactivation byte is set with 1) and the
/// manager's request byte `+0x41` is 1: the port's request shows in the next tick, which takes a deactivating widget off
/// the draw list only when it is set, so a bystander marked for deactivation leaves the draw list in every row.
#[test]
fn fn_00618cf0_release_slot() {
    let text = include_str!("fn_vectors/00618cf0.vec");
    let v = support::load(text, "0x00618cf0");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every row of the vectors returns");
    assert!(ok.len() >= 100, "the explicit rows and the seeded rows");
    let (mut marked, mut left_alone) = (0, 0);
    for c in ok {
        let (w, mgr, slots) = (&c.inputs[0], &c.inputs[1], &c.inputs[2]);
        let id = word(w, 0x18) as u64;
        let bystander = id + 1;
        let mut tree = tree_for_release(id as usize + 2, bystander);
        {
            let widget = tree.get_mut(id).expect("widget");
            widget.sleep = w[0x21] != 0;
            widget.active = w[0x63] != 0;
            widget.deactivating = w[0x64] != 0;
            widget.activating = w[0x65] != 0;
            widget.no_update = w[0xE0] != 0;
            widget.update_refs = word(w, 0xE4) as i32;
            widget.on_update_list = w[0xE8] != 0;
        }
        let released = tree.release_slot(id).expect("the slot's widget");
        assert!(tree.get(id).is_none() && tree.get(bystander).is_some(), "case {}: the slot is cleared, the other is not", c.index);
        let (out_w, out_m, out_slots) = (&c.outputs[0], &c.outputs[1], &c.outputs[2]);
        support::assert_untouched_in(c.index, "widget", w, out_w, &[0x18..0x1C, 0x64..0x65]);
        support::assert_untouched(c.index, "manager", mgr, out_m, 0x41..0x42);
        assert_eq!(word(out_w, 0x18), u32::MAX, "case {}: the id is -1", c.index);
        assert_eq!(out_m[0x41], 1, "case {}: the request byte", c.index);
        assert_eq!(u8::from(released.deactivating), out_w[0x64], "case {} deactivating", c.index);
        assert_eq!(
            (released.sleep, released.active, released.activating, released.no_update, released.update_refs, released.on_update_list),
            (w[0x21] != 0, w[0x63] != 0, w[0x65] != 0, w[0xE0] != 0, word(w, 0xE4) as i32, w[0xE8] != 0),
            "case {}: no other field of the widget moves",
            c.index
        );
        assert_eq!(support::calls_made(&c.outputs[3]), 0, "case {}: the update-list link is not called", c.index);
        for i in 0..3 {
            let want = if i as u64 == id { 0 } else { word(slots, 4 * i) };
            assert_eq!(word(out_slots, 4 * i), want, "case {}: slot {i}", c.index);
        }
        tree.update_pass_end();
        assert!(tree.active_list().is_empty(), "case {}: the request lets the next tick take the bystander off the draw list", c.index);
        if released.deactivating && (w[0x63] != 0 || w[0x65] != 0) {
            marked += 1;
        } else {
            left_alone += 1;
        }
    }
    assert!(marked > 0 && left_alone > 0, "rows that mark the widget ({marked}) and rows that do not ({left_alone})");
}

/// `0x00622550`, the width setter (`Widget::set_width`). The exe reads the horizontal anchor `+0x6C` and the authored
/// rect's `+0x30` / `+0x38`, and writes one of them (left: `+0x38 = x0 + w` and a call of the vtable's `+0x70` slot;
/// right: `+0x30 = x1 - w`; centre: both from the centre and the half width; any other anchor: nothing). Every case's
/// captured widget is compared whole outside the two words it may write; the slot call is a recording stub, and the
/// port's return value is compared with the exe's call count.
#[test]
fn fn_00622550_set_width() {
    let text = include_str!("fn_vectors/00622550.vec");
    let v = support::load(text, "0x00622550");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every row of the vectors returns");
    assert!(ok.len() >= 100, "the edge, anchor and seeded rows");
    let mut anchors = [0usize; 4];
    for c in ok {
        let obj = &c.inputs[0];
        let w = c.input_f32(1);
        let snan_row = [word(obj, 0x30), word(obj, 0x38), w.to_bits()].iter().any(|&b| is_signalling(b));
        let mut tree = WidgetTree::new();
        let handle = tree.create(WidgetKind::Container);
        let widget = tree.get_mut(handle).expect("widget");
        widget.location = [f32::from_bits(word(obj, 0x30)), f32::from_bits(word(obj, 0x34)), f32::from_bits(word(obj, 0x38)), f32::from_bits(word(obj, 0x3C))];
        widget.h_anchor = word(obj, 0x6C);
        let slot_called = widget.set_width(w);
        let out = &c.outputs[0];
        support::assert_untouched(c.index, "widget", obj, out, 0x30..0x3C);
        let got = tree.get(handle).expect("widget").location;
        assert_eq!(word(obj, 0x34), got[1].to_bits(), "case {} y0 is never written", c.index);
        assert_eq!(word(obj, 0x3C), got[3].to_bits(), "case {} y1 is never written", c.index);
        for (slot, off) in [(0usize, 0x30usize), (2, 0x38)] {
            assert!(
                same_bits(snan_row, word(out, off), got[slot].to_bits()),
                "case {} (anchor {}, x0 {:#010x}, x1 {:#010x}, w {:#010x}) word {off:#x}: exe {:#010x} port {:#010x}",
                c.index,
                word(obj, 0x6C),
                word(obj, 0x30),
                word(obj, 0x38),
                w.to_bits(),
                word(out, off),
                got[slot].to_bits()
            );
        }
        let calls = support::calls_made(&c.outputs[1]);
        assert_eq!(calls, u32::from(slot_called), "case {}: the +0x70 slot calls", c.index);
        anchors[word(obj, 0x6C).min(3) as usize] += 1;
    }
    assert!(anchors.iter().all(|&n| n > 0), "every anchor branch is reached: {anchors:?}");
}

/// A node of the exe's lists (`0x44` bytes) as the port holds it.
fn node_of(b: &[u8]) -> Objective {
    let f = |off: usize| f32::from_bits(word(b, off));
    Objective {
        colour: word(b, 0),
        pos: [f(4), f(8), f(0xC)],
        size: [f(0x10), f(0x14)],
        angle: f(0x18),
        screen: [f(0x1C), f(0x20)],
        name: word(b, 0x24),
        texture: word(b, 0x28),
        guid: u64::from(word(b, 0x2C)),
        layer: b[0x30] as i8,
        anims: Vec::new(),
        flags: b[0x40],
    }
}

/// The first heap block the bump allocator hands out (`block 0x0C000000+68` in a row's marks).
const FIRST_BLOCK: u32 = 0x0C00_0000;

/// `0x00620830` over one vectors file: `texture_manager` says whether `[[0x01175FB0]+0x60]` was non-zero in it.
fn check_objective_add(text: &str, texture_manager: bool, min_rows: usize) {
    let v = support::load(text, "0x00620830");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every row of the vectors returns");
    assert!(ok.len() >= min_rows, "the explicit rows and the seeded rows");
    let (mut found, mut added, mut refused, mut requests) = (0, 0, 0, 0);
    for c in ok {
        let (map, name) = (&c.inputs[0], c.input_u32(1));
        // A node the row leaves out (the spec's `null`) has empty buffers: it reads as zeros and is on no list.
        let node_bytes = |b: &[u8]| if b.is_empty() { vec![0u8; 0x44] } else { b.to_vec() };
        let (na, np) = (&node_bytes(&c.inputs[14]), &node_bytes(&c.inputs[15]));
        let (out_na, out_np) = (&node_bytes(&c.outputs[1]), &node_bytes(&c.outputs[2]));
        let (out_map, out_new) = (&c.outputs[0], &c.outputs[3]);
        let count_in = word(map, 0x1DC);
        // The table holds the drawn node under key64 and the pending node under key80 (the spec's two slots).
        let in_table = |key: u32| key != 0 && key == name;
        let (found_na, found_np) = (in_table(word(map, 0x5E4)), in_table(word(map, 0x624)));
        let na_on = word(map, 0x7E4) != 0;
        let np_on = word(map, 0x7E8) != 0;
        let (na_port, np_port) = (node_of(na), node_of(np));
        if (na_on && !found_na && na_port.name == name) || (np_on && !found_np && np_port.name == name) {
            continue;
        }
        let mut objectives = Objectives::default();
        let mut listed = 0;
        if na_on {
            objectives.active.push(na_port.clone());
            listed += 1;
        }
        if np_on {
            objectives.pending.push(np_port.clone());
            listed += 1;
        }
        let filler = count_in.min(0xC0).saturating_sub(listed);
        for i in 0..filler {
            objectives.active.push(objective(0xE000_0000 + i, 0, Vec::new()));
        }
        let args = ObjectiveArgs {
            name,
            pos: [f32::from_bits(word(&c.inputs[2], 0)), f32::from_bits(word(&c.inputs[3], 0)), f32::from_bits(word(&c.inputs[4], 0))],
            colour: c.input_u32(5),
            size: [c.input_f32(6), c.input_f32(7)],
            texture: c.input_u32(8),
            guid: u64::from(c.input_u32(9)),
            sticky: c.input_u32(10) & 0xFF & 1 != 0,
            rotate: c.input_u32(11) & 0xFF & 1 != 0,
            oriented: c.input_u32(12) & 0xFF & 1 != 0,
            layer: c.input_u32(13) as i32,
        };
        let touched_screen = if found_na && na_on { na_port.screen } else if found_np && np_on { np_port.screen } else { [0.0; 2] };
        let projections = std::cell::Cell::new(0);
        objectives.add(&args, &|_| None, &|_, _, _| {
            projections.set(projections.get() + 1);
            touched_screen
        });
        // What the exe did: its recorded calls (the place, the step, the texture request) and its two heads.
        let calls = support::calls(&c.outputs[4], &[2, 2, 2]);
        let by = |stub: u32| calls.iter().filter(|(s, _)| *s == stub).collect::<Vec<_>>();
        let allocated = word(out_map, 0x7E8) == FIRST_BLOCK;
        let found_any = (found_na && na_on) || (found_np && np_on);
        let refused_row = calls.is_empty();
        assert_eq!(refused_row, !allocated && !found_any, "case {}: the exe refuses exactly when it neither finds nor adds", c.index);
        assert_eq!((by(0).len(), by(1).len()), (usize::from(!refused_row), usize::from(!refused_row)), "case {}: the place and the step run once", c.index);
        assert_eq!(projections.get(), usize::from(!refused_row), "case {}: the port places once exactly when the exe does", c.index);
        if let Some((_, a)) = by(1).first() {
            assert_eq!(a[1], 0, "case {}: the step is by 0.0", c.index);
        }
        let requested = !refused_row && args.texture != 0 && texture_manager;
        assert_eq!(by(2).len(), usize::from(requested), "case {}: the texture request", c.index);
        if let Some((_, a)) = by(2).first() {
            assert_eq!(a[1], args.texture, "case {}: the request names the texture", c.index);
        }
        requests += usize::from(requested);
        // The lists, by name.
        let pending_exe: Vec<u32> = if allocated {
            std::iter::once(name).chain(np_on.then(|| word(out_np, 0x24))).collect()
        } else {
            np_on.then(|| word(out_np, 0x24)).into_iter().collect()
        };
        let pending_port: Vec<u32> = objectives.pending.iter().map(|o| o.name).collect();
        assert_eq!(pending_port, pending_exe, "case {}: the pending list", c.index);
        let active_port: Vec<u32> = objectives.active.iter().take(usize::from(na_on)).map(|o| o.name).collect();
        let active_exe: Vec<u32> = na_on.then(|| word(out_na, 0x24)).into_iter().collect();
        assert_eq!(active_port, active_exe, "case {}: the drawn list", c.index);
        assert_eq!(word(out_map, 0x7E4), word(map, 0x7E4), "case {}: the exe leaves the drawn head", c.index);
        if allocated {
            assert_eq!(word(out_map, 0x1DC), count_in.wrapping_add(1), "case {}: the table's count", c.index);
            if count_in >= listed {
                assert_eq!(objectives.count() as u32, count_in + 1, "case {}: the port's count", c.index);
            }
        } else {
            assert_eq!(word(out_map, 0x1DC), count_in, "case {}: the count stays", c.index);
        }
        // The touched node, word for word.
        if !refused_row {
            let (exe, port): (&[u8], &Objective) = if allocated {
                (&out_new[..], &objectives.pending[0])
            } else if found_na && na_on {
                (&out_na[..], objectives.active.first().expect("the drawn node"))
            } else {
                (&out_np[..], objectives.pending.first().expect("the pending node"))
            };
            assert_eq!(port.colour, word(exe, 0), "case {} colour", c.index);
            for (k, off) in [(0, 4), (1, 8), (2, 0xC)] {
                assert_eq!(port.pos[k].to_bits(), word(exe, off), "case {} position {k}", c.index);
            }
            assert_eq!((port.size[0].to_bits(), port.size[1].to_bits()), (word(exe, 0x10), word(exe, 0x14)), "case {} size", c.index);
            assert_eq!(port.angle.to_bits(), word(exe, 0x18), "case {} angle", c.index);
            assert_eq!((port.screen[0].to_bits(), port.screen[1].to_bits()), (word(exe, 0x1C), word(exe, 0x20)), "case {} screen", c.index);
            assert_eq!((port.name, port.texture, port.guid), (word(exe, 0x24), word(exe, 0x28), u64::from(word(exe, 0x2C))), "case {} name, texture, guid", c.index);
            assert_eq!(port.layer as u8, exe[0x30], "case {} layer", c.index);
            assert_eq!(port.flags, exe[0x40], "case {} flags", c.index);
            assert!(port.anims.is_empty() && word(exe, 0x3C) == 0, "case {}: no animation", c.index);
            if allocated {
                assert_eq!(word(exe, 0x38), 0, "case {}: the new node has no previous", c.index);
                assert_eq!(word(exe, 0x34) != 0, np_on, "case {}: the new node's next is the old pending head", c.index);
                added += 1;
            } else {
                found += 1;
                assert_eq!(exe[0x40] & 8, 0, "case {}: the removal mark is off", c.index);
            }
        } else {
            refused += 1;
            assert!(count_in >= 0xBF && !found_any, "case {}: only the cap refuses", c.index);
        }
        // The exe writes nothing else: the touched node's fields and flags, the old head's previous link, the table.
        let table = [0x1DC..0x1E0, 0x1E4..0x7E4, 0x7E8..0x7EC];
        support::assert_untouched_in(c.index, "map", map, out_map, &table);
        let node_fields = [0..0x34, 0x40..0x41];
        let (na_ranges, np_ranges): (&[std::ops::Range<usize>], Vec<std::ops::Range<usize>>) = if found_na && na_on {
            (&node_fields, Vec::new())
        } else if found_np && np_on {
            (&[], node_fields.to_vec())
        } else {
            (&[], if allocated { std::iter::once(0x38..0x3C).collect() } else { Vec::new() })
        };
        support::assert_untouched_in(c.index, "drawn node", na, out_na, na_ranges);
        support::assert_untouched_in(c.index, "pending node", np, out_np, &np_ranges);
    }
    assert!(found > 0 && added > 0 && refused > 0, "found ({found}), added ({added}) and refused ({refused}) rows are reached");
    assert_eq!(requests > 0, texture_manager, "the texture request is made in the rows that can make it, and only there");
}

/// `0x00620830`, a Minimap objective added (`Objectives::add`) with the texture manager present: the exe's two heads
/// and lists by name, the touched node word for word (colour, position, size, angle, name, texture, guid, layer, flags,
/// no animation, the screen point the place leaves), the table's count, and the exe's recorded calls: the place
/// (`0x00620620`) and the step by 0.0 (`0x0061F490`) exactly when the port places, and the texture request
/// (`0x00618760`) with the texture in the rows that carry one. The port makes no texture request (the widget pass
/// fetches by hash), so that call is checked on the exe's side only. The name table, its probe `0x008242B0` and its
/// insert `0x00621880` ran as the exe's own code.
#[test]
fn fn_00620830_objective_add() {
    check_objective_add(include_str!("fn_vectors/00620830.vec"), true, 50);
}

/// `0x00620830` with the texture manager's word 0 (`0x006209DB`): the texture request is never made.
#[test]
fn fn_00620830_objective_add_no_texture_manager() {
    check_objective_add(include_str!("fn_vectors/00620830z.vec"), false, 8);
}
