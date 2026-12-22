//! Each test runs one function of `mercs2_formats::anim` on the inputs of the vectors file
//! `mercs2_probe fn-vectors` wrote from the exe's own bytes (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`)
//! and compares every captured output bit for bit.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// The cases that returned, and the others (the exe's `fault`, `limit`, `left` and `badstack` rows).
    pub fn split(v: &Vectors) -> (Vec<&Case>, Vec<&Case>) {
        v.cases.iter().partition(|c| c.end == End::Returned)
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    pub fn words(b: &[u8]) -> Vec<u32> {
        b.as_chunks::<4>().0.iter().map(|w| u32::from_le_bytes(*w)).collect()
    }
}

use mercs2_formats::anim::{
    fill_identity_transforms, fill_zero_floats, spline_endian_swap, spline_swap_count_prefix, spline_swap_step, spline_swap_typed,
    spline_swap_typed_run, spline_swap_value, spline_swap_word_run, spline_swap_words, wavelet_endian_swap, SplineSwapObject,
    WaveletBlockLayout, WaveletSwapObject,
};
use mercs2_formats::fn_vectors::End;
use support::{load, split, word, words};

/// Where the harness places the first buffer of a row, the `this` object, which the span functions write at
/// `+0` of their structure.
const THIS_ADDRESS: u32 = 0x0E00_0100;

/// The wavelet object's fields the block functions read, from the bytes of a `this` buffer.
fn layout(this: &[u8]) -> WaveletBlockLayout {
    WaveletBlockLayout {
        num_poses: word(this, 0x24),
        block_size: word(this, 0x28),
        block_count: word(this, 0x4C),
        quant_idx: word(this, 0x50),
        end_idx: word(this, 0x54),
        data: word(this, 0x58),
    }
}

#[test]
fn fn_009f4d70_wavelet_block_span() {
    let v = load(include_str!("fn_vectors/009f4d70.vec"), "0x009f4d70");
    let (ok, other) = split(&v);
    assert!(other.is_empty());
    let (mut last, mut inner) = (0, 0);
    for c in &ok {
        let this = &c.inputs[0];
        let l = layout(this);
        let index = c.input_u32(2);
        let span = l.block_span(index, &words(&c.inputs[1])).unwrap_or_else(|| panic!("row {}: None", c.index));
        // The structure starts as the harness's fill (0xCD); the function writes a word, a word and one byte.
        let mut want = [0xCDu8; 16];
        want[0..4].copy_from_slice(&span.start.to_le_bytes());
        want[4..8].copy_from_slice(&span.size.to_le_bytes());
        want[8] = span.misalignment;
        assert_eq!(c.outputs[0], want, "row {}", c.index);
        if index == l.block_count.wrapping_sub(1) {
            last += 1;
        } else {
            inner += 1;
        }
    }
    assert!(last > 3 && inner > 50, "last {last} inner {inner}");
}

#[test]
fn fn_009f4d30_wavelet_blocks_read_at() {
    let v = load(include_str!("fn_vectors/009f4d30.vec"), "0x009f4d30");
    let (ok, other) = split(&v);
    let (mut threes, mut fours) = (0, 0);
    for c in &ok {
        let this = &c.inputs[0];
        let duration = f32::from_bits(word(this, 0x0C));
        let got = layout(this).blocks_read_at(c.input_f32(1), duration);
        assert_eq!(got, Some(c.output_u32(0)), "row {}", c.index);
        if c.output_u32(0) == 4 {
            fours += 1;
        } else {
            threes += 1;
        }
    }
    assert!(threes > 20 && fours > 5, "threes {threes} fours {fours}");
    // The rows that did not return are the block size 0 rows: `div esi` faults (a row the emulator
    // reports as `limit` is one where it did not stop at the fault).
    assert!(!other.is_empty());
    for c in &other {
        let this = &c.inputs[0];
        let duration = f32::from_bits(word(this, 0x0C));
        assert_eq!(word(this, 0x28), 0, "row {} did not return with a block size", c.index);
        assert_eq!(layout(this).blocks_read_at(c.input_f32(1), duration), None, "row {}", c.index);
    }
}

