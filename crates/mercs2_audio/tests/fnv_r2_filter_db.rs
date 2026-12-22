//! Job `r2_filter_db`: exe functions against the exe's own bytes. Each test reads the vectors file `mercs2_probe fn-vectors` wrote
//! for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the same inputs to the port's own item and compares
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

    /// The cases that returned, and how many did not.
    pub fn returned(v: &Vectors) -> (Vec<&Case>, usize) {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        let other = v.cases.len() - ok.len();
        (ok, other)
    }

    /// The little-endian word at `off` of a captured buffer.
    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// An x87 80-bit value that came from an `f32` load, back to that `f32` (exact: a single widens to extended without loss).
    pub fn ext_to_f32(b: &[u8]) -> f32 {
        let mant = u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
        let se = u16::from_le_bytes([b[8], b[9]]);
        let sign = u32::from(se >> 15) << 31;
        let exp = i32::from(se & 0x7FFF);
        let top = ((mant >> 40) & 0x7F_FFFF) as u32;
        let bits = if exp == 0x7FFF {
            if mant << 1 == 0 {
                sign | 0x7F80_0000
            } else {
                sign | 0x7F80_0000 | top
            }
        } else if mant == 0 {
            sign
        } else {
            let e = exp - 16383 + 127;
            if e >= 1 {
                sign | ((e as u32) << 23) | top
            } else {
                sign | (((mant >> 40) as u32) >> (1 - e) as u32)
            }
        };
        f32::from_bits(bits)
    }

    pub fn is_signalling_nan(x: f32) -> bool {
        let b = x.to_bits();
        (b & 0x7F80_0000) == 0x7F80_0000 && (b & 0x007F_FFFF) != 0 && (b & 0x0040_0000) == 0
    }

    /// The harness's emulator keeps a signalling NaN's bits through `fld m32`; a real x87 quiets it at the load (Intel's manual,
    /// INFERRED here: nobody has run it on hardware; BRIEF_LANE.md, "Signalling NaNs"). On a row with a signalling-NaN float input
    /// only, the top mantissa bit of a NaN output is set on both sides before they are compared; every other row compares bit for bit.
    pub fn quiet_if_snan_row(inputs: &[f32], a: f32, b: f32) -> (u32, u32) {
        let q = |x: f32| if x.is_nan() { x.to_bits() | 0x0040_0000 } else { x.to_bits() };
        if inputs.iter().any(|&i| is_signalling_nan(i)) {
            (q(a), q(b))
        } else {
            (a.to_bits(), b.to_bits())
        }
    }
}

use support::{ext_to_f32, load, quiet_if_snan_row, returned, word};

/// `0x83F700` (`filter.rs`, [`Biquad::param`]): the port's biquad loaded with the exe's cutoff (`+8`) and resonance (`+0xC`), the
/// value in ST0 compared. Signalling-NaN rows follow the rule in `support::quiet_if_snan_row`.
#[test]
fn fn_0083f700_biquad_get_param() {
    use mercs2_audio::filter::Biquad;
    let v = load(include_str!("fn_vectors/0083f700.vec"), "0x0083f700");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (117, 0));
    let (mut p0, mut p1, mut p_other, mut snan_rows) = (0, 0, 0, 0);
    for c in ok {
        assert_eq!(c.inputs.len(), 3, "case {}: self, param, unused", c.index);
        let this = &c.inputs[0];
        let cutoff = f32::from_bits(word(this, 8));
        let q = f32::from_bits(word(this, 0xC));
        let param = c.input_u32(1);
        let mut f = Biquad::new();
        f.set_state_for_test(cutoff, q, 22050.0, 0);
        let got = f.param(param);
        let exe = ext_to_f32(&c.outputs[0]);
        if support::is_signalling_nan(cutoff) || support::is_signalling_nan(q) {
            snan_rows += 1;
        }
        let (e, g) = quiet_if_snan_row(&[cutoff, q], exe, got);
        assert_eq!(e, g, "case {} param {param}: exe {exe:?} port {got:?}", c.index);
        assert_eq!(&c.outputs[1], this, "case {}: the function writes nothing in the object", c.index);
        match param {
            0 => p0 += 1,
            1 => p1 += 1,
            _ => p_other += 1,
        }
    }
    assert!(p0 > 0 && p1 > 0 && p_other > 0 && snan_rows > 0, "{p0} / {p1} / {p_other} / {snan_rows}");
}

