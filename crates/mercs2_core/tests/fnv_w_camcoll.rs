//! The job w_camcoll's `mercs2_core` function against the exe's own bytes: the vectors files are what
//! `mercs2_probe fn-vectors` wrote for the specs in `tests/fn_vectors/` (the DLL code run in the emulator on the spec's
//! cases), fed to the port's own item and compared bit for bit.
//!
//! Regenerate a file with `mercs2_probe fn-vectors tests/fn_vectors/<name>.yaml --image <mercs2_unpacked.exe> --dump
//! <20261021_chris-jacobs-mid-mission.dmp> --out tests/fn_vectors/<name>.vec`.

mod support {
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file and check it is for `function` and for the image above.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// Every case returned: the number of cases that did not.
    pub fn not_returned(v: &Vectors) -> usize {
        v.cases.iter().filter(|c| c.end != End::Returned).count()
    }

    /// The NaN an invalid operation gives (BRIEF_LANE.md, "The NaN an invalid operation gives"): the exe's exactly
    /// `0xFFF8000000000000` against the port's exactly `0x7FF8000000000000` (this arm64 machine's) compare equal; no
    /// other pair does.
    pub fn same_f64(want: u64, got: u64) -> bool {
        want == got || (want == 0xFFF8_0000_0000_0000 && got == 0x7FF8_0000_0000_0000)
    }
}

use mercs2_core::math::libm_sse2_atan2;

/// `__libm_sse2_atan2` (`0x6CD55D38`, MSVCR80, the target of the exe's thunk `0xA74B6C`): y and x in, the double in
/// xmm0 out. Each file is one spec's run of the DLL's bytes; the port's item is [`libm_sse2_atan2`]. The processor's own
/// `rcpss` is an approximation; the harness's emulator takes the exact single-precision reciprocal and so does the port.
#[test]
fn fn_6cd55d38_atan2() {
    let files: [(&str, &str); 8] = [
        ("base", include_str!("fn_vectors/6cd55d38.vec")),
        ("tiny", include_str!("fn_vectors/6cd55d38_tiny.vec")),
        ("huge", include_str!("fn_vectors/6cd55d38_huge.vec")),
        ("denorm", include_str!("fn_vectors/6cd55d38_denorm.vec")),
        ("ysmall", include_str!("fn_vectors/6cd55d38_ysmall.vec")),
        ("xsmall", include_str!("fn_vectors/6cd55d38_xsmall.vec")),
        ("mixed", include_str!("fn_vectors/6cd55d38_mixed.vec")),
        ("mixedx", include_str!("fn_vectors/6cd55d38_mixedx.vec")),
    ];
    let mut total = 0;
    for (name, text) in files {
        let v = support::load(text, "0x6cd55d38");
        assert_eq!(support::not_returned(&v), 0, "{name}: every case must return");
        assert!(!v.cases.is_empty(), "{name}: the vectors file has cases");
        for c in &v.cases {
            let (y, x) = (c.input_f64(0), c.input_f64(1));
            let want = u64::from_le_bytes(c.outputs[0][..8].try_into().expect("xmm0_lo64 is 8 bytes"));
            let got = libm_sse2_atan2(y, x).to_bits();
            assert!(
                support::same_f64(want, got),
                "{name} case {}: atan2({:016X}, {:016X}) DLL {want:016X}, port {got:016X}",
                c.index,
                y.to_bits(),
                x.to_bits()
            );
            total += 1;
        }
    }
    assert!(total > 10_000, "{total} rows compared");
}
