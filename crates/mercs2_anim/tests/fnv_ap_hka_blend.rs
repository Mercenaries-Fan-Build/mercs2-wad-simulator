//! Job `ap_hka_blend`: the exe functions of this job checked against their own bytes. Each `fn_vectors/<va>.yaml` is run
//! by `mercs2_probe fn-vectors` on `mercs2_unpacked.exe`; the `.vec` file it wrote is read here and fed to the port's own
//! items, and every captured output is compared bit for bit.

mod support {
    use mercs2_anim::graph::BonePose;
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file and check it is for `function` and for the image above, and that every row returned.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(!v.cases.is_empty(), "vectors file holds no case");
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} ended {:?}", c.index, c.end);
        }
        v
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    pub fn half(b: &[u8], off: usize) -> u16 {
        u16::from_le_bytes([b[off], b[off + 1]])
    }

    /// The `hkQsTransform` at `off`: translation, rotation, scale, four lanes each.
    pub fn pose(b: &[u8], off: usize) -> BonePose {
        let lanes = |at: usize| [0, 1, 2, 3].map(|l| f32::from_bits(word(b, off + at + 4 * l)));
        BonePose { translation: lanes(0), rotation: lanes(16), scale: lanes(32) }
    }

    pub fn poses(b: &[u8]) -> Vec<BonePose> {
        (0..b.len() / 48).map(|i| pose(b, 48 * i)).collect()
    }

    pub fn pose_bits(p: &BonePose) -> Vec<u32> {
        p.translation.iter().chain(&p.rotation).chain(&p.scale).map(|v| v.to_bits()).collect()
    }

    /// The NaN an invalid operation gives: `0xFFC00000` on any x86 processor, x87 and SSE alike, and `0x7FC00000` on
    /// the arm64 machine the tests run on, for the same Rust (main, 2026-12-22). The port is not changed for it. The pair
    /// is exact: the exe's `0xFFC00000` against the port's `0x7FC00000`, in that order, and nothing else.
    fn invalid_operation_pair(exe: u32, rust: u32) -> bool {
        exe == 0xFFC0_0000 && rust == 0x7FC0_0000
    }

    /// Two records compared lane by lane, bit for bit but for [`invalid_operation_pair`].
    pub fn same_pose(what: &str, port: &BonePose, exe: &BonePose) {
        for (lane, (r, e)) in pose_bits(port).into_iter().zip(pose_bits(exe)).enumerate() {
            if !invalid_operation_pair(e, r) {
                assert_eq!(e, r, "{what} word {lane}");
            }
        }
    }

    /// The bone count a row gives: none for a count of 0 or less, else at most the three records the spec lays out.
    pub fn record_count(c: &Case, input: usize) -> usize {
        let n = usize::try_from(c.input_u32(input) as i32).unwrap_or(0);
        assert!(n <= 3, "case {}: {n} bones in a three-record skeleton", c.index);
        n
    }
}

use mercs2_anim::pose::{local_to_model, local_to_model_at_origin};
use mercs2_anim::ragdoll::{bone_descendants, find_bone};
use support::*;

const FN_87ABC0: &str = include_str!("fn_vectors/0087abc0.vec");
const FN_87ADC0: &str = include_str!("fn_vectors/0087adc0.vec");
const FN_87BC10: &str = include_str!("fn_vectors/0087bc10.vec");
const FN_87A430: &str = include_str!("fn_vectors/0087a430.vec");

#[test]
fn fn_0087abc0_local_to_model() {
    for c in &load(FN_87ABC0, "0x0087abc0").cases {
        let n = record_count(c, 0);
        let parents: Vec<i16> = (0..n).map(|i| half(&c.inputs[1], 2 * i) as i16).collect();
        let (world, local) = (pose(&c.inputs[2], 0), poses(&c.inputs[3]));
        let mut out = poses(&c.inputs[4]);
        local_to_model(&parents, &world, &local, &mut out).unwrap_or_else(|e| panic!("case {}: {e}", c.index));
        let exe = poses(&c.outputs[0]);
        assert_eq!(out.len(), exe.len(), "case {}", c.index);
        for (i, (port, exe)) in out.iter().zip(&exe).enumerate() {
            same_pose(&format!("case {} record {i}", c.index), port, exe);
        }
    }
}

#[test]
fn fn_0087adc0_local_to_model_at_origin() {
    for c in &load(FN_87ADC0, "0x0087adc0").cases {
        let n = record_count(c, 0);
        let parents: Vec<i16> = (0..n).map(|i| half(&c.inputs[1], 2 * i) as i16).collect();
        let local = poses(&c.inputs[2]);
        let mut out = poses(&c.inputs[3]);
        local_to_model_at_origin(&parents, &local, &mut out).unwrap_or_else(|e| panic!("case {}: {e}", c.index));
        let exe = poses(&c.outputs[0]);
        assert_eq!(out.len(), exe.len(), "case {}", c.index);
        for (i, (port, exe)) in out.iter().zip(&exe).enumerate() {
            same_pose(&format!("case {} record {i}", c.index), port, exe);
        }
    }
}

#[test]
fn fn_0087bc10_bone_descendants() {
    for c in &load(FN_87BC10, "0x0087bc10").cases {
        // inputs: skeleton, start, out, parents, items, scratch, tls
        let n = usize::try_from(word(&c.inputs[0], 0x10) as i32).unwrap_or(0);
        assert!(n <= 8, "case {}: {n} bones in an eight-bone skeleton", c.index);
        let parents: Vec<i16> = (0..n).map(|i| half(&c.inputs[3], 2 * i) as i16).collect();
        let held = word(&c.inputs[2], 4) as usize;
        assert!(held <= 16, "case {}: {held} elements in an array of 16", c.index);
        let mut out: Vec<u16> = (0..held).map(|i| half(&c.inputs[4], 2 * i)).collect();
        let start = c.input_u32(1) as u16;
        bone_descendants(&parents, start, &mut out).unwrap_or_else(|e| panic!("case {}: {e}", c.index));

        let (array, items) = (&c.outputs[0], &c.outputs[1]);
        assert_eq!(out.len(), word(array, 4) as usize, "case {}: size", c.index);
        assert_eq!(word(array, 8), word(&c.inputs[2], 8), "case {}: capacity", c.index);
        assert!(out.len() <= 16, "case {}: {} elements in an array of 16", c.index, out.len());
        let mut memory = c.inputs[4].clone();
        for (i, v) in out.iter().enumerate() {
            memory[2 * i..2 * i + 2].copy_from_slice(&v.to_le_bytes());
        }
        assert_eq!(&memory, items, "case {}: elements", c.index);
    }
}

#[test]
fn fn_0087a430_find_bone() {
    for c in &load(FN_87A430, "0x0087a430").cases {
        // inputs: skeleton, name, compare, list, bone0..bone3, s0..s3
        let count = usize::try_from(word(&c.inputs[0], 0x10) as i32).unwrap_or(0);
        assert!(count <= 4, "case {}: {count} bones in a four-bone skeleton", c.index);
        let hash = |b: &[u8]| {
            let end = b.iter().position(|&x| x == 0).unwrap_or(b.len());
            mercs2_formats::hash::pandemic_hash_m2_bytes(&b[..end])
        };
        let names: Vec<u32> = (0..count).map(|i| hash(&c.inputs[8 + i])).collect();
        let found = find_bone(&names, hash(&c.inputs[1])).map_or(u16::MAX, |i| i as u16);
        assert_eq!(found, c.output_u32(0) as u16, "case {}", c.index);
    }
}
