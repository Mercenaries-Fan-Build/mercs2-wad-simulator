//! Harness vectors for the functions the lane `w1_35_formats` ports into `mercs2_formats`. Each `.vec`
//! beside `fn_vectors/` is the exe's output for one function, written by `mercs2_probe fn-vectors` from
//! the spec beside it. A test runs the port on the same inputs and compares bit for bit.

use mercs2_formats::fn_vectors::{End, Vectors};

mod support {
    use mercs2_formats::facefx::{Anim, Curve, Key};
    use mercs2_formats::fn_vectors::Case;

    /// The image the vectors were recorded from (`game-files/canonical/dumps/mercs2_unpacked.exe`).
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// The harness's buffer placement (mercs2_probe `fn_vectors.rs`): each argument buffer takes the next
    /// address, starting at `HARNESS_POOL + 0x100`, and `next = (next + size + 0x100 + 0xF) & !0xF`. A row's
    /// pointer fields hold these addresses, and the tests check each one against this table.
    const HARNESS_POOL: u32 = 0x0E00_0000;

    pub fn harness_addresses(sizes: &[u32]) -> Vec<u32> {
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

    pub fn u32_at(bytes: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(bytes[at..at + 4].try_into().expect("four bytes"))
    }

    /// The port's `Anim` as the exe's `this` object and curve buffers describe it, for FUN_0072b630.
    /// The `this` object (`anim`) holds the curves base at +0x0C and the curve count at +0x14. Curve k is
    /// the 0x24-byte struct at `base + 0x0C + 0x24 k`: keys pointer at +0, key count at +8. A key is 0x14
    /// bytes with its time at +0. `bounds` reads only the times, so a key is built from its time alone.
    pub fn anim_from_case(case: &Case, curve_buffer_size: u32, kb_count: usize) -> Anim {
        const CURVE_STRIDE: usize = 0x24;
        const KEY_STRIDE: usize = 0x14;
        // Argument order: anim, curves, kb0..kb8 (the spec's `args`).
        let mut sizes = vec![0x20, curve_buffer_size];
        sizes.extend(std::iter::repeat_n(0x50, kb_count));
        let addrs = harness_addresses(&sizes);
        let this = &case.inputs[0];
        let curves_buf = &case.inputs[1];
        assert_eq!(
            u32_at(this, 0x0C),
            addrs[1],
            "case {}: anim+0x0C is the curves buffer",
            case.index
        );
        let n = u32_at(this, 0x14) as usize;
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
                keys.push(Key([f32::from_bits(bits), 0.0, 0.0, 0.0]));
            }
            curves.push(Curve {
                name: String::new(),
                interpolation: 0,
                keys,
            });
        }
        Anim {
            name: String::new(),
            curves,
            f20: 0.0,
            f24: 0.0,
            bone_weights: Vec::new(),
            s38: String::new(),
            s44: String::new(),
            u50: None,
        }
    }
}

use support::{anim_from_case, u32_at, IMAGE_SHA256};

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
        // Argument slots: anim, curves (0x140 for nine curves), kb0..kb8.
        assert_eq!(case.inputs.len(), 11, "case {}: argument slots", case.index);
        assert_eq!(case.outputs.len(), 1, "case {}: the this capture", case.index);
        let anim = anim_from_case(case, 0x140, 9);
        let (start, end) = anim.bounds();
        let exe = &case.outputs[0];
        assert_eq!(
            &exe[..0x18],
            &case.inputs[0][..0x18],
            "case {}: the function writes +0x18 and +0x1C only",
            case.index
        );
        let (exe_start, exe_end) = (u32_at(exe, 0x18), u32_at(exe, 0x1C));
        assert_eq!(
            start.to_bits(),
            exe_start,
            "case {}: start exe {exe_start:#010X} port {:#010X}",
            case.index,
            start.to_bits()
        );
        assert_eq!(
            end.to_bits(),
            exe_end,
            "case {}: end exe {exe_end:#010X} port {:#010X}",
            case.index,
            end.to_bits()
        );
    }
}
