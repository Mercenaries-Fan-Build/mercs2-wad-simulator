//! The pass-2 `p2_small` functions of `mercs2_engine`, against the exe's own bytes: the test reads the vectors file
//! `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`: the exe's machine
//! code run in the emulator on the spec's cases), feeds the same inputs to the port's own item, and compares every
//! captured output bit for bit.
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

/// `0x4068D0`, `SubscriberQueue::<Transition>::subscribe()`: the eight-bit mask `[0x122ECC4]` (the port's `mask`, the
/// eight channels of `Transition`, `WIDTH` 8). The exe's answer is `~n` for the lowest clear bit `n`, after setting it,
/// or 0 with the mask unchanged when all eight are taken. Every returned row (205) is compared, the mask byte before and
/// after: the rows reach each `n` in 0..7 and the all-taken answer (see the spec's comments).
#[test]
fn fn_004068d0_subscribe() {
    use mercs2_engine::subscriber_queue::{SubscriberQueue, Transition};
    let v = load(include_str!("fn_vectors/004068d0.vec"), "0x004068d0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (205, 0));
    for c in ok {
        let before = c.inputs[0][0];
        let mut q = SubscriberQueue::<Transition> { mask: u16::from(before), ..Default::default() };
        let got = q.subscribe();
        assert_eq!(got, c.output_u32(0), "case {} subscribe() on mask {before:#04x}", c.index);
        assert_eq!(q.mask >> 8, 0, "case {}: the mask stays eight bits", c.index);
        assert_eq!(q.mask as u8, c.outputs[1][0], "case {} mask after subscribe() on {before:#04x}", c.index);
    }
}
