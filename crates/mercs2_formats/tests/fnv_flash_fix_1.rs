//! The lane flash_fix_1's exe functions in `mercs2_formats` against the exe's own bytes: each test reads the vectors file that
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

    fn is_signalling(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 && bits & 0x0040_0000 == 0
    }

    /// Whether any of `words` is a signalling NaN.
    pub fn any_signalling(words: &[u32]) -> bool {
        words.iter().any(|w| is_signalling(*w))
    }

    /// Compare the exe's output word with the port's. Two allowances, each for a difference of the machine and not of the
    /// code: on a row with a signalling-NaN input (`quiet`), a real x87 quiets a signalling NaN at the load where the
    /// emulator keeps its bits, so the top mantissa bit of a NaN output is set on both sides; and an invalid operation
    /// gives `0xFFC00000` on any x86 processor but `0x7FC00000` on the arm64 machine the tests run on, so that exact pair
    /// compares equal. Every other word compares bit for bit.
    pub fn same_word(exe: u32, port: u32, quiet: bool) -> bool {
        let fix = |w: u32| if quiet && w & 0x7FFF_FFFF > 0x7F80_0000 { w | 0x0040_0000 } else { w };
        let (exe, port) = (fix(exe), fix(port));
        exe == port || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }
}

use mercs2_formats::gfx_def::Matrix;

/// A matrix from six exe-layout words: `m11 m12 m13 m21 m22 m23` at +0, +4, +8, +0xC, +0x10, +0x14.
fn matrix_of(block: &[u8]) -> Matrix {
    let f = |off| support::f32_at(block, off);
    Matrix { a: f(0), c: f(4), tx: f(8), b: f(12), d: f(16), ty: f(20) }
}

/// The exe-layout words of a matrix.
fn words_of(m: &Matrix) -> [u32; 6] {
    [m.a.to_bits(), m.c.to_bits(), m.tx.to_bits(), m.b.to_bits(), m.d.to_bits(), m.ty.to_bits()]
}

/// `0x0075FC30` `GMatrix2D::SetInverse`, 267 bytes: the port's item is [`Matrix::set_inverse`]. Every one of the six words
/// the exe writes into `this` is compared. The rows include the singular ones (an identity linear part, translation
/// `(-tx, -ty)`), which the port's `Matrix::inverse` answered with `None`.
#[test]
fn fn_0075fc30_set_inverse() {
    let text = include_str!("fn_vectors/0075fc30.vec");
    let v = support::load(text, "0x0075fc30");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    assert!(!ok.is_empty(), "the vectors file has cases");
    let (mut singular, mut ordinary) = (0, 0);
    for c in ok {
        let src = matrix_of(&c.inputs[1]);
        let words: Vec<u32> = (0..6).map(|i| support::word_at(&c.inputs[1], 4 * i)).collect();
        let quiet = support::any_signalling(&words);
        let got = words_of(&src.set_inverse());
        for (i, port) in got.iter().enumerate() {
            let exe = support::word_at(&c.outputs[3], 4 * i);
            assert!(support::same_word(exe, *port, quiet), "case {} word {}: exe {:08x}, port {:08x}", c.index, i, exe, port);
        }
        if src.a * src.d - src.c * src.b == 0.0 {
            singular += 1;
        } else {
            ordinary += 1;
        }
    }
    assert!(singular >= 4 && ordinary >= 50, "the vectors reach both branches: {singular} singular rows, {ordinary} others");
}

/// `0x0075FB10` `GMatrix2D::TransformByInverse`, 282 bytes: the port's item is [`Matrix::transform_by_inverse`]. Both words
/// the exe writes into the result point are compared.
#[test]
fn fn_0075fb10_transform_by_inverse() {
    let text = include_str!("fn_vectors/0075fb10.vec");
    let v = support::load(text, "0x0075fb10");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    assert!(!ok.is_empty(), "the vectors file has cases");
    let (mut singular, mut ordinary) = (0, 0);
    for c in ok {
        let m = matrix_of(&c.inputs[0]);
        let (px, py) = (support::f32_at(&c.inputs[2], 0), support::f32_at(&c.inputs[2], 4));
        let mut words: Vec<u32> = (0..6).map(|i| support::word_at(&c.inputs[0], 4 * i)).collect();
        words.extend([px.to_bits(), py.to_bits()]);
        let quiet = support::any_signalling(&words);
        let [x, y] = m.transform_by_inverse(px, py);
        for (i, port) in [x.to_bits(), y.to_bits()].iter().enumerate() {
            let exe = support::word_at(&c.outputs[2], 4 * i);
            assert!(support::same_word(exe, *port, quiet), "case {} word {}: exe {:08x}, port {:08x}", c.index, i, exe, port);
        }
        if m.a * m.d - m.c * m.b == 0.0 {
            singular += 1;
        } else {
            ordinary += 1;
        }
    }
    assert!(singular >= 4 && ordinary >= 50, "the vectors reach both branches: {singular} singular rows, {ordinary} others");
}
