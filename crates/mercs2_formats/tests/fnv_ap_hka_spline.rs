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

    fn is_nan_bits(w: u32) -> bool {
        (w & 0x7F80_0000) == 0x7F80_0000 && (w & 0x007F_FFFF) != 0
    }

    /// A signalling NaN: exponent all ones, mantissa not zero, top mantissa bit clear.
    pub fn is_snan_bits(w: u32) -> bool {
        is_nan_bits(w) && (w & 0x0040_0000) == 0
    }

    /// The two NaN allowances of BRIEF_LANE.md, for one float output word.
    ///
    /// Signalling-NaN rule: the harness's emulator keeps the bits of a signalling NaN through `fld m32`, a
    /// processor quiets it, and the port follows the processor; on a row where an input float is a signalling NaN,
    /// the top mantissa bit of every NaN output is set on both sides before comparing.
    ///
    /// Invalid-operation rule: an invalid operation gives `0xFFC00000` on any x86 processor and `0x7FC00000` on the
    /// arm64 machine the tests run on, for the same Rust; the pair compares equal.
    ///
    /// The same cause reaches a lane the function negates after the root (`fchs`): the root of a negative number is
    /// `0xFFC00000` on the processor and `0x7FC00000` here, and the negation flips each, so on a row where the
    /// function negated the lane (`negated`) the pair `exe 0x7FC00000, port 0xFFC00000` is also the same difference.
    pub fn same_f32_negated(label: &str, exe: u32, port: u32, snan_row: bool, negated: bool) {
        let port = if negated && exe == 0x7FC0_0000 && port == 0xFFC0_0000 { exe } else { port };
        same_f32(label, exe, port, snan_row);
    }

    pub fn same_f32(label: &str, exe: u32, port: u32, snan_row: bool) {
        let (mut e, mut p) = (exe, port);
        if snan_row {
            if is_nan_bits(e) {
                e |= 0x0040_0000;
            }
            if is_nan_bits(p) {
                p |= 0x0040_0000;
            }
        }
        if e == 0xFFC0_0000 && p == 0x7FC0_0000 {
            p = e;
        }
        assert_eq!(e, p, "{label}: exe {exe:#010x} port {port:#010x}");
    }
}

use mercs2_formats::anim::{
    spline_basis_blend, spline_blend_linear, spline_block_time, spline_knot_span, spline_max_block_buffer, spline_merge_static_lanes,
    spline_read_knots, spline_sample_float_track, spline_sample_listed_floats, spline_sample_listed_tracks, spline_sample_rotation, spline_sample_rotation_track, spline_sample_spans,
    spline_sample_tracks, spline_sample_vector, spline_sample_vector_track, spline_unpack_polar32, spline_unpack_run, spline_unpack_straight16,
    spline_unpack_threecomp24, spline_unpack_threecomp40, spline_unpack_threecomp48, spline_unpack_uncompressed, SplineSampleObject,
    SplineStreams, SplineTrackArgs, SPLINE_SCALE_DEFAULT, SPLINE_TRANSLATION_DEFAULT,
};
use mercs2_formats::fn_vectors::{Case, End};
use support::{is_snan_bits, load, same_f32, same_f32_negated, split, word, words};

/// The harness fills an `out` buffer with 0xCD.
const FILL: u32 = 0xCDCD_CDCD;

fn any_snan(bytes: &[u8]) -> bool {
    words(bytes).into_iter().any(is_snan_bits)
}

/// Runs a rotation unpacker over every row of its vectors: `src` is argument 0, the quaternion the captured
/// `dst`. Returns how many rows it compared.
fn unpacker(text: &str, function: &str, port: fn(&[u8]) -> Option<[f32; 4]>, negates: fn(&[u8]) -> bool) -> usize {
    let v = load(text, function);
    let (ok, other) = split(&v);
    assert!(other.is_empty(), "{function}: {} rows did not return", other.len());
    for c in &ok {
        let src = &c.inputs[0];
        // only the raw float copy has float inputs
        let snan = function == "0x00a00350" && src.as_chunks::<4>().0.iter().any(|w| is_snan_bits(u32::from_le_bytes(*w)));
        let got = port(src).unwrap_or_else(|| panic!("{function} row {}: None", c.index));
        let exe = words(&c.outputs[0]);
        assert_eq!(exe.len(), 4);
        for k in 0..4 {
            let label = format!("{function} row {} lane {k}", c.index);
            same_f32_negated(&label, exe[k], got[k].to_bits(), snan, negates(src));
        }
    }
    ok.len()
}

