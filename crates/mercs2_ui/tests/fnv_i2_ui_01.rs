//! Lane i2_ui_01: the exe's own machine code for the widget functions this lane names, run on the vectors
//! `mercs2_probe fn-vectors` wrote from each spec in `tests/fn_vectors/`, against the port's own items.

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
}

use mercs2_ui::objectives::{Objective, Objectives};
use mercs2_ui::widget::{MinimapData, WidgetKind, WidgetTree};
use support::{is_signalling, same_bits, word};

/// A widget tree with one container whose update-list state is the input widget's: the sleep byte `+0x21`, the
/// draw-list byte `+0x63`, the deactivation byte `+0x64`, the skipped byte `+0xE0`, the reference count `+0xE4`
/// and the linked byte `+0xE8`, read as the exe reads them (any nonzero byte is set).
fn tree_with_update_state(w: &[u8]) -> (WidgetTree, u64) {
    let mut tree = WidgetTree::new();
    let handle = tree.create(WidgetKind::Container);
    let widget = tree.get_mut(handle).expect("widget");
    widget.sleep = w[0x21] != 0;
    widget.active = w[0x63] != 0;
    widget.deactivating = w[0x64] != 0;
    widget.no_update = w[0xE0] != 0;
    widget.update_refs = word(w, 0xE4) as i32;
    widget.on_update_list = w[0xE8] != 0;
    (tree, handle)
}

/// The calls a recording stub saw in a row: the count is the first word of the calls capture (`u32 count`, then per
/// call the stub's index and its return address, then each argument; these stubs have no arguments).
fn calls_made(calls: &[u8]) -> u32 {
    word(calls, 0)
}

/// `0x00627D50`, the deactivation byte set and the update-list link (`WidgetTree::set_deactivating`). The exe
/// stores AL at `+0x64` and calls `0x0060A1A0` (a recording stub here) when the widget holds a reference, is on the
/// draw list, is not skipped, is awake and AL is 0; the real `0x0060A1A0` links a widget that is not linked yet. So:
/// the exe's call count is 1 exactly when the port ends with the widget linked, and when it made no call the
/// port's linked byte is what it was. The vtable slots the exe calls are the real getters `0x0061B030` and
/// `0x0061B040`.
#[test]
fn fn_00627d50_set_deactivating() {
    let text = include_str!("fn_vectors/00627d50.vec");
    let v = support::load(text, "0x00627d50");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every row of the vectors returns");
    assert!(ok.len() >= 100, "the seven branch rows and the seeded rows");
    let (mut linked, mut not_linked) = (0, 0);
    for c in ok {
        let (al, w) = (c.input_u32(0), &c.inputs[1]);
        assert!(al <= 1, "case {}: the port's bool takes 0 and 1 only", c.index);
        let (mut tree, handle) = tree_with_update_state(w);
        assert!(tree.set_deactivating(handle, al != 0));
        support::assert_untouched(c.index, "widget", w, &c.outputs[0], 0x64..0x65);
        let widget = tree.get(handle).expect("widget");
        assert_eq!(u8::from(widget.deactivating), c.outputs[0][0x64], "case {} deactivation byte", c.index);
        let calls = calls_made(&c.outputs[1]);
        assert!(calls <= 1, "case {}: the link is called at most once", c.index);
        let was_linked = w[0xE8] != 0;
        assert_eq!(widget.on_update_list, calls == 1 || was_linked, "case {} linked: exe made {calls} call(s)", c.index);
        if calls == 1 {
            linked += 1;
        } else {
            not_linked += 1;
        }
    }
    assert!(linked > 0 && not_linked > 0, "both outcomes are reached: {linked} linked, {not_linked} not");
}

/// `0x00627C40`, the skipped byte set (`WidgetTree::mark_skipped`). The exe writes `+0xE0 = 1` and every other
/// byte of the widget is as it was; the vtable calls it makes after (a getter) cannot change that.
#[test]
fn fn_00627c40_mark_skipped() {
    let text = include_str!("fn_vectors/00627c40.vec");
    let v = support::load(text, "0x00627c40");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every row of the vectors returns");
    assert!(ok.len() >= 60, "the five branch rows and the seeded rows");
    for c in ok {
        let w = &c.inputs[0];
        let (mut tree, handle) = tree_with_update_state(w);
        assert!(tree.mark_skipped(handle));
        support::assert_untouched(c.index, "widget", w, &c.outputs[0], 0xE0..0xE1);
        let widget = tree.get(handle).expect("widget");
        assert_eq!(u8::from(widget.no_update), c.outputs[0][0xE0], "case {} skipped byte", c.index);
        assert_eq!(c.outputs[0][0xE0], 1, "case {}: the exe stores 1", c.index);
        assert_eq!(widget.on_update_list, w[0xE8] != 0, "case {}: no link follows", c.index);
    }
}

