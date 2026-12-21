//! The reader the in-crate vector tests share (`drop_zone`, `planner`, `mind`): the exe functions they check work on
//! private state, so their tests sit inside the module that owns it. The tests of what the crate exports are in
//! `tests/fn_vectors.rs`, which has its own copy of these three functions (an integration test cannot see this module).
//! Vectors files: `tests/fn_vectors/<va>.vec`, made by `mercs2_probe fn-vectors` from the spec beside each.

use mercs2_formats::fn_vectors::{Case, End, Vectors};

/// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

/// Parse a vectors file and check it is for `function` and for the image above.
pub(crate) fn load(text: &str, function: &str) -> Vectors {
    let v = Vectors::parse(text).expect("vectors file parses");
    assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
    assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
    v
}

/// The cases that returned, and how many did not.
pub(crate) fn returned(v: &Vectors) -> (Vec<&Case>, usize) {
    let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
    let other = v.cases.len() - ok.len();
    (ok, other)
}

/// The little-endian word at `off` of a captured buffer.
pub(crate) fn word(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}
