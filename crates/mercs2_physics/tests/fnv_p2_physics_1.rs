//! The lane p2_physics_1's exe functions against the exe's own bytes. Each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`: the exe's machine
//! code run in the emulator on the spec's cases), feeds the same inputs to the port's own item that does the function's
//! work, and compares every captured output bit for bit.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --dump <chris-jacobs-mid-mission.dmp> --out tests/fn_vectors/<va>.vec`.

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

    /// The little-endian dword at `off` of a captured buffer.
    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }
}

use mercs2_physics::hkp::ufloat8::encode;
use support::{load, returned, word};

/// `0x0043D080`, thiscall: ECX = the destination byte's buffer, [esp+4] = a pointer to the float x. The exe reads x's bits
/// (`mov edi,[ecx]`), leaves `eax` = the ECX it was given (`mov eax,ecx`), and jumps through slot `0x0245511C` into the
/// table search. The captures: `eax` (the passed-through pointer), `edx` (the index, unwrapped), and the destination
/// buffer, whose first byte is the stored index. The port's `encode` (`hkp/ufloat8.rs:55`) is the search; the test
/// compares the stored byte and `edx`'s low byte on all 16 bytes of the buffer. `eax` is the harness's buffer address,
/// so the test checks only that it is the same for every row (it is the passed-through ECX, not the search's result).
#[test]
fn fn_0043d080_encodes_the_float_to_its_table_index() {
    let v = load(include_str!("fn_vectors/0043d080.vec"), "0x0043d080");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (68, 0));
    let eax0 = word(&ok[0].outputs[0], 0);
    let mut past_last_entry = 0usize;
    for c in &ok {
        assert_eq!(word(&c.outputs[0], 0), eax0, "eax is the passed-through destination pointer, the same for every row");
        let x = f32::from_bits(word(&c.inputs[1], 0));
        let mut port = c.inputs[0].clone();
        port[0] = encode(x);
        let edx = word(&c.outputs[1], 0);
        past_last_entry += usize::from(edx == 256);
        assert_eq!(c.outputs[2], port, "x bits {:#010x}: exe and port differ", word(&c.inputs[1], 0));
        assert_eq!(edx & 0xff, u32::from(port[0]), "x bits {:#010x}: edx differs", word(&c.inputs[1], 0));
    }
    assert!(past_last_entry > 0, "some case is past the last table entry (index 256 wraps to 0 in the byte)");
}
