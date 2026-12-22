//! The look-from-to frame `0x825540` against the exe's own bytes: the vectors file that `mercs2_probe fn-vectors` wrote for
//! its spec (`tests/fn_vectors/00825540.yaml` -> `00825540.vec`), fed to [`mercs2_core::d3dx::aim_matrix`] and compared bit
//! for bit.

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

    /// The three floats of an input buffer.
    pub fn vec3(b: &[u8]) -> [f32; 3] {
        [0, 4, 8].map(|off| f32::from_bits(word(b, off)))
    }

    /// An invalid operation (infinity minus infinity, zero times infinity, 0 / 0) gives `0xFFC00000` on any x86 processor, x87
    /// and SSE alike; the machine the tests run on may be an arm64 one, which gives `0x7FC00000` for the same Rust. The two
    /// words compare equal here, and nothing else is loosened: a NaN with any other payload, or the pair the other way round,
    /// is a difference.
    pub fn same_bits(exe: u32, port: u32) -> bool {
        exe == port || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }
}

use mercs2_core::d3dx::{aim_matrix, IDENTITY};
use support::{load, returned, same_bits, vec3, word};

/// `0x825540`: the frame at `from` looking at `to`. Input 0 `to`, 2 `from`; output 0 the 64 bytes the exe writes: right, up
/// and forward rows and the position, the fourth column (0, 0, 0, 1).
#[test]
fn fn_00825540_aim_matrix() {
    let v = load(include_str!("fn_vectors/00825540.vec"), "0x00825540");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (71, 0));
    let (mut identity, mut ordinary) = (0, 0);
    for c in ok {
        let m = aim_matrix(vec3(&c.inputs[0]), vec3(&c.inputs[2]));
        for (i, w) in m.iter().enumerate() {
            let exe = word(&c.outputs[0], i * 4);
            assert!(same_bits(exe, w.to_bits()), "case {}: word {i}: {exe:#x} against {:#x}", c.index, w.to_bits());
        }
        if m[..12] == IDENTITY[..12] {
            identity += 1;
        } else {
            ordinary += 1;
        }
    }
    assert!(identity >= 2 && ordinary > 50, "identity {identity} ordinary {ordinary}");
}