#[test]
fn fn_009ffef0_spline_unpack_polar32() {
    // lanes are negated by the word's top four bits, none of which follows a root of a negative number
    assert_eq!(unpacker(include_str!("fn_vectors/009ffef0.vec"), "0x009ffef0", spline_unpack_polar32, |_| false), 418);
}

#[test]
fn fn_00a000b0_spline_unpack_threecomp40() {
    assert_eq!(unpacker(include_str!("fn_vectors/00a000b0.vec"), "0x00a000b0", spline_unpack_threecomp40, |s| s[4] & 0x40 != 0), 414);
}

#[test]
fn fn_00a00200_spline_unpack_threecomp48() {
    assert_eq!(unpacker(include_str!("fn_vectors/00a00200.vec"), "0x00a00200", spline_unpack_threecomp48, |s| s[5] & 0x80 != 0), 413);
}

#[test]
fn fn_009ffda0_spline_unpack_threecomp24() {
    assert_eq!(unpacker(include_str!("fn_vectors/009ffda0.vec"), "0x009ffda0", spline_unpack_threecomp24, |s| s[2] & 0x80 != 0), 313);
}

#[test]
fn fn_009ffd00_spline_unpack_straight16() {
    assert_eq!(unpacker(include_str!("fn_vectors/009ffd00.vec"), "0x009ffd00", spline_unpack_straight16, |_| false), 209);
}

#[test]
fn fn_00a00350_spline_unpack_uncompressed() {
    assert_eq!(unpacker(include_str!("fn_vectors/00a00350.vec"), "0x00a00350", spline_unpack_uncompressed, |_| false), 106);
}

#[test]
fn fn_009f8de0_spline_knot_span() {
    let v = load(include_str!("fn_vectors/009f8de0.vec"), "0x009f8de0");
    let (ok, other) = split(&v);
    let mut spans = 0;
    for c in &ok {
        let got = spline_knot_span(c.input_u32(0) as i32, c.input_u32(1) as i32, c.input_u32(2) as u8, &c.inputs[3]);
        assert_eq!(got, Some(c.output_u32(0) as i32), "row {}", c.index);
        // the bisection's answer (neither a nor b)
        spans += usize::from(got != Some(c.input_u32(0) as i32) && got != Some(c.input_u32(1) as i32));
    }
    assert!(spans > 3, "{spans} rows reached the bisection's answer");
    // the unsorted random knots make the exe's bisection run for ever (the emulator's step limit): the port gives up
    assert!(!other.is_empty());
    for c in &other {
        assert_eq!(c.end, End::Limit, "row {} ended {:?}", c.index, c.end);
        assert_eq!(spline_knot_span(c.input_u32(0) as i32, c.input_u32(1) as i32, c.input_u32(2) as u8, &c.inputs[3]), None, "row {}", c.index);
    }
}

#[test]
fn fn_009f8ef0_spline_read_knots() {
    let v = load(include_str!("fn_vectors/009f8ef0.vec"), "0x009f8ef0");
    let (ok, other) = split(&v);
    let (mut looped, mut empty) = (0, 0);
    for c in &ok {
        let data = &c.inputs[6];
        let base = word(&c.inputs[0], 0);
        let mut cursor = 0u32;
        let mut out = [f32::from_bits(FILL); 16];
        let read = spline_read_knots(data, &mut cursor, c.input_u32(3) as u8, c.input_f32(4), &mut out).unwrap_or_else(|| panic!("row {}: None", c.index));
        assert_eq!(read.span as u32, c.output_u32(0), "row {} span", c.index);
        assert_eq!(base.wrapping_add(cursor), word(&c.outputs[1], 0), "row {} cursor", c.index);
        assert_eq!(read.count, word(&c.outputs[2], 0), "row {} count", c.index);
        assert_eq!(read.degree, word(&c.outputs[3], 0), "row {} degree", c.index);
        for (k, w) in words(&c.outputs[4]).into_iter().enumerate() {
            same_f32(&format!("row {} out {k}", c.index), w, out[k].to_bits(), false);
        }
        if read.degree == 0 {
            empty += 1;
        } else {
            looped += 1;
        }
    }
    assert!(looped > 50 && empty > 5, "looped {looped} empty {empty}");
    // faults (reads or writes outside the buffers) and the bisection that never ends
    assert!(!other.is_empty());
    for c in &other {
        assert!(matches!(c.end, End::Fault | End::Limit), "row {} ended {:?}", c.index, c.end);
        let mut cursor = 0u32;
        let mut out = [f32::from_bits(FILL); 16];
        assert_eq!(spline_read_knots(&c.inputs[6], &mut cursor, c.input_u32(3) as u8, c.input_f32(4), &mut out), None, "row {}", c.index);
    }
}

