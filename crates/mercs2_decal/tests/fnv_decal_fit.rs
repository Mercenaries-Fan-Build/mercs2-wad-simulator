//! Job `decal_fit`: the decal-fit probe of the exe (`0x00407D60`, `0x00408590`) run by `mercs2_probe fn-vectors`
//! (`tests/fn_vectors/<va>.vec`) against `mercs2_decal::surface`.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<spec>.yaml --image <mercs2_unpacked.exe> --dump <mid-mission dump> --out
//! tests/fn_vectors/<spec>.vec`.

mod support {
    use mercs2_core::glam::Vec3;
    use mercs2_decal::surface::{FitProbe, FitRecord, FIT_SPOKES};
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(!v.cases.is_empty());
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
        }
        v
    }

    pub fn word(b: &[u8], o: usize) -> u32 {
        u32::from_le_bytes(b[o..o + 4].try_into().expect("four bytes"))
    }

    pub fn point(b: &[u8], o: usize) -> Vec3 {
        Vec3::new(f32::from_bits(word(b, o)), f32::from_bits(word(b, o + 4)), f32::from_bits(word(b, o + 8)))
    }

    /// The exe's bytes of a float beside the port's. Two allowances and no other: a row with a signalling NaN input
    /// compares every NaN quieted (the emulator keeps the bit a processor sets at the load), and an invalid operation's
    /// NaN is `0xFFC00000` on x86 and `0x7FC00000` on this arm64 machine.
    pub fn same_floats(exe: &[u8], port: Vec3, signalling: bool, what: &str, c: &Case) {
        assert_eq!(exe.len(), 12, "case {} {what}", c.index);
        for (k, x) in port.to_array().into_iter().enumerate() {
            let (mut e, mut p) = (word(exe, 4 * k), x.to_bits());
            if signalling {
                for v in [&mut e, &mut p] {
                    if f32::from_bits(*v).is_nan() {
                        *v |= 0x0040_0000;
                    }
                }
            }
            let arm_default = e == 0xFFC0_0000 && p == 0x7FC0_0000;
            assert!(e == p || arm_default, "case {} {what}[{k}]: exe {e:08X} port {p:08X}", c.index);
        }
    }

    /// Whether a float among the words at `offsets` of `b` is a signalling NaN.
    pub fn signalling(b: &[u8], offsets: impl IntoIterator<Item = usize>) -> bool {
        offsets.into_iter().any(|o| {
            let v = word(b, o);
            f32::from_bits(v).is_nan() && v & 0x0040_0000 == 0
        })
    }

    const RECORD: usize = 0x2C;

    fn record(b: &[u8], at: usize) -> FitRecord {
        FitRecord {
            normal: point(b, at),
            point: point(b, at + 0xC),
            word: word(b, at + 0x20),
            key: b[at + 0x24..at + 0x2A].try_into().expect("six bytes"),
        }
    }

    /// The probe the `0x194` bytes `b` hold.
    pub fn probe(b: &[u8]) -> FitProbe {
        let mut p = FitProbe { centre: record(b, FIT_SPOKES * RECORD), radius: f32::from_bits(word(b, 0x18C)), failed: b[0x190] != 0, ..Default::default() };
        for (i, r) in p.spokes.iter_mut().enumerate() {
            *r = record(b, i * RECORD);
        }
        p
    }

    /// `before` with every field of `p` written at its offset: the bytes the function leaves, when the port wrote what
    /// the exe wrote. The bytes of no field stay `before`'s.
    pub fn written(before: &[u8], p: &FitProbe) -> Vec<u8> {
        let mut b = before.to_vec();
        for (i, r) in p.spokes.iter().chain(std::iter::once(&p.centre)).enumerate() {
            let at = i * RECORD;
            for (o, v) in [(0, r.normal), (0xC, r.point)] {
                for (k, x) in v.to_array().into_iter().enumerate() {
                    b[at + o + 4 * k..at + o + 4 * k + 4].copy_from_slice(&x.to_le_bytes());
                }
            }
            b[at + 0x20..at + 0x24].copy_from_slice(&r.word.to_le_bytes());
            b[at + 0x24..at + 0x2A].copy_from_slice(&r.key);
        }
        b[0x18C..0x190].copy_from_slice(&p.radius.to_le_bytes());
        b[0x190] = u8::from(p.failed);
        b
    }
}

use mercs2_decal::surface::FitCircle;
use support::{load, point, probe, same_floats, signalling, word, written};

