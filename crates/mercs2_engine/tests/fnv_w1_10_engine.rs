//! The lane `w1_10_engine` functions that the port's `projection`, `human_camera`, `havok::winch` and `water` modules name
//! in comments, checked against the exe's own bytes: each test reads the vectors file that `mercs2_probe fn-vectors`
//! wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`: the exe's machine code run in the
//! emulator on the spec's cases), feeds the same inputs to the port's own item, and compares every captured output
//! bit for bit.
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

    /// The little-endian word at `off` of a captured buffer.
    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// Ten f32 words at `off` (a camera record's blended parameters, `+0x40..+0x64` of a record).
    pub fn params_at(b: &[u8], off: usize) -> [f32; 10] {
        std::array::from_fn(|i| f32::from_bits(word(b, off + 4 * i)))
    }

    /// Write ten f32 words at `off`, bit for bit.
    pub fn put_params(b: &mut [u8], off: usize, p: &[f32; 10]) {
        for (i, x) in p.iter().enumerate() {
            b[off + 4 * i..off + 4 * i + 4].copy_from_slice(&x.to_bits().to_le_bytes());
        }
    }

    /// The offsets of ten f32 words at `off`.
    pub fn param_offsets(off: usize) -> Vec<usize> {
        (0..10).map(|i| off + 4 * i).collect()
    }

    /// A signalling NaN: exponent all ones, mantissa not zero, top mantissa bit clear.
    pub fn is_snan(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 && bits & 0x0040_0000 == 0
    }

    /// The signalling-NaN rule (`handoff/parity/lanes/BRIEF_LANE.md`, "Signalling NaNs"). The harness's emulator keeps a
    /// signalling NaN's bits through `fld m32`; a real x87 quiets it at the load, as the game runs it, so the port's copy
    /// and the processor's differ there, and the port follows the processor. The rule: on a row with a signalling-NaN
    /// float input only, the top mantissa bit of every NaN float at `offsets` is set, on the exe's bytes and on the
    /// port's, before comparing. Every other row compares bit for bit.
    pub fn quiet_nan_at(b: &mut [u8], offsets: &[usize]) {
        for &o in offsets {
            let w = word(b, o);
            if w & 0x7F80_0000 == 0x7F80_0000 && w & 0x007F_FFFF != 0 {
                b[o..o + 4].copy_from_slice(&(w | 0x0040_0000).to_le_bytes());
            }
        }
    }
}

use mercs2_engine::projection::BlendChannel;
use support::{is_snan, load, param_offsets, params_at, put_params, quiet_nan_at, returned, word};

/// `0x70B0A0`, `BlendChannel::set` (`projection.rs:152`): `[C+0x158] = 1`, the source record's ten parameters
/// (`S+0x40..+0x64`) into `C+0x40..+0x64` (the target), then the rebase `0x70B460`: `[C+0x150] = 0.0`,
/// `[C+0x154] = seconds`, and `C+0x70..` (from) takes the output `C+0xE0..` (out). Every other byte is unchanged.
#[test]
fn fn_0070b0a0_set() {
    let v = load(include_str!("fn_vectors/0070b0a0.vec"), "0x0070b0a0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (324, 0));
    // the channel's float words: target, from and out at +0x40..+0x64 of their records, the elapsed and duration words
    let mut float_offs: Vec<usize> = [0x40, 0x70 + 0x40, 0xE0 + 0x40].iter().flat_map(|&o| param_offsets(o)).collect();
    float_offs.extend([0x150, 0x154]);
    for c in ok {
        let (this, src) = (&c.inputs[0], &c.inputs[1]);
        let seconds = c.input_f32(2);
        let mut ch = BlendChannel {
            target: params_at(this, 0x40),
            from: params_at(this, 0x70 + 0x40),
            out: params_at(this, 0xE0 + 0x40),
            elapsed: f32::from_bits(word(this, 0x150)),
            duration: f32::from_bits(word(this, 0x154)),
            overridden: this[0x158] != 0,
        };
        ch.set(params_at(src, 0x40), seconds);
        let mut want = this.clone();
        put_params(&mut want, 0x40, &ch.target);
        put_params(&mut want, 0x70 + 0x40, &ch.from);
        put_params(&mut want, 0xE0 + 0x40, &ch.out);
        want[0x150..0x154].copy_from_slice(&ch.elapsed.to_bits().to_le_bytes());
        want[0x154..0x158].copy_from_slice(&ch.duration.to_bits().to_le_bytes());
        want[0x158] = u8::from(ch.overridden);
        let mut got = c.outputs[0].clone();
        // The signalling-NaN rule: the float words of the channel and of the source, and the seconds argument.
        let snan_row = float_offs.iter().any(|&o| is_snan(word(this, o)))
            || param_offsets(0x40).iter().any(|&o| is_snan(word(src, o)))
            || is_snan(word(&c.inputs[2], 0));
        if snan_row {
            quiet_nan_at(&mut want, &float_offs);
            quiet_nan_at(&mut got, &float_offs);
        }
        assert_eq!(got, want, "case {} seconds {seconds}", c.index);
    }
}
