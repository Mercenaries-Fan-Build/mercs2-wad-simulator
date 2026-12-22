//! Job ap_boundary_region: the LineRegion nearest-point functions of the exe against the port's items in
//! `mercs2_formats::lineregion`. Each test reads the vectors file `mercs2_probe fn-vectors` wrote for one spec
//! (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), builds the port's [`LineShape`] from the same record bytes, and compares every
//! captured output bit for bit.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<va>.vec`.

mod support {
    use mercs2_formats::fn_vectors::{End, Vectors};
    use mercs2_formats::lineregion::LineShape;

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "every row returns, case {}", c.index);
        }
        v
    }

    pub fn word_at(block: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(block[off..off + 4].try_into().expect("a word is 4 bytes"))
    }

    pub fn f32_at(block: &[u8], off: usize) -> f32 {
        f32::from_bits(word_at(block, off))
    }

    /// The port's shape from a record block (`+0x1C` count, `+0x20` points pointer) and the points block it points to.
    pub fn shape(record: &[u8], pts: &[u8]) -> LineShape {
        let count = word_at(record, 0x1C) as usize;
        let points = (0..count).map(|i| [f32_at(pts, 8 * i), f32_at(pts, 8 * i + 4)]).collect();
        LineShape { kind: 2, points, min_x: 0.0, max_x: 0.0, min_z: 0.0, max_z: 0.0, placed: true }
    }
}

/// `0x0045EE50`: the nearest point of one polygon edge, [`LineShape::edge_nearest`]. The answer in xmm0 and the two out
/// floats (written by the start, end and interior paths, left alone by the zero-length path) are compared; all three
/// outcomes and the wrap to point 0 are counted so that a file of one path cannot pass.
#[test]
fn fn_0045ee50_edge_nearest() {
    let v = support::load(include_str!("fn_vectors/0045ee50.vec"), "0x0045ee50");
    let (mut start, mut end, mut inside, mut zero, mut wrap) = (0, 0, 0, 0, 0);
    for c in &v.cases {
        let (record, pt, out_in, pts) = (&c.inputs[0], &c.inputs[1], &c.inputs[3], &c.inputs[4]);
        let shape = support::shape(record, pts);
        let i = c.input_u32(2) as usize;
        let p = [support::f32_at(pt, 0), support::f32_at(pt, 4)];
        let mut out = [support::f32_at(out_in, 0), support::f32_at(out_in, 4)];
        let distance = shape.edge_nearest(i, p, &mut out).expect("the spec keeps the index below the count");
        assert_eq!(distance.to_bits(), c.output_u32(0), "the squared distance in xmm0, case {}", c.index);
        let out_exe = &c.outputs[1];
        assert_eq!((out[0].to_bits(), out[1].to_bits()), (support::word_at(out_exe, 0), support::word_at(out_exe, 4)), "the out point, case {}", c.index);
        let (a, b) = (shape.points[i], shape.points[(i + 1) % shape.points.len()]);
        wrap += usize::from(i + 1 == shape.points.len());
        if distance == f32::MAX {
            zero += 1;
            assert_eq!(out_in[..8], out_exe[..8], "the zero-length path leaves out alone, case {}", c.index);
        } else if out == a {
            start += 1;
        } else if out == b {
            end += 1;
        } else {
            inside += 1;
        }
    }
    assert!(start >= 10 && end >= 10 && inside >= 10 && zero >= 1 && wrap >= 3, "every path is reached: {start} start, {end} end, {inside} interior, {zero} zero-length, {wrap} wrap");
}

/// `0x0045EDA0`: the nearest point of the whole polygon, [`LineShape::nearest_point`]. The exe's code runs with its real
/// `0x45EE50`; the answer in xmm0 and the three out words are compared.
#[test]
fn fn_0045eda0_nearest_point() {
    let v = support::load(include_str!("fn_vectors/0045eda0.vec"), "0x0045eda0");
    let (mut found, mut none, mut ties) = (0, 0, 0);
    for c in &v.cases {
        // The inputs in the spec's order: place, shape, out, pts, seed.
        let (place, record, pts) = (&c.inputs[0], &c.inputs[1], &c.inputs[3]);
        let shape = support::shape(record, pts);
        let at = [support::f32_at(place, 0), support::f32_at(place, 4), support::f32_at(place, 8)];
        let (distance, point) = shape.nearest_point(at);
        // A tie the `best > distance` test decides: two edges at the least distance with different points.
        let mut tied = Vec::new();
        for i in 0..shape.points.len() {
            let mut p = [0.0; 2];
            if shape.edge_nearest(i, [at[0], at[2]], &mut p).is_some_and(|d| d.to_bits() == distance.to_bits() && distance != f32::MAX) {
                tied.push(p.map(f32::to_bits));
            }
        }
        ties += usize::from(tied.iter().any(|t| *t != tied[0]));
        assert_eq!(distance.to_bits(), c.output_u32(0), "the distance in xmm0, case {}", c.index);
        let out_exe = &c.outputs[1];
        let words = point.map(f32::to_bits);
        assert_eq!(words, [support::word_at(out_exe, 0), support::word_at(out_exe, 4), support::word_at(out_exe, 8)], "the out point, case {}", c.index);
        if distance == f32::MAX {
            none += 1;
        } else {
            found += 1;
        }
    }
    assert!(found >= 40 && none >= 2 && ties >= 1, "both outcomes and a tie of two edges are reached: {found} found, {none} none, {ties} ties");
}