/// The unpacker's sign test of the quaternion element that starts at `src` for `kind`: the lane the three-component
/// unpackers negate after the root.
fn element_negates(kind: u32, src: &[u8]) -> bool {
    match kind {
        1 => src.get(4).is_some_and(|b| b & 0x40 != 0),
        2 => src.get(5).is_some_and(|b| b & 0x80 != 0),
        3 => src.get(2).is_some_and(|b| b & 0x80 != 0),
        _ => false,
    }
}

fn check_unpack_run(function: &str, text: &str, at: u32) {
    let v = load(text, function);
    let (ok, other) = split(&v);
    assert!(other.is_empty(), "{} rows did not return", other.len());
    let sizes = [4u32, 5, 6, 3, 2, 16];
    let aligns = [4u32, 1, 2, 1, 2, 4];
    let mut elements = [0usize; 6];
    for c in &ok {
        let base = word(&c.inputs[0], 0).wrapping_sub(at);
        let (kind, count, last, full) = (c.input_u32(1), c.input_u32(2) as i32, c.input_u32(3) as i32, c.input_u32(4) as i32);
        let data = &c.inputs[6];
        let mut cursor = at;
        let mut out = [[f32::from_bits(FILL); 4]; 5];
        spline_unpack_run(data, &mut cursor, kind, count, last, full, &mut out).unwrap_or_else(|| panic!("row {}: None", c.index));
        assert_eq!(base.wrapping_add(cursor), word(&c.outputs[0], 0), "row {} cursor", c.index);
        let exe = words(&c.outputs[1]);
        assert_eq!(exe.len(), 20);
        // where each element's source bytes start, for the sign and signalling-NaN rules (the exe's rounding, read off the rows)
        let start = (at + aligns[kind as usize] - 1) & !(aligns[kind as usize] - 1);
        for (j, q) in out.iter().enumerate() {
            let used = last >= 0 && (j as i32) <= last;
            let from = (start as i64 + i64::from(full - last) * i64::from(sizes[kind as usize]) + j as i64 * i64::from(sizes[kind as usize])) as usize;
            let src = data.get(from..).unwrap_or(&[]);
            let (negated, snan) = if used { (element_negates(kind, src), kind == 5 && any_snan(&src[..16.min(src.len())])) } else { (false, false) };
            for k in 0..4 {
                same_f32_negated(&format!("row {} element {j} lane {k}", c.index), exe[4 * j + k], q[k].to_bits(), snan, negated);
            }
            elements[kind as usize] += usize::from(used);
        }
    }
    assert!(elements.iter().all(|&n| n > 10), "elements per kind {elements:?}");
}

#[test]
fn fn_009f8f90_spline_unpack_run() {
    check_unpack_run("0x009f8f90", include_str!("fn_vectors/009f8f90.vec"), 65);
}

#[test]
fn fn_009f8f90_spline_unpack_run_at70() {
    check_unpack_run("0x009f8f90", include_str!("fn_vectors/009f8f90_at70.vec"), 70);
}

#[test]
fn fn_009f90f0_spline_max_block_buffer() {
    let v = load(include_str!("fn_vectors/009f90f0.vec"), "0x009f90f0");
    let (ok, other) = split(&v);
    assert!(other.is_empty());
    for c in &ok {
        let this = &c.inputs[0];
        let n = (word(this, 0x44) as usize).min(6);
        let offsets = words(&c.inputs[1]);
        assert_eq!(spline_max_block_buffer(&offsets[..n], word(this, 0x74) as i32), c.output_u32(0) as i32, "row {}", c.index);
    }
}

fn sample_object(this: &[u8]) -> SplineSampleObject {
    SplineSampleObject {
        num_transform_tracks: 0,
        num_float_tracks: 0,
        num_blocks: word(this, 0x28) as i32,
        num_frames: word(this, 0x2C) as i32,
        stream_idx: 0,
        block_duration: f32::from_bits(word(this, 0x34)),
        frame_scale: f32::from_bits(word(this, 0x38)),
        knot_scale: 0.0,
        second_addr: 0,
        data_addr: 0,
        data_size: 0,
    }
}

