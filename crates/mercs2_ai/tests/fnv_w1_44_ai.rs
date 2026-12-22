//! The lane w1_44_ai's public items against the exe's own bytes: each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the same
//! inputs to the port's item, and compares what the exe captured bit for bit.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file and check it is for `function` and for the image above.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// The cases that returned, and how many did not.
    pub fn returned(v: &Vectors) -> (Vec<&Case>, usize) {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        let other = v.cases.len() - ok.len();
        (ok, other)
    }

    /// The little-endian word at `off` of a captured buffer.
    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// Whether the exe's float output word `exe` and the port's `port` agree. Bit for bit, with one exception: the NaN an
    /// invalid operation gives (`0·∞`, `∞−∞`, `0/0`, the root of a negative) is `0xFFC00000` on any x86 processor, which is
    /// what the exe gives, and `0x7FC00000` on the arm64 machine the tests run on, for the same Rust. So the exe's
    /// `0xFFC00000` and the port's `0x7FC00000` compare equal, and nothing else is loosened: any other NaN payload, or the
    /// pair the other way round, differs (main, 2026-12-22).
    pub fn same_f32(exe: u32, port: f32) -> bool {
        exe == port.to_bits() || (exe == 0xFFC0_0000 && port.to_bits() == 0x7FC0_0000)
    }
}

use mercs2_ai::nav::AgentBody;
use mercs2_core::glam::Vec3;
use support::{load, returned, same_f32, word};

/// `0x559870`, tested-part: the front point `AgentBody::front` returns, the exe's words `+0..+8` of the out buffer. Not
/// covered: the words `+0xC` (the count plus one, from `[ECX+0x28C]`) and `+0x10..+0x1C` (the quaternion copy), which the
/// port's item does not return, so the function is open. The vectors hold 192 cases, all `returned`; the count's branch
/// (`JNC` at `0x5598D4`) is reached by cases 1 to 3 and does not change the point.
#[test]
fn fn_00559870_front_point() {
    let v = load(include_str!("fn_vectors/00559870.vec"), "0x00559870");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (192, 0));
    for c in ok {
        let agent = &c.inputs[0];
        let fl = |o: usize| f32::from_bits(word(agent, o));
        let body = AgentBody {
            pos: Vec3::new(fl(0x280), fl(0x284), fl(0x288)),
            quat: [fl(0x290), fl(0x294), fl(0x298), fl(0x29C)],
            box_min: Vec3::ZERO,
            box_max: Vec3::new(0.0, 0.0, fl(0x2B4)),
            velocity: Vec3::ZERO,
        };
        let got = body.front();
        let out = &c.outputs[2];
        let want = [word(out, 0), word(out, 4), word(out, 8)];
        let agrees = same_f32(want[0], got.x) && same_f32(want[1], got.y) && same_f32(want[2], got.z);
        assert!(agrees, "case {}: exe {:x?} port {:?}", c.index, want, [got.x, got.y, got.z]);
    }
}
