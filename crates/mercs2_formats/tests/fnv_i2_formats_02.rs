//! The lane i2_formats_02's functions in `mercs2_formats` against the exe's own bytes: each test reads the vectors file
//! that `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the
//! same inputs to the port's item, and compares what the exe captured bit for bit.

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

    /// `n` f32 words of an input buffer.
    pub fn floats<const N: usize>(buf: &[u8]) -> [f32; N] {
        std::array::from_fn(|i| f32::from_le_bytes(buf[4 * i..4 * i + 4].try_into().expect("four bytes")))
    }
}

use support::{floats, load, returned};

/// `0x00A495C0`, `obb_query_bounds` (mopp.rs): the oriented-box MOPP query's set-up. All 458 cases returned (the spec
/// runs the msvcr80 library from the dump for the Havok key gate the exe's VM entry calls). Compared: the six integer
/// bounds the exe writes at `this+0x10..0x18` and `this+0x20..0x28`, bit for bit; and `this+0` against the
/// output-sink argument it stores there (the port's bounds function has no sink). Not compared: `this+0x34` (the chunk
/// mask, `code[0] != 0x0D`) and the VM's walk, which is the code `query_aabb` already runs (the spec's code buffer is
/// one Return, or a chunk header then Return, so the walk emits nothing). The spec's `# nan:` rows differ only in the
/// emulator's signalling-NaN load; every such row ends in the integer indefinite on both sides, so no rule is needed.
#[test]
fn fn_00a495c0_obb_query_bounds_part() {
    use mercs2_formats::mopp::{obb_query_bounds, MoppInfo};
    let v = load(include_str!("fn_vectors/00a495c0.vec"), "0x00a495c0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (458, 0));
    for c in ok {
        let code: [f32; 4] = floats(&c.inputs[2][0x10..0x20]);
        let info = MoppInfo { offset: [code[0], code[1], code[2]], ints_per_unit: code[3] };
        let m: [f32; 16] = floats(&c.inputs[3]);
        let rows = [[m[0], m[1], m[2]], [m[4], m[5], m[6]], [m[8], m[9], m[10]]];
        let half: [f32; 3] = floats(&c.inputs[4]);
        let radius = c.input_f32(5);
        let (qmin, qmax) = obb_query_bounds(&info, &rows, [m[12], m[13], m[14]], half, radius);
        let this = &c.outputs[1];
        let word = |at: usize| i32::from_le_bytes(this[at..at + 4].try_into().expect("four bytes"));
        assert_eq!(word(0) as u32, c.input_u32(6), "case {}: the exe stores its output-sink argument at this+0", c.index);
        let want_max = [word(0x10), word(0x14), word(0x18)];
        let want_min = [word(0x20), word(0x24), word(0x28)];
        assert_eq!((qmin, qmax), (want_min, want_max), "case {}: exe min {want_min:?} max {want_max:?}, port min {qmin:?} max {qmax:?}", c.index);
    }
}

/// `0x0049FA60`, `box_frustum_class` (foliage.rs): a box against four planes. All 894 cases returned; the function has
/// no branch, so every case reaches every instruction; the results seen are -1, 0 and 1. Compared: eax. Not compared:
/// edx and xmm0, which the exe leaves as scratch.
#[test]
fn fn_0049fa60_box_frustum_class() {
    use mercs2_formats::foliage::box_frustum_class;
    let v = load(include_str!("fn_vectors/0049fa60.vec"), "0x0049fa60");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (894, 0));
    for c in ok {
        let b: [f32; 6] = floats(&c.inputs[0]);
        let flat: [f32; 32] = floats(&c.inputs[1]);
        let planes: [[f32; 8]; 4] = std::array::from_fn(|p| std::array::from_fn(|k| flat[p * 8 + k]));
        let got = box_frustum_class(&b, &planes);
        let want = c.output_u32(0) as i32;
        assert_eq!(got, want, "case {}: exe {want} port {got}", c.index);
    }
}
