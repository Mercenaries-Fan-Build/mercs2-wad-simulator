//! Lane w1_61_water: the exe's own machine code for the water functions, run by `mercs2_probe fn-vectors`
//! (the vectors files in `tests/fn_vectors/`), against the port's public items. Each test reads one vectors
//! file and compares every captured output bit for bit with the port's item; the exceptions are the two
//! rules the lane brief sets (a signalling-NaN input row, and the invalid-operation NaN), both in `support`.

use mercs2_water::{Ripples, WaterWorld, Watermap, WaveRecord};

mod support {
    use mercs2_formats::fn_vectors::Vectors;

    /// The exe image the vectors were run on: the `image_sha256` header of every file in `fn_vectors/`.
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

    /// The signalling-NaN rule (main, 2026-12-21): the harness keeps a signalling NaN's bits through `fld`,
    /// whereas the processor quiets it at the load (the invalid exception is masked in the game), so the
    /// port's result for such a row carries the top mantissa bit. A test applies this to the NaN outputs
    /// of a row only when one of that row's float inputs is a signalling NaN, on both sides.
    pub fn quiet_if_signalling_row(row_has_signalling_input: bool, bits: u32) -> u32 {
        if row_has_signalling_input && (bits >> 23) & 0xFF == 0xFF && bits & 0x007F_FFFF != 0 {
            bits | 0x0040_0000
        } else {
            bits
        }
    }

    /// The invalid-operation NaN (main, 2026-12-22): an x86 processor gives `0xFFC00000` for an invalid
    /// operation (infinity minus infinity, zero times infinity, the root of a negative), this arm64 machine
    /// gives `0x7FC00000` for the same Rust. The two compare equal only as that pair; any other NaN, or the
    /// pair the other way round, is a difference.
    pub fn same_invalid_op_nan(exe: u32, port: u32) -> bool {
        exe == 0xFFC0_0000 && port == 0x7FC0_0000
    }
}

/// `FUN_004861F0` (the water object's clock step; the time store). The exe stores the float it is given at
/// `[this+0xCA0]`; the port's clock is the sum of `dt` and the clock (`advance_waterline_clock`), so the
/// port is fed `dt` on a fresh clock and its time is read back. The clock starts at `+0.0` and the caller
/// (`FUN_00466B80`, `0x466BAA`) only ever stores `+0.0 + dt`, which is never `-0.0`: the vectors' `-0.0` rows
/// are not in the caller's domain and are counted, not compared. The two mod-3 cursors (`+0xCA8`, `+0xCAC`)
/// and their table (`+0xCB0`) have no port item: the function is open for them.
#[test]
fn fn_004861f0_time_store() {
    let v = support::load(include_str!("fn_vectors/004861f0.vec"), "0x004861f0");
    assert!(!v.cases.is_empty());
    let mut negative_zero_rows = 0;
    for c in &v.cases {
        assert_eq!(c.end, mercs2_formats::fn_vectors::End::Returned, "case {}", c.index);
        // The exe writes only inside 0xCA0..0xCBC (time, two cursors, one table slot): every other byte of the
        // object comes back as it went in, so the port has nothing else to model.
        assert_eq!(c.outputs[0][..0xCA0], c.inputs[0][..0xCA0], "bytes below +0xCA0, case {}", c.index);
        assert_eq!(c.outputs[0][0xCBC..], c.inputs[0][0xCBC..], "bytes from +0xCBC, case {}", c.index);
        let t_bits = c.inputs[1].as_slice();
        let t_bits = u32::from_le_bytes(t_bits[..4].try_into().expect("four bytes"));
        if t_bits == (-0.0f32).to_bits() {
            negative_zero_rows += 1;
            continue;
        }
        let mut ww = WaterWorld::new();
        ww.set_watermap(Watermap::uniform(2, 32.0, 0.0, false));
        ww.advance_waterline_clock(f32::from_bits(t_bits));
        let port = ww.waterline().time.to_bits();
        let row_snan = support::is_signalling_nan_bits(t_bits);
        let exe = u32::from_le_bytes(c.outputs[0][0xCA0..0xCA4].try_into().expect("four bytes"));
        assert_eq!(
            support::quiet_if_signalling_row(row_snan, port),
            support::quiet_if_signalling_row(row_snan, exe),
            "time, case {} (t = {:08x})",
            c.index,
            t_bits
        );
    }
    // The spec's edge cases give two rows with t = -0.0; the count is fixed by the vectors file.
    assert_eq!(negative_zero_rows, 2, "the vectors' -0.0 rows (the exclusion above)");
}

