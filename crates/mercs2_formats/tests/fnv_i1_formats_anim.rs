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
}

use mercs2_formats::anim::{
    delta_endian_swap, evaluation_key_check, fill_identity_transforms, interleaved_pose_part_count, interleaved_pose_size, mask_counts, InterleavedHeader,
    mask_dynamic_counts, mask_dynamic_counts_with_floats, DeltaBlockLayout, DeltaSwapObject,
};
use support::{load, split, word};

/// Where the harness places the first buffer of a row, the `this` object, which the span functions write at
/// `+0` of their structure (the first word of every captured structure in the two vectors files).
const THIS_ADDRESS: u32 = 0x0E00_0100;

/// The delta object's fields the block functions read, from the bytes of a `this` buffer.
fn layout(this: &[u8]) -> DeltaBlockLayout {
    DeltaBlockLayout {
        num_poses: word(this, 0x24),
        block_size: word(this, 0x28),
        quant_idx: word(this, 0x40),
        total_block_size: word(this, 0x58),
        last_block_size: word(this, 0x5C),
        data: word(this, 0x60),
    }
}

/// The interleaved object's fields the samplers read, from the bytes of a `this` buffer.
fn interleaved(this: &[u8]) -> InterleavedHeader {
    InterleavedHeader {
        duration: f32::from_bits(word(this, 0x0C)),
        num_transform_tracks: word(this, 0x10) as i32,
        num_float_tracks: word(this, 0x14) as i32,
        transforms: word(this, 0x24),
        transform_count: word(this, 0x28) as i32,
        floats: word(this, 0x2C),
        float_count: word(this, 0x30) as i32,
    }
}

/// The little-endian floats of a buffer, as the exe's memory holds them.
fn floats_of(bytes: &[u8]) -> Vec<f32> {
    bytes.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect()
}

/// A row is a signalling-NaN row when a float input is one (exponent all ones, mantissa non-zero, its
/// top bit clear). A real x87 quiets such a NaN where it loads it, which the harness's emulator does
/// not, so on those rows only the top mantissa bit of a NaN output is set on both sides before they
/// are compared (the working agreement's rule for the signalling NaN; main, 2026-12-21).
fn snan_row(inputs: &[&[u8]]) -> bool {
    inputs
        .iter()
        .flat_map(|b| b.as_chunks::<4>().0.iter())
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .any(|w| w & 0x7F80_0000 == 0x7F80_0000 && w & 0x007F_FFFF != 0 && w & 0x0040_0000 == 0)
}

/// Whether the exe's float bits and the port's are the same value. Besides equal bits, two NaN
/// allowances: on a signalling-NaN row both sides are quieted first (above); and the exe's
/// `0xFFC00000`, which every x86 operation gives for an invalid operation, equals the `0x7FC00000`
/// this arm64 machine gives for the same Rust (main, 2026-12-22; on an x86-64 machine the Rust gives
/// the exe's value). No other NaN payload or sign is loosened.
fn same_float_bits(exe: u32, port: u32, snan_row: bool) -> bool {
    let quiet = |b: u32| if snan_row && b & 0x7F80_0000 == 0x7F80_0000 && b & 0x007F_FFFF != 0 { b | 0x0040_0000 } else { b };
    quiet(exe) == quiet(port) || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
}

fn assert_floats_agree(exe: &[u8], port: &[f32], snan: bool, row: u32) {
    assert_eq!(exe.len(), port.len() * 4, "row {row}: output length");
    for (i, (e, p)) in exe.as_chunks::<4>().0.iter().zip(port).enumerate() {
        let e = u32::from_le_bytes([e[0], e[1], e[2], e[3]]);
        assert!(same_float_bits(e, p.to_bits(), snan), "row {row} float {i}: exe {e:#010x} port {:#010x}", p.to_bits());
    }
}

