//! The exe's own bytes (`tests/fn_vectors/*.vec`, run by `mercs2_probe fn-vectors`) against the dispatcher's agent2
//! records ([`mercs2_physics::hkp::dispatch::AGENT2_RECORDS`]).

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }
    pub fn all_returned(v: &Vectors) -> Vec<&Case> {
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
        }
        v.cases.iter().collect()
    }
    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }
}

use mercs2_physics::hkp::dispatch::AGENT2_RECORDS;
use support::{all_returned, load, word};

/// Runs the filler's vectors and compares the words the exe wrote at `+0x00..+0x0C`, and when `flag_bytes` is given the
/// bytes at `+0x10` and `+0x11`, with the one row of the port's table whose create is `create`.
fn check_filler(text: &str, function: &str, create: u32, flag_bytes: Option<[u8; 2]>) {
    let v = load(text, function);
    let rows = all_returned(&v);
    assert!(!rows.is_empty());
    let matches: Vec<_> = AGENT2_RECORDS.iter().filter(|r| r.create == create).collect();
    assert_eq!(matches.len(), 1, "one row of the port's table has create {create:#x}");
    let r = matches[0];
    for c in rows {
        let out = &c.outputs[1];
        assert_eq!(word(out, 0), r.create, "case {} +0x00", c.index);
        assert_eq!(word(out, 4), r.get_penetrations, "case {} +0x04", c.index);
        assert_eq!(word(out, 8), r.get_closest_points, "case {} +0x08", c.index);
        assert_eq!(word(out, 12), r.linear_cast, "case {} +0x0C", c.index);
        if let Some(b) = flag_bytes {
            assert_eq!([out[16], out[17]], b, "case {} +0x10/+0x11", c.index);
            assert_eq!(r.flags & 0xFFFF, u32::from(b[0]) | u32::from(b[1]) << 8, "the table's low flag bytes, case {}", c.index);
        }
    }
}

/// `0x8AEB70`: fills the agent2 record of create `0x8AEB20` (type 18).
#[test]
fn fn_008aeb70_fills_the_record_of_create_8aeb20() {
    check_filler(include_str!("fn_vectors/008aeb70.vec"), "0x008aeb70", 0x8AEB20, Some([1, 1]));
}

/// `0x8B27A0`: fills words 0..3 of the agent2 record of create `0x8B2000`.
#[test]
fn fn_008b27a0_fills_the_record_of_create_8b2000() {
    check_filler(include_str!("fn_vectors/008b27a0.vec"), "0x008b27a0", 0x8B2000, None);
}

/// `0x8B8E00`: fills the agent2 record of create `0x8B7870`.
#[test]
fn fn_008b8e00_fills_the_record_of_create_8b7870() {
    check_filler(include_str!("fn_vectors/008b8e00.vec"), "0x008b8e00", 0x8B7870, Some([0, 0]));
}

/// `0x8B8E30`: fills the agent2 record of create `0x8B7920`.
#[test]
fn fn_008b8e30_fills_the_record_of_create_8b7920() {
    check_filler(include_str!("fn_vectors/008b8e30.vec"), "0x008b8e30", 0x8B7920, Some([1, 0]));
}
