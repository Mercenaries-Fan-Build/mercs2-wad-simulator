//! The engine crate's lane w1_07 functions against the exe's own bytes: each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`: the exe's
//! machine code run in the emulator on the spec's cases), feeds the same inputs to the port's own item, and compares
//! every captured output bit for bit.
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
}

use support::{load, returned};

// OPEN 0x0068BF70: `spawn::row_changed(new, old)` (private, spawn.rs:518) differs from the exe; vectors `0068bf70.vec` (254 rows,
// all `returned`) stay, the test is not committed. Failing cases, record words named by their exe offsets
// (`+0x18`, `+0x1C`, `+4`, `+0`; the port reads them as stance, action, action_direction, damage_direction):
//   vectors row 1: new = old = {+0:4, +4:3, +0x18:1, +0x1C:2} (two row objects, same words): the exe returns 1 (the
//     `+0x18` and `+0x1C` words are equal: `JZ 0x68BF9F`); the port returns false (all four words equal).
//   vectors row 2: old differs from new only in +0x18 (2 for 1): the exe returns 0 (`+4` and `+0` equal: `JZ 0x68BF78`);
//     the port returns true (a word differs).
// Also not reached by the spec: `new` and `old` the same object (exe returns 0 at 0x68BF76), the harness cannot alias them.

/// `0x689F20`: `spawn::action_fade(action, old)`, the seconds a switch to `action` fades over. Every case returns;
/// the cases cover every compared constant, its neighbours, each old action branch and the table's three values.
#[test]
fn fn_00689f20_action_fade() {
    let v = load(include_str!("fn_vectors/00689f20.vec"), "0x00689f20");
    let (ok, other) = returned(&v);
    assert_eq!(other, 0, "every case returns");
    assert_eq!(ok.len(), 396);
    for c in ok {
        let (action, old) = (c.input_u32(0), c.input_u32(1));
        let fade = mercs2_engine::spawn::action_fade(action, old);
        assert_eq!(fade.to_bits(), c.output_u32(0), "case {} action 0x{action:08X} old 0x{old:08X}", c.index);
    }
}