#[test]
fn fn_009fa6e0_spline_block_time() {
    let v = load(include_str!("fn_vectors/009fa6e0.vec"), "0x009fa6e0");
    let (ok, other) = split(&v);
    assert!(other.is_empty());
    let (mut inside, mut low, mut high) = (0, 0, 0);
    for c in &ok {
        let this = &c.inputs[0];
        let got = spline_block_time(&sample_object(this), c.input_f32(1));
        let snan = any_snan(&c.inputs[1]) || any_snan(&this[0x34..0x3C]);
        assert_eq!(got.block as u32, word(&c.outputs[0], 0), "row {} block", c.index);
        same_f32(&format!("row {} local", c.index), word(&c.outputs[1], 0), got.local.to_bits(), snan);
        assert_eq!(c.outputs[2][0], got.frame, "row {} frame", c.index);
        let nb = word(this, 0x28) as i32;
        match got.block {
            0 => low += 1,
            b if b == nb.wrapping_sub(1) => high += 1,
            _ => inside += 1,
        }
    }
    assert!(inside > 5 && low > 5 && high > 5, "inside {inside} low {low} high {high}");
}

#[test]
fn fn_009fa660_spline_merge_static_lanes() {
    let v = load(include_str!("fn_vectors/009fa660.vec"), "0x009fa660");
    let (ok, other) = split(&v);
    assert!(other.is_empty());
    let mut from_static = 0;
    for c in &ok {
        let (statics, defaults, before) = (words(&c.inputs[1]), words(&c.inputs[2]), words(&c.inputs[3]));
        let mut out = [before[0], before[1], before[2], before[3]];
        spline_merge_static_lanes(c.input_u32(0) as u8, [statics[0], statics[1], statics[2], statics[3]], [defaults[0], defaults[1], defaults[2], defaults[3]], &mut out);
        let snan = any_snan(&c.inputs[1]) || any_snan(&c.inputs[2]);
        for (k, w) in words(&c.outputs[0]).into_iter().enumerate() {
            same_f32(&format!("row {} lane {k}", c.index), w, out[k], snan);
        }
        from_static += usize::from(c.input_u32(0) & 0xF != 0);
    }
    assert!(from_static > 50);
}

#[test]
fn fn_009f98b0_spline_blend_linear() {
    let v = load(include_str!("fn_vectors/009f98b0.vec"), "0x009f98b0");
    let (ok, other) = split(&v);
    assert!(other.is_empty());
    for c in &ok {
        let k = words(&c.inputs[2]);
        let ctrl: Vec<f32> = words(&c.inputs[3]).into_iter().map(f32::from_bits).collect();
        let got = spline_blend_linear(c.input_f32(0), [f32::from_bits(k[0]), f32::from_bits(k[1])], &[ctrl[0], ctrl[1], ctrl[2], ctrl[3], ctrl[4], ctrl[5], ctrl[6], ctrl[7]]);
        let snan = any_snan(&c.inputs[0]) || any_snan(&c.inputs[2]) || any_snan(&c.inputs[3]);
        for (i, w) in words(&c.outputs[0]).into_iter().enumerate() {
            same_f32(&format!("row {} lane {i}", c.index), w, got[i].to_bits(), snan);
        }
    }
}

fn floats(b: &[u8]) -> Vec<f32> {
    words(b).into_iter().map(f32::from_bits).collect()
}

#[test]
fn fn_009f9130_spline_basis_blend() {
    let v = load(include_str!("fn_vectors/009f9130.vec"), "0x009f9130");
    let (ok, other) = split(&v);
    assert!(other.is_empty());
    let mut degrees = [0usize; 4];
    for c in &ok {
        let degree = c.input_u32(1) as i32;
        let got = spline_basis_blend(c.input_f32(0), degree, &floats(&c.inputs[2]), &floats(&c.inputs[3]))
            .unwrap_or_else(|| panic!("row {}: None", c.index));
        let snan = any_snan(&c.inputs[0]) || any_snan(&c.inputs[2]) || any_snan(&c.inputs[3]);
        for (i, w) in words(&c.outputs[0]).into_iter().enumerate() {
            same_f32(&format!("row {} lane {i}", c.index), w, got[i].to_bits(), snan);
        }
        degrees[degree as usize] += 1;
    }
    assert!(degrees.iter().all(|&n| n > 20), "rows per degree {degrees:?}");
}

/// Where a stream function's vectors are: its name and file, the argument holding the cursor cell and the data
/// buffer, the captured output holding the result, and the byte the cursor starts at in the data.
#[derive(Clone, Copy)]
struct StreamSpec {
    function: &'static str,
    text: &'static str,
    cursor_input: usize,
    data_input: usize,
    out_output: usize,
    at: u32,
}

