//! Lane i2_gfx_01: exe functions of the GFx text field against the exe's own bytes. The vectors file is what
//! `mercs2_probe fn-vectors` wrote for the spec beside it (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`).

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

    pub fn returned(v: &Vectors) -> (Vec<&Case>, usize) {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        let other = v.cases.len() - ok.len();
        (ok, other)
    }

    pub fn word(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
    }

    fn is_nan(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0
    }

    /// The signalling-NaN rule (BRIEF_LANE.md, "Signalling NaNs"): on a row whose float input is a signalling NaN,
    /// every NaN output word gets its top mantissa bit on both sides before the comparison; every other row is
    /// compared bit for bit. Returns whether the row was one.
    pub fn quiet_snan_row(inputs: &[u32], want: &mut [u32], got: &mut [u32]) -> bool {
        if !inputs.iter().any(|&b| is_nan(b) && b & 0x0040_0000 == 0) {
            return false;
        }
        for w in want.iter_mut().chain(got.iter_mut()) {
            if is_nan(*w) {
                *w |= 0x0040_0000;
            }
        }
        true
    }
}

use mercs2_gfx::text::inset_rect;

/// `0x7E5490`, a text field's bounds setter: `inset_rect` is the four words it stores at `+0x3C..+0x48` from the rect it
/// is given (`x0 + 40`, `y0 + 40`, `x1 - 40`, `y1 - 40`; `40.0f` at `0xB9B724`). Compared on every row where the exe
/// stored (the rect differs from the field's `+0xE0..+0xEC` on any word, a NaN counting as different); on the others the
/// exe leaves `+0x3C..+0x48` as they were, which is compared too. The rect words it stores at `+0xE0..+0xEC` are compared
/// as well. What has no port object and is not compared: the relayout flag at `+0x10A`, the counter at `+0x104` and the
/// five calls (`0x7E7550`, `0x7E82B0`, `0x7E8300`, `0x7E83E0`, `0x7E84A0`); the test checks only how many calls the
/// explicit cases make, which says each branch of the exe ran. Spec's fpu_cw 0x027F.
#[test]
fn fn_007e5490_text_field_bounds_inset_part() {
    let v = support::load(include_str!("fn_vectors/007e5490.vec"), "0x007e5490");
    let (ok, other) = support::returned(&v);
    assert_eq!((ok.len(), other), (611, 0));
    let mut stored_rows = 0;
    let mut snan_rows = 0;
    for c in &ok {
        let (field, rect, out) = (&c.inputs[0], &c.inputs[1], &c.outputs[0]);
        let rect_bits: [u32; 4] = std::array::from_fn(|i| support::word(rect, 4 * i));
        let stored_before: [u32; 4] = std::array::from_fn(|i| support::word(field, 0xE0 + 4 * i));
        let rect_f = rect_bits.map(f32::from_bits);
        let changed = (0..4).any(|i| rect_f[i] != f32::from_bits(stored_before[i]));
        let inset_before: [u32; 4] = std::array::from_fn(|i| support::word(field, 0x3C + 4 * i));
        let inset_out: [u32; 4] = std::array::from_fn(|i| support::word(out, 0x3C + 4 * i));
        let stored_out: [u32; 4] = std::array::from_fn(|i| support::word(out, 0xE0 + 4 * i));
        if changed {
            stored_rows += 1;
            assert_eq!(stored_out, rect_bits, "case {}: the rect the exe keeps", c.index);
            let mut want = inset_out;
            let mut got = inset_rect(rect_f).map(f32::to_bits);
            if support::quiet_snan_row(&rect_bits, &mut want, &mut got) {
                snan_rows += 1;
            }
            assert_eq!(want, got, "case {}: the inset rect", c.index);
        } else {
            assert_eq!(inset_out, inset_before, "case {}: nothing stored", c.index);
            assert_eq!(stored_out, stored_before, "case {}: nothing stored", c.index);
        }
    }
    assert!(stored_rows > 400 && snan_rows > 0, "{stored_rows} rows stored, {snan_rows} signalling-NaN rows");
    // The branches, by how many calls the explicit cases make (the spec's comments name each case).
    let calls = |i: usize| support::word(&ok[i].outputs[1], 0) as usize;
    let expected = [(0, 0), (1, 0), (2, 0), (3, 0), (4, 0), (5, 0), (6, 2), (7, 2), (8, 0), (9, 3), (10, 3), (11, 3)];
    for (case, n) in expected {
        assert_eq!(calls(case), n, "explicit case {case}: calls made");
    }
}
