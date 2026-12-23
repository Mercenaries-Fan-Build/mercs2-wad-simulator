//! The job render_foliage's functions in `mercs2_formats` against the exe's own bytes: each test reads the vectors file
//! that `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the
//! same inputs to the port's item, and compares what the exe captured bit for bit.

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

    /// `N` f32 words of an input buffer.
    pub fn floats<const N: usize>(buf: &[u8]) -> [f32; N] {
        std::array::from_fn(|i| f32::from_le_bytes(buf[4 * i..4 * i + 4].try_into().expect("four bytes")))
    }
}

use mercs2_formats::foliage::Precision;
use support::{floats, load, returned};

/// The exe's tree object (`0x1A0` bytes: the root frame at `+0`, the three bit sizes at `+0x30..+0x3C`, the x/y/z width tables at
/// `+0x3C`, `+0x90`, `+0xE4`, the axis widths at `+0x138`, the axis by depth at `+0x144`) and its bit stream as the port's
/// [`mercs2_formats::foliage::Tree`]: the three width tables are the port's `levels[depth * 3 + k]`.
fn tree_of(tree: &[u8], bits: &[u8]) -> mercs2_formats::foliage::Tree {
    let w = |off: usize| u32::from_le_bytes(tree[off..off + 4].try_into().expect("four bytes"));
    mercs2_formats::foliage::Tree {
        bits: bits.to_vec(),
        bit_count: (bits.len() * 8) as u32,
        root_min: [0.0; 3],
        root_max: [0.0; 3],
        root: [0, 0, 0, 0, 0, w(0x30), w(0x34), w(0x38)],
        levels: (0..63).map(|i| w(0x3c + (i % 3) * 0x54 + (i / 3) * 4)).collect(),
        leaf_words: [w(0x138), w(0x13c), w(0x140)],
        axes: (0..21).map(|d| w(0x144 + d * 4)).collect(),
    }
}

/// A 0x30-byte frame as the port's [`mercs2_formats::foliage::Cursor`].
fn cursor_of(frame: &[u8]) -> mercs2_formats::foliage::Cursor {
    let w = |off: usize| u32::from_le_bytes(frame[off..off + 4].try_into().expect("four bytes"));
    let f = |off: usize| f32::from_bits(w(off));
    mercs2_formats::foliage::Cursor {
        min: [f(0), f(4), f(8)],
        max: [f(12), f(16), f(20)],
        depth: w(0x18),
        leaves: w(0x1c),
        shallow_leaves: w(0x20),
        last_splits: w(0x24),
        upper_bits: w(0x28),
        bit: w(0x2c),
    }
}

/// An exe output buffer of 16-byte vertices as `[f32; 4]`s.
fn vertices(buf: &[u8]) -> Vec<[f32; 4]> {
    buf.as_chunks::<16>().0.iter().map(|v| floats::<4>(v)).collect()
}

/// The bits of every vertex, for an exact comparison (a float compare would equate -0 and 0).
fn vertex_bits(v: &[[f32; 4]]) -> Vec<[u32; 4]> {
    v.iter().map(|p| p.map(f32::to_bits)).collect()
}

/// `0x004A2C10`, `Tree::clear_leaf_flags` with mask 4 (foliage.rs): clears flag bit 4 of every leaf under a node, the exe
/// recursing through its own split `0x49FD70` (slot body from the dump) and 4-bit write `0x49F900`. All 15 cases returned
/// (the balanced shapes of 1 to 16 leaves, and bit streams of all ones and all zeros). Compared: the whole 0x90-byte bit
/// stream afterwards, bit for bit.
#[test]
fn fn_004a2c10_clear_leaf_flag_4() {
    let v = load(include_str!("fn_vectors/004a2c10.vec"), "0x004a2c10");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (15, 0));
    let mut changed = 0;
    for c in ok {
        let mut tree = tree_of(&c.inputs[1], &c.inputs[2]);
        tree.clear_leaf_flags(&cursor_of(&c.inputs[0]), 4).expect("the shape reads inside its stream");
        assert_eq!(tree.bits, c.outputs[0], "case {}: the bit streams differ", c.index);
        changed += (tree.bits != c.inputs[2]) as usize;
    }
    assert!(changed > 5, "the vectors change the stream: {changed}");
}

