//! `0x896B00` and `0x896E60`, a body's transform at a time of its sweep, against the exe's own bytes.

use mercs2_physics::hkp::motion::Motion;

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    pub fn vectors(text: &str, function: &str, rows: usize) -> Vec<Case> {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert_eq!(v.cases.len(), rows, "row count");
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row returned");
        v.cases
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    pub fn float(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }
}

use support::{float, vectors, word};

const ROWS_896B00: usize = 696;
const ROWS_896E60: usize = 710;

/// The motion whose sweep is the 0x4C bytes at `motion + 0x40`: com0, com1, rot0, rot1, comLocal.
fn motion(state: &[u8]) -> Motion {
    let lanes = |at: usize| -> [f32; 4] { core::array::from_fn(|k| float(state, at + 4 * k)) };
    let mut m = Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0, 0, 0);
    m.com0 = lanes(0x00);
    m.com1 = lanes(0x10);
    m.rot0 = lanes(0x20);
    m.rot1 = lanes(0x30);
    m.com_local = [float(state, 0x40), float(state, 0x44), float(state, 0x48), 0.0];
    m
}

fn differing(exe: &[u8], port: &[f32; 16]) -> Option<String> {
    (0..16)
        .find(|&k| word(exe, 4 * k) != port[k].to_bits())
        .map(|k| format!("lane {k}: exe {:#010x} port {:#010x}", word(exe, 4 * k), port[k].to_bits()))
}

#[test]
fn fn_00896b00_transform_at_a_time() {
    let cases = vectors(include_str!("fn_vectors/00896b00.vec"), "0x00896b00", ROWS_896B00);
    let bad: Vec<String> = cases
        .iter()
        .filter_map(|c| {
            let got = motion(&c.inputs[0]).transform_at(float(&c.inputs[1], 0));
            differing(&c.outputs[0], &got).map(|d| format!("case {}: {d}", c.index))
        })
        .collect();
    assert!(bad.is_empty(), "{} rows differ, first: {:?}", bad.len(), &bad[..bad.len().min(8)]);
}

#[test]
fn fn_00896e60_transform_after_a_step() {
    let cases = vectors(include_str!("fn_vectors/00896e60.vec"), "0x00896e60", ROWS_896E60);
    let bad: Vec<String> = cases
        .iter()
        .filter_map(|c| {
            let got = motion(&c.inputs[0]).transform_after(float(&c.inputs[1], 0), float(&c.inputs[2], 0));
            differing(&c.outputs[0], &got).map(|d| format!("case {}: {d}", c.index))
        })
        .collect();
    assert!(bad.is_empty(), "{} rows differ, first: {:?}", bad.len(), &bad[..bad.len().min(8)]);
}

/// The exe's two functions on one state and time with dt = 0: they give different transforms where
/// `0x896E60`'s store of `time − com0.w` rounds, and each port entry follows its own.
#[test]
fn fn_00896b00_and_00896e60_round_the_fraction_differently() {
    let at = vectors(include_str!("fn_vectors/00896b00.vec"), "0x00896b00", ROWS_896B00);
    let after = vectors(include_str!("fn_vectors/00896e60.vec"), "0x00896e60", ROWS_896E60);
    let mut same_input = 0;
    let mut apart = 0;
    for a in &at {
        let step = after.iter().find(|b| b.inputs[0] == a.inputs[0] && b.inputs[1] == a.inputs[1] && word(&b.inputs[2], 0) == 0);
        let Some(b) = step else { continue };
        same_input += 1;
        if a.outputs[0] != b.outputs[0] {
            apart += 1;
            let m = motion(&a.inputs[0]);
            let time = float(&a.inputs[1], 0);
            assert_eq!(differing(&a.outputs[0], &m.transform_at(time)), None, "case {}", a.index);
            assert_eq!(differing(&b.outputs[0], &m.transform_after(time, 0.0)), None, "case {}", b.index);
        }
    }
    assert!(same_input >= 5 && apart > 0, "{same_input} shared inputs, {apart} with different answers");
    eprintln!("{same_input} shared inputs, {apart} with different answers");
}
