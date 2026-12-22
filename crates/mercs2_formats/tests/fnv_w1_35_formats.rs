//! Harness vectors for the functions the lane `w1_35_formats` ports into `mercs2_formats`. Each `.vec`
//! beside `fn_vectors/` is the exe's output for one function, written by `mercs2_probe fn-vectors` from
//! the spec beside it. A test runs the port on the same inputs and compares bit for bit.

use mercs2_formats::facefx::{Anim, Curve, Key};
use mercs2_formats::fn_vectors::{Case, End, Vectors};

/// The image the vectors were recorded from (`game-files/canonical/dumps/mercs2_unpacked.exe`).
const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

/// The harness's buffer placement (mercs2_probe `fn_vectors.rs`): each argument buffer takes the next
/// address, starting at `HARNESS_POOL + 0x100`, and `next = (next + size + 0x100 + 0xF) & !0xF`. A row's
/// pointer fields hold these addresses, and the tests check each one against this table.
const HARNESS_POOL: u32 = 0x0E00_0000;

fn harness_addresses(sizes: &[u32]) -> Vec<u32> {
    let mut next = HARNESS_POOL + 0x100;
    sizes
        .iter()
        .map(|&size| {
            let at = next;
            next = (next + size + 0x100 + 0xF) & !0xF;
            at
        })
        .collect()
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().expect("four bytes"))
}

fn is_nan(bits: u32) -> bool {
    (bits & 0x7F80_0000) == 0x7F80_0000 && (bits & 0x007F_FFFF) != 0
}

fn is_signalling_nan(bits: u32) -> bool {
    is_nan(bits) && (bits & 0x0040_0000) == 0
}

/// Bit equality for a port float against the exe's float. A row whose input holds a signalling NaN
/// compares every NaN with its top mantissa bit set on both sides: the port's compares and copies pass the
/// NaN through, and the quiet bit is the only part of a passed-through NaN that may change. Every other row
/// compares the bits exactly.
fn same_f32(exe_bits: u32, port: f32, quiet_nans: bool) -> bool {
    const QUIET: u32 = 0x0040_0000;
    let port_bits = port.to_bits();
    if quiet_nans && is_nan(exe_bits) && is_nan(port_bits) {
        (exe_bits | QUIET) == (port_bits | QUIET)
    } else {
        exe_bits == port_bits
    }
}

/// The port's `Anim` as the exe's `this` object and curve buffers describe it, for FUN_0072b630.
/// The `this` object (`anim`) holds the curves base at +0x0C and the curve count at +0x14. Curve k is
/// the 0x24-byte struct at `base + 0x0C + 0x24 k`: keys pointer at +0, key count at +8. A key is 0x14
/// bytes with its time at +0. `bounds` reads only the times, so a key is built from its time alone.
/// Returns the anim and whether any key time is a signalling NaN.
fn anim_from_case(case: &Case) -> (Anim, bool) {
    const CURVE_STRIDE: usize = 0x24;
    const KEY_STRIDE: usize = 0x14;
    // Argument order: anim, curves, kb0..kb6 (the spec's `args`).
    let addrs = harness_addresses(&[0x20, 0x120, 0x50, 0x50, 0x50, 0x50, 0x50, 0x50, 0x50]);
    let this = &case.inputs[0];
    let curves_buf = &case.inputs[1];
    assert_eq!(
        u32_at(this, 0x0C),
        addrs[1],
        "case {}: anim+0x0C is the curves buffer",
        case.index
    );
    let n = u32_at(this, 0x14) as usize;
    let mut quiet_nans = false;
    let mut curves = Vec::with_capacity(n);
    for k in 0..n {
        let keys_ptr = u32_at(curves_buf, 0x0C + CURVE_STRIDE * k);
        let count = u32_at(curves_buf, 0x14 + CURVE_STRIDE * k) as usize;
        let slot = addrs
            .iter()
            .position(|&a| a == keys_ptr)
            .unwrap_or_else(|| panic!("case {}: curve {k} keys pointer {keys_ptr:#010X} is no buffer", case.index));
        assert!(slot >= 2, "case {}: curve {k} keys pointer is not a kb buffer", case.index);
        let kb = &case.inputs[slot];
        let mut keys = Vec::with_capacity(count);
        for i in 0..count {
            let bits = u32_at(kb, KEY_STRIDE * i);
            quiet_nans |= is_signalling_nan(bits);
            keys.push(Key([f32::from_bits(bits), 0.0, 0.0, 0.0]));
        }
        curves.push(Curve {
            name: String::new(),
            interpolation: 0,
            keys,
        });
    }
    let anim = Anim {
        name: String::new(),
        curves,
        f20: 0.0,
        f24: 0.0,
        bone_weights: Vec::new(),
        s38: String::new(),
        s44: String::new(),
        u50: None,
    };
    (anim, quiet_nans)
}

#[test]
fn fn_0072b630_anim_bounds() {
    let v = Vectors::parse(include_str!("fn_vectors/0072b630.vec")).expect("the 0072b630 vectors parse");
    assert_eq!(v.header("function"), Some("0x0072b630"));
    assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
    assert!(!v.cases.is_empty(), "the vectors hold cases");
    for case in &v.cases {
        assert!(
            matches!(case.end, End::Returned),
            "case {}: the exe did not return ({})",
            case.index,
            case.detail
        );
        assert_eq!(case.inputs.len(), 9, "case {}: argument slots", case.index);
        assert_eq!(case.outputs.len(), 1, "case {}: the this capture", case.index);
        let (anim, quiet_nans) = anim_from_case(case);
        let (start, end) = anim.bounds();
        let exe = &case.outputs[0];
        assert_eq!(
            &exe[..0x18],
            &case.inputs[0][..0x18],
            "case {}: the function writes +0x18 and +0x1C only",
            case.index
        );
        let (exe_start, exe_end) = (u32_at(exe, 0x18), u32_at(exe, 0x1C));
        assert!(
            same_f32(exe_start, start, quiet_nans),
            "case {}: start exe {exe_start:#010X} port {:#010X} ({:?})",
            case.index,
            start.to_bits(),
            anim
        );
        assert!(
            same_f32(exe_end, end, quiet_nans),
            "case {}: end exe {exe_end:#010X} port {:#010X} ({:?})",
            case.index,
            end.to_bits(),
            anim
        );
    }
}