/// One vectors file of `0x407D60`, `answers` being the `AL` its cast stub gives call by call. Per case: the casts in
/// order (the object in EDI, from, to, the record handed over, flag 0) and all `0x194` bytes of the probe after.
fn check_cast(text: &str, answers: &[bool]) {
    let v = load(text, "0x00407d60");
    let stubs = v.stubs().expect("stubs");
    assert_eq!(stubs.len(), 1);
    for (n, c) in v.cases.iter().enumerate() {
        let (object, before, p, spoke, radius, axis, depth) =
            (word(&c.inputs[0], 0), &c.inputs[1], &c.inputs[2], &c.inputs[3], c.input_f32(4), &c.inputs[5], c.input_f32(6));
        let circle = FitCircle { point: point(p, 0), spoke: point(spoke, 0), radius, axis: point(axis, 0), depth };
        let calls = v.calls(n, 1).expect("calls");
        let soft = [(&c.inputs[2], [0, 4, 8]), (&c.inputs[3], [0, 4, 8]), (&c.inputs[5], [0, 4, 8])]
            .into_iter()
            .any(|(b, o)| signalling(b, o))
            || signalling(&c.inputs[4], [0])
            || signalling(&c.inputs[6], [0])
            || signalling(before, (0..9).flat_map(|r| (0..6).map(move |k| r * 0x2C + 4 * k)));
        let mut got = probe(before);
        let mut casts = 0;
        got.cast(&circle, |from, to, _| {
            let call = calls.get(casts).ok_or_else(|| format!("case {}: the port cast {} times", c.index, casts + 1))?;
            let arg = |name: &str| call.args.iter().find(|a| a.name == name).expect("a declared argument");
            assert_eq!(arg("object").word, object, "case {} cast {casts}", c.index);
            assert_eq!(arg("flag").word, 0, "case {} cast {casts}", c.index);
            // The record handed over: spoke i's, then the centre's at +0x160.
            let first = calls[0].args.iter().find(|a| a.name == "record").expect("record").word;
            let at = if casts < 8 { casts as u32 * 0x2C } else { 0x160 };
            assert_eq!(arg("record").word - first, at, "case {} cast {casts} record", c.index);
            same_floats(&arg("from").bytes, from, soft, "from", c);
            same_floats(&arg("to").bytes, to, soft, "to", c);
            casts += 1;
            answers.get(casts - 1).copied().ok_or_else(|| format!("case {}: no answer for cast {casts}", c.index))
        })
        .unwrap_or_else(|e: String| panic!("{e}"));
        assert_eq!(casts, calls.len(), "case {} the number of casts", c.index);
        assert_eq!(written(before, &got), c.outputs[0], "case {} the probe's bytes", c.index);
    }
}

/// `0x00407D60`, every cast striking.
#[test]
fn fn_00407d60_fit_probe_all_strike() {
    check_cast(include_str!("fn_vectors/00407d60.vec"), &[true; 9]);
}

/// `0x00407D60`, four of the eight spokes striking.
#[test]
fn fn_00407d60_mixed_fit_probe_some_spokes() {
    check_cast(include_str!("fn_vectors/00407d60_mixed.vec"), &[true, false, true, false, false, true, true, false, true]);
}

/// `0x00407D60`, no spoke striking: eight casts and no more.
#[test]
fn fn_00407d60_nohit_fit_probe_no_spoke() {
    check_cast(include_str!("fn_vectors/00407d60_nohit.vec"), &[false; 8]);
}

/// `0x00407D60`, the centre cast missing.
#[test]
fn fn_00407d60_centre_fit_probe_no_centre() {
    check_cast(include_str!("fn_vectors/00407d60_centre.vec"), &[true, true, true, true, true, true, true, true, false]);
}

/// `0x00408590`: the answer (AL) and the point and normal written, or left as they were on a false answer.
#[test]
fn fn_00408590_fit_probe_sample() {
    let v = load(include_str!("fn_vectors/00408590.vec"), "0x00408590");
    let (mut hits, mut misses) = (0, 0);
    for c in &v.cases {
        let b = &c.inputs[0];
        let soft = signalling(b, (0..9).flat_map(|r| (0..6).map(move |k| r * 0x2C + 4 * k)).chain([0x18C]))
            || signalling(&c.inputs[1], [0])
            || signalling(&c.inputs[2], [0]);
        let got = probe(b).sample(c.input_f32(1), c.input_f32(2));
        assert_eq!(c.output_u32(0) as u8 != 0, got.is_some(), "case {} the answer", c.index);
        match got {
            Some((p, n)) => {
                hits += 1;
                same_floats(&c.outputs[1], p, soft, "point", c);
                same_floats(&c.outputs[2], n, soft, "normal", c);
            }
            None => {
                misses += 1;
                assert_eq!((&c.outputs[1][..], &c.outputs[2][..]), (&[0xCD; 12][..], &[0xCD; 12][..]), "case {}", c.index);
            }
        }
    }
    assert!(hits > 100 && misses >= 6, "{hits} hits, {misses} misses");
}