#[test]
fn fn_009f0f80_interleaved_frame_count() {
    let v = load(include_str!("fn_vectors/009f0f80.vec"), "0x009f0f80");
    let (ok, other) = split(&v);
    for c in &ok {
        assert_eq!(interleaved(&c.inputs[0]).frame_count(), Some(c.output_u32(0) as i32), "row {}", c.index);
    }
    assert!(!other.is_empty());
    // the rows that did not return divide by zero or INT_MIN by -1 (the emulator reports some `idiv`
    // faults as `limit`)
    for c in &other {
        assert_eq!(interleaved(&c.inputs[0]).frame_count(), None, "row {}", c.index);
    }
}

#[test]
fn fn_009f11b0_interleaved_pose_spans() {
    let v = load(include_str!("fn_vectors/009f11b0.vec"), "0x009f11b0");
    let (ok, other) = split(&v);
    for c in &ok {
        let h = interleaved(&c.inputs[0]);
        let got = h.pose_spans(c.input_f32(1)).unwrap_or_else(|| panic!("row {}: None", c.index));
        let out = &c.outputs[0];
        // word 0 is the object's address, where the harness puts it
        let mut want = [0xCDu8; 0x40];
        want[0..4].copy_from_slice(&THIS_ADDRESS.to_le_bytes());
        want[4..8].copy_from_slice(&got.header_size.to_le_bytes());
        let mut next = 0xC;
        if let Some((addr, size)) = got.transforms {
            want[0xC..0x10].copy_from_slice(&addr.to_le_bytes());
            want[0x10..0x14].copy_from_slice(&size.to_le_bytes());
            next = 0x18;
        }
        if let Some(s) = got.floats {
            want[next..next + 4].copy_from_slice(&s.start.to_le_bytes());
            want[next + 4..next + 8].copy_from_slice(&s.size.to_le_bytes());
            want[next + 8] = s.misalignment;
        }
        assert_eq!(out.as_slice(), &want[..], "row {}", c.index);
    }
    assert!(!other.is_empty());
    for c in &other {
        assert_eq!(interleaved(&c.inputs[0]).pose_spans(c.input_f32(1)), None, "row {}", c.index);
    }
}

#[test]
fn fn_009f0fd0_interleaved_sample_floats() {
    let v = load(include_str!("fn_vectors/009f0fd0.vec"), "0x009f0fd0");
    let (ok, other) = split(&v);
    let mut compared = 0;
    for c in &ok {
        let (this, heap, idx) = (&c.inputs[0], &c.inputs[1], &c.inputs[3]);
        let snan = snan_row(&[&this[12..16], heap, &c.inputs[2]]);
        let indices: Vec<i16> = idx.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b)).collect();
        let mut out = [f32::from_bits(0xCDCD_CDCD); 8];
        let got = interleaved(this).sample_floats(&floats_of(heap), c.input_f32(2), &indices, c.input_u32(4), &mut out);
        assert_eq!(got, Some(()), "row {}", c.index);
        assert_floats_agree(&c.outputs[0], &out, snan, c.index);
        compared += 1;
    }
    assert!(compared > 100);
    // rows that did not return: the frame count divides by zero, or a float is read outside the buffer
    assert!(!other.is_empty());
    for c in &other {
        let (this, heap, idx) = (&c.inputs[0], &c.inputs[1], &c.inputs[3]);
        let indices: Vec<i16> = idx.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b)).collect();
        let mut out = [f32::from_bits(0xCDCD_CDCD); 8];
        let got = interleaved(this).sample_floats(&floats_of(heap), c.input_f32(2), &indices, c.input_u32(4), &mut out);
        assert_eq!(got, None, "row {}", c.index);
    }
}

