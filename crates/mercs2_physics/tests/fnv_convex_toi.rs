//! The job convex_toi's exe functions against the exe's own bytes. Each test reads the vectors file `mercs2_probe fn-vectors`
//! wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`: the exe's machine code run in the emulator on
//! the spec's cases), feeds the same inputs to the port's own item that does the function's work, and compares every
//! captured output bit for bit.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<va>.vec`
//! (a spec with `libraries:` also takes `--dump <memory dump>`).

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};
    use mercs2_physics::hkp::motion::Motion;

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file and check it is for `function` and for the image above.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// Every case of the file, after checking that each one returned.
    pub fn all_returned(v: &Vectors) -> Vec<&Case> {
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
        }
        v.cases.iter().collect()
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    pub fn float(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }

    pub fn vec3(b: &[u8], off: usize) -> [f32; 3] {
        [float(b, off), float(b, off + 4), float(b, off + 8)]
    }

    /// A signalling single: exponent all ones, fraction not zero, top fraction bit clear.
    fn is_signalling(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 && bits & 0x0040_0000 == 0
    }

    /// Whether any word of a row's inputs is a signalling NaN.
    pub fn snan_row(inputs: &[Vec<u8>]) -> bool {
        inputs.iter().any(|bytes| bytes.as_chunks::<4>().0.iter().any(|w| is_signalling(u32::from_le_bytes(*w))))
    }

    /// The signalling-NaN rule (BRIEF_LANE.md "Signalling NaNs"): the harness keeps a signalling NaN's bits through `fld m32`,
    /// and the x87 quiets them at the load, as the port's `ld` does. On a row with a signalling-NaN input the top fraction bit
    /// of every NaN word is set on both sides before comparing; every other row compares bit for bit.
    pub fn quieted(bits: u32) -> u32 {
        if bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 {
            bits | 0x0040_0000
        } else {
            bits
        }
    }

    /// The invalid-operation NaN (BRIEF_LANE.md "The NaN an invalid operation gives"): the exe's `0xFFC00000` and the arm64
    /// port's `0x7FC00000` for the same invalid operation compare equal; nothing else is loosened.
    pub fn same_word(port: u32, exe: u32) -> bool {
        port == exe || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }

    /// The x87 `st0` a row captures (ten bytes: the 64-bit significand, then sign and 15-bit exponent) as the
    /// single-precision bits it holds, for a function that stores its answer as an f32 and reloads it.
    pub fn st0_f32_bits(b: &[u8]) -> u32 {
        let mant = u64::from_le_bytes(b[0..8].try_into().expect("eight mantissa bytes"));
        let se = u16::from_le_bytes([b[8], b[9]]);
        let sign = u32::from(se >> 15) << 31;
        let exp = i32::from(se & 0x7FFF);
        if exp == 0x7FFF {
            if mant << 1 == 0 {
                return sign | 0x7F80_0000;
            }
            let fraction = ((mant >> 40) as u32) & 0x7F_FFFF;
            assert!(fraction != 0, "a NaN keeps a fraction in single precision");
            return sign | 0x7F80_0000 | fraction;
        }
        if mant == 0 {
            return sign;
        }
        let e = exp - 16383;
        if (-126..=127).contains(&e) {
            assert_eq!(mant & ((1 << 40) - 1), 0, "the value is exact in single precision");
            return sign | (((e + 127) as u32) << 23) | (((mant >> 40) as u32) & 0x7F_FFFF);
        }
        let s = -(e + 86);
        assert!((1..64).contains(&s), "the value is exact in single precision");
        assert_eq!(mant & ((1 << s) - 1), 0, "the value is exact in single precision");
        sign | ((mant >> s) as u32)
    }

    /// The port's motion for the 0x60-byte block the exe reads at `+0x40`: com0 at `+0x40` (w the start time at `+0x4C`),
    /// com1 at `+0x50` (w the inverse length at `+0x5C`).
    pub fn motion_block(b: &[u8]) -> Motion {
        let mut m = Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0, 0, 0);
        m.com0 = [float(b, 0x40), float(b, 0x44), float(b, 0x48), float(b, 0x4C)];
        m.com1 = [float(b, 0x50), float(b, 0x54), float(b, 0x58), float(b, 0x5C)];
        m
    }
}

use mercs2_physics::hkp::convex_agent::plane_speed_distance;
use support::{all_returned, float, load, motion_block, quieted, same_word, snan_row, st0_f32_bits, vec3};

/// `0x00918BF0` (`FUN_00918bf0`): registers `ecx` = the two angular rates (A's at `+0`, B's at `+0x10`), `edx` = the direction,
/// `esi` = B's motion block, `edi` = the point; stack `(A's block, the velocity vec3, the time)`; the float answer is in st0
/// (stored as an f32 and reloaded). The port's item is `convex_agent::plane_speed_distance`. Every row compares the answer's
/// bits; both signs of each of the two scaled terms are reached (counted). Spec control word `0x027F` (the physics step runs
/// on the main thread: `READ_PHYSICS_THREAD.md`).
#[test]
fn fn_00918bf0_plane_speed_distance() {
    let v = load(include_str!("fn_vectors/00918bf0.vec"), "0x00918bf0");
    let (mut compared, mut nan_rows, mut numbers) = (0, 0, 0);
    for c in all_returned(&v) {
        assert_eq!((c.inputs.len(), c.outputs.len()), (7, 2), "case {}: rates, dir, B, point, A, v, time in; eax, st0 out", c.index);
        let (rates, dir, body_b, point, body_a, vel) = (&c.inputs[0], &c.inputs[1], &c.inputs[2], &c.inputs[3], &c.inputs[4], &c.inputs[5]);
        let rates = [vec3(rates, 0), vec3(rates, 0x10)];
        let got = plane_speed_distance(&motion_block(body_a), &motion_block(body_b), &vec3(vel, 0), float(&c.inputs[6], 0), &vec3(dir, 0), &vec3(point, 0), &rates);
        let snan = snan_row(&c.inputs);
        let norm = |w: u32| if snan { quieted(w) } else { w };
        let (port, exe) = (norm(got.to_bits()), norm(st0_f32_bits(&c.outputs[1])));
        assert!(same_word(port, exe), "case {}: port {port:#010x}, exe {exe:#010x}", c.index);
        compared += 1;
        nan_rows += usize::from(f32::from_bits(exe).is_nan());
        numbers += usize::from(f32::from_bits(exe).is_finite() && f32::from_bits(exe) != 0.0);
    }
    assert_eq!(compared, v.cases.len());
    assert!(nan_rows > 0 && numbers > compared / 2, "the NaN rows ({nan_rows}) and the number rows ({numbers}) are reached");
}