/// The rows of a function that read a stream: those the exe returned compare the cursor and the output words with
/// `run`'s, the others (`fault`, `limit`, and `left` at the null table entry) must be `None` in the port.
/// `run` is given the case, the data and the cursor and returns the words written, or `None`.
fn stream_rows(
    spec: &StreamSpec,
    run: impl Fn(&Case, &[u8], &mut u32) -> Option<Vec<u32>>,
    skip: impl Fn(&Case) -> bool,
    snan_of: impl Fn(&Case) -> bool,
    negated_of: impl Fn(&Case) -> bool,
) -> (usize, usize, usize) {
    let StreamSpec { function, text, cursor_input, data_input, out_output, at } = *spec;
    let v = load(text, function);
    let (mut compared, mut none, mut skipped) = (0, 0, 0);
    for c in &v.cases {
        let data = &c.inputs[data_input];
        let mut cursor = at;
        let got = run(c, data, &mut cursor);
        if skip(c) {
            // reads a stack cell the exe never wrote (a mask with bit 3 or 7 set): the port gives up
            assert_eq!(got, None, "row {}", c.index);
            skipped += 1;
            continue;
        }
        if c.end != End::Returned {
            assert!(matches!(c.end, End::Fault | End::Limit | End::Left), "row {} ended {:?}", c.index, c.end);
            assert_eq!(got, None, "row {} ended {:?}", c.index, c.end);
            none += 1;
            continue;
        }
        let base = word(&c.inputs[cursor_input], 0).wrapping_sub(at);
        let got = got.unwrap_or_else(|| panic!("row {}: None", c.index));
        assert_eq!(base.wrapping_add(cursor), word(&c.outputs[0], 0), "row {} cursor", c.index);
        let exe = words(&c.outputs[out_output]);
        assert_eq!(exe.len(), got.len().max(exe.len()));
        let snan = snan_of(c);
        let negated = negated_of(c);
        for (i, w) in got.iter().enumerate() {
            same_f32_negated(&format!("row {} word {i}", c.index), exe[i], *w, snan, negated);
        }
        compared += 1;
    }
    (compared, none, skipped)
}

/// Rotation kinds 1, 2 and 3 (0xA000B0, 0xA00200, 0x9FFDA0) end with `fchs` of the root lane when the
/// stored sign bit is set (0xA001EA): the root of a negative number is `0xFFC00000` in the exe and `0x7FC00000`
/// here, and the negation flips each, so the pair the other way round is the same difference on those rows.
fn rotation_kind_negates(kind: u32) -> bool {
    (1..=3).contains(&kind)
}

/// As [`rotation_kind_negates`] for one track of a block whose headers start at `start` in `data`: the rotation
/// mask byte `h2` is nonzero and the kind `(h0 >> 2) & 15` is 1, 2 or 3.
fn track_rotation_negates(data: &[u8], start: usize, track: usize) -> bool {
    let h = |k: usize| data.get(start + 4 * track + k).copied().unwrap_or(0);
    h(2) != 0 && rotation_kind_negates(u32::from((h(0) >> 2) & 15))
}

fn words_of(q: [f32; 4]) -> Vec<u32> {
    q.map(f32::to_bits).to_vec()
}

#[test]
fn fn_009f9940_spline_sample_rotation() {
    let spec = StreamSpec { function: "0x009f9940", text: include_str!("fn_vectors/009f9940.vec"), cursor_input: 0, data_input: 7, out_output: 1, at: 1 };
    let (compared, none, _) = stream_rows(
        &spec,
        |c, data, cursor| {
            spline_sample_rotation(data, cursor, c.input_u32(1) as u8, c.input_f32(2), c.input_f32(3), c.input_u32(4) as u8, c.input_u32(5)).map(words_of)
        },
        |_| false,
        |c| any_snan(&c.inputs[7]),
        |c| rotation_kind_negates(c.input_u32(5)),
    );
    assert!(compared > 300 && none > 20, "compared {compared} none {none}");
}

