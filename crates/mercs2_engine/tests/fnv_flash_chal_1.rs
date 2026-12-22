//! The `flash_chal_1` functions of `mercs2_engine::pg_scaleform` (Pandemic's PgScaleform renderer), against the exe's own
//! bytes: each test reads the vectors file `mercs2_probe fn-vectors` wrote for the function's spec
//! (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`: the exe's machine code run in the emulator on the spec's cases), feeds
//! the same inputs to the port's own item, and compares every captured output bit for bit.
//!
//! Regenerate a file with `bash handoff/parity/lanes/evidence/flash_chal_1/run.sh <va>` (the command is
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --dump <mid-mission dump> --out <va>.vec`).
//!
//! The object-block functions run on the live instance of the mid-mission dump (object `0x21CAB2C0`, first word
//! `0x00BAD188`); each spec's window starts at the first field its function writes (stated in the spec).

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Object offset of the first byte of the window the object-block specs `0x4AE660` and `0x4B04F0` capture.
    pub const WIN: usize = 0x6C0A0;

    /// Parse a vectors file and check it is for `function` and for the image above.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// The cases that returned, and how many did not: the exe's `fault`, `limit`, `left` and `badstack` rows.
    pub fn returned(v: &Vectors) -> (Vec<&Case>, usize) {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        let other = v.cases.len() - ok.len();
        (ok, other)
    }

    /// The little-endian words of a byte slice.
    pub fn words(b: &[u8]) -> Vec<u32> {
        b.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)).collect()
    }

    /// The bytes of a word slice.
    pub fn bytes(w: &[u32]) -> Vec<u8> {
        w.iter().flat_map(|x| x.to_le_bytes()).collect()
    }

    /// A signalling NaN: exponent all ones, mantissa not zero, top mantissa bit clear.
    pub fn is_snan(w: u32) -> bool {
        (w & 0x7F80_0000) == 0x7F80_0000 && (w & 0x007F_FFFF) != 0 && (w & 0x0040_0000) == 0
    }

    /// The harness's emulator keeps a signalling NaN's bits through `fld m32` / `fstp m32`; a real x87 quiets it at the
    /// load (Intel's manual, INFERRED: nobody has run it on hardware), and the port follows the processor. On a row
    /// with a signalling-NaN float input only, the top mantissa bit of every NaN float output is set on both sides.
    pub fn nan_row_output(row_has_snan: bool, w: u32) -> u32 {
        let nan = (w & 0x7F80_0000) == 0x7F80_0000 && (w & 0x007F_FFFF) != 0;
        if row_has_snan && nan {
            w | 0x0040_0000
        } else {
            w
        }
    }
}

use mercs2_engine::pg_scaleform::{
    command_cursor, query_caps, write_command_type2, write_command_type3, BlendWords, BufferCache, DrawCommand, Element,
    Mat2x3Block, PgScaleform, RenderStats, TextureBind,
};
use support::{bytes, is_snan, load, nan_row_output, returned, words, WIN};

/// The words at object offset `object_off`, `n` of them, in a window that starts at object offset `base`.
fn win_words(window: &[u8], base: usize, object_off: usize, n: usize) -> Vec<u32> {
    let at = object_off - base;
    words(&window[at..at + 4 * n])
}

/// `0x4ADB90`: the 2x3 matrix block: `+4..+0x1C` written, `+0` and `+0x1C` left. 62 rows compared, the 32 bytes of the block.
#[test]
fn fn_004adb90_identity() {
    let v = load(include_str!("fn_vectors/004adb90.vec"), "0x004adb90");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (62, 0));
    for c in ok {
        let before = words(&c.inputs[0]);
        let mut m = Mat2x3Block { m: [0.0; 6] };
        m.init_identity();
        let mut want = before.clone();
        for i in 0..6 {
            want[1 + i] = m.m[i].to_bits();
        }
        assert_eq!(bytes(&want), c.outputs[2], "case {} block", c.index);
    }
}

/// `0x4ADD90`: the 0x74-byte record constructor, `ecx` block of 0x70 bytes. 62 rows compared.
#[test]
fn fn_004add90_construct() {
    let v = load(include_str!("fn_vectors/004add90.vec"), "0x004add90");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (62, 0));
    for c in ok {
        let before = words(&c.inputs[0]);
        let mut rec = DrawCommand::default();
        rec.words[..before.len()].copy_from_slice(&before);
        rec.construct();
        assert_eq!(bytes(&rec.words[..before.len()]), c.outputs[2], "case {} record", c.index);
    }
}

/// `0x4ADE10`: the type-2 record writer: bind (`ecx`, 0x30 bytes), matrix (`edx`, 0x20 bytes), record (stack, 0x50 bytes
/// filled `0xCD` before the call). 189 rows compared, the whole 0x50-byte record.
#[test]
fn fn_004ade10_command_type2() {
    let v = load(include_str!("fn_vectors/004ade10.vec"), "0x004ade10");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (189, 0));
    for c in ok {
        let bw = words(&c.inputs[0]);
        let snan = bw[1..7].iter().any(|w| is_snan(*w));
        let mut bind = TextureBind::default();
        bind.words.copy_from_slice(&bw[..9]);
        let mut m = [0u32; 8];
        m.copy_from_slice(&words(&c.inputs[1])[..8]);
        let mut rec = DrawCommand { words: [0xCDCD_CDCD; 0x1D] };
        write_command_type2(&bind, &m, &mut rec);
        let got = &rec.words[..0x14];
        let want = words(&c.outputs[2]);
        for i in 0..0x14 {
            let float_word = (0x30 / 4..0x48 / 4).contains(&i);
            let (g, w) = if float_word { (nan_row_output(snan, got[i]), nan_row_output(snan, want[i])) } else { (got[i], want[i]) };
            assert_eq!(g, w, "case {} record word {i}", c.index);
        }
    }
}

/// `0x4ADE90`: the type-3 record writer, every branch the exe takes without a fault: first binding NULL or not, second binding NULL or not, `extra`
/// zero or not. 285 rows compared, the whole 0x80-byte record.
#[test]
fn fn_004ade90_command_type3() {
    let v = load(include_str!("fn_vectors/004ade90.vec"), "0x004ade90");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (285, 0));
    for c in ok {
        let first = (!c.inputs[0].is_empty()).then(|| words(&c.inputs[0]));
        let m = words(&c.inputs[1]);
        let second = (!c.inputs[3].is_empty()).then(|| words(&c.inputs[3]));
        let tag = c.input_u32(4);
        let extra = c.input_u32(5);
        let to_bind = |w: &Vec<u32>| {
            let mut b = TextureBind::default();
            b.words.copy_from_slice(&w[..9]);
            b
        };
        let (fb, sb) = (first.as_ref().map(to_bind), second.as_ref().map(to_bind));
        let snan = [&first, &second].iter().any(|b| b.as_ref().is_some_and(|w| w[1..7].iter().any(|x| is_snan(*x))));
        let mut mm = [0u32; 8];
        mm.copy_from_slice(&m[..8]);
        let mut rec = DrawCommand { words: [0xCDCD_CDCD; 0x1D] };
        write_command_type3(fb.as_ref(), sb.as_ref(), &mm, tag, extra, &mut rec);
        let want = words(&c.outputs[3]);
        compare_words(c.index, &rec.words, &want[..0x1D], snan, &[]);
    }
}

/// `0x4AE6C0`: blend select, modes 1..=4 and the others (mode 0, 5, large), element index `cur + 2 * count`.
#[test]
fn fn_004ae6c0_select_blend() {
    let v = load(include_str!("fn_vectors/004ae6c0.vec"), "0x004ae6c0");
    let (ok, other) = returned(&v);
    assert!(!ok.is_empty());
    assert_eq!(other, 0);
    for c in ok {
        let obj = &c.inputs[0];
        let w = words(obj);
        let mode = c.input_u32(1);
        let g16 = |i: usize| u16::from_le_bytes([c.inputs[2 + i][0], c.inputs[2 + i][1]]);
        let blend = BlendWords { by_mode: [g16(0), g16(1), g16(2), g16(3)] };
        let at = |i: usize| 0x50 + i * 0x1B0 + 0x182;
        let elements: Vec<Element> =
            (0..6).map(|i| Element { blend: u16::from_le_bytes([obj[at(i)], obj[at(i) + 1]]), ..Default::default() }).collect();
        let mut g = PgScaleform { buffer_index: w[4], element_counts: [w[5], w[6]], elements, ..Default::default() };
        g.select_blend(mode, &blend);
        let mut out = obj.clone();
        for (i, e) in g.elements.iter().enumerate() {
            out[at(i)..at(i) + 2].copy_from_slice(&e.blend.to_le_bytes());
        }
        assert_eq!(out, c.outputs[0], "case {} object", c.index);
    }
}

/// `0x4AE660`: the vertex append: the count n <= 0 (no copy, mark still written) and n = 1..6 from counts 0..4. 50 rows,
/// the whole 0x100-byte buffer and the window's count and mark words.
#[test]
fn fn_004ae660_append_vertices() {
    let v = load(include_str!("fn_vectors/004ae660.vec"), "0x004ae660");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (50, 0));
    for c in ok {
        let src = words(&c.inputs[1]);
        let n = c.input_u32(2) as i32;
        let vb = words(&c.inputs[3]);
        let f = words(&c.inputs[4]);
        let mut g = PgScaleform { vertex_count: f[1], vertex_mark: f[2], ..Default::default() };
        g.vertex_buf = vb.as_chunks::<4>().0.to_vec();
        let verts: Vec<[u32; 4]> = src.as_chunks::<4>().0.iter().take(n.max(0) as usize).copied().collect();
        g.append_vertices(&verts);
        let flat: Vec<u32> = g.vertex_buf.iter().flatten().copied().collect();
        assert_eq!(bytes(&flat), c.outputs[0], "case {} vertex buffer", c.index);
        let w = win_words(&c.outputs[1], WIN, 0x6C0B0, 1);
        assert_eq!(g.vertex_count, w[0], "case {} count", c.index);
        let m = win_words(&c.outputs[1], WIN, 0x6C0B8, 1);
        assert_eq!(g.vertex_mark, m[0], "case {} mark", c.index);
    }
}

/// Record words against the exe's: every word, the float words (`0x30..0x48`, `0x54..0x6C`) under the signalling-NaN
/// rule, the `skip` words left out.
fn compare_words(case: u32, got: &[u32], want: &[u32], snan: bool, skip: &[usize]) {
    for (i, (g, w)) in got.iter().zip(want).enumerate() {
        if skip.contains(&i) {
            continue;
        }
        let float_word = (0x30 / 4..0x48 / 4).contains(&i) || (0x54 / 4..0x6C / 4).contains(&i);
        let (g, w) = if float_word { (nan_row_output(snan, *g), nan_row_output(snan, *w)) } else { (*g, *w) };
        assert_eq!(g, w, "case {case} record word {i}");
    }
}

/// The record at `object_off` after the call against the port's record.
fn compare_record(c: &mercs2_formats::fn_vectors::Case, window: &[u8], object_off: usize, got: &DrawCommand, snan: bool, skip: &[usize]) {
    compare_words(c.index, &got.words, &win_words(window, object_off, object_off, 0x1D), snan, skip);
}

fn bind_of(w: &[u32]) -> TextureBind {
    let mut b = TextureBind::default();
    b.words.copy_from_slice(&w[..9]);
    b
}

/// `0x4AFAF0`: forward to the type-2 writer with the fill record and matrix B. 313 rows, every word of the record.
#[test]
fn fn_004afaf0_forward_type2() {
    let v = load(include_str!("fn_vectors/004afaf0.vec"), "0x004afaf0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (313, 0));
    for c in ok {
        let bw = words(&c.inputs[1]);
        let f = words(&c.inputs[2]);
        let snan = bw[1..7].iter().any(|w| is_snan(*w));
        let mut g = PgScaleform::default();
        g.fill_cmd.words.copy_from_slice(&f[..0x1D]);
        g.matrix_b.copy_from_slice(&f[0x1D..0x25]);
        g.forward_type2(&bind_of(&bw));
        compare_record(c, &c.outputs[0], 0x6C0BC, &g.fill_cmd, snan, &[]);
    }
}

/// `0x4AFB10`: forward to the type-3 writer, first / second binding NULL or not, extra zero or not. 399 rows.
#[test]
fn fn_004afb10_forward_type3() {
    let v = load(include_str!("fn_vectors/004afb10.vec"), "0x004afb10");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (399, 0));
    for c in ok {
        let tag = c.input_u32(1);
        let first = (!c.inputs[2].is_empty()).then(|| bind_of(&words(&c.inputs[2])));
        let second = (!c.inputs[3].is_empty()).then(|| bind_of(&words(&c.inputs[3])));
        let extra = c.input_u32(4);
        let f = words(&c.inputs[5]);
        let snan = [&first, &second].iter().any(|b| b.as_ref().is_some_and(|b| b.words[1..7].iter().any(|x| is_snan(*x))));
        let mut g = PgScaleform::default();
        g.fill_cmd.words.copy_from_slice(&f[..0x1D]);
        g.matrix_b.copy_from_slice(&f[0x1D..0x25]);
        g.forward_type3(first.as_ref(), second.as_ref(), tag, extra);
        compare_record(c, &c.outputs[0], 0x6C0BC, &g.fill_cmd, snan, &[]);
    }
}

/// `0x4AFA70`: set the fill texture. 315 rows: every word of the fill record but word 2 (the colour `0x75F540` computes,
/// not ported), the flag word is 1.
#[test]
fn fn_004afa70_set_fill_texture_without_colour() {
    let v = load(include_str!("fn_vectors/004afa70.vec"), "0x004afa70");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (315, 0));
    for c in ok {
        let f = words(&c.inputs[2]);
        let mut g = PgScaleform::default();
        g.fill_cmd.words.copy_from_slice(&f[..0x1D]);
        g.set_fill_texture(c.input_u32(1));
        compare_record(c, &c.outputs[0], 0x6C0BC, &g.fill_cmd, false, &[2]);
    }
}

/// `0x4AFAB0`: set the second texture, the same on the record at `+0x6C130`.
#[test]
fn fn_004afab0_set_second_texture_without_colour() {
    let v = load(include_str!("fn_vectors/004afab0.vec"), "0x004afab0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (315, 0));
    for c in ok {
        let f = words(&c.inputs[2]);
        let mut g = PgScaleform::default();
        g.second_cmd.words.copy_from_slice(&f[..0x1D]);
        g.set_second_texture(c.input_u32(1));
        compare_record(c, &c.outputs[0], 0x6C130, &g.second_cmd, false, &[2]);
    }
}

/// `0x4AE760`: the command cursor, `[0xFF46C0] + 4 * [0xFF46D4]` stored to `[0x1175A54]`.
#[test]
fn fn_004ae760_command_cursor() {
    let v = load(include_str!("fn_vectors/004ae760.vec"), "0x004ae760");
    let (ok, other) = returned(&v);
    assert!(!ok.is_empty());
    assert_eq!(other, 0);
    for c in ok {
        let base = c.input_u32(0);
        let n = c.input_u32(1);
        assert_eq!(command_cursor(base, n), c.output_u32(0), "case {}", c.index);
    }
}

/// `0x4AEFB0`: the capability words.
#[test]
fn fn_004aefb0_query_caps() {
    let v = load(include_str!("fn_vectors/004aefb0.vec"), "0x004aefb0");
    let (ok, other) = returned(&v);
    assert!(!ok.is_empty());
    assert_eq!(other, 0);
    for c in ok {
        let mut out = [0xCDCD_CDCDu32; 4];
        let r = query_caps(&mut out);
        assert_eq!(bytes(&out), c.outputs[1], "case {}", c.index);
        assert_eq!(u32::from(r), c.output_u32(0) & 0xFF, "case {} result", c.index);
    }
}

/// `0x4AF5A0`: set matrix A (six floats to `+0x6C1EC`). 125 rows, the whole 0x1C0-byte window.
#[test]
fn fn_004af5a0_set_matrix_a() {
    let v = load(include_str!("fn_vectors/004af5a0.vec"), "0x004af5a0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (125, 0));
    for c in ok {
        let src = words(&c.inputs[1]);
        let snan = src.iter().any(|w| is_snan(*w));
        let mut g = PgScaleform::default();
        g.set_matrix_a(&[src[0], src[1], src[2], src[3], src[4], src[5]]);
        let want = win_words(&c.outputs[0], 0x6C1EC, 0x6C1EC, 6);
        for (i, (g, w)) in g.matrix_a.iter().zip(&want).enumerate() {
            assert_eq!(nan_row_output(snan, *g), nan_row_output(snan, *w), "case {} word {i}", c.index);
        }
    }
}

/// `0x4AF5E0`: set the user matrix (six floats to `+0x6C1BC`).
#[test]
fn fn_004af5e0_set_user_matrix() {
    let v = load(include_str!("fn_vectors/004af5e0.vec"), "0x004af5e0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (125, 0));
    for c in ok {
        let src = words(&c.inputs[1]);
        let snan = src.iter().any(|w| is_snan(*w));
        let mut g = PgScaleform::default();
        g.set_user_matrix(&[src[0], src[1], src[2], src[3], src[4], src[5]]);
        let want = win_words(&c.outputs[0], 0x6C1BC, 0x6C1BC, 6);
        for (i, (g, w)) in g.user_matrix.iter().zip(&want).enumerate() {
            assert_eq!(nan_row_output(snan, *g), nan_row_output(snan, *w), "case {} word {i}", c.index);
        }
    }
}

/// `0x4AF620`: set matrix B (eight words to `+0x6C204`, SSE copies: bits kept).
#[test]
fn fn_004af620_set_matrix_b() {
    let v = load(include_str!("fn_vectors/004af620.vec"), "0x004af620");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (67, 0));
    for c in ok {
        let src = words(&c.inputs[1]);
        let mut g = PgScaleform::default();
        let mut a = [0u32; 8];
        a.copy_from_slice(&src[..8]);
        g.set_matrix_b(&a);
        assert_eq!(g.matrix_b.to_vec(), win_words(&c.outputs[0], 0x6C204, 0x6C204, 8), "case {}", c.index);
    }
}

/// `0x4B04F0`: read and reset the counters, out NULL or not, reset byte zero or not. 52 rows.
#[test]
fn fn_004b04f0_read_stats() {
    let v = load(include_str!("fn_vectors/004b04f0.vec"), "0x004b04f0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (52, 0));
    for c in ok {
        let reset = c.input_u32(2) as u8;
        let f = words(&c.inputs[3]);
        let mut g = PgScaleform { stats: RenderStats { a: f[0], b: f[1], c: f[2] }, ..Default::default() };
        let mut out = RenderStats::default();
        let has_out = !c.inputs[1].is_empty();
        g.read_stats(has_out.then_some(&mut out), reset);
        if has_out {
            assert_eq!(bytes(&[out.a, out.b, out.c]), c.outputs[0], "case {} out", c.index);
        }
        assert_eq!(vec![g.stats.a, g.stats.b, g.stats.c], win_words(&c.outputs[1], WIN, 0x6C224, 3), "case {} counters", c.index);
    }
}

/// `0x4B0750`: the buffer cache insert (`ecx` the 0xA010-byte table, `esi` the key, stack the value pointer).
#[test]
fn fn_004b0750_cache_insert() {
    let v = load(include_str!("fn_vectors/004b0750.vec"), "0x004b0750");
    let (ok, other) = returned(&v);
    assert!(!ok.is_empty());
    assert_eq!(other, 0);
    for c in ok {
        let t = words(&c.inputs[0]);
        let key = c.input_u32(1);
        let value = words(&c.inputs[2])[0];
        let mut cache = BufferCache { count: t[0], values: t[2..2 + 0x1400].to_vec(), keys: t[0x1402..0x1402 + 0x1400].to_vec() };
        cache.insert(key, value);
        let mut want = t.clone();
        want[0] = cache.count;
        want[2..2 + 0x1400].copy_from_slice(&cache.values);
        want[0x1402..0x1402 + 0x1400].copy_from_slice(&cache.keys);
        assert_eq!(want, words(&c.outputs[0]), "case {}", c.index);
    }
}
