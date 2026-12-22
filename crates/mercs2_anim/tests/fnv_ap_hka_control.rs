//! The animated skeleton, its controls and its blend helpers against the exe's bytes. Vectors in `fn_vectors/`.

mod support {
    use mercs2_anim::graph::BonePose;
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file, check it is for `function` and the image above, and that every row returned.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(!v.cases.is_empty(), "no cases");
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} ended {:?}", c.index, c.end);
        }
        v
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    pub fn half(b: &[u8], off: usize) -> i16 {
        i16::from_le_bytes([b[off], b[off + 1]])
    }

    pub fn f32_at(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }

    pub fn floats(b: &[u8]) -> Vec<f32> {
        b.chunks_exact(4).map(|c| f32_at(c, 0)).collect()
    }

    /// `hkQsTransform`s in the exe's memory.
    pub fn poses(b: &[u8]) -> Vec<BonePose> {
        b.chunks_exact(0x30)
            .map(|p| {
                let lane = |at: usize| std::array::from_fn(|i| f32_at(p, at + 4 * i));
                BonePose { translation: lane(0), rotation: lane(0x10), scale: lane(0x20) }
            })
            .collect()
    }

    /// A signalling NaN: exponent all ones, mantissa not zero, top mantissa bit clear.
    fn is_snan(bits: u32) -> bool {
        (bits & 0x7F80_0000) == 0x7F80_0000 && (bits & 0x007F_FFFF) != 0 && (bits & 0x0040_0000) == 0
    }

    /// Signalling-NaN rows (main, 2026-12-21): the harness's emulator keeps a signalling NaN's bits through `fld`, and a
    /// real x87 quiets it at the load (INFERRED from Intel's manual). The port follows the processor. A row is one where
    /// an input holds a signalling NaN.
    pub fn snan_row(c: &Case) -> bool {
        c.inputs.iter().any(|i| i.chunks_exact(4).any(|w| is_snan(super::support::word(w, 0))))
    }

    /// One float output, bit for bit. Two exceptions, both from the briefs: on a signalling-NaN row both NaN sides are
    /// quieted first; and the invalid-operation NaN is `0xFFC00000` on x86 and `0x7FC00000` on the arm64 test machine
    /// (main, 2026-12-22), that exact pair only.
    pub fn same_word(what: &str, exe: u32, rust: u32, snan: bool) {
        let quiet = |b: u32| if f32::from_bits(b).is_nan() { b | 0x0040_0000 } else { b };
        if snan {
            assert_eq!(quiet(exe), quiet(rust), "{what} (a signalling-NaN row)");
        } else if !(exe == 0xFFC0_0000 && rust == 0x7FC0_0000) {
            assert_eq!(exe, rust, "{what}: exe {} rust {}", f32::from_bits(exe), f32::from_bits(rust));
        }
    }

    pub fn same_floats(what: &str, exe: &[u8], rust: &[f32], snan: bool) {
        assert_eq!(exe.len(), 4 * rust.len(), "{what}: length");
        for (i, r) in rust.iter().enumerate() {
            same_word(&format!("{what} word {i}"), word(exe, 4 * i), r.to_bits(), snan);
        }
    }

    pub fn same_poses(what: &str, exe: &[u8], rust: &[BonePose], snan: bool) {
        assert_eq!(exe.len(), 0x30 * rust.len(), "{what}: length");
        for (bone, p) in rust.iter().enumerate() {
            let lanes: Vec<f32> = p.translation.iter().chain(&p.rotation).chain(&p.scale).copied().collect();
            same_floats(&format!("{what} bone {bone}"), &exe[0x30 * bone..0x30 * (bone + 1)], &lanes, snan);
        }
    }
}

use mercs2_anim::hka_control as hka;
use support::*;

#[test]
fn fn_00887680_max_blended_track() {
    let v = load(include_str!("fn_vectors/00887680.vec"), "0x00887680");
    for c in &v.cases {
        // args: map (8 bytes), weights (4), slots, tracks; a null buffer is an empty input.
        let map: Vec<i16> = c.inputs[0].chunks_exact(2).map(|b| half(b, 0)).collect();
        let map = (!map.is_empty()).then_some(map.as_slice());
        let weights = (!c.inputs[1].is_empty()).then_some(c.inputs[1].as_slice());
        let (slots, tracks) = (c.input_u32(2) as i32, c.input_u32(3) as i32);
        if let Some(map) = map {
            assert!(tracks <= map.len() as i32, "case {}: {tracks} tracks for the map", c.index);
        }
        let got = hka::max_blended_track(map, weights, slots, tracks);
        assert_eq!(got as u32, c.output_u32(0), "case {}", c.index);
    }
}