#[test]
fn fn_009f4dd0_wavelet_sample_spans() {
    let v = load(include_str!("fn_vectors/009f4dd0.vec"), "0x009f4dd0");
    let (ok, other) = split(&v);
    let mut four = 0;
    for c in &ok {
        let this = &c.inputs[0];
        let l = layout(this);
        let mode = c.input_u32(4);
        let offsets = words(&c.inputs[1]);
        let got = l
            .sample_spans(c.input_f32(2), f32::from_bits(word(this, 0x0C)), mode, &offsets)
            .unwrap_or_else(|| panic!("row {}: None", c.index));
        // The structure starts as the harness's fill (0xCD); word 0 is the object's address, which
        // is where the harness put the object ([`THIS_ADDRESS`]).
        let mut want = [0xCDu8; 0x40];
        want[0..4].copy_from_slice(&THIS_ADDRESS.to_le_bytes());
        want[4..8].copy_from_slice(&got.header_size.to_le_bytes());
        want[0xC..0x10].copy_from_slice(&got.data.to_le_bytes());
        want[0x10..0x14].copy_from_slice(&got.quant_start.to_le_bytes());
        want[0x18..0x1C].copy_from_slice(&got.first.start.to_le_bytes());
        want[0x1C..0x20].copy_from_slice(&got.first.size.to_le_bytes());
        want[0x20] = got.first.misalignment;
        assert_eq!(got.second.is_some(), mode == 4, "row {}", c.index);
        if let Some(s) = got.second {
            want[0x24..0x28].copy_from_slice(&s.start.to_le_bytes());
            want[0x28..0x2C].copy_from_slice(&s.size.to_le_bytes());
            want[0x2C] = s.misalignment;
            four += 1;
        }
        assert_eq!(c.outputs[0].as_slice(), &want[..], "row {}", c.index);
    }
    assert!(four > 20);
    // The other rows did not return: block size 0 (`div`), mode 4 with no blocks (`div`), or a block
    // index past the 16-entry table (numPoses 0 makes the frame 0xFFFFFFFE: an unmapped read). The port
    // returns `None` on each. (The emulator reports some of the divisions as `limit`.)
    assert!(!other.is_empty());
    for c in &other {
        let this = &c.inputs[0];
        let l = layout(this);
        assert!(matches!(c.end, End::Fault | End::Limit), "row {} ended {:?}", c.index, c.end);
        let got = l.sample_spans(c.input_f32(2), f32::from_bits(word(this, 0x0C)), c.input_u32(4), &words(&c.inputs[1]));
        assert_eq!(got, None, "row {}", c.index);
    }
}

#[test]
fn fn_009f4e50_wavelet_max_sample_buffer() {
    let v = load(include_str!("fn_vectors/009f4e50.vec"), "0x009f4e50");
    let (ok, other) = split(&v);
    assert!(other.is_empty());
    let mut nonzero = 0;
    for c in &ok {
        let got = layout(&c.inputs[0]).max_sample_buffer(&words(&c.inputs[1]));
        assert_eq!(got, Some(c.output_u32(0) as i32), "row {}", c.index);
        nonzero += usize::from(c.output_u32(0) != 0);
    }
    assert!(nonzero > 50);
}

#[test]
fn fn_009f4f50_fill_zero_floats() {
    let v = load(include_str!("fn_vectors/009f4f50.vec"), "0x009f4f50");
    let (ok, other) = split(&v);
    assert!(other.is_empty());
    for c in &ok {
        // the harness's fill (0xCD) as floats: sixteen floats and a 0x20-byte guard
        let mut dst = [f32::from_bits(0xCDCD_CDCD); 24];
        fill_zero_floats(&mut dst, c.input_u32(2));
        let want: Vec<u8> = dst.iter().flat_map(|f| f.to_bits().to_le_bytes()).collect();
        assert_eq!(c.outputs[0], want, "row {}", c.index);
    }
}

#[test]
fn fn_009f5460_fill_identity_transforms() {
    let v = load(include_str!("fn_vectors/009f5460.vec"), "0x009f5460");
    let (ok, other) = split(&v);
    assert!(other.is_empty());
    for c in &ok {
        // the harness's fill (0xCD) as floats, eight transforms and a 0x20-byte guard
        let mut dst = [[f32::from_bits(0xCDCD_CDCD); 12]; 8];
        fill_identity_transforms(&mut dst, c.input_u32(2));
        let mut want: Vec<u8> = dst.iter().flatten().flat_map(|f| f.to_bits().to_le_bytes()).collect();
        want.extend_from_slice(&[0xCD; 0x20]);
        assert_eq!(c.outputs[0], want, "row {}", c.index);
    }
}

