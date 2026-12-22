//! The wave object's plain accessors against the exe's own bytes: each test reads the vectors file `mercs2_probe fn-vectors`
//! wrote for one function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`: the exe's machine code run in the emulator),
//! feeds the row's inputs to the port's item and compares the whole 0xC0-byte object the exe left, bit for bit: the bytes
//! the function writes as the port holds them, every other byte as the exe's input had it.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<va>.vec`.

mod support {
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file, check it is for `function` and for the image above, and that every row returned.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row returned");
        v
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }
}

use mercs2_audio::mixer::PcmSource;
use support::{load, word};

fn wave() -> PcmSource {
    PcmSource::new(Vec::new(), 1)
}

/// The exe's object with the two words at `at` replaced by the port's.
fn with_words(input: &[u8], at: usize, words: [u32; 2]) -> Vec<u8> {
    let mut b = input.to_vec();
    b[at..at + 4].copy_from_slice(&words[0].to_le_bytes());
    b[at + 4..at + 8].copy_from_slice(&words[1].to_le_bytes());
    b
}

/// `0x839290`: [`PcmSource::set_words_38`] writes the words at `+0x38` and `+0x3C`.
#[test]
fn fn_00839290_set_words_38() {
    let v = load(include_str!("fn_vectors/00839290.vec"), "0x00839290");
    assert_eq!(v.cases.len(), 45);
    for c in &v.cases {
        let mut w = wave();
        w.set_words_38(word(&c.inputs[1], 0), word(&c.inputs[2], 0));
        let got = w.words_38().expect("set");
        assert_eq!(c.outputs[0], with_words(&c.inputs[0], 0x38, got), "case {}", c.index);
        assert_eq!(got, [word(&c.inputs[1], 0), word(&c.inputs[2], 0)]);
    }
}

/// `0x8393B0`: [`PcmSource::set_words_40`] writes the words at `+0x40` and `+0x44`.
#[test]
fn fn_008393b0_set_words_40() {
    let v = load(include_str!("fn_vectors/008393b0.vec"), "0x008393b0");
    assert_eq!(v.cases.len(), 45);
    for c in &v.cases {
        let mut w = wave();
        w.set_words_40(word(&c.inputs[1], 0), word(&c.inputs[2], 0));
        let got = w.words_40().expect("set");
        assert_eq!(c.outputs[0], with_words(&c.inputs[0], 0x40, got), "case {}", c.index);
        assert_eq!(got, [word(&c.inputs[1], 0), word(&c.inputs[2], 0)]);
    }
}

/// `0x8392C0`: [`PcmSource::set_words_50`] writes the words at `+0x50` and `+0x54`.
#[test]
fn fn_008392c0_set_words_50() {
    let v = load(include_str!("fn_vectors/008392c0.vec"), "0x008392c0");
    assert_eq!(v.cases.len(), 45);
    for c in &v.cases {
        let mut w = wave();
        w.set_words_50(word(&c.inputs[1], 0), word(&c.inputs[2], 0));
        let got = w.words_50().expect("set");
        assert_eq!(c.outputs[0], with_words(&c.inputs[0], 0x50, got), "case {}", c.index);
        assert_eq!(got, [word(&c.inputs[1], 0), word(&c.inputs[2], 0)]);
    }
}

/// The exe's object with the float at `at` replaced by the port's.
fn with_float(input: &[u8], at: usize, v: f32) -> Vec<u8> {
    let mut b = input.to_vec();
    b[at..at + 4].copy_from_slice(&v.to_bits().to_le_bytes());
    b
}

/// `0x8392F0`: [`PcmSource::set_value_b0`] writes the float at `+0xB0`; NaN rows (a quiet and a signalling one) compare by bits.
#[test]
fn fn_008392f0_set_value_b0() {
    let v = load(include_str!("fn_vectors/008392f0.vec"), "0x008392f0");
    assert_eq!(v.cases.len(), 50);
    for c in &v.cases {
        let mut w = wave();
        w.set_value_b0(c.input_f32(1));
        let got = w.value_b0().expect("set");
        assert_eq!(c.outputs[0], with_float(&c.inputs[0], 0xB0, got), "case {}", c.index);
    }
}

/// `0x839320`: [`PcmSource::set_value_b4`] writes the float at `+0xB4`.
#[test]
fn fn_00839320_set_value_b4() {
    let v = load(include_str!("fn_vectors/00839320.vec"), "0x00839320");
    assert_eq!(v.cases.len(), 50);
    for c in &v.cases {
        let mut w = wave();
        w.set_value_b4(c.input_f32(1));
        let got = w.value_b4().expect("set");
        assert_eq!(c.outputs[0], with_float(&c.inputs[0], 0xB4, got), "case {}", c.index);
    }
}