/// `FUN_004800A0`: one wave record. The inputs are the angle (xmm1), the length and the amplitude; the
/// output is the record the exe writes at `[esi]`: kx, kz, inv_k, amplitude, omega (0x14 bytes). The
/// captured eax and xmm0 are the implementation's residue at the return, not an output of the port's item,
/// and are not compared. The vectors are the main thread's (FCW 0x027F): the port's omega is the f64 path.
#[test]
fn fn_004800a0_wave_record() {
    let v = support::load(include_str!("fn_vectors/004800a0.vec"), "0x004800a0");
    assert!(!v.cases.is_empty());
    for c in &v.cases {
        assert_eq!(c.end, mercs2_formats::fn_vectors::End::Returned, "case {}", c.index);
        let (angle, length, amplitude) = (c.input_f32(1), c.input_f32(2), c.input_f32(3));
        let row_snan = [angle, length, amplitude].iter().any(|f| support::is_signalling_nan_bits(f.to_bits()));
        let port = WaveRecord::new(angle, length, amplitude).to_bytes();
        let exe = &c.outputs[2];
        for (n, name) in ["kx", "kz", "inv_k", "amplitude", "omega"].into_iter().enumerate() {
            let p = u32::from_le_bytes(port[4 * n..4 * n + 4].try_into().expect("four bytes"));
            let e = u32::from_le_bytes(exe[4 * n..4 * n + 4].try_into().expect("four bytes"));
            if support::same_invalid_op_nan(e, p) {
                continue;
            }
            assert_eq!(
                support::quiet_if_signalling_row(row_snan, p),
                support::quiet_if_signalling_row(row_snan, e),
                "{name}, case {} (angle {:08x} length {:08x} amplitude {:08x})",
                c.index,
                angle.to_bits(),
                length.to_bits(),
                amplitude.to_bits()
            );
        }
    }
}

/// `FUN_00481B30` (`Ripples::add`), the null-watermap branch only. With `[0x01175A00]` null the exe does not
/// reach its allocation: it returns with `ret 0x10` and writes nothing. The port's `add` returns `false` and
/// the list stays as it was. The non-null branch (`FUN_0084AC20`, a pool allocation that takes a KERNEL32
/// critical section the harness cannot run) is not covered: the function is open for it. The exe's captured
/// outputs are the position buffer after the call (equal to the input: the exe wrote nothing to it) and the
/// watermap pointer (still 0). On the null branch the exe reads none of the position (the non-null branch reads
/// x, y and z: `MOVQ [EDI]` at 0x481B76 and `[EDI+8]` at 0x481B7F), so the port is given the case's x and z and
/// `0.0` for y, and its result does not depend on them. The captured EAX is the caller's own value and is not captured.
#[test]
fn fn_00481b30_add_null_map() {
    let v = support::load(include_str!("fn_vectors/00481b30.vec"), "0x00481b30");
    assert!(!v.cases.is_empty());
    for c in &v.cases {
        assert_eq!(c.end, mercs2_formats::fn_vectors::End::Returned, "case {}", c.index);
        assert_eq!(c.outputs[0], c.inputs[0], "case {}: the exe leaves the position buffer as it was", c.index);
        assert_eq!(c.outputs[1], vec![0u8; 4], "case {}: the exe leaves the watermap pointer null", c.index);
        let x = f32::from_bits(u32::from_le_bytes(c.inputs[0][0..4].try_into().expect("four bytes")));
        let z = f32::from_bits(u32::from_le_bytes(c.inputs[0][8..12].try_into().expect("four bytes")));
        let (t0, amp_scale, speed, life) = (c.input_f32(1), c.input_f32(2), c.input_f32(3), c.input_f32(4));
        let mut list = Ripples::default();
        let added = list.add(None, [x, 0.0, z], t0, amp_scale, speed, life);
        assert!(!added, "case {}: no watermap, no ripple", c.index);
        assert!(list.list.is_empty(), "case {}: the list is unchanged", c.index);
    }
}