/// The params block's fields the blend helpers read: `+4`, `+8`, `+0xC`, and whether `+0x10` / `+0x14` are null.
fn blend<'a>(params: &[u8], bytes: &'a [u8], map: &'a [i16], case: u32, limit: i32) -> hka::HkaTrackBlend<'a> {
    let max_track = word(params, 4) as i32;
    assert!(max_track < limit, "case {case}: last track {max_track}");
    hka::HkaTrackBlend {
        max_track,
        num_slots: word(params, 8) as i32,
        weight: f32_at(params, 0xC),
        track_weights: (word(params, 0x10) != 0).then_some(bytes),
        track_to_slot: (word(params, 0x14) != 0).then_some(map),
    }
}

fn halves(b: &[u8]) -> Vec<i16> {
    b.chunks_exact(2).map(|b| half(b, 0)).collect()
}

#[test]
fn fn_00886f40_blend_float_tracks() {
    let v = load(include_str!("fn_vectors/00886f40.vec"), "0x00886f40");
    for c in &v.cases {
        // args: params, floats, accum, src, bytes, map.
        let snan = snan_row(c);
        let map = halves(&c.inputs[5]);
        let params = blend(&c.inputs[0], &c.inputs[4], &map, c.index, 8);
        let source = floats(&c.inputs[3]);
        let mut out = floats(&c.inputs[1]);
        let mut accum = floats(&c.inputs[2]);
        let null_accum = accum.is_empty();
        hka::blend_float_tracks(&params, &source, &mut out, (!null_accum).then_some(accum.as_mut_slice()));
        same_floats(&format!("case {} floats", c.index), &c.outputs[0], &out, snan);
        same_floats(&format!("case {} accumulated", c.index), &c.outputs[1], &accum, snan);
    }
}

#[test]
fn fn_008873b0_blend_transform_tracks() {
    let v = load(include_str!("fn_vectors/008873b0.vec"), "0x008873b0");
    for c in &v.cases {
        // args: params, pose, accum, src, bytes, map.
        let snan = snan_row(c);
        let map = halves(&c.inputs[5]);
        let params = blend(&c.inputs[0], &c.inputs[4], &map, c.index, 3);
        let source = poses(&c.inputs[3]);
        let mut pose = poses(&c.inputs[1]);
        let mut accum = floats(&c.inputs[2]);
        let null_accum = accum.is_empty();
        hka::blend_transform_tracks(&params, &source, &mut pose, (!null_accum).then_some(accum.as_mut_slice()));
        same_poses(&format!("case {} pose", c.index), &c.outputs[0], &pose, snan);
        same_floats(&format!("case {} accumulated", c.index), &c.outputs[1], &accum, snan);
    }
}

#[test]
fn fn_008876e0_add_transform_tracks() {
    let v = load(include_str!("fn_vectors/008876e0.vec"), "0x008876e0");
    for c in &v.cases {
        // args: params, pose, src, bytes, map.
        let snan = snan_row(c);
        let map = halves(&c.inputs[4]);
        let params = blend(&c.inputs[0], &c.inputs[3], &map, c.index, 2);
        let source = poses(&c.inputs[2]);
        let mut pose = poses(&c.inputs[1]);
        hka::add_transform_tracks(&params, &map, &source, &mut pose);
        same_poses(&format!("case {} pose", c.index), &c.outputs[0], &pose, snan);
    }
}

#[test]
fn fn_008948e0_normalize_blended_pose() {
    let v = load(include_str!("fn_vectors/008948e0.vec"), "0x008948e0");
    for c in &v.cases {
        // args: pose (6 bones), weights (6), n.
        let n = c.input_u32(2) as usize;
        assert!(n <= 6, "case {}: {n} bones", c.index);
        let mut pose = poses(&c.inputs[0]);
        let weights = floats(&c.inputs[1]);
        hka::normalize_blended_pose(&mut pose[..n], &weights);
        same_poses(&format!("case {}", c.index), &c.outputs[0], &pose, snan_row(c));
    }
}
