//! Lane w1_59_ui: the exe's own machine code for the widget functions this lane names, run on the vectors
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

    /// One output word against the port's, bit for bit; on a signalling-NaN row, NaN outputs are quietened first.
    pub fn same_bits(snan_row: bool, exe: u32, port: u32) -> bool {
        if snan_row {
            quieten(exe) == quieten(port)
        } else {
            exe == port
        }
    }
}

use mercs2_ui::widget::{WidgetKind, WidgetTree};
use support::{is_signalling, same_bits, word};

/// The four colour channels `+0x50..+0x5C` of a widget object, as the exe's bytes hold them.
fn colour_words(b: &[u8]) -> [u32; 4] {
    [word(b, 0x50), word(b, 0x54), word(b, 0x58), word(b, 0x5C)]
}

/// The colour the object starts with (the case's input bytes), as floats.
fn colour_floats(b: &[u8]) -> [f32; 4] {
    colour_words(b).map(f32::from_bits)
}

/// The children the exe's list reaches: `child1`, `child2`, `child3` in input order, stopped at the first NULL
/// input (the list's null item ends the exe's loop). `first` is the input index of `child1`.
fn reached_children(c: &mercs2_formats::fn_vectors::Case, first: usize) -> Vec<usize> {
    (first..first + 3).take_while(|&i| !c.inputs[i].is_empty()).collect()
}

/// `0x00627620`, the SetColor core (`WidgetTree::set_color`, vtable `+0x48`). The exe stores each channel that is
/// not negative and not NaN (an unordered compare skips it, `-0.0` is stored), and with a nonzero propagate byte
/// it passes the same array and propagate 1 down the children list. The cases cover the stored, skipped and NaN
/// channels, propagate 0 and 1, and the four list structures.
#[test]
fn fn_00627620_set_color() {
    let text = include_str!("fn_vectors/00627620.vec");
    let v = support::load(text, "0x00627620");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every row of the vectors returns");
    assert_eq!(ok.len(), 32, "four colour rows, two propagate values, four list structures");
    for c in ok {
        let propagate = c.input_u32(2);
        assert!(propagate <= 1, "case {}: the port's bool takes propagate 0 and 1 only", c.index);
        let rgba_words: [u32; 4] = [0, 1, 2, 3].map(|k| word(&c.inputs[1], 4 * k));
        let rgba = rgba_words.map(f32::from_bits);
        let snan_row = rgba_words.iter().any(|&w| is_signalling(w));
        let kids = reached_children(c, 7);
        let mut tree = WidgetTree::new();
        let parent = tree.create(WidgetKind::Container);
        let handles: Vec<u64> = kids.iter().map(|_| tree.create(WidgetKind::Container)).collect();
        for &h in &handles {
            tree.add_child(parent, h);
        }
        tree.get_mut(parent).expect("parent").color = colour_floats(&c.inputs[0]);
        for (&i, &h) in kids.iter().zip(&handles) {
            tree.get_mut(h).expect("child").color = colour_floats(&c.inputs[i]);
        }
        tree.set_color(parent, rgba, propagate != 0).expect("parent exists");
        support::assert_untouched(c.index, "parent", &c.inputs[0], &c.outputs[0], 0x50..0x60);
        for (n, &i) in kids.iter().enumerate() {
            support::assert_untouched(c.index, "child", &c.inputs[i], &c.outputs[1 + n], 0x50..0x60);
        }
        let exe_parent = colour_words(&c.outputs[0]);
        let port_parent = tree.get(parent).expect("parent").color;
        for ch in 0..4 {
            assert!(
                same_bits(snan_row, exe_parent[ch], port_parent[ch].to_bits()),
                "case {} parent channel {ch}: exe {:#010x} port {:#010x}",
                c.index,
                exe_parent[ch],
                port_parent[ch].to_bits()
            );
        }
        for (n, &h) in handles.iter().enumerate() {
            let exe_kid = colour_words(&c.outputs[1 + n]);
            let port_kid = tree.get(h).expect("child").color;
            for ch in 0..4 {
                assert!(
                    same_bits(snan_row, exe_kid[ch], port_kid[ch].to_bits()),
                    "case {} child {} channel {ch}: exe {:#010x} port {:#010x}",
                    c.index,
                    n + 1,
                    exe_kid[ch],
                    port_kid[ch].to_bits()
                );
            }
        }
    }
}

/// `0x00627700`, the SetVisible core (`WidgetTree::set_visible`, `0x005B5850` binder). The exe stores the
/// low byte of the flag at the widget's `+0x20` and passes the whole dword to each child down its `+0xF0`
/// list. The port takes a bool, so the cases use the flags 0 and 1 the binder passes. Every case reads the
/// list of the cases' children (`child1..child3`, stopped at the first null) and checks the visible byte
/// at `+0x20` of the parent and of each child the exe reached.
#[test]
fn fn_00627700_set_visible() {
    let text = include_str!("fn_vectors/00627700.vec");
    let v = support::load(text, "0x00627700");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every row of the vectors returns");
    assert_eq!(ok.len(), 8, "the eight structure and flag cases");
    for c in ok {
        let flag = c.input_u32(1);
        assert!(flag <= 1, "case {}: the port's bool takes flags 0 and 1 only", c.index);
        // The exe's list: child1, child2, child3 in order, stopped at the first null input.
        let kids: Vec<usize> = [6usize, 7, 8].into_iter().take_while(|&i| !c.inputs[i].is_empty()).collect();
        let mut tree = WidgetTree::new();
        let parent = tree.create(WidgetKind::Container);
        let kid_handles: Vec<u64> = kids.iter().map(|_| tree.create(WidgetKind::Container)).collect();
        for &k in &kid_handles {
            tree.add_child(parent, k);
        }
        tree.get_mut(parent).expect("parent").visible = c.inputs[0][0x20] != 0;
        for (&i, &k) in kids.iter().zip(&kid_handles) {
            tree.get_mut(k).expect("child").visible = c.inputs[i][0x20] != 0;
        }
        tree.set_visible(parent, flag != 0);
        support::assert_untouched(c.index, "parent", &c.inputs[0], &c.outputs[0], 0x20..0x21);
        for (n, &i) in kids.iter().enumerate() {
            support::assert_untouched(c.index, "child", &c.inputs[i], &c.outputs[1 + n], 0x20..0x21);
        }
        assert_eq!(
            u8::from(tree.get(parent).expect("parent").visible),
            c.outputs[0][0x20],
            "case {} parent visible byte",
            c.index
        );
        for (n, &k) in kid_handles.iter().enumerate() {
            assert_eq!(
                u8::from(tree.get(k).expect("child").visible),
                c.outputs[1 + n][0x20],
                "case {} child {} visible byte",
                c.index,
                n + 1
            );
        }
    }
}
