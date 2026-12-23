//! Lane joint_diverge: the hinge without limits' constructor and setInBodySpace against the exe's own bytes.

use mercs2_physics::hkp::joint::{Axes, Hinge};

mod support {
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(!v.cases.is_empty() && v.cases.iter().all(|c| c.end == End::Returned), "every case returns");
        v
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    pub fn v3(b: &[u8], off: usize) -> [f32; 3] {
        [0, 4, 8].map(|o| f32::from_bits(word(b, off + o)))
    }

    /// The exe's word against the port's. The harness keeps a signalling NaN's bits through `fld` where an x87 quiets
    /// it: on a row whose inputs hold one, NaNs are quietened on both sides. An invalid operation gives `0xFFC00000` on
    /// the exe's x86 and `0x7FC00000` on arm64 for the same Rust; only that exact pair is taken as equal.
    pub fn same(exe: u32, port: u32, snan_row: bool) -> bool {
        let both_nan = f32::from_bits(exe).is_nan() && f32::from_bits(port).is_nan();
        let (e, p) = if snan_row && both_nan { (exe | 0x0040_0000, port | 0x0040_0000) } else { (exe, port) };
        e == p || (e == 0xFFC0_0000 && p == 0x7FC0_0000)
    }

    pub fn snan_row(inputs: &[Vec<u8>]) -> bool {
        inputs.iter().any(|b| b.as_chunks::<4>().0.iter().map(|w| u32::from_le_bytes(*w)).any(|w| w & 0x7FC0_0000 == 0x7F80_0000 && w & 0x003F_FFFF != 0))
    }
}

use support::{load, same, snan_row, v3};

/// The offsets in the object of the three axes of each frame and of the two pivots.
const AXES: [usize; 2] = [0x20, 0x60];
const PIVOTS: [usize; 2] = [0x50, 0x90];

fn words(axes: [Axes; 2], pivots: [[f32; 3]; 2]) -> Vec<(usize, u32)> {
    let mut out = Vec::new();
    for k in 0..2 {
        for (c, v) in axes[k].iter().enumerate() {
            out.extend((0..3).map(|i| (AXES[k] + 0x10 * c + 4 * i, v[i].to_bits())));
        }
        out.extend((0..3).map(|i| (PIVOTS[k] + 4 * i, pivots[k][i].to_bits())));
    }
    out
}

fn compare(h: &Hinge, exe: &[u8], snan: bool, case: u32) {
    let f = h.frames;
    for (at, port) in words([f.axes_a, f.axes_b], [f.pivot_a, f.pivot_b]) {
        let exe = support::word(exe, at);
        assert!(same(exe, port, snan), "case {case}: +0x{at:X}: exe {exe:08X} port {port:08X}");
    }
}

#[test]
fn fn_008e5d80_hinge_new() {
    let v = load(include_str!("fn_vectors/008e5d80.vec"), "0x008e5d80");
    for c in &v.cases {
        let exe = &c.outputs[0];
        let h = Hinge::new();
        // The object the doc of `Hinge` names: the vtable and the types of the three atoms.
        let types = [0x10, 0xA0, 0xA4].map(|at| support::word(exe, at) & 0xFFFF);
        assert_eq!((support::word(exe, 0), types), (0x00B5_9764, [2, 0xC, 5]), "case {}", c.index);
        compare(&h, exe, false, c.index);
        assert_eq!(h.free_axis, exe[0xA2], "case {}: the free axis", c.index);
    }
}

// OPEN 0x008DFC70: `LimitedHinge::set_in_world_space` against `fn_vectors/008dfc70.vec` (515 returned rows) has no
// test here. 513 rows agree bit for bit, the outpost gate's yaws among them. Rows 380 and 381 (axis (0, +inf, 0) and
// (0, -inf, 0), both transforms zero but for py 150, pivot (0, 150, 0)) differ in 12 words, NaN signs only: the exe
// has `0x7FC00000` where the port on arm64 has `0xFFC00000` (the invalid operation's NaN after the perpendicular's
// sign change, the reverse of the one pair the comparison may let through).

#[test]
fn fn_008e5960_hinge_set_in_body_space() {
    let v = load(include_str!("fn_vectors/008e5960.vec"), "0x008e5960");
    for c in &v.cases {
        let [pa, pb, aa, ab] = [1, 2, 3, 4].map(|i| v3(&c.inputs[i], 0));
        let mut h = Hinge::new();
        h.set_in_body_space(pa, pb, aa, ab);
        // The setter writes the frames alone.
        let (before, after) = (&c.inputs[0], &c.outputs[0]);
        assert_eq!((&after[..0x20], &after[0xA0..]), (&before[..0x20], &before[0xA0..]), "case {}", c.index);
        compare(&h, &c.outputs[0], snan_row(&c.inputs[1..]), c.index);
    }
}
