//! Tests of the light-object functions of cluster `render_c034` against the exe's own bytes (`tests/fn_vectors/`).

use mercs2_engine::scene::{LightViewState, PointLightNode, SpotLightNode};
use mercs2_formats::fn_vectors::{End, Vectors};

mod support {
    use super::*;

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    pub fn f(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }

    pub fn put(b: &mut [u8], off: usize, v: f32) {
        b[off..off + 4].copy_from_slice(&v.to_bits().to_le_bytes());
    }

    /// A signalling NaN: exponent all ones, mantissa not zero, top mantissa bit clear.
    pub fn is_snan(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 && bits & 0x0040_0000 == 0
    }

    /// Whether any 4-byte word of the object is a signalling NaN (the row is then a signalling-NaN row).
    pub fn has_snan(b: &[u8]) -> bool {
        (0..b.len() / 4).any(|i| is_snan(word(b, i * 4)))
    }

    /// Compares one word with the port's, bit for bit, with the brief's two named exceptions: on a signalling-NaN row both
    /// NaNs are quieted (the harness keeps a signalling NaN's bits through `fld m32`, a processor quiets it), and an
    /// invalid operation's `0xFFC00000` on x86 equals the `0x7FC00000` this arm64 host gives for the same Rust (exactly
    /// that pair, nothing else).
    pub fn same_word(rust: u32, exe: u32, snan: bool) -> bool {
        let q = |b: u32| if snan && b & 0x7F80_0000 == 0x7F80_0000 && b & 0x007F_FFFF != 0 { b | 0x0040_0000 } else { b };
        q(rust) == q(exe) || (exe == 0xFFC0_0000 && rust == 0x7FC0_0000)
    }

    pub fn state_from(this: &[u8], clamp_off: usize) -> LightViewState {
        LightViewState {
            fade_clamp: this[clamp_off] >> 7 & 1 == 1,
            changed_views: u16::from_le_bytes([this[0x16], this[0x17]]),
            distance: [f(this, 0x18), f(this, 0x1C), f(this, 0x20)],
            fade: [f(this, 0x24), f(this, 0x28), f(this, 0x2C)],
            fade_start: f(this, 0x1B0),
            fade_span: f(this, 0x1B4),
            colour: [f(this, 0x1E4), f(this, 0x1E8), f(this, 0x1EC)],
            intensity: f(this, 0x1F0),
            range_near: f(this, 0x200),
            range_far: f(this, 0x204),
            range_third: f(this, 0x208),
            position: [f(this, 0x70), f(this, 0x74), f(this, 0x78)],
        }
    }

    /// Writes the state's arrays and mask back into the object image.
    pub fn state_into(this: &mut [u8], s: &LightViewState) {
        this[0x16..0x18].copy_from_slice(&s.changed_views.to_le_bytes());
        for v in 0..3 {
            put(this, 0x18 + v * 4, s.distance[v]);
            put(this, 0x24 + v * 4, s.fade[v]);
        }
    }

    pub fn camera(case: &mercs2_formats::fn_vectors::Case, view: usize) -> [f32; 3] {
        let c = &case.inputs[1 + view];
        [f(c, 0), f(c, 4), f(c, 8)]
    }

    /// Compares the whole object, word by word, with the exe's `out:ecx`; returns the number of differing words.
    pub fn diff_words(expected: &[u8], exe: &[u8], snan: bool) -> Vec<usize> {
        assert_eq!(expected.len(), exe.len());
        (0..exe.len() / 4).filter(|&i| !same_word(word(expected, i * 4), word(exe, i * 4), snan)).map(|i| i * 4).collect()
    }
}

use support::*;

/// `0x004A71B0`: the point light's per-view update, every returned row, the whole 0x240-byte node compared word for word
/// (the distance and fade arrays, the changed mask, the record). The spec ran at `fpu_cw` 0x027F, the main thread's.
/// Every row of the file returned.
#[test]
fn fn_004a71b0_point_light_view_update() {
    let v = load(include_str!("fn_vectors/004a71b0.vec"), "0x004a71b0");
    let ok: Vec<_> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
    assert_eq!(ok.len(), v.cases.len(), "every row returns");
    assert!(ok.len() > 100);
    for c in ok {
        let view = u16::from_le_bytes([c.inputs[0][0], c.inputs[0][1]]) as usize;
        let this = &c.inputs[4];
        let mut expected = this.clone();
        let mut node = PointLightNode {
            state: state_from(this, 0x10),
            record: std::array::from_fn(|i| f(this, 0x210 + i * 4)),
        };
        assert!(node.update_view(camera(c, view), view));
        state_into(&mut expected, &node.state);
        for (i, w) in node.record.iter().enumerate() {
            put(&mut expected, 0x210 + i * 4, *w);
        }
        let snan = has_snan(this) || (0..3).any(|k| has_snan(&c.inputs[1 + k]));
        let bad = diff_words(&expected, &c.outputs[0], snan);
        assert!(bad.is_empty(), "case {}: words differ at {:x?}", c.index, bad);
    }
}

/// `0x004A7770`: the spot light's per-view update, every returned row, the whole 0x260-byte node compared word for word.
/// The cone angles are bounded to -8..8 in the spec, where msvcr80's cosine and the host's `f64::cos` agree; every row of
/// the file returned.
#[test]
fn fn_004a7770_spot_light_view_update() {
    let v = load(include_str!("fn_vectors/004a7770.vec"), "0x004a7770");
    let ok: Vec<_> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
    assert_eq!(ok.len(), v.cases.len(), "every row returns");
    assert!(ok.len() > 100);
    for c in ok {
        let view = u16::from_le_bytes([c.inputs[0][0], c.inputs[0][1]]) as usize;
        let this = &c.inputs[4];
        let mut expected = this.clone();
        let mut node = SpotLightNode {
            state: state_from(this, 0x10),
            axis: [f(this, 0x60), f(this, 0x64), f(this, 0x68)],
            cone_inner: f(this, 0x20C),
            cone_outer: f(this, 0x210),
            record: std::array::from_fn(|i| f(this, 0x220 + i * 4)),
        };
        assert!(node.update_view(camera(c, view), view));
        state_into(&mut expected, &node.state);
        for (i, w) in node.record.iter().enumerate() {
            put(&mut expected, 0x220 + i * 4, *w);
        }
        let snan = has_snan(this) || (0..3).any(|k| has_snan(&c.inputs[1 + k]));
        let bad = diff_words(&expected, &c.outputs[0], snan);
        assert!(bad.is_empty(), "case {}: words differ at {:x?}", c.index, bad);
    }
}
