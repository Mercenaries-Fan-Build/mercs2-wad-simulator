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
        let got = w.words_38();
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
        let got = w.words_40();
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
        let got = w.words_50();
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
        let got = w.value_b0();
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
        let got = w.value_b4();
        assert_eq!(c.outputs[0], with_float(&c.inputs[0], 0xB4, got), "case {}", c.index);
    }
}

/// `0x83D8C0`: [`WaveBase::construct`] and [`PcmSource::new`] start every field the port holds at the words the constructor writes
/// (`+0x38..+0x44`, `+0x50`, `+0x54`, `+0xA8`, `+0xB0`, `+0xB4`, `+0xBC`), on objects whose input bytes are random.
/// The other words the constructor writes (vtable, buffers, critical section, positions) are not held by the port.
#[test]
fn fn_0083d8c0_wave_constructor_held_fields() {
    use mercs2_audio::mixer::WaveBase;
    let v = load(include_str!("fn_vectors/0083d8c0.vec"), "0x0083d8c0");
    assert_eq!(v.cases.len(), 13);
    let base = WaveBase::construct();
    let src = wave();
    for c in &v.cases {
        let out = &c.outputs[0];
        let pair = |at: usize| [word(out, at), word(out, at + 4)];
        // The vtable word the constructor writes at +0 (the same on every row; the port has no vtable).
        assert_eq!(word(out, 0), 0x00BE_24D0, "case {} vtable", c.index);
        assert_eq!(pair(0x38), base.words_38, "case {}", c.index);
        assert_eq!(pair(0x40), base.words_40, "case {}", c.index);
        assert_eq!(pair(0x50), base.words_50, "case {}", c.index);
        assert_eq!(word(out, 0xA8), base.doppler.to_bits(), "case {}", c.index);
        assert_eq!(word(out, 0xB0), base.value_b0.to_bits(), "case {}", c.index);
        assert_eq!(word(out, 0xB4), base.value_b4.to_bits(), "case {}", c.index);
        assert_eq!(word(out, 0xBC), base.loops, "case {}", c.index);
        assert_eq!(pair(0x38), src.words_38());
        assert_eq!(pair(0x40), src.words_40());
        assert_eq!(pair(0x50), src.words_50());
        assert_eq!(word(out, 0xB0), src.value_b0().to_bits());
        assert_eq!(word(out, 0xB4), src.value_b4().to_bits());
    }
}

/// `0x83EF80`: [`chunk_block_size`] on the channel counts 1 to 12 with the memo slots at -1: `eax` and the slot the exe
/// stored (the slot of a count above 6 stays -1, the one of a count 1..6 holds the answer).
#[test]
fn fn_0083ef80_chunk_block_size() {
    use mercs2_audio::mixer::chunk_block_size;
    let v = load(include_str!("fn_vectors/0083ef80.vec"), "0x0083ef80");
    assert_eq!(v.cases.len(), 10);
    let mut seen = [false; 13];
    for c in &v.cases {
        let ch = c.input_u32(0);
        let got = chunk_block_size(ch as i32).expect("1 or more channels");
        assert_eq!(c.output_u32(0), got, "case {} channels {ch}", c.index);
        if (1..=6).contains(&ch) {
            assert_eq!(word(&c.outputs[1], 4 * (ch as usize - 1)), got, "case {} memo slot", c.index);
        }
        seen[ch as usize] = true;
    }
    assert!(seen[1..=7].iter().all(|&s| s) && seen[12], "every count 1..6, one above and 12: {seen:?}");
    assert_eq!(chunk_block_size(0), None);
    assert_eq!(chunk_block_size(-3), None);
}

/// `0x8393D0`: [`chunk_geometry`] on formats 0 to 5 and 1 to 6 channels: the 0x18-byte record the exe left, every byte as
/// the port holds it (bytes the exe does not write, as the input had them). The rows that would divide by zero (no channel,
/// more than 6 for format 4) are not rows: the exe faults there, the port returns `false`.
#[test]
fn fn_008393d0_chunk_geometry() {
    use mercs2_audio::mixer::{chunk_geometry, ChunkGeometry, ChunkHeader};
    let v = load(include_str!("fn_vectors/008393d0.vec"), "0x008393d0");
    assert_eq!(v.cases.len(), 85);
    let mut formats = [0usize; 6];
    for c in &v.cases {
        let (ch, format, rec, hdr, trim) = (c.input_u32(0), c.input_u32(1), &c.inputs[2], &c.inputs[3], c.input_u32(4));
        let header = ChunkHeader { bytes: word(hdr, 0x38), frames: word(hdr, 0x44), extra: word(hdr, 0x48), flag_a: hdr[0x4C], flag_b: hdr[0x4D] };
        let mut out = ChunkGeometry { size_units: word(rec, 8), frame_units: word(rec, 0xC), ..ChunkGeometry::default() };
        assert!(chunk_geometry(format, ch, &header, trim, &mut out), "case {}", c.index);
        let want = [out.size, out.frames, out.size_units, out.frame_units, out.extra];
        let got: Vec<u32> = (0..5).map(|k| word(&c.outputs[0], 4 * k)).collect();
        assert_eq!(got, want, "case {} format {format} channels {ch}", c.index);
        assert_eq!(c.outputs[0][0x14], u8::from(out.flag), "case {}", c.index);
        assert_eq!(c.outputs[0][0x15..], rec[0x15..], "case {}: bytes +0x15.. are not written", c.index);
        formats[format as usize] += 1;
    }
    assert!(formats.iter().all(|&n| n > 0), "every format 0 to 5: {formats:?}");
    let mut out = ChunkGeometry::default();
    let header = ChunkHeader::default();
    assert!(!chunk_geometry(4, 0, &header, 0, &mut out) && !chunk_geometry(4, 7, &header, 0, &mut out), "format 4 divides by zero");
    assert!(!chunk_geometry(1, 0, &header, 0, &mut out) && !chunk_geometry(2, 0, &header, 0, &mut out), "formats 1 and 2 divide by zero");
}