#[test]
fn fn_009f1270_interleaved_sample_tracks() {
    let v = load(include_str!("fn_vectors/009f1270.vec"), "0x009f1270");
    let (ok, other) = split(&v);
    let mut compared = 0;
    let mut outside = 0;
    for c in &ok {
        let (this, heap, idx) = (&c.inputs[0], &c.inputs[1], &c.inputs[3]);
        let snan = snan_row(&[&this[12..16], heap, &c.inputs[2]]);
        let indices: Vec<i16> = idx.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b)).collect();
        // the harness's fill (0xCD) as floats: four tracks and a 0x10-byte guard
        let mut out = [[f32::from_bits(0xCDCD_CDCD); 12]; 4];
        let got = interleaved(this).sample_tracks(&floats_of(heap), c.input_f32(2), &indices, c.input_u32(4), &mut out);
        if got.is_none() {
            // the exe read the memory around the harness's buffer (the header's transform count does
            // not describe it); there is no buffer here to compare with
            assert_ne!(word(this, 0x28) as usize * 0x30, heap.len(), "row {}", c.index);
            outside += 1;
            continue;
        }
        let mut port: Vec<f32> = out.iter().flatten().copied().collect();
        port.extend([f32::from_bits(0xCDCD_CDCD); 4]);
        assert_floats_agree(&c.outputs[0], &port, snan, c.index);
        compared += 1;
    }
    assert!(compared > 500, "{compared} compared, {outside} read outside the buffer");
    assert!(!other.is_empty());
    for c in &other {
        let (this, heap, idx) = (&c.inputs[0], &c.inputs[1], &c.inputs[3]);
        let indices: Vec<i16> = idx.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b)).collect();
        let mut out = [[0.0f32; 12]; 4];
        let got = interleaved(this).sample_tracks(&floats_of(heap), c.input_f32(2), &indices, c.input_u32(4), &mut out);
        assert_eq!(got, None, "row {}", c.index);
    }
}

#[test]
fn fn_009f1190_interleaved_pose_part_count() {
    let v = load(include_str!("fn_vectors/009f1190.vec"), "0x009f1190");
    let (ok, other) = split(&v);
    assert!(other.is_empty());
    for c in &ok {
        let this = &c.inputs[0];
        let got = interleaved_pose_part_count(word(this, 0x10) as i32, word(this, 0x14) as i32);
        assert_eq!(got, c.output_u32(0), "row {}", c.index);
    }
    assert_eq!(ok.len(), v.cases.len());
}

#[test]
fn fn_009f1250_interleaved_pose_size() {
    let v = load(include_str!("fn_vectors/009f1250.vec"), "0x009f1250");
    let (ok, other) = split(&v);
    assert!(other.is_empty());
    for c in &ok {
        let this = &c.inputs[0];
        let got = interleaved_pose_size(word(this, 0x10), word(this, 0x14));
        assert_eq!(got, c.output_u32(0), "row {}", c.index);
    }
    assert_eq!(ok.len(), v.cases.len());
}

#[test]
fn fn_009f1f00_delta_block_span() {
    let v = load(include_str!("fn_vectors/009f1f00.vec"), "0x009f1f00");
    let (ok, other) = split(&v);
    assert!(other.is_empty());
    for c in &ok {
        let span = layout(&c.inputs[0]).block_span(c.input_u32(1), c.input_u32(2));
        // The structure starts as the harness's fill (0xCD); the function writes a word, a word and one byte.
        let mut want = [0xCDu8; 16];
        want[0..4].copy_from_slice(&span.start.to_le_bytes());
        want[4..8].copy_from_slice(&span.size.to_le_bytes());
        want[8] = span.misalignment;
        assert_eq!(c.outputs[0], want, "row {}", c.index);
    }
    assert_eq!(ok.len(), v.cases.len());
}

#[test]
fn fn_009f1ff0_delta_max_sample_buffer() {
    let v = load(include_str!("fn_vectors/009f1ff0.vec"), "0x009f1ff0");
    let (ok, other) = split(&v);
    for c in &ok {
        assert_eq!(layout(&c.inputs[0]).max_sample_buffer(), Some(c.output_u32(0) as i32), "row {}", c.index);
    }
    assert!(!other.is_empty());
    for c in &other {
        // block size 0: `idiv ecx` faults (the emulator reports some of those as `limit`)
        assert_eq!(word(&c.inputs[0], 0x28), 0, "row {}", c.index);
        assert_eq!(layout(&c.inputs[0]).max_sample_buffer(), None, "row {}", c.index);
    }
}