#[test]
fn fn_009f4fe0_wavelet_endian_swap() {
    let v = load(include_str!("fn_vectors/009f4fe0.vec"), "0x009f4fe0");
    let (ok, other) = split(&v);
    assert!(other.is_empty());
    let mut swapped_rows = 0;
    let mut block_rows = 0;
    for c in &ok {
        let this = &c.inputs[0];
        let obj = WaveletSwapObject {
            num_transform_tracks: word(this, 0x10) as i32,
            num_float_tracks: word(this, 0x14) as i32,
            offset_idx: word(this, 0x34),
            scale_idx: word(this, 0x38),
            static_mask_idx: word(this, 0x40) as i32,
            static_dofs_idx: word(this, 0x44),
            block_table_idx: word(this, 0x48),
            num_blocks: word(this, 0x4C),
        };
        let mut data = c.inputs[1].clone();
        assert_eq!(wavelet_endian_swap(&obj, &mut data), Some(()), "row {}", c.index);
        assert_eq!(data, c.outputs[0], "row {}", c.index);
        swapped_rows += usize::from(data != c.inputs[1]);
        block_rows += usize::from(data != c.inputs[1] && obj.num_blocks > 0 && obj.static_mask_idx == 4);
    }
    assert!(swapped_rows > 50 && block_rows > 30, "{swapped_rows} rows changed the buffer, {block_rows} with blocks");
}

/// The cursor cell of a spline run function: the harness puts the cursor 2 bytes into the data buffer;
/// the base must be 16-aligned for the port's offsets to round as the exe's addresses do.
fn base_of(cursor_word: u32) -> u32 {
    let base = cursor_word.wrapping_sub(2);
    assert_eq!(base % 16, 0, "the data buffer is not 16-aligned");
    base
}

#[test]
fn fn_009f64f0_spline_swap_value() {
    let v = load(include_str!("fn_vectors/009f64f0.vec"), "0x009f64f0");
    let (ok, other) = split(&v);
    assert!(other.is_empty());
    let mut changed = [0usize; 6];
    for c in &ok {
        let kind = c.input_u32(0);
        let mut buf = c.inputs[1].clone();
        assert_eq!(spline_swap_value(kind, &mut buf, 0), Some(()), "row {}", c.index);
        assert_eq!(buf, c.outputs[0], "row {}", c.index);
        changed[kind as usize] += usize::from(buf != c.inputs[1]);
    }
    assert!(changed[0] > 0 && changed[2] > 0 && changed[5] > 0, "{changed:?}");
    assert_eq!([changed[1], changed[3], changed[4]], [0, 0, 0]);
}

#[test]
fn fn_009f7590_spline_swap_step() {
    let v = load(include_str!("fn_vectors/009f7590.vec"), "0x009f7590");
    let (ok, other) = split(&v);
    assert!(other.is_empty());
    for c in &ok {
        let base = base_of(word(&c.inputs[1], 0));
        let mut data = c.inputs[2].clone();
        let mut cursor = 2u32;
        assert_eq!(spline_swap_step(c.input_u32(0), &mut data, &mut cursor), Some(()), "row {}", c.index);
        assert_eq!(data, c.outputs[1], "row {}", c.index);
        assert_eq!(word(&c.outputs[0], 0), base.wrapping_add(cursor), "row {}", c.index);
    }
}

#[test]
fn fn_009f75f0_spline_swap_count_prefix() {
    let v = load(include_str!("fn_vectors/009f75f0.vec"), "0x009f75f0");
    let (ok, other) = split(&v);
    assert!(other.is_empty());
    let mut counted = 0;
    for c in &ok {
        let base = base_of(word(&c.inputs[1], 0));
        let mut data = c.inputs[2].clone();
        let mut cursor = 2u32;
        let got = spline_swap_count_prefix(c.input_u32(0) as u8, &mut data, &mut cursor);
        assert_eq!(got, Some(c.output_u32(0) as i32), "row {}", c.index);
        assert_eq!(word(&c.outputs[1], 0), base.wrapping_add(cursor), "row {}", c.index);
        assert_eq!(data, c.outputs[2], "row {}", c.index);
        counted += usize::from(c.output_u32(0) as i32 != -1);
    }
    assert!(counted > 20);
}

#[test]
fn fn_009f7620_spline_swap_words() {
    let v = load(include_str!("fn_vectors/009f7620.vec"), "0x009f7620");
    let (ok, other) = split(&v);
    assert!(other.is_empty());
    for c in &ok {
        let base = base_of(word(&c.inputs[3], 0));
        let mut data = c.inputs[4].clone();
        let mut cursor = 2u32;
        let got = spline_swap_words(c.input_u32(0) as u8, c.input_u32(1) as i32, c.input_u32(2), &mut data, &mut cursor);
        assert_eq!(got, Some(()), "row {}", c.index);
        assert_eq!(word(&c.outputs[0], 0), base.wrapping_add(cursor), "row {}", c.index);
        assert_eq!(data, c.outputs[1], "row {}", c.index);
    }
}