#[test]
fn fn_009f9a20_spline_sample_vector() {
    let spec = StreamSpec { function: "0x009f9a20", text: include_str!("fn_vectors/009f9a20.vec"), cursor_input: 0, data_input: 8, out_output: 1, at: 1 };
    let (compared, none, skipped) = stream_rows(
        &spec,
        |c, data, cursor| {
            let mut out = [FILL; 4];
            let defaults = words(&c.inputs[6]);
            let track = SplineTrackArgs {
                frame: c.input_u32(1) as u8,
                scale: c.input_f32(2),
                u: c.input_f32(3),
                mask: c.input_u32(4) as u8,
                quant: c.input_u32(5),
            };
            spline_sample_vector(data, cursor, &track, [defaults[0], defaults[1], defaults[2], defaults[3]], &mut out).map(|()| out.to_vec())
        },
        |c| c.input_u32(4) & 0x88 != 0,
        |c| any_snan(&c.inputs[8]) || any_snan(&c.inputs[6]),
        |_| false,
    );
    assert!(compared > 150, "compared {compared} none {none} skipped {skipped}");
}

/// A wrapper over the above: `this` is argument 0 (its `+0x3C` the knot scale), `u`, `frame`, `mask` and the kind
/// or quantisation follow, then the cursor, the output and the data.
fn wrapper_rows(
    function: &'static str,
    text: &'static str,
    skip_mask_bits: bool,
    run: impl Fn(&[u8], &mut u32, SplineTrackArgs) -> Option<Vec<u32>>,
) -> (usize, usize, usize) {
    let spec = StreamSpec { function, text, cursor_input: 5, data_input: 7, out_output: 1, at: 1 };
    stream_rows(
        &spec,
        |c, data, cursor| {
            let track = SplineTrackArgs {
                frame: c.input_u32(2) as u8,
                scale: f32::from_bits(word(&c.inputs[0], 0x3C)),
                u: c.input_f32(1),
                mask: c.input_u32(3) as u8,
                quant: c.input_u32(4),
            };
            run(data, cursor, track)
        },
        // a vector track with a nonzero mask byte runs FUN_009f9a20, whose unwritten fourth lane a mask with bit 3 or 7 reads
        |c| skip_mask_bits && (c.input_u32(3) as u8) != 0 && (c.input_u32(3) & 0x88) != 0,
        |c| any_snan(&c.inputs[7]),
        |c| !skip_mask_bits && rotation_kind_negates(c.input_u32(4)),
    )
}

#[test]
fn fn_009f9eb0_spline_sample_rotation_track() {
    let (compared, none, _) = wrapper_rows("0x009f9eb0", include_str!("fn_vectors/009f9eb0.vec"), false, |data, cursor, t| {
        spline_sample_rotation_track(data, cursor, t.scale, t.u, t.frame, t.mask, t.quant).map(words_of)
    });
    assert!(compared > 150 && none > 10, "compared {compared} none {none}");
}

#[test]
fn fn_009f9f00_spline_sample_translation_track() {
    let (compared, none, skipped) =
        wrapper_rows("0x009f9f00", include_str!("fn_vectors/009f9f00.vec"), true, |data, cursor, t| {
            spline_sample_vector_track(data, cursor, &t, SPLINE_TRANSLATION_DEFAULT).map(|q| q.to_vec())
        });
    assert!(compared > 100, "compared {compared} none {none} skipped {skipped}");
}

#[test]
fn fn_009f9fb0_spline_sample_scale_track() {
    let (compared, none, skipped) =
        wrapper_rows("0x009f9fb0", include_str!("fn_vectors/009f9fb0.vec"), true, |data, cursor, t| {
            spline_sample_vector_track(data, cursor, &t, SPLINE_SCALE_DEFAULT).map(|q| q.to_vec())
        });
    assert!(compared > 100, "compared {compared} none {none} skipped {skipped}");
}

#[test]
fn fn_009fa060_spline_sample_float_track() {
    // the exe writes one float of a 16-byte buffer: the other three words stay as the harness filled them
    let (compared, none, skipped) = wrapper_rows("0x009fa060", include_str!("fn_vectors/009fa060.vec"), true, |data, cursor, t| {
        spline_sample_float_track(data, cursor, t.scale, t.u, t.frame, t.mask, t.quant).map(|w| vec![w, FILL, FILL, FILL])
    });
    assert!(compared > 100, "compared {compared} none {none} skipped {skipped}");
}

