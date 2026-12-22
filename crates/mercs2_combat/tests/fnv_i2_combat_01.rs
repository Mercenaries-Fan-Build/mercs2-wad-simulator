//! Infill job i2_combat_01: exe functions of `projectile.rs`, `firing.rs`, `damage.rs`, `inventory.rs`, `homing.rs` and
//! `stats.rs` that the port had no item for, against the exe's own bytes. Each test reads the vectors file `mercs2_probe
//! fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the same inputs to the
//! port's own item, and compares every captured output bit for bit.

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

/// `FUN_00525930` (`ecx` = ParticleKey, `edx` = DamageKey, `esi` = surface key; the answer is `al`, `eax`'s upper bytes are
/// not written). The spec is `tests/fn_vectors/00525930.yaml`; the port's item is `projectile::hits_car_occupant`. Every
/// compared constant and its neighbours are cases, so every branch is reached.
#[test]
fn fn_00525930_hits_car_occupant_matches_the_exe_bit_for_bit() {
    let v = load(include_str!("fn_vectors/00525930.vec"), "0x00525930");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (82, 0));
    let (mut yes, mut no) = (0, 0);
    for c in ok {
        let (particle, damage, surface) = (c.input_u32(0), c.input_u32(1), c.input_u32(2));
        let port = mercs2_combat::projectile::hits_car_occupant(particle, damage, surface);
        let exe = (c.output_u32(0) & 0xFF) as u8;
        assert!(exe <= 1, "case {}: the exe answers a bool in al, got {exe:#x}", c.index);
        assert_eq!(port, exe == 1, "case {}: particle {particle:08x} damage {damage:08x} surface {surface:08x}", c.index);
        if port {
            yes += 1;
        } else {
            no += 1;
        }
    }
    assert!(yes >= 8 && no >= 8, "both answers are reached: {yes} true, {no} false");
}

/// `FUN_00520D10` (no arguments; the channel byte `[0x0126A504]` is a global the spec gives; the answer is `eax`, the byte
/// after the call is captured). The spec is `tests/fn_vectors/00520d10.yaml`; the port's item is `firing::claim_channel`.
#[test]
fn fn_00520d10_claim_channel_matches_the_exe_bit_for_bit() {
    let v = load(include_str!("fn_vectors/00520d10.vec"), "0x00520d10");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (105, 0));
    let (mut full, mut claimed) = (0, 0);
    for c in ok {
        let before = c.inputs[0][0];
        let mut mask = before;
        let port = mercs2_combat::firing::claim_channel(&mut mask);
        assert_eq!(port as u32, c.output_u32(0), "case {}: byte {before:#04x}: the answer", c.index);
        assert_eq!(&[mask][..], &c.outputs[1][..], "case {}: byte {before:#04x}: the byte after", c.index);
        if before == 0xFF {
            full += 1;
        } else {
            claimed += 1;
        }
    }
    assert!(full >= 1 && claimed >= 8, "the full byte and the claims are reached: {full}, {claimed}");
}