#[test]
fn fn_009f1f60_delta_sample_spans() {
    let v = load(include_str!("fn_vectors/009f1f60.vec"), "0x009f1f60");
    let (ok, other) = split(&v);
    for c in &ok {
        let this = &c.inputs[0];
        let l = layout(this);
        let mode = c.input_u32(3);
        let got = l.sample_spans(c.input_f32(1), f32::from_bits(word(this, 0x0C)), mode).unwrap_or_else(|| panic!("row {}: None", c.index));
        let out = &c.outputs[0];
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
        }
        assert_eq!(out.as_slice(), &want[..], "row {}", c.index);
    }
    assert!(!other.is_empty());
    for c in &other {
        // block size 0 (`div`), or mode 4 with no blocks (`div ebx`)
        let this = &c.inputs[0];
        let l = layout(this);
        let bs = l.block_size as i32;
        let blocks_zero = bs != 0 && ((l.num_poses as i32).wrapping_sub(1).wrapping_add(bs)).checked_div(bs) == Some(0);
        assert!(bs == 0 || (c.input_u32(3) == 4 && blocks_zero), "row {}", c.index);
        assert_eq!(l.sample_spans(c.input_f32(1), f32::from_bits(word(this, 0x0C)), c.input_u32(3)), None, "row {}", c.index);
    }
}

#[test]
fn fn_009f2660_fill_identity_transforms() {
    let v = load(include_str!("fn_vectors/009f2660.vec"), "0x009f2660");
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

/// The 14-word structure the mask functions fill, from the row's output buffer.
fn mask_words(out: &[u8], n: usize) -> Vec<u32> {
    (0..n).map(|i| word(out, 4 * i)).collect()
}

fn masks_of(bytes: &[u8]) -> Vec<u16> {
    bytes.as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes(*b)).collect()
}

#[test]
fn fn_009fa770_mask_dynamic_counts() {
    let v = load(include_str!("fn_vectors/009fa770.vec"), "0x009fa770");
    let (ok, other) = split(&v);
    assert!(other.is_empty());
    for c in &ok {
        let [pos, rot, scale] = mask_dynamic_counts(&masks_of(&c.inputs[0]), c.input_u32(1)).expect("masks in range");
        let mut want = [0xCDu8; 0x30];
        want[0x1C..0x20].copy_from_slice(&pos.to_le_bytes());
        want[0x20..0x24].copy_from_slice(&rot.to_le_bytes());
        want[0x24..0x28].copy_from_slice(&scale.to_le_bytes());
        assert_eq!(c.outputs[0], want, "row {}", c.index);
    }
}

#[test]
fn fn_009fa810_mask_dynamic_counts_with_floats() {
    let v = load(include_str!("fn_vectors/009fa810.vec"), "0x009fa810");
    let (ok, other) = split(&v);
    assert!(other.is_empty());
    for c in &ok {
        let ([pos, rot, scale], floats) =
            mask_dynamic_counts_with_floats(&masks_of(&c.inputs[0]), c.input_u32(1), c.input_u32(2)).expect("masks in range");
        let mut want = [0xCDu8; 0x30];
        want[0x1C..0x20].copy_from_slice(&pos.to_le_bytes());
        want[0x20..0x24].copy_from_slice(&rot.to_le_bytes());
        want[0x24..0x28].copy_from_slice(&scale.to_le_bytes());
        want[0x28..0x2C].copy_from_slice(&floats.to_le_bytes());
        assert_eq!(c.outputs[0], want, "row {}", c.index);
    }
}

