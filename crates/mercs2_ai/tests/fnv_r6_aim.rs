//! The job r6_aim's items of `fight.rs` against the exe's own bytes: each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the same
//! inputs to the port's item, and compares what the exe answered.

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

    /// The little-endian word at `off` of a buffer.
    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// The float at `off` of a buffer.
    pub fn float(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }
}

use mercs2_ai::fight::{seen_by_a_viewer, Viewer};
use mercs2_core::glam::Vec3;
use support::{float, load, returned, word};

/// `0x591A60`: whether any viewer has a point in front of it. Input 0 the AI manager (the viewers at `+0x438`, 0x54 bytes
/// each, position then quaternion at `+0x10`; the count, signed, at `+0x4BC`), input 1 the point; the answer in `al`.
#[test]
fn fn_00591a60_seen_by_a_viewer() {
    let v = load(include_str!("fn_vectors/00591a60.vec"), "0x00591a60");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (364, 0));
    let (mut seen, mut unseen, mut none, mut second) = (0, 0, 0, 0);
    for c in ok {
        let (mgr, point) = (&c.inputs[0], &c.inputs[1]);
        let v3 = |b: &[u8], o: usize| Vec3::new(float(b, o), float(b, o + 4), float(b, o + 8));
        // the exe's `0x58E3F0` writes at most two, and the spec gives no more
        let count = word(mgr, 0x4BC) as i32;
        assert!(count <= 2, "case {}: {count} viewers", c.index);
        let viewers: Vec<Viewer> = (0..count.max(0) as usize)
            .map(|i| {
                let at = 0x438 + i * 0x54;
                Viewer { pos: v3(mgr, at), quat: [float(mgr, at + 0x10), float(mgr, at + 0x14), float(mgr, at + 0x18), float(mgr, at + 0x1C)] }
            })
            .collect();
        let exe = c.output_u32(0) & 0xFF != 0;
        let port = seen_by_a_viewer(&viewers, v3(point, 0));
        assert_eq!(port, exe, "case {}: {viewers:?} {:?}", c.index, v3(point, 0));
        seen += usize::from(exe);
        unseen += usize::from(!exe);
        none += usize::from(viewers.is_empty());
        second += usize::from(exe && viewers.len() == 2 && !seen_by_a_viewer(&viewers[..1], v3(point, 0)));
    }
    assert!(seen > 80 && unseen > 80 && none > 1 && second > 10, "seen {seen} unseen {unseen} none {none} second {second}");
}
