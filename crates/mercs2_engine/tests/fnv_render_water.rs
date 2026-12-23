//! The `render_water` functions of `mercs2_engine`, against the exe's own bytes: the vectors files
//! `mercs2_probe fn-vectors` wrote for the specs in `tests/fn_vectors/` (the exe's machine code run in the emulator),
//! the same inputs through the port's own item, every captured byte compared.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<name>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<name>.vec`.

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

use mercs2_engine::water::{build_wake_quads, WakeQuad, WakeSource, WAKE_QUAD_MAX};
use support::{load, returned};

/// The record behind a `d0`/`d1` input (empty when the case made the pointer NULL).
fn record(bytes: &[u8]) -> Option<WakeSource> {
    if bytes.is_empty() {
        return None;
    }
    let f = |at: usize| f32::from_le_bytes(bytes[at..at + 4].try_into().expect("four bytes"));
    Some(WakeSource { x: f(4), z: f(0xC), start: f(0x10), amplitude: f(0x14), speed: f(0x18), lifetime: f(0x1C) })
}

fn compare(c: &mercs2_formats::fn_vectors::Case, sources: &[WakeSource], now: f32, buffer_len: usize) {
    let mut bytes = c.inputs[2].clone();
    assert_eq!(bytes.len(), buffer_len);
    let quads_len = bytes.len() / std::mem::size_of::<WakeQuad>();
    let mut quads: Vec<WakeQuad> = (0..quads_len).map(|i| bytemuck::pod_read_unaligned(&bytes[i * 0x70..(i + 1) * 0x70])).collect();
    let n = build_wake_quads(sources, now, &mut quads);
    assert_eq!(n, sources.len().min(WAKE_QUAD_MAX), "case {} quads written", c.index);
    bytes[..quads_len * 0x70].copy_from_slice(bytemuck::cast_slice(&quads));
    assert_eq!(bytes[..quads_len * 0x70], c.outputs[0][..quads_len * 0x70], "case {} vertex buffer", c.index);
}

/// `0x482870`, the wake quads' vertex fill: the list's records (none, one or two nodes) and the time in xmm4 through
/// [`build_wake_quads`], the whole 336-byte buffer compared (the bytes after the last quad stay as the case set them).
/// Every returned row (127) is compared; the rows reach the empty list, one node, two nodes (the generated rows) and
/// the zero / infinite-quotient edge records written into the spec.
#[test]
fn fn_00482870_wake_quads() {
    let v = load(include_str!("fn_vectors/00482870.vec"), "0x00482870");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (127, 0));
    for c in ok {
        let now = c.input_f32(0);
        let sources: Vec<WakeSource> = [record(&c.inputs[7]), record(&c.inputs[8])].into_iter().map_while(|r| r).collect();
        compare(c, &sources, now, 0x150);
    }
}

/// `0x482870` with a list whose one node points to itself: the exe stops at the `0x7000`-byte cap after 256 records,
/// [`WAKE_QUAD_MAX`]; the Rust gets the same record 300 times and writes the same 256 quads. Every returned row (4) is
/// compared over the whole buffer.
#[test]
fn fn_00482870_wake_quads_cap() {
    let v = load(include_str!("fn_vectors/00482870_cap.vec"), "0x00482870");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (4, 0));
    for c in ok {
        let now = c.input_f32(0);
        let one = record(&c.inputs[5]).expect("the cap spec's record is not NULL");
        let sources = vec![one; 300];
        let mut bytes = c.inputs[2].clone();
        assert_eq!(bytes.len(), 0x7100);
        let mut quads: Vec<WakeQuad> = (0..bytes.len() / 0x70).map(|i| bytemuck::pod_read_unaligned(&bytes[i * 0x70..(i + 1) * 0x70])).collect();
        let n = build_wake_quads(&sources, now, &mut quads);
        assert_eq!(n, WAKE_QUAD_MAX);
        // Every quad the slice holds goes back, so a write past the cap shows in the comparison.
        bytes[..quads.len() * 0x70].copy_from_slice(bytemuck::cast_slice(&quads));
        assert_eq!(bytes, c.outputs[0], "case {} vertex buffer", c.index);
    }
}
