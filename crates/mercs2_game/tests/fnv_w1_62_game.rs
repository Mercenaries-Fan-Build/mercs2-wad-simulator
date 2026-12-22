//! Lane w1_62_game: the exe's own bytes for the functions this lane checks, against the port's items.
//!
//! Each `fn_<va>_<what>` test reads `tests/fn_vectors/<va>.vec` (written by `mercs2_probe fn-vectors` from
//! `<va>.yaml`: the exe function run in the notes emulator on every case) and runs the port's own item on the
//! same inputs. The comparison is bit for bit wherever a test says so; a test that covers part of a function
//! says which part in its name, and the function is open.

mod support {
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// The exe image the vectors were made from (`image_sha256` of `mercs2_unpacked.exe`, pc-v10).
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file and check its header names this function and image, and that every case returned:
    /// a case that did not return has no outputs to compare.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).unwrap_or_else(|e| panic!("vectors for {function}: {e}"));
        assert_eq!(v.header("function"), Some(function), "the vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "the vectors file is for another image");
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} of {function} did not return ({:?})", c.index, c.end);
        }
        v
    }

    /// The 32-bit little-endian word at `off` of a captured buffer.
    pub fn word(buf: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(buf[off..off + 4].try_into().expect("a word is 4 bytes"))
    }
}

use mercs2_engine::vehicle::controls::{InputRecord, PAD_LEN};

/// `0x004FB090`, the pad record's bits: `held` is bit `i` of pad byte `i` above `0x80` (`i < 0x1A`), `pressed` is
/// `held` & !`previous`, `released` is `previous` & !`held`. Compared: the LOW words of the three bit fields at the
/// record's `+0x20` (pressed), `+0x28` (held) and `+0x30` (released), and the pad bytes `0..0x1A`, which the exe leaves
/// unchanged. Open, not compared: the high words (the port
/// keeps 32 bits; the exe's high word of `held` is always 0), the menu flag byte `+0x1A` and the globals
/// `0x014A3830`, `0x014A3818`, `0x014A381C` and the `+0x3B4` read at `0x4FB147`, which the port does not model.
#[test]
fn fn_004fb090_button_bits() {
    let v = support::load(include_str!("fn_vectors/004fb090.vec"), "0x004fb090");
    assert!(!v.cases.is_empty(), "the vectors file has no cases");
    for c in &v.cases {
        // Input 0 is the record as the exe held it on entry: pad bytes at 0..0x1A, the previous held word at +0x28.
        let record_in = &c.inputs[0];
        let mut device = [0u8; PAD_LEN];
        device.copy_from_slice(&record_in[..PAD_LEN]);
        let previous = support::word(record_in, 0x28);
        let port = InputRecord::new(device, [false; 25], [0.0, 0.0], 0.0, 0, previous);
        // Output 2 is the record after the call.
        let record_out = &c.outputs[2];
        // The exe leaves the pad bytes `0..0x1A` as they were (it writes `+0x1A` and the words from `+0x20`).
        assert_eq!(&port.pad[..], &record_out[..PAD_LEN], "case {}: pad bytes", c.index);
        assert_eq!(port.pressed, support::word(record_out, 0x20), "case {}: pressed (low word)", c.index);
        assert_eq!(port.held, support::word(record_out, 0x28), "case {}: held (low word)", c.index);
        assert_eq!(port.released, support::word(record_out, 0x30), "case {}: released (low word)", c.index);
    }
}