/// `0x004A2D80`, `Tree::clear_leaf_flags` (foliage.rs): clears the mask bits of every leaf's flags under a node, the owner's
/// `+0x18` being the tree. All 18 cases returned (the same shapes, masks 0, 1, 2, 4, 15 and words with the high bits set).
/// Compared: the whole 0x90-byte bit stream afterwards, bit for bit.
#[test]
fn fn_004a2d80_clear_leaf_flags() {
    let v = load(include_str!("fn_vectors/004a2d80.vec"), "0x004a2d80");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (18, 0));
    let mut changed = 0;
    for c in ok {
        let mut tree = tree_of(&c.inputs[3], &c.inputs[4]);
        tree.clear_leaf_flags(&cursor_of(&c.inputs[0]), c.input_u32(2)).expect("the shape reads inside its stream");
        assert_eq!(tree.bits, c.outputs[0], "case {}: the bit streams differ", c.index);
        changed += (tree.bits != c.inputs[4]) as usize;
    }
    assert!(changed > 5, "the vectors change the stream: {changed}");
}

/// `Tree::emit_leaf_strips` with planes against the vectors of `0x49FF10` run under one x87 control word: all 26 cases,
/// comparing the returned output pointer (as a vertex index) and the whole 1792-byte output buffer, bit for bit.
fn culled_walk(text: &str, cw: &str, precision: Precision) {
    let v = load(text, "0x0049ff10");
    assert_eq!(v.header("fpu_cw"), Some(cw));
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (26, 0));
    let (mut drawn, mut empty) = (0, 0);
    for c in ok {
        let tree = tree_of(&c.inputs[2], &c.inputs[4]);
        let root = cursor_of(&c.inputs[2][..0x30]);
        let flat: [f32; 32] = floats(&c.inputs[3]);
        let planes: [[f32; 8]; 4] = std::array::from_fn(|p| std::array::from_fn(|k| flat[p * 8 + k]));
        let mut out = vertices(&c.inputs[5]);
        let (outp, limit) = (c.input_u32(0), c.input_u32(1));
        let end = tree.emit_leaf_strips(&root, precision, Some(&planes), &mut out, 0, ((limit - outp) / 16) as usize).expect("the shape reads inside its stream");
        let want_end = ((c.output_u32(0) - outp) / 16) as usize;
        assert_eq!(end, want_end, "case {}: exe ends at vertex {want_end}, port at {end}", c.index);
        let want = vertices(&c.outputs[1]);
        assert_eq!(vertex_bits(&out), vertex_bits(&want), "case {}: the output buffers differ", c.index);
        drawn += end / 6;
        empty += (end == 0) as usize;
    }
    assert!(drawn > 20 && empty > 0, "the vectors draw leaves and cull whole trees: {drawn} {empty}");
}

/// `0x0049FF10`, `Tree::emit_leaf_strips` with planes (foliage.rs), on the thread that runs it (job 12 on the worker, x87
/// control word `0x007F`): the box classes (`0x49FA60`: wholly inside draws the subtree through `0x4A0090`, straddling
/// splits, outside skips), the walk order, the limit, the split (`0x49FD70`) and the leaf read (`0x49F700`).
#[test]
fn fn_0049ff10_culled_walk() {
    culled_walk(include_str!("fn_vectors/0049ff10.vec"), "0x007f", Precision::Single);
}

