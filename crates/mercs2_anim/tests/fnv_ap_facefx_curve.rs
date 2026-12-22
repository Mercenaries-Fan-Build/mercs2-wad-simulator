//! Job `ap_facefx_curve`: the FaceFX curve evaluator `0x7341A0` checked against its own bytes. Each `fn_vectors/<va>.yaml` is run
//! by `mercs2_probe fn-vectors` on `mercs2_unpacked.exe`; the `.vec` file it wrote is read here and fed to the port's own item,
//! and every captured output is compared bit for bit.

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

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// Every row must have returned: a `fault`, `left`, `limit` or `badstack` row would mean the spec is wrong.
    pub fn all_returned(cases: &[Case]) {
        for c in cases {
            assert_eq!(c.end, End::Returned, "case {} ended {:?}", c.index, c.end);
        }
    }

    /// The NaN an invalid operation gives (0 / 0): `0xFFC00000` on any x86 processor and `0x7FC00000` on the arm64 machine the
    /// tests run on, for the same Rust (main, 2026-12-22). The port is not changed for it. The pair is exact: the exe's value
    /// against the port's, in that order, and nothing else.
    pub fn same_f32(what: &str, exe: u32, rust: u32) {
        if !(exe == 0xFFC0_0000 && rust == 0x7FC0_0000) {
            assert_eq!(exe, rust, "{what}");
        }
    }
}

use mercs2_anim::facefx::{curve_evaluate, curve_value, NO_SEGMENT};
use mercs2_formats::facefx::{Curve, Key};
use support::{all_returned, load, same_f32, word};

const FN_7341A0: &str = include_str!("fn_vectors/007341a0.vec");
const FN_7341A0_UNSORTED: &str = include_str!("fn_vectors/007341a0_unsorted.vec");

/// What a vectors file's rows show about the search, counted so that the test can say every branch was reached.
#[derive(Default, Debug)]
struct Reached {
    no_keys: usize,
    first: usize,
    last: usize,
    one_key: usize,
    window: usize,
    cached_start: usize,
    unusable_cache: usize,
    last_segment: usize,
    hermite: usize,
    linear: usize,
    other: usize,
    nan: usize,
    /// Rows whose value differs from the one a fresh cache (-1) gives: the cache is read.
    cache_changes_value: usize,
}

/// 0x7341A0 against the exe on every row of `text`: the value in xmm0, the node word the exe stores it in, the cache word it
/// leaves at `curve+0x18` and every other word of the curve and node unchanged.
fn run(text: &str) -> Reached {
    let v = load(text, "0x007341a0");
    all_returned(&v.cases);
    let mut r = Reached::default();
    for c in &v.cases {
        let t = c.input_f32(1);
        let (curve, keys, node) = (&c.inputs[0], &c.inputs[2], &c.inputs[3]);
        let n = word(curve, 20) as usize;
        let key = |i: usize| Key(std::array::from_fn(|j| f32::from_bits(word(keys, i * 20 + j * 4))));
        let port = Curve { name: "c".into(), interpolation: word(curve, 28) as i32, keys: (0..n).map(key).collect() };
        let mut cache = word(curve, 24);
        let value = curve_evaluate(&port, t, &mut cache);

        let (exe_value, exe_curve, exe_node) = (c.output_u32(0), &c.outputs[1], &c.outputs[2]);
        same_f32(&format!("case {}: xmm0 (t = {t:?}, cache {})", c.index, word(curve, 24) as i32), exe_value, value.to_bits());
        same_f32(&format!("case {}: the node's +0x10", c.index), word(exe_node, 0x10), value.to_bits());
        assert_eq!(exe_node[..0x10], node[..0x10], "case {}: node before +0x10", c.index);
        assert_eq!(exe_node[0x14..], node[0x14..], "case {}: node after +0x10", c.index);
        assert_eq!(exe_curve[..0x18], curve[..0x18], "case {}: curve before the cache", c.index);
        assert_eq!(exe_curve[0x1c..], curve[0x1c..], "case {}: curve after the cache", c.index);
        assert_eq!(word(exe_curve, 0x18), cache, "case {}: the cache word the search leaves (was {})", c.index, word(curve, 24) as i32);

        // The value `curve_value` gives is the one with the loader's cache.
        let mut fresh = NO_SEGMENT;
        let from_start = curve_evaluate(&port, t, &mut fresh);
        assert_eq!(curve_value(&port, t).map(f32::to_bits), Ok(from_start.to_bits()), "case {}: curve_value", c.index);
        if from_start.to_bits() != value.to_bits() && !(from_start.is_nan() && value.is_nan()) {
            r.cache_changes_value += 1;
        }

        let times = |i: usize| port.keys[i].time();
        match () {
            _ if n == 0 => r.no_keys += 1,
            _ if times(0) >= t => r.first += 1,
            _ if t >= times(n - 1) => r.last += 1,
            _ if n == 1 => r.one_key += 1,
            _ => {
                if word(curve, 24) != u32::MAX {
                    if (word(curve, 24) as usize) < n && t >= times(word(curve, 24) as usize) {
                        r.cached_start += 1;
                    } else {
                        r.unusable_cache += 1;
                    }
                }
                if cache as usize == n - 1 {
                    r.last_segment += 1;
                } else {
                    r.window += 1;
                }
                match port.interpolation {
                    0 => r.hermite += 1,
                    1 => r.linear += 1,
                    _ => r.other += 1,
                }
                r.nan += usize::from(t.is_nan());
            }
        }
    }
    r
}

/// 0x7341A0 on keys in time order (`fn_vectors/007341a0.vec`): the early returns, the window search from every cache word, the
/// NaN time (the last segment, the NaN handed on), Hermite, linear and any other interpolation (0).
#[test]
fn fn_007341a0_curve_evaluate() {
    let r = run(FN_7341A0);
    assert!(
        r.no_keys > 0 && r.first > 0 && r.last > 0 && r.one_key > 0 && r.window > 0 && r.cached_start > 0 && r.unusable_cache > 0,
        "{r:?}"
    );
    assert!(r.last_segment > 0 && r.nan > 0 && r.hermite > 0 && r.linear > 0 && r.other > 0, "{r:?}");
    assert_eq!(r.cache_changes_value, 0, "keys in order: the value does not depend on the cache");
}

/// 0x7341A0 on keys out of order (`fn_vectors/007341a0_unsorted.vec`): the search takes the first window at or after the cached
/// index and the last segment when it finds none, so the cache word changes the value; the port reproduces it.
#[test]
fn fn_007341a0_keys_out_of_order() {
    let r = run(FN_7341A0_UNSORTED);
    assert!(r.window > 0 && r.last_segment > 0 && r.cached_start > 0 && r.unusable_cache > 0, "{r:?}");
    assert!(r.cache_changes_value > 0, "no row where the cache decides the value: {r:?}");
}
