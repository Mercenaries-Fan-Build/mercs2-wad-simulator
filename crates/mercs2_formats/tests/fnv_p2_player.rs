//! The lane p2_player's exe functions in `mercs2_formats` against the exe's own bytes: each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for one function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`: the exe's machine
//! code run in the emulator on the spec's cases), feeds the same inputs to the port's own item, and compares the captured
//! outputs bit for bit.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<va>.vec`.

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

    /// The cases that returned, and how many did not: the exe's `fault`, `limit`, `left` and `badstack` rows.
    pub fn returned(v: &Vectors) -> (Vec<&Case>, usize) {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        let other = v.cases.len() - ok.len();
        (ok, other)
    }

    /// The little-endian word at byte `off` of a captured block.
    pub fn word_at(block: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(block[off..off + 4].try_into().expect("a word is 4 bytes"))
    }

    /// The little-endian float at byte `off` of a captured block.
    pub fn f32_at(block: &[u8], off: usize) -> f32 {
        f32::from_bits(word_at(block, off))
    }
}

use mercs2_formats::lineregion::LineShape;

/// `0x0045EBB0` (`FUN_0045ebb0`, 335 bytes), the point-in-line-region test: the bounds box, then an even-odd count of
/// the polygon's edges crossed by the ray to +x. The port's item is [`LineShape::holds`]. The exe returns a bool in `al`
/// (`mov al,[esp+0x10]; and al,1`); the test compares the low byte of `eax`, the part the caller reads.
///
/// The spec's shape record holds the count (+0x1C), the bounds (+0x34 max X, +0x38 max Z, +0x3C min X, +0x40 min Z) and
/// a pointer to the points (+0x20, eight bytes each). The test builds the port's [`LineShape`] from the same words.
#[test]
fn fn_0045ebb0_holds() {
    let text = include_str!("fn_vectors/0045ebb0.vec");
    let v = support::load(text, "0x0045ebb0");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    assert!(!ok.is_empty(), "the vectors file has cases");
    let (mut trues, mut crossing_rows) = (0, 0);
    for c in ok {
        let (shape, pt, pts) = (&c.inputs[0], &c.inputs[1], &c.inputs[2]);
        let count = support::word_at(shape, 28) as usize;
        // The record's pointer is the buffer's offset 8 (the spec's `at: 8`): point i is at 8 + 8i.
        let points: Vec<[f32; 2]> = (0..count).map(|i| [support::f32_at(pts, 8 + 8 * i), support::f32_at(pts, 12 + 8 * i)]).collect();
        let line = LineShape {
            kind: 2,
            points,
            min_x: support::f32_at(shape, 60),
            max_x: support::f32_at(shape, 52),
            min_z: support::f32_at(shape, 64),
            max_z: support::f32_at(shape, 56),
            placed: true,
        };
        let port = line.holds(support::f32_at(pt, 0), support::f32_at(pt, 8));
        let exe = support::word_at(&c.outputs[0], 0) & 0xFF != 0;
        assert_eq!(port, exe, "the bool, case {}", c.index);
        trues += usize::from(exe);
        // A row past the bounds test with at least three points: the code that counts crossings ran.
        let (px, pz) = (support::f32_at(pt, 0), support::f32_at(pt, 8));
        let in_bounds = !(line.min_x > px || px > line.max_x || line.min_z > pz || pz > line.max_z);
        crossing_rows += usize::from(in_bounds && count >= 3);
    }
    // The seeded rows reach the crossing code and both answers: a vectors file of rejects and empty shapes would pass too.
    assert!(trues >= 40 && crossing_rows >= 400, "the vectors reach the crossing code: {trues} true rows, {crossing_rows} crossing rows");
}