#[test]
fn fn_009f9040_spline_sample_spans() {
    /// Where the harness places the first buffer of a row, the `this` object, which the function writes at `+0`.
    const THIS_ADDRESS: u32 = 0x0E00_0100;
    let v = load(include_str!("fn_vectors/009f9040.vec"), "0x009f9040");
    let (ok, other) = split(&v);
    assert!(other.is_empty());
    let (mut last, mut inner) = (0, 0);
    for c in &ok {
        let this = &c.inputs[0];
        let obj = SplineSampleObject {
            num_transform_tracks: 0,
            num_float_tracks: 0,
            num_blocks: word(this, 0x28) as i32,
            num_frames: word(this, 0x2C) as i32,
            stream_idx: 0,
            block_duration: f32::from_bits(word(this, 0x34)),
            frame_scale: f32::from_bits(word(this, 0x38)),
            knot_scale: 0.0,
            second_addr: word(this, 0x4C),
            data_addr: word(this, 0x70),
            data_size: word(this, 0x74) as i32,
        };
        let spans = spline_sample_spans(&obj, &words(&c.inputs[4]), c.input_f32(1)).unwrap_or_else(|| panic!("row {}: None", c.index));
        let mut want = [FILL; 12];
        want[0] = THIS_ADDRESS;
        want[1] = 0x80;
        want[3] = spans.first.start;
        want[4] = spans.first.size;
        want[5] = (FILL & !0xFF) | u32::from(spans.first.misalignment);
        want[6] = spans.second.start;
        want[7] = spans.second.size;
        want[8] = (FILL & !0xFF) | u32::from(spans.second.misalignment);
        assert_eq!(words(&c.outputs[0]), want, "row {}", c.index);
        let block = spline_block_time(&obj, c.input_f32(1)).block;
        if block == obj.num_blocks - 1 {
            last += 1;
        } else {
            inner += 1;
        }
    }
    assert!(last > 5 && inner > 5, "last {last} inner {inner}");
}

/// The object fields the three sampling functions read, from the bytes of the `this` buffer. The data buffer
/// and the tables are separate arguments of the specs.
fn track_object(this: &[u8]) -> SplineSampleObject {
    SplineSampleObject {
        num_transform_tracks: word(this, 0x10) as i32,
        num_float_tracks: word(this, 0x14) as i32,
        num_blocks: word(this, 0x28) as i32,
        num_frames: word(this, 0x2C) as i32,
        stream_idx: word(this, 0x30),
        block_duration: f32::from_bits(word(this, 0x34)),
        frame_scale: f32::from_bits(word(this, 0x38)),
        knot_scale: f32::from_bits(word(this, 0x3C)),
        second_addr: 0,
        data_addr: 0,
        data_size: 0,
    }
}

/// Compares float words; `negated(i)` says word `i` is a rotation lane of a track whose unpacker negates the root lane.
fn compare_floats(c: &Case, label: &str, exe: &[u8], got: &[f32], snan: bool, negated: impl Fn(usize) -> bool) {
    let exe = words(exe);
    assert_eq!(exe.len(), got.len(), "row {} {label}", c.index);
    for (i, (e, g)) in exe.iter().zip(got).enumerate() {
        same_f32_negated(&format!("row {} {label} word {i}", c.index), *e, g.to_bits(), snan, negated(i));
    }
}

#[test]
fn fn_009fa270_spline_sample_tracks() {
    let v = load(include_str!("fn_vectors/009fa270.vec"), "0x009fa270");
    let (mut compared, mut none, mut with_tracks, mut with_floats, mut residue) = (0, 0, 0, 0, 0);
    for c in &v.cases {
        let this = &c.inputs[0];
        assert_eq!(word(this, 0x70) % 16, 0, "row {}: the data buffer is not 16-aligned", c.index);
        let obj = track_object(this);
        let offsets = words(&c.inputs[8]);
        let streams = words(&c.inputs[9]);
        let (nt, nf) = (c.input_u32(2), c.input_u32(4));
        let mut transforms = [[f32::from_bits(FILL); 12]; 2];
        let mut floats = [f32::from_bits(FILL); 4];
        let tables = SplineStreams { offsets: &offsets[..2], streams: &streams[..2], data: &c.inputs[10] };
        let got = spline_sample_tracks(&obj, &tables, c.input_f32(1), nt, &mut transforms, nf, &mut floats);
        if c.end != End::Returned {
            assert_eq!(c.end, End::Fault, "row {} ended {:?}", c.index, c.end);
            assert_eq!(got, None, "row {}", c.index);
            none += 1;
            continue;
        }
        // a float header byte that shares the bytes of a transform header (this + 0x10 = 0 puts them at the block's start) can
        // carry a mask with bit 3 or 7 set: the exe then reads a stack cell it never wrote, which the port does not model
        let start = offsets[spline_block_time(&obj, c.input_f32(1)).block as usize] as usize;
        let heads = start + 4 * obj.num_transform_tracks as usize;
        if (0..nf as usize).any(|k| (c.inputs[10][heads + k] & 0xF9) & 0x88 != 0) {
            assert_eq!(got, None, "row {}", c.index);
            residue += 1;
            continue;
        }
        assert_eq!(got, Some(()), "row {}", c.index);
        let snan = any_snan(&c.inputs[10]);
        let flat: Vec<f32> = transforms.iter().flatten().copied().collect();
        compare_floats(c, "transforms", &c.outputs[0], &flat, snan, |i| {
            (4..8).contains(&(i % 12)) && track_rotation_negates(&c.inputs[10], start, i / 12)
        });
        compare_floats(c, "floats", &c.outputs[1], &floats, snan, |_| false);
        compared += 1;
        with_tracks += usize::from(nt > 0);
        with_floats += usize::from(nf > 0);
    }
    assert!(compared > 300 && with_tracks > 200 && with_floats > 200, "compared {compared} tracks {with_tracks} floats {with_floats} none {none} residue {residue}");
}

