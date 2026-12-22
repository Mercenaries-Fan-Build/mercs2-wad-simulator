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
}

use mercs2_combat::components::RuntimeWeapon;
use mercs2_combat::firing::can_fire_now;

/// CanFireNow `0x0051A710` (`eax` = the RuntimeWeapon). The spec is `tests/fn_vectors/0051a710.yaml`: the global
/// `0x00D1475C` is poked to 1, the value the port's `guard` argument carries (the global is `FireHost::ordnance_guard`'s
/// source). The exe reads the clip word at `+0x30` and the fire delay float at `+0x2C`.
///
/// Part only: the NULL row (`eax` = 0) is not compared with the port item, because the port item takes a
/// `&RuntimeWeapon` and the NULL test is the caller's (`firing.rs` callers of `can_fire_now` hold a weapon already).
/// The test asserts the exe returns 0 for that row, and that every other row's AL (the bool) equals the port's result.
/// The exe's upper 24 bits of `eax` are the input pointer (`XOR AL,AL` / `SETZ AL` change only the low byte), which the
/// port does not produce; the comparison is on the low byte.
#[test]
fn fn_0051a710_can_fire_now_nonnull_rows() {
    use support::{load, returned};
    let v = load(include_str!("fn_vectors/0051a710.vec"), "0x0051a710");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (91, 0));
    let mut nonnull = 0usize;
    let mut nulls = 0usize;
    let mut trues = 0usize;
    for c in ok {
        let exe_eax = c.output_u32(0);
        let buf = &c.inputs[0];
        if buf.is_empty() {
            assert_eq!(exe_eax, 0, "case {}: the exe returns false for a NULL weapon", c.index);
            nulls += 1;
            continue;
        }
        assert_eq!(buf.len(), 0x40, "case {}: the RuntimeWeapon buffer is 0x40 bytes", c.index);
        let fire_delay = f32::from_le_bytes([buf[0x2C], buf[0x2D], buf[0x2E], buf[0x2F]]);
        let clip = u16::from_le_bytes([buf[0x30], buf[0x31]]);
        let rw = RuntimeWeapon { fire_delay, clip, ..Default::default() };
        let port = u32::from(can_fire_now(&rw, 1));
        assert_eq!(exe_eax & 0xFF, port, "case {}: fire_delay {:?} clip {}", c.index, fire_delay, clip);
        nonnull += 1;
        trues += port as usize;
    }
    assert_eq!((nulls, nonnull), (1, 90), "the spec has one NULL row and 90 weapon rows");
    assert!(trues > 0 && trues < nonnull, "both answers are reached: true {trues}, false {}", nonnull - trues);
}

/// CanFireNow with the global `0x00D1475C` not 1 (specs `0051a710_guard0.yaml`, `0051a710_guard2.yaml`: the global poked
/// to 0 and to 2): the exe's final `CMP`/`SETZ` gives false on every row, and the port's `guard` argument must too.
#[test]
fn fn_0051a710_guard0_guard2_can_fire_now_with_the_global_not_one() {
    use support::{load, returned};
    for (guard, text) in [(0u32, include_str!("fn_vectors/0051a710_guard0.vec")), (2u32, include_str!("fn_vectors/0051a710_guard2.vec"))] {
        let v = load(text, "0x0051a710");
        let (ok, other) = returned(&v);
        assert_eq!((ok.len(), other), (71, 0));
        for c in ok {
            let buf = &c.inputs[0];
            if buf.is_empty() {
                assert_eq!(c.output_u32(0) & 0xFF, 0);
                continue;
            }
            let fire_delay = f32::from_le_bytes([buf[0x2C], buf[0x2D], buf[0x2E], buf[0x2F]]);
            let clip = u16::from_le_bytes([buf[0x30], buf[0x31]]);
            let rw = RuntimeWeapon { fire_delay, clip, ..Default::default() };
            let port = u32::from(can_fire_now(&rw, guard));
            assert_eq!(c.output_u32(0) & 0xFF, port, "guard {guard} case {}: fire_delay {:?} clip {}", c.index, fire_delay, clip);
            assert_eq!(port, 0, "guard {guard}: no row is true");
        }
    }
}

/// Euler angles to quaternion `0x00823370` (stdcall, three float stack arguments, the output buffer in `eax`). The spec
/// is `tests/fn_vectors/00823370.yaml`: its constants and the 8192-entry sine table are read from the image, not poked.
/// The port's item is `mercs2_core::sine::euler`, which the exe's routine is the port of (`sine.rs:31`). The exe's edx and
/// xmm0 at return are residue and are not compared: the port returns only the quaternion.
#[test]
fn fn_00823370_euler_matches_the_exe_bit_for_bit() {
    use support::{load, returned};
    let v = load(include_str!("fn_vectors/00823370.vec"), "0x00823370");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (111, 0));
    for c in ok {
        let angles = [c.input_f32(1), c.input_f32(2), c.input_f32(3)];
        let port = mercs2_core::sine::euler(angles);
        let exe = &c.outputs[0];
        let port_bytes: Vec<u8> = port.iter().flat_map(|f| f.to_le_bytes()).collect();
        assert_eq!(exe.as_slice(), port_bytes.as_slice(), "case {}: angles {:?}", c.index, angles);
    }
}