/// `0x83F2B0` (`filter.rs`, [`Biquad::set_flag`]): the byte at `+4`; the exe writes nothing else in the object.
#[test]
fn fn_0083f2b0_biquad_set_flag() {
    use mercs2_audio::filter::Biquad;
    let v = load(include_str!("fn_vectors/0083f2b0.vec"), "0x0083f2b0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (66, 0));
    let mut high_bits_set = 0;
    for c in ok {
        assert_eq!(c.inputs.len(), 3, "case {}: self, value, unused", c.index);
        let before = &c.inputs[0];
        let value = c.input_u32(1);
        let mut f = Biquad::new();
        f.set_flag(before[4]);
        f.set_flag(value as u8);
        let after = &c.outputs[0];
        assert_eq!(f.flag(), after[4], "case {} value {value:#x}", c.index);
        for i in (0..after.len()).filter(|&i| i != 4) {
            assert_eq!(after[i], before[i], "case {}: byte {i:#x} (the exe changes only +4)", c.index);
        }
        if value > 0xFF {
            high_bits_set += 1;
        }
    }
    assert!(high_bits_set > 0);
}

/// `0x83F2C0` (`filter.rs`, [`Biquad::flag`]): `al` is the byte at `+4` (the rest of `eax` is not a result).
#[test]
fn fn_0083f2c0_biquad_get_flag() {
    use mercs2_audio::filter::Biquad;
    let v = load(include_str!("fn_vectors/0083f2c0.vec"), "0x0083f2c0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (35, 0));
    let mut seen = std::collections::BTreeSet::new();
    for c in ok {
        assert_eq!(c.inputs.len(), 1, "case {}: self", c.index);
        let this = &c.inputs[0];
        let mut f = Biquad::new();
        f.set_flag(this[4]);
        assert_eq!(f.flag(), c.output_u32(0) as u8, "case {} byte {:#x}", c.index, this[4]);
        assert_eq!(&c.outputs[1], this, "case {}: the function writes nothing", c.index);
        seen.insert(this[4]);
    }
    assert!(seen.len() > 3 && seen.contains(&0) && seen.contains(&0xFF));
}

/// `0x6067A0` (`spatial.rs`, [`descriptor_callback`]): the two words at `+0x30` and `+0x34` of the object `[0x011763DC]` points at,
/// in `eax` and `edx`.
#[test]
fn fn_006067a0_descriptor_callback() {
    use mercs2_audio::spatial::descriptor_callback;
    let v = load(include_str!("fn_vectors/006067a0.vec"), "0x006067a0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (46, 0));
    for c in ok {
        let obj = &c.inputs[0];
        let words: Vec<u32> = (0..obj.len() / 4).map(|i| word(obj, 4 * i)).collect();
        let (eax, edx) = descriptor_callback(&words).expect("the object holds +0x30 and +0x34");
        assert_eq!((c.output_u32(0), c.output_u32(1)), (eax, edx), "case {}", c.index);
    }
    assert_eq!(descriptor_callback(&[0; 12]), None, "a short object has no such words");
}

/// `0x8363B0` (`spatial.rs`, [`ListenerSet::set_slot_aux`]): the port's four [`SlotAux`] loaded from the exe's slot bytes
/// (`+0x50..+0x59` of each `0x60`-byte slot from engine `+0x20`), `al` and the four slots' words compared. The exe changes nothing
/// else in the engine object (checked on the exe's bytes). The global `[0x01176408]` is 0x1A in every row (the spec's poke).
#[test]
fn fn_008363b0_set_slot_aux() {
    use mercs2_audio::spatial::{ListenerSet, SlotAux, SLOT_AUX_COUNT};
    assert_eq!(SLOT_AUX_COUNT, 0x1A);
    let v = load(include_str!("fn_vectors/008363b0.vec"), "0x008363b0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (147, 0));
    let at = |k: usize| 0x70 + 0x60 * k;
    let (mut below, mut above, mut same, mut wrote, mut zero_flag) = (0, 0, 0, 0, 0);
    for c in ok {
        assert_eq!(c.inputs.len(), 4, "case {}: eng, idx, flag, slot", c.index);
        let before = &c.inputs[0];
        let idx = c.input_u32(1) as i32;
        let flag = c.input_u32(2) as u8;
        let slot = c.input_u32(3) as i32;
        let mut set = ListenerSet::default();
        for k in 0..4 {
            let o = at(k);
            set.load_slot_aux(k, SlotAux { level: f32::from_bits(word(before, o)), index: word(before, o + 4) as i32, off: before[o + 8], flag: before[o + 9] });
        }
        let ret = set.set_slot_aux(idx, flag, slot);
        assert_eq!(u8::from(ret), c.output_u32(0) as u8, "case {} idx {idx}", c.index);
        let after = &c.outputs[1];
        let mut expect = before.clone();
        for k in 0..4 {
            let o = at(k);
            let a = set.slot_aux(k).expect("four slots");
            expect[o..o + 4].copy_from_slice(&a.level.to_bits().to_le_bytes());
            expect[o + 4..o + 8].copy_from_slice(&a.index.to_le_bytes());
            expect[o + 8] = a.off;
            expect[o + 9] = a.flag;
        }
        assert_eq!(after, &expect, "case {} idx {idx} flag {flag} slot {slot}", c.index);
        if idx < 0 {
            below += 1;
        } else if idx >= 0x1A {
            above += 1;
        } else if word(before, at(slot as usize) + 4) as i32 == idx {
            same += 1;
        } else {
            wrote += 1;
            if flag == 0 {
                zero_flag += 1;
            }
        }
    }
    assert!(below > 0 && above > 0 && same > 0 && wrote > 0 && zero_flag > 0, "{below} {above} {same} {wrote} {zero_flag}");
}
