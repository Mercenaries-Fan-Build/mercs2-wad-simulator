//! The engine crate's pass-2 functions against the exe's own bytes (lane p2_engine_1): each test reads the
//! vectors file that `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` ->
//! `<va>.vec`: the exe's machine code run in the emulator on the spec's cases) and feeds the same inputs to the
//! port's own item, comparing every captured output bit for bit.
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

use mercs2_engine::havok::TankProbe;

/// `0x454AD0`: the tank probe element ctor (`thiscall`, `ecx` = the probe, which the exe also returns in `eax`).
/// It writes `+0x40` and `+0x42` (words) and `+0x44` (a byte) to zero and nothing else: `MOV EAX,ECX`,
/// `XOR ECX,ECX`, three stores, `RET` (pops 0). The port's item is `TankProbe::default()` (`havok/tank.rs`), whose
/// `surface` ([`+0x40`, `+0x42`]) and `surface_flag` (`+0x44`) are the fields those three stores write.
///
/// Compared, bit for bit, over all 62 returned cases (the edge cases of the raw 128-byte buffer and seeded ones):
/// the three bytes the exe writes against the port's fields. Also checked, as the exe's own claim: every other
/// byte of the buffer comes back as it went in.
///
/// Not compared (the row is `tested-part`): `eax` is the probe pointer the harness passed in `ecx`; the port's item
/// has no pointer to return, so only that it is the same pool address in every case is checked. And the port's
/// `TankProbe::default()` zeroes every field of the probe, while the exe leaves the other bytes as the allocator
/// set them; those bytes are outside this function's work and are not compared.
#[test]
fn fn_00454ad0_probe_surface_zero() {
    let v = support::load(include_str!("fn_vectors/00454ad0.vec"), "0x00454ad0");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0);
    assert_eq!(ok.len(), 62);
    let rust = TankProbe::default();
    let mut pointer: Option<u32> = None;
    for c in ok {
        let input = &c.inputs[0];
        let out = &c.outputs[1];
        assert_eq!(input.len(), 0x80, "case {}: the probe is 0x80 bytes", c.index);
        assert_eq!(out.len(), 0x80, "case {}: the probe is 0x80 bytes", c.index);
        assert_eq!(&out[0x40..0x42], &rust.surface[0].to_le_bytes(), "case {}: +0x40", c.index);
        assert_eq!(&out[0x42..0x44], &rust.surface[1].to_le_bytes(), "case {}: +0x42", c.index);
        assert_eq!(out[0x44], rust.surface_flag, "case {}: +0x44", c.index);
        for i in (0..0x80).filter(|i| !(0x40..=0x44).contains(i)) {
            assert_eq!(out[i], input[i], "case {}: byte {i:#04x} is outside the three stores", c.index);
        }
        let eax = c.output_u32(0);
        assert_eq!(*pointer.get_or_insert(eax), eax, "case {}: the probe pointer is the same in every case", c.index);
    }
}