/// The same cases under the main thread's word `0x027F`, the precision the entity walk `0x4A28F0` has when it calls the
/// split `0x49FD70` and the leaf read `0x49F700`.
#[test]
fn fn_0049ff10_main_culled_walk_at_027f() {
    culled_walk(include_str!("fn_vectors/0049ff10_main.vec"), "0x027f", Precision::Double);
}

/// `Tree::emit_leaf_strips` without planes against the vectors of `0x4A0090` run under one x87 control word. All 20 cases;
/// the shapes are balanced trees of 1 to 4 levels with 1 to 16 leaves, the limit at vertex 84 cuts the 16-leaf ones, and
/// flags with bit 1 clear skip a leaf. Compared: the returned output pointer (as a vertex index) and the whole 1792-byte
/// output buffer, bit for bit.
fn unculled_walk(text: &str, cw: &str, precision: Precision) {
    let v = load(text, "0x004a0090");
    assert_eq!(v.header("fpu_cw"), Some(cw));
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (20, 0));
    let mut drawn = 0;
    for c in ok {
        let tree = tree_of(&c.inputs[3], &c.inputs[4]);
        let root = cursor_of(&c.inputs[0]);
        let mut out = vertices(&c.inputs[5]);
        let (outp, limit) = (c.input_u32(1), c.input_u32(2));
        let end = tree.emit_leaf_strips(&root, precision, None, &mut out, 0, ((limit - outp) / 16) as usize).expect("the shape reads inside its stream");
        let want_end = ((c.output_u32(0) - outp) / 16) as usize;
        assert_eq!(end, want_end, "case {}: exe ends at vertex {want_end}, port at {end}", c.index);
        let want = vertices(&c.outputs[1]);
        assert_eq!(vertex_bits(&out), vertex_bits(&want), "case {}: the output buffers differ", c.index);
        drawn += end / 6;
    }
    assert!(drawn > 20, "the vectors draw leaves: {drawn}");
}

/// `0x004A0090`, `Tree::emit_leaf_strips` without planes (foliage.rs), on the thread that runs it (control word `0x007F`),
/// with its split `0x49FD70` and leaf read `0x49F700` (their SecuROM slot bodies run from the memory dump).
#[test]
fn fn_004a0090_leaf_strips() {
    unculled_walk(include_str!("fn_vectors/004a0090.vec"), "0x007f", Precision::Single);
}

/// The same cases under the main thread's word `0x027F`: the split and leaf read as the entity walk `0x4A28F0` has them.
#[test]
fn fn_004a0090_main_split_and_leaf_at_at_027f() {
    unculled_walk(include_str!("fn_vectors/004a0090_main.vec"), "0x027f", Precision::Double);
}

/// `0x0049F900`, `write_tree_flags` (foliage.rs): the 4-bit field write into the tree's bit stream. All 620 cases returned
/// (no branch: every instruction runs in every case). Compared: the whole 0x40-byte buffer after the call, bit for bit,
/// with the value unmasked as the exe takes it.
#[test]
fn fn_0049f900_write_tree_flags() {
    use mercs2_formats::foliage::write_tree_flags;
    let v = load(include_str!("fn_vectors/0049f900.vec"), "0x0049f900");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (620, 0));
    for c in ok {
        let mut bits = c.inputs[1].clone();
        let (bit, value) = (c.input_u32(0), c.input_u32(2));
        write_tree_flags(&mut bits, bit, value).expect("the buffer holds both words");
        assert_eq!(bits, c.outputs[0], "case {}: bit {bit} value {value:#x}", c.index);
    }
}