fn track_list(bytes: &[u8], count: u32) -> Vec<i16> {
    bytes.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b)).take(count as usize).collect()
}

#[test]
fn fn_009fa430_spline_sample_listed_tracks() {
    let v = load(include_str!("fn_vectors/009fa430.vec"), "0x009fa430");
    let (mut compared, mut zeroed, mut sampled) = (0, 0, 0);
    for c in &v.cases {
        let this = &c.inputs[0];
        assert_eq!(c.end, End::Returned, "row {}", c.index);
        assert_eq!(word(this, 0x70) % 16, 0, "row {}: the data buffer is not 16-aligned", c.index);
        let obj = track_object(this);
        let list = track_list(&c.inputs[2], c.input_u32(3));
        let mut transforms = [[f32::from_bits(FILL); 12]; 4];
        let (offsets, streams) = (words(&c.inputs[5]), words(&c.inputs[6]));
        let tables = SplineStreams { offsets: &offsets[..2], streams: &streams, data: &c.inputs[7] };
        let got = spline_sample_listed_tracks(&obj, &tables, c.input_f32(1), &list, &mut transforms);
        assert_eq!(got, Some(()), "row {}", c.index);
        let flat: Vec<f32> = transforms.iter().flatten().copied().collect();
        let start = offsets[spline_block_time(&obj, c.input_f32(1)).block as usize] as usize;
        compare_floats(c, "transforms", &c.outputs[0], &flat, any_snan(&c.inputs[7]), |i| {
            let Some(&t) = list.get(i / 12) else { return false };
            t >= 0 && (4..8).contains(&(i % 12)) && track_rotation_negates(&c.inputs[7], start, t as usize)
        });
        compared += 1;
        for &i in &list {
            if i < 0 || i32::from(i) >= obj.num_transform_tracks {
                zeroed += 1;
            } else {
                sampled += 1;
            }
        }
    }
    assert!(compared > 300 && zeroed > 50 && sampled > 100, "compared {compared} zeroed {zeroed} sampled {sampled}");
}

#[test]
fn fn_009fa580_spline_sample_listed_floats() {
    let v = load(include_str!("fn_vectors/009fa580.vec"), "0x009fa580");
    let (mut compared, mut zeroed, mut sampled) = (0, 0, 0);
    for c in &v.cases {
        let this = &c.inputs[0];
        assert_eq!(c.end, End::Returned, "row {}", c.index);
        assert_eq!(word(this, 0x70) % 16, 0, "row {}: the data buffer is not 16-aligned", c.index);
        let obj = track_object(this);
        let list = track_list(&c.inputs[2], c.input_u32(3));
        let mut floats = [f32::from_bits(FILL); 8];
        let (offsets, streams) = (words(&c.inputs[5]), words(&c.inputs[6]));
        let tables = SplineStreams { offsets: &offsets[..2], streams: &streams, data: &c.inputs[7] };
        let got = spline_sample_listed_floats(&obj, &tables, c.input_f32(1), &list, &mut floats);
        assert_eq!(got, Some(()), "row {}", c.index);
        compare_floats(c, "floats", &c.outputs[0], &floats, any_snan(&c.inputs[7]), |_| false);
        compared += 1;
        for &i in &list {
            if i < 0 || i32::from(i) >= obj.num_float_tracks {
                zeroed += 1;
            } else {
                sampled += 1;
            }
        }
    }
    assert!(compared > 200 && zeroed > 50 && sampled > 100, "compared {compared} zeroed {zeroed} sampled {sampled}");
}