#[test]
fn fn_009f6510_spline_swap_typed() {
    let v = load(include_str!("fn_vectors/009f6510.vec"), "0x009f6510");
    let (ok, other) = split(&v);
    assert!(other.is_empty());
    for c in &ok {
        let base = base_of(word(&c.inputs[3], 0));
        let mut data = c.inputs[4].clone();
        let mut cursor = 2u32;
        let got = spline_swap_typed(c.input_u32(0) as u8, c.input_u32(1) as i32, c.input_u32(2), &mut data, &mut cursor);
        assert_eq!(got, Some(()), "row {}", c.index);
        assert_eq!(word(&c.outputs[0], 0), base.wrapping_add(cursor), "row {}", c.index);
        assert_eq!(data, c.outputs[1], "row {}", c.index);
    }
}

/// A run function whose count prefix comes from the data: the rows that did not return went outside the
/// buffer (`fault`), where the port returns `None`.
fn check_run(function: &str, text: &str, data_index: usize, run: impl Fn(u8, u32, &mut [u8], &mut u32) -> Option<()>) {
    let v = load(text, function);
    let (ok, other) = split(&v);
    let mut moved = 0;
    for c in &ok {
        let base = base_of(word(&c.inputs[2], 0));
        let mut data = c.inputs[data_index].clone();
        let mut cursor = 2u32;
        assert_eq!(run(c.input_u32(0) as u8, c.input_u32(1), &mut data, &mut cursor), Some(()), "row {}", c.index);
        assert_eq!(word(&c.outputs[0], 0), base.wrapping_add(cursor), "row {}", c.index);
        assert_eq!(data, c.outputs[1], "row {}", c.index);
        moved += usize::from(data != c.inputs[data_index]);
    }
    assert!(moved > 100, "{moved} rows changed the data");
    for c in &other {
        assert_eq!(c.end, End::Fault, "row {} ended {:?}", c.index, c.end);
        let mut data = c.inputs[data_index].clone();
        let mut cursor = 2u32;
        assert_eq!(run(c.input_u32(0) as u8, c.input_u32(1), &mut data, &mut cursor), None, "row {}", c.index);
    }
}

#[test]
fn fn_009f78e0_spline_swap_word_run() {
    check_run("0x009f78e0", include_str!("fn_vectors/009f78e0.vec"), 3, spline_swap_word_run);
}

#[test]
fn fn_009f7920_spline_swap_typed_run() {
    check_run("0x009f7920", include_str!("fn_vectors/009f7920.vec"), 3, spline_swap_typed_run);
}

fn spline_object(this: &[u8]) -> SplineSwapObject {
    SplineSwapObject {
        num_transform_tracks: word(this, 0x10) as i32,
        num_float_tracks: word(this, 0x14) as i32,
        num_blocks: word(this, 0x28) as i32,
        stream_idx: word(this, 0x30),
        needs_swap: word(this, 0x7C),
    }
}

#[test]
fn fn_009f7ad0_spline_endian_swap() {
    let v = load(include_str!("fn_vectors/009f7ad0.vec"), "0x009f7ad0");
    let (ok, other) = split(&v);
    let (mut changed, mut hand_laid) = (0, 0);
    for c in &ok {
        let this = &c.inputs[0];
        assert_eq!(word(this, 0x70) % 16, 0, "row {}: the data buffer is not 16-aligned", c.index);
        let mut data = c.inputs[2].clone();
        assert_eq!(spline_endian_swap(&spline_object(this), &words(&c.inputs[1]), &mut data), Some(()), "row {}", c.index);
        assert_eq!(data, c.outputs[0], "row {}", c.index);
        changed += usize::from(data != c.inputs[2]);
        // rows 10..=17 are the hand-laid headers that vary the value kind and the flags: each swaps something
        if (10..=17).contains(&c.index) {
            assert_ne!(data, c.inputs[2], "row {} swapped nothing", c.index);
            hand_laid += 1;
        }
    }
    // the hand-laid cases (the generated ones fault or run out of steps before they return)
    assert_eq!(hand_laid, 8);
    assert!(changed >= 11, "{changed} rows changed the data");
    let (mut faults, mut limits) = (0, 0);
    for c in &other {
        match c.end {
            End::Fault => {
                let mut data = c.inputs[2].clone();
                assert_eq!(spline_endian_swap(&spline_object(&c.inputs[0]), &words(&c.inputs[1]), &mut data), None, "row {}", c.index);
                faults += 1;
            }
            // the step limit: a run count the exe was still working through
            End::Limit => limits += 1,
            other => panic!("row {} ended {other:?}", c.index),
        }
    }
    assert!(faults > 20, "{faults} fault rows, {limits} limit rows");
}
