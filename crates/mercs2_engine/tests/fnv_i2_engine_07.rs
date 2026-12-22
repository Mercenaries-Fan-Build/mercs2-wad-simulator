//! The `i2_engine_07` infill functions of `mercs2_engine`, against the exe's own bytes: each test reads the vectors file
//! `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`: the exe's machine
//! code run in the emulator on the spec's cases), feeds the same inputs to the port's own item, and compares every
//! captured output.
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

    pub fn word(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
    }
}

use support::{load, returned, word};

/// `0x4FBA10(eax = row, ecx = input config)`: the remap page's text for a row. Every returned row is compared: the exe
/// answers a pointer; the test finds the row whose table word (`0x00D1E5D8`, captured) it is, or the empty string
/// `0x00BA8B09`, reads the text at the pointer from the captured strings (`0x00BB2B80..`), and compares it with what
/// [`mercs2_engine::controls::action_text`] answers for the same row and page flag (`[cfg+0xFC8] == 1`). The rows reach
/// both pages, rows below 0, 0x17, 0x18, 0x19 and the largest.
#[test]
fn fn_004fba10_action_text() {
    use mercs2_engine::controls::action_text;
    const STRINGS: u32 = 0x00BB_2B80;
    const EMPTY: u32 = 0x00BA_8B09;
    let v = load(include_str!("fn_vectors/004fba10.vec"), "0x004fba10");
    let (ok, other) = returned(&v);
    assert_eq!(other, 0);
    assert!(ok.len() >= 60);
    let (mut empty, mut texts) = (0, 0);
    for c in ok {
        let row = c.input_u32(0) as i32;
        let joystick = word(&c.inputs[1], 0xFC8) == 1;
        let p = c.output_u32(0);
        let table = &c.outputs[1];
        let want = if p == EMPTY {
            empty += 1;
            String::new()
        } else {
            let i = (0..25).find(|&i| word(table, 4 * i) == p).unwrap_or_else(|| panic!("case {}: answer {p:#x} is not in the table", c.index));
            assert_eq!(i as i32, row, "case {}: the exe answers another row's text", c.index);
            texts += 1;
            let s = &c.outputs[2][(p - STRINGS) as usize..];
            String::from_utf8(s[..s.iter().position(|&b| b == 0).expect("terminated")].to_vec()).expect("ascii")
        };
        assert_eq!(action_text(joystick, row), want, "case {} row {row} joystick page {joystick}", c.index);
    }
    assert!(empty > 0 && texts > 0);
}