/// `0x004A42B0`, `flag_word_masks_to_two` (foliage.rs): bit 0 clear and the bits under the global mask exactly 2. All 425
/// cases returned; each exit (bit 0 set, mask compare not 2, both pass) is reached. Compared: eax.
#[test]
fn fn_004a42b0_flag_word_masks_to_two() {
    use mercs2_formats::foliage::flag_word_masks_to_two;
    let v = load(include_str!("fn_vectors/004a42b0.vec"), "0x004a42b0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (425, 0));
    let mut ones = 0;
    for c in ok {
        let (mask, flags) = (c.input_u32(0), c.input_u32(1));
        let got = flag_word_masks_to_two(flags, mask);
        ones += got as usize;
        assert_eq!(got as u32, c.output_u32(0), "case {}: flags {flags:#x} mask {mask:#x}", c.index);
    }
    assert!(ones >= 1, "the vectors reach the true exit: {ones}");
}

/// `0x004A4470`, `half_to_f32_bits` (foliage.rs): an IEEE half to f32 bits. All 3884 cases returned; the cases reach the
/// zero, subnormal, infinity, NaN and normal paths. Compared: xmm0 (low 32 bits) and the word the exe stores at
/// `0x00E90AF8`, both against the port's bits.
#[test]
fn fn_004a4470_half_to_f32_bits() {
    use mercs2_formats::foliage::half_to_f32_bits;
    let v = load(include_str!("fn_vectors/004a4470.vec"), "0x004a4470");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (3884, 0));
    for c in ok {
        let h = c.input_u32(0) as u16;
        let got = half_to_f32_bits(h);
        assert_eq!(got, c.output_u32(0), "case {}: half {h:#06x}: exe xmm0 {:#010x} port {got:#010x}", c.index, c.output_u32(0));
        assert_eq!(got, c.output_u32(1), "case {}: half {h:#06x}: exe global {:#010x} port {got:#010x}", c.index, c.output_u32(1));
    }
}

/// `0x004A4530`, `f32_bits_to_half` (foliage.rs): f32 bits to an IEEE half, through the SecuROM slot `0x244FBBC` (body
/// `0x500282`, run from the memory dump). All 3029 cases returned. Compared: ax, the half the function returns; the upper
/// half of eax is the leftover mantissa on the underflow exit and is not part of the result.
#[test]
fn fn_004a4530_f32_bits_to_half() {
    use mercs2_formats::foliage::f32_bits_to_half;
    let v = load(include_str!("fn_vectors/004a4530.vec"), "0x004a4530");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (3029, 0));
    for c in ok {
        let x = c.input_u32(0);
        let got = f32_bits_to_half(x);
        let want = c.output_u32(0) as u16;
        assert_eq!(got, want, "case {}: f32 {x:#010x}: exe {want:#06x} port {got:#06x}", c.index);
    }
}

/// `0x004A2E70`, `any_point_within_radius_sq` (foliage.rs): any of n points within the squared radius of a position.
/// Every case returned; the cases reach the n <= 0 exit, the loop running out, and a hit on the first, a later and the
/// last point (the spec's header names each). Compared: al (bit 0..7 of eax) against the port's bool; the high bytes of
/// eax are the caller's leftovers and are not compared.
#[test]
fn fn_004a2e70_any_point_within_radius_sq() {
    use mercs2_formats::foliage::any_point_within_radius_sq;
    let v = load(include_str!("fn_vectors/004a2e70.vec"), "0x004a2e70");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (593, 0));
    let mut hits = 0;
    for c in ok {
        let pos: [f32; 3] = floats(&c.inputs[0][..12]);
        let n = c.input_u32(1) as i32;
        let r2 = f32::from_le_bytes(c.inputs[2][0x6d8..0x6dc].try_into().expect("four bytes"));
        let pts: [f32; 64] = floats(&c.inputs[3]);
        let points: Vec<[f32; 4]> = (0..16).map(|i| [pts[i * 4], pts[i * 4 + 1], pts[i * 4 + 2], pts[i * 4 + 3]]).collect();
        let got = any_point_within_radius_sq(pos, r2, &points, n);
        let want = c.output_u32(0) & 0xff;
        hits += want as usize;
        assert_eq!(got as u32, want, "case {}: exe {want} port {got}", c.index);
    }
    assert!(hits > 20, "the vectors reach the hit exit: {hits}");
}