/// A node of the exe's lists as the port holds it: the name `+0x24` and the flags `+0x40`.
fn objective(name: u32, flags: u8) -> Objective {
    Objective { colour: 0, pos: [0.0; 3], size: [0.0; 2], angle: 0.0, screen: [0.0; 2], name, texture: 0, guid: 0, layer: 7, anims: Vec::new(), flags }
}

/// The nodes of one list in the input row: from the head address, each node's `+0x34`. `nodes` pairs a node's name
/// word with its input buffer, in the order the spec names them; a node is on the list when the address leads to it.
fn list_of(head: u32, nodes: &[&[u8]]) -> Vec<(u32, u32, u8)> {
    // The nodes' own addresses are not in their buffers; the head and each `+0x34` give them in order.
    let mut out = Vec::new();
    let mut addr = head;
    for node in nodes {
        if addr == 0 {
            break;
        }
        out.push((addr, word(node, 0x24), node[0x40]));
        addr = word(node, 0x34);
    }
    out
}

/// `0x00620710`, the Minimap's merge and scroll (`Objectives::merge` and `MinimapData::scroll_route`, which the
/// engine calls one after the other). Every row's drawn list as the exe leaves it (names and flags, in order) is
/// the port's `active`; the pending list is empty; each node the exe removed made one call to the name table's
/// remove (`0x006218D0`) and one to the free (`0x0084ACD0`) and is gone from the port's list; the scroll
/// `[m+0x1004]` is the port's `route_scroll` bit for bit. Nodes without animations only (the exe's destructor
/// loop over `[node+0x3C]` is not exercised).
#[test]
fn fn_00620710_merge_and_scroll() {
    let text = include_str!("fn_vectors/00620710.vec");
    let v = support::load(text, "0x00620710");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every row of the vectors returns");
    assert!(ok.len() >= 50, "the structure matrix and the scroll rows");
    let (mut removed_rows, mut wrapped_rows) = (0, 0);
    for c in ok {
        let (m, dt) = (&c.inputs[0], c.input_f32(1));
        let nodes_in: Vec<&[u8]> = (2..6).map(|i| &c.inputs[i][..]).collect();
        let nodes_out: Vec<&[u8]> = (1..5).map(|i| &c.outputs[i][..]).collect();
        let pending_in = list_of(word(m, 0x7E8), &nodes_in[0..2]);
        let drawn_in = list_of(word(m, 0x7E4), &nodes_in[2..4]);
        let mut objectives = Objectives {
            active: drawn_in.iter().map(|&(_, name, flags)| objective(name, flags)).collect(),
            pending: pending_in.iter().map(|&(_, name, flags)| objective(name, flags)).collect(),
        };
        objectives.merge();
        // The exe's drawn list after the call: from `[m+0x7E4]` along each node's `+0x34`.
        let out_nodes: Vec<(u32, &[u8])> = pending_in.iter().chain(&drawn_in).map(|&(addr, ..)| addr).zip(nodes_out_for(&pending_in, &drawn_in, &nodes_out)).collect();
        let mut exe_list = Vec::new();
        let mut addr = word(&c.outputs[0], 0x7E4);
        while addr != 0 {
            let &(_, node) = out_nodes.iter().find(|&&(a, _)| a == addr).expect("a list address is one of the row's nodes");
            exe_list.push((word(node, 0x24), node[0x40]));
            addr = word(node, 0x34);
            assert!(exe_list.len() <= 4, "case {}: the exe's list does not end", c.index);
        }
        let port_list: Vec<(u32, u8)> = objectives.active.iter().map(|o| (o.name, o.flags)).collect();
        assert_eq!(exe_list, port_list, "case {}: the drawn list after the merge", c.index);
        assert_eq!(word(&c.outputs[0], 0x7E8), 0, "case {}: the exe empties the pending head", c.index);
        assert!(objectives.pending.is_empty(), "case {}: the port empties the pending list", c.index);
        let removed = pending_in.iter().chain(&drawn_in).filter(|&&(_, _, flags)| flags & 8 != 0).count();
        let by_stub = |i: u32| (0..word(&c.outputs[5], 0)).filter(|&k| word(&c.outputs[5], 4 + 8 * k as usize) == i).count();
        assert_eq!((by_stub(0), by_stub(1)), (removed, removed), "case {}: one name-table removal and one free per removed node", c.index);
        assert_eq!(objectives.count(), exe_list.len(), "case {}: the port's table holds what the exe's list holds", c.index);
        removed_rows += usize::from(removed > 0);
        // The scroll.
        let mut minimap = MinimapData { route_scroll: f32::from_bits(word(m, 0x1004)), ..MinimapData::default() };
        minimap.scroll_route(dt);
        let snan_row = [word(m, 0x1004), dt.to_bits()].iter().any(|&w| is_signalling(w));
        let exe_scroll = word(&c.outputs[0], 0x1004);
        assert!(
            same_bits(snan_row, exe_scroll, minimap.route_scroll.to_bits()),
            "case {} (scroll {:#010x}, dt {:#010x}): exe {exe_scroll:#010x} port {:#010x}",
            c.index,
            word(m, 0x1004),
            dt.to_bits(),
            minimap.route_scroll.to_bits()
        );
        wrapped_rows += usize::from(f32::from_bits(word(m, 0x1004)) + dt > 1.0);
        for (i, (a, b)) in m.iter().zip(&c.outputs[0]).enumerate() {
            if !(0x7E4..0x7EC).contains(&i) && !(0x1004..0x1008).contains(&i) {
                assert_eq!(a, b, "case {}: minimap byte {i:#x} outside the list heads and the scroll", c.index);
            }
        }
    }
    assert!(removed_rows > 0 && wrapped_rows > 0, "rows remove ({removed_rows}) and wrap ({wrapped_rows})");
}

