//! Lane i2_small_01: the exe's own machine code for `FUN_004D49E0` (the destruction command `0xBD3403A0`), run
//! by `mercs2_probe fn-vectors` (`tests/fn_vectors/004d49e0.vec`), against `mercs2_destruction::queued_record`.

use mercs2_core::random::Lcg;
use mercs2_destruction::queued_record;
use mercs2_formats::fn_vectors::End;

mod support {
    use mercs2_formats::fn_vectors::Vectors;

    /// The exe image the vectors were run on: the `image_sha256` header of the vectors file.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file and check that its header names this function and this image.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("the vectors file parses");
        assert_eq!(v.header("function"), Some(function));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        v
    }

    /// A signalling single: exponent all ones, mantissa not zero, top mantissa bit clear.
    pub fn is_signalling_nan_bits(bits: u32) -> bool {
        (bits >> 23) & 0xFF == 0xFF && bits & 0x007F_FFFF != 0 && bits & 0x0040_0000 == 0
    }

    /// The signalling-NaN rule (main, 2026-12-21): the harness keeps a signalling NaN's bits through a float
    /// load, whereas the processor quiets it (the invalid exception is masked in the game), so the port's
    /// result for such a row carries the top mantissa bit. A test applies this to the NaN outputs of a row
    /// only when one of that row's float inputs is a signalling NaN, on both sides.
    pub fn quiet_if_signalling_row(row_has_signalling_input: bool, bits: u32) -> u32 {
        if row_has_signalling_input && (bits >> 23) & 0xFF == 0xFF && bits & 0x007F_FFFF != 0 {
            bits | 0x0040_0000
        } else {
            bits
        }
    }

    /// The invalid-operation NaN (main, 2026-12-22): an x86 processor gives `0xFFC00000` for an invalid
    /// operation (infinity minus infinity, zero times infinity), this arm64 machine gives `0x7FC00000` for
    /// the same Rust. The two compare equal only as that pair; any other NaN, or the pair the other way
    /// round, is a difference.
    pub fn same_invalid_op_nan(exe: u32, port: u32) -> bool {
        exe == 0xFFC0_0000 && port == 0x7FC0_0000
    }
}

fn word(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().expect("four bytes"))
}

/// `FUN_004D49E0(ctx, guid)`. Inputs: the interpreter stack `ctx` (top index at `+4`, words from `+8`), the
/// object, the random state `[0xDFCBAC]`, the empty record queue. Outputs compared: `ctx`'s top index (the
/// handler pops four words), the random state after, and the 16 bytes of the queued record with its two zero
/// words. The queue's own links (`0x4D5460`) are not ported and not compared.
#[test]
fn fn_004d49e0_queued_record() {
    let v = support::load(include_str!("fn_vectors/004d49e0.vec"), "0x004d49e0");
    assert!(!v.cases.is_empty());
    for c in &v.cases {
        assert_eq!(c.end, End::Returned, "case {}", c.index);
        let ctx = &c.inputs[0];
        let top = word(ctx, 4) as usize;
        // The words the handler pops, first popped first: the stack's top four, from index `top - 1` down.
        let popped: [u32; 4] = std::array::from_fn(|k| word(ctx, 8 + 4 * (top - 1 - k)));
        let guid = c.input_u32(1);
        let mut rng = Lcg::new(c.input_u32(2));
        let rec = queued_record(&mut rng, popped, guid);

        assert_eq!(word(&c.outputs[0], 4) as usize, top - 4, "case {} ctx top", c.index);
        assert_eq!(c.output_u32(1), rng.state, "case {} [0xDFCBAC]", c.index);
        let mem = &c.outputs[5];
        let row_snan = [popped[2], popped[3]].iter().any(|&b| support::is_signalling_nan_bits(b));
        let (exe, port) = (word(mem, 0), rec.value.to_bits());
        if !support::same_invalid_op_nan(exe, port) {
            assert_eq!(support::quiet_if_signalling_row(row_snan, port), support::quiet_if_signalling_row(row_snan, exe), "case {} value", c.index);
        }
        assert_eq!((word(mem, 4), word(mem, 8), word(mem, 12), word(mem, 16), word(mem, 20)), (rec.guid, rec.first, rec.second, 0, 0), "case {} record words", c.index);
    }
}