#[test]
fn fn_009fadb0_mask_counts() {
    let v = load(include_str!("fn_vectors/009fadb0.vec"), "0x009fadb0");
    let (ok, other) = split(&v);
    assert!(other.is_empty());
    for c in &ok {
        let m = mask_counts(&masks_of(&c.inputs[0]), c.input_u32(1), c.input_u32(2)).expect("masks in range");
        let mut want = [0xCDu8; 0x40];
        let ints = [
            m.static_pos as u32,
            m.static_rot as u32,
            m.static_scale as u32,
            m.static_float as u32,
            m.identity_pos as u32,
            m.identity_rot as u32,
            m.identity_scale as u32,
            m.dynamic_pos as u32,
            m.dynamic_rot as u32,
            m.dynamic_scale as u32,
            m.dynamic_floats as u32,
            m.slots,
            m.float_tracks,
            m.ratio.to_bits(),
        ];
        for (i, w) in ints.iter().enumerate() {
            want[4 * i..4 * i + 4].copy_from_slice(&w.to_le_bytes());
        }
        assert_eq!(mask_words(&c.outputs[0], 14), mask_words(&want, 14), "row {}", c.index);
        assert_eq!(c.outputs[0], want, "row {}", c.index);
    }
}

#[test]
fn fn_009f2220_delta_endian_swap() {
    let v = load(include_str!("fn_vectors/009f2220.vec"), "0x009f2220");
    let (ok, other) = split(&v);
    assert!(other.is_empty());
    let mut swapped_rows = 0;
    for c in &ok {
        let this = &c.inputs[0];
        let obj = DeltaSwapObject {
            num_transform_tracks: word(this, 0x10) as i32,
            num_float_tracks: word(this, 0x14) as i32,
            offset_idx: word(this, 0x34),
            scale_idx: word(this, 0x38),
            static_mask_idx: word(this, 0x48) as i32,
            static_dofs_idx: word(this, 0x50),
        };
        let mut data = c.inputs[1].clone();
        assert_eq!(delta_endian_swap(&obj, &mut data), Some(()), "row {}", c.index);
        assert_eq!(data, c.outputs[0], "row {}", c.index);
        swapped_rows += usize::from(data != c.inputs[1]);
    }
    assert!(swapped_rows > 10, "only {swapped_rows} rows changed the buffer");
}

#[test]
fn fn_009f1ec0_delta_blocks_read_at() {
    let v = load(include_str!("fn_vectors/009f1ec0.vec"), "0x009f1ec0");
    let (ok, other) = split(&v);
    for c in &ok {
        let this = &c.inputs[0];
        let duration = f32::from_bits(word(this, 0x0C));
        let got = layout(this).blocks_read_at(c.input_f32(1), duration);
        assert_eq!(got, Some(c.output_u32(0)), "row {}", c.index);
    }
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
fn fn_009fdc80_evaluation_key_check() {
    let v = load(include_str!("fn_vectors/009fdc80.vec"), "0x009fdc80");
    let (ok, other) = split(&v);
    let mut set = 0;
    for c in &ok {
        let (key, flag) = (word(&c.inputs[0], 0), c.inputs[1][0]);
        // a key with its top bit set asks the time; none of those rows returned
        assert_eq!(key & 0x8000_0000, 0, "row {}", c.index);
        let got = evaluation_key_check(flag, key, || panic!("row {} asked the time", c.index));
        assert_eq!(got, c.outputs[0][0], "row {}", c.index);
        set += usize::from(got != flag);
    }
    assert!(set >= 1);
    // the rows that left the function: the time call (top bit set) or the report call (no match, flag clear)
    assert!(!other.is_empty());
    for c in &other {
        let (key, flag) = (word(&c.inputs[0], 0), c.inputs[1][0]);
        assert!(key & 0x8000_0000 != 0 || flag == 0, "row {}", c.index);
        if key & 0x8000_0000 == 0 {
            assert_eq!(evaluation_key_check(flag, key, || 0), 0, "row {}", c.index);
        }
    }
}