/// The output buffers of the nodes that are on a list in the row, in the order `pending` then `drawn`: the
/// spec's `p1`, `p2`, `a1`, `a2` outputs, the pending ones from the front and the drawn ones after them.
fn nodes_out_for<'a>(pending: &[(u32, u32, u8)], drawn: &[(u32, u32, u8)], nodes_out: &[&'a [u8]]) -> Vec<&'a [u8]> {
    let mut out: Vec<&[u8]> = nodes_out[0..pending.len()].to_vec();
    out.extend_from_slice(&nodes_out[2..2 + drawn.len()]);
    out
}

/// `0x006275B0`, the vertical-extent setter (`Widget::set_height`). The exe reads the vertical anchor `+0x70`
/// and the authored rect's `+0x34` / `+0x3C`, and writes one of them (bottom: `+0x34 = y1 - h`; top:
/// `+0x3C = y0 + h`; centre: `+0x34 = h * 0.5 + (y1 + y0) * 0.5`; any other anchor: nothing). Every case's
/// captured widget is compared whole outside the two words it may write.
#[test]
fn fn_006275b0_set_height() {
    let text = include_str!("fn_vectors/006275b0.vec");
    let v = support::load(text, "0x006275b0");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every row of the vectors returns");
    assert!(ok.len() >= 100, "the edge, anchor and seeded rows");
    let mut writes = [0usize; 3];
    for c in ok {
        let obj = &c.inputs[0];
        let h = c.input_f32(1);
        let snan_row = [word(obj, 0x34), word(obj, 0x3C), h.to_bits()].iter().any(|&w| is_signalling(w));
        let mut tree = WidgetTree::new();
        let handle = tree.create(WidgetKind::Container);
        let w = tree.get_mut(handle).expect("widget");
        w.location = [f32::from_bits(word(obj, 0x30)), f32::from_bits(word(obj, 0x34)), f32::from_bits(word(obj, 0x38)), f32::from_bits(word(obj, 0x3C))];
        w.v_anchor = word(obj, 0x70);
        w.set_height(h);
        let out = &c.outputs[0];
        support::assert_untouched(c.index, "widget", obj, out, 0x34..0x40);
        let got = tree.get(handle).expect("widget").location;
        assert_eq!(word(obj, 0x30), got[0].to_bits(), "case {} x0 is never written", c.index);
        assert_eq!(word(obj, 0x38), got[2].to_bits(), "case {} x1 is never written", c.index);
        for (slot, off) in [(1usize, 0x34usize), (3, 0x3C)] {
            assert!(
                same_bits(snan_row, word(out, off), got[slot].to_bits()),
                "case {} (anchor {}, y0 {:#010x}, y1 {:#010x}, h {:#010x}) word {off:#x}: exe {:#010x} port {:#010x}",
                c.index,
                word(obj, 0x70),
                word(obj, 0x34),
                word(obj, 0x3C),
                h.to_bits(),
                word(out, off),
                got[slot].to_bits()
            );
        }
        match word(obj, 0x70) {
            4 => writes[0] += 1,
            3 => writes[1] += 1,
            2 => writes[2] += 1,
            _ => {}
        }
    }
    assert!(writes.iter().all(|&n| n > 0), "every anchor branch is reached: {writes:?}");
}
