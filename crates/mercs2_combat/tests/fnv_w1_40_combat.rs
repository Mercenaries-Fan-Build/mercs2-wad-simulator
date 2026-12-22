//! The lane's exe functions that are public items, against the exe's own bytes: each test reads the vectors file
//! `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the same
//! inputs to the port's own item, and compares the captured outputs bit for bit.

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

    /// A float word that is a NaN (exponent all ones, mantissa not zero).
    fn is_nan_bits(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0
    }

    /// The signalling-NaN rule of the lane brief. The harness's emulator keeps a signalling NaN's bits through `fld m32`
    /// and `fld m64`; a real x87 quiets it at the load (invalid exception masked), as the game runs. The port follows the
    /// processor, so the port is never changed to match such a row. On a row where a float input is a signalling NaN
    /// (exponent all ones, mantissa not zero, top mantissa bit clear), this sets the top mantissa bit of every NaN float
    /// output word on both sides before the comparison; no other row is touched.
    pub fn quiet_nan_outputs_on_signalling_row(exe: &mut [u8], port: &mut [u8], inputs: &[u8], float_offs: &[usize]) -> bool {
        let signalling = |b: &[u8], o: usize| {
            let w = word(b, o);
            is_nan_bits(w) && w & 0x0040_0000 == 0
        };
        if !float_offs.iter().any(|&o| signalling(inputs, o)) {
            return false;
        }
        for &o in float_offs {
            for side in [&mut *exe, &mut *port] {
                if is_nan_bits(word(side, o)) {
                    let w = word(side, o) | 0x0040_0000;
                    side[o..o + 4].copy_from_slice(&w.to_le_bytes());
                }
            }
        }
        true
    }
}

use mercs2_combat::damage::DamageMessage;

/// `0x4070C0`, the damage queue's copy of a 64-byte message: the exe's `DamageMessage` copy into a queue slot. The port's
/// [`DamageMessage::to_slot`] and [`DamageMessage::from_slot`] model the message's fields; the exe also keeps the slot's
/// `+0x16`/`+0x17` and the bits 6..31 of `+0x3C`, which the port's model does not carry. This test checks the modelled
/// fields only: the kept bytes are taken from the slot's old contents in the expected value.
#[test]
fn fn_004070c0_modelled_fields() {
    use support::{load, quiet_nan_outputs_on_signalling_row, returned, word};
    let v = load(include_str!("fn_vectors/004070c0.vec"), "0x004070c0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (304, 0));
    // the float fields the copy moves: +0x08, +0x24..+0x38
    const FLOATS: [usize; 7] = [0x08, 0x24, 0x28, 0x2C, 0x30, 0x34, 0x38];
    let mut signalling_rows = 0;
    for c in ok {
        let src: &[u8; 64] = c.inputs[0].as_slice().try_into().expect("a 64-byte source");
        let dst_old = &c.inputs[1];
        let exe_after = &c.outputs[0];
        let mut port = DamageMessage::from_slot(src).to_slot();
        // the slot keeps these bytes: +0x16/+0x17, bits 6..7 of +0x3C and all of +0x3D..+0x40
        port[0x16..0x18].copy_from_slice(&dst_old[0x16..0x18]);
        port[0x3C] = (port[0x3C] & 0x3F) | (dst_old[0x3C] & 0xC0);
        port[0x3D..0x40].copy_from_slice(&dst_old[0x3D..0x40]);
        let mut exe = exe_after.clone();
        if quiet_nan_outputs_on_signalling_row(&mut exe, &mut port, src, &FLOATS) {
            signalling_rows += 1;
        }
        assert_eq!(exe[..], port[..], "case {} (word 0x3C exe {:#x})", c.index, word(exe_after, 0x3C));
    }
    assert!(signalling_rows > 0, "the cases include a signalling-NaN row, so the rule is exercised");
}
