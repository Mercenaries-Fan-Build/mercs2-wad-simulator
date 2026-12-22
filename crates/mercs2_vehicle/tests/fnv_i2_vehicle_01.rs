//! The lane `i2_vehicle_01` functions of the car camera and the winch, against the exe's own bytes:
//! each test reads the vectors file `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` ->
//! `<va>.vec`: the exe's machine code run in the emulator on the spec's cases), feeds the same inputs to the port's own item
//! that does the function's work, and compares every captured output bit for bit.
//!
//! Regenerate a file with `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --dump
//! <20261021_chris-jacobs-mid-mission.dmp> --out tests/fn_vectors/<va>.vec`.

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

    /// A little-endian float at byte `at` of a case's input buffer `i`.
    pub fn f32_at(c: &Case, i: usize, at: usize) -> f32 {
        f32::from_bits(u32::from_le_bytes(c.inputs[i][at..at + 4].try_into().expect("four bytes")))
    }

    /// The x86 indefinite NaN `0xFFC00000` is what the exe's SSE makes for an invalid operation (its `0 * inf`, `inf - inf`
    /// rows); arm64, this host, makes the default NaN `0x7FC00000`. IEEE 754 leaves that sign to the host, so that pair may
    /// differ and nothing else: every other value, and every other NaN payload, is compared exactly.
    pub fn same_f32(rust: f32, exe_bits: u32) -> bool {
        let r = rust.to_bits();
        r == exe_bits || (exe_bits == 0xFFC0_0000 && r == 0x7FC0_0000)
    }

    /// A signalling NaN: exponent all ones, mantissa not zero, top mantissa bit clear.
    fn is_snan_bits(b: u32) -> bool {
        (b & 0x7F80_0000) == 0x7F80_0000 && (b & 0x007F_FFFF) != 0 && (b & 0x0040_0000) == 0
    }

    /// Whether a row has a signalling-NaN float input. The harness's `fld m32` keeps a signalling NaN's bits, where the real
    /// x87 quiets it at the load (main, 2026-12-21, the brief's signalling-NaN rule; INFERRED from Intel's manual, not run on
    /// hardware). On such a row, [`same_word`] sets the top mantissa bit of every NaN on both sides before it compares.
    pub fn snan_row(input_bits: &[u32]) -> bool {
        input_bits.iter().any(|&b| is_snan_bits(b))
    }

    /// `same_f32` on bit words, with the signalling-NaN rule on a row `snan_row` flagged.
    pub fn same_word(rust: u32, exe: u32, snan: bool) -> bool {
        const QUIET: u32 = 0x0040_0000;
        let (mut r, mut e) = (rust, exe);
        if snan {
            if f32::from_bits(r).is_nan() {
                r |= QUIET;
            }
            if f32::from_bits(e).is_nan() {
                e |= QUIET;
            }
        }
        r == e || (e == 0xFFC0_0000 && r == 0x7FC0_0000)
    }
}

use support::{f32_at, load, returned, same_f32, same_word, snan_row};

/// `0x717040`, `camera::chase_distance`: the exe's inputs are the camera in esi (`+0x648`, `+0x670`, `+0x674`, `+0x6B8`), the
/// physics actor in ecx (or none), the byte at `0xDFBD75` and, behind the actor's vtable `+0x4C` (a stub that answers the
/// address of the case's velocity), and the velocity; its result is xmm0. Every one of the 157 rows is compared, the row the
/// vectors file marks `sse-two-nans` (case 36, `0xFFC00001 + 0x7FA00001` at `0x717119`) included: the brief's two NaN
/// allowances do not cover it, and the first-NaN-operand answer the emulator gives is the processor's (Intel SDM table 4-7:
/// SSE keeps the first source operand, quieted). The exe's call of the vtable slot is compared with the port's call of its closure.
#[test]
fn fn_00717040_chase_distance() {
    use mercs2_vehicle::camera::chase_distance;
    let v = load(include_str!("fn_vectors/00717040.vec"), "0x00717040");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (157, 0));
    let mut compared = 0;
    let mut called = 0;
    for c in ok {
        let actor_present = !c.inputs[0].is_empty();
        let suppressed = c.inputs[3][0] != 0;
        let velocity = [f32_at(c, 4, 0), f32_at(c, 4, 4), f32_at(c, 4, 8)];
        let (extra, near, far, fov) = (f32_at(c, 1, 0x648), f32_at(c, 1, 0x670), f32_at(c, 1, 0x674), f32_at(c, 1, 0x6B8));
        let mut calls = 0u32;
        let mut read = || {
            calls += 1;
            velocity
        };
        let got = chase_distance(near, far, fov, extra, suppressed, if actor_present { Some(&mut read) } else { None });
        // The exe's `calls` capture: a u32 count, then per call the stub's index and the return address into the function.
        let record = &c.outputs[1];
        let exe_calls = u32::from_le_bytes(record[..4].try_into().expect("count"));
        assert_eq!(calls, exe_calls, "case {} calls of the vtable slot", c.index);
        for k in 0..exe_calls as usize {
            let at = 4 + 16 * k;
            assert_eq!(u32::from_le_bytes(record[at..at + 4].try_into().expect("stub")), 0, "case {}", c.index);
            assert_eq!(u32::from_le_bytes(record[at + 4..at + 8].try_into().expect("return")), 0x0071_706C, "case {}", c.index);
        }
        called += exe_calls;
        assert!(
            same_f32(got, c.output_u32(0)),
            "case {} chase_distance(near {near:?}, far {far:?}, fov {fov:?}, extra {extra:?}, suppressed {suppressed}, actor {actor_present}, v {velocity:?}) = {:#010x}, exe {:#010x}",
            c.index,
            got.to_bits(),
            c.output_u32(0)
        );
        compared += 1;
    }
    assert_eq!(compared, 157, "rows compared");
    assert!(called >= 30, "{called} calls of the slot");
}

/// `0x445F30`, `Winch::snapshot`: the exe's inputs are the winch in eax, the record in edi, the link container behind the
/// winch's `+0x4C`/`+0x54` and each link's body; it writes the record and the points block, which the harness's bump allocator
/// gives (`0x84AC20`, at `0x0C000000`) or the record already holds (the case's `buf`). D3DX's `D3DXVec3TransformCoord`
/// (`0x96BC70`) runs as the dump's module code; the emulator's `rcpps` is the exact reciprocal, so the port is given
/// `rcpps_one` 1.0. Every returned row is compared: the record's count, the points block's bytes (every point of the block),
/// whether the record's pointer is left in place, freed or new, and the size of the block the exe allocated. Not reached by
/// the harness: the saturated allocation size (the bump pool is full at that size) and the free of a live block (the record's
/// block is the spec's, not the allocator's; a null pointer is freed instead).
#[test]
fn fn_00445f30_winch_snapshot() {
    use mercs2_formats::heli_physics::WinchRecord;
    use mercs2_vehicle::winch::{CableSnapshot, LinkFrame, Winch};
    let v = load(include_str!("fn_vectors/00445f30.vec"), "0x00445f30");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (117, 0));
    let word = |b: &[u8], at: usize| u32::from_le_bytes(b[at..at + 4].try_into().expect("word"));
    let (mut allocated, mut reused, mut freed, mut zero_part) = (0, 0, 0, 0);
    for c in ok {
        let (w, rec_in) = (&c.inputs[0], &c.inputs[1]);
        let record = WinchRecord { length: 4.0, bone: 0x1234, magnet_radius: 2.0, deployed: true, autodrop_length: 1.0 };
        let mut winch = Winch::new(1, record, None);
        winch.segments = word(w, 0x50) as i32;
        winch.max_segments = word(w, 0x160) as i32;
        winch.part = f32_at(c, 0, 0x16C);
        winch.at = [f32_at(c, 0, 0x1DC), f32_at(c, 0, 0x1E0), f32_at(c, 0, 0x1E4)];
        assert_eq!(f32_at(c, 0, 0x150), 0.08, "the exe reads +0x150 = 0.08 on every row");
        let inline = word(w, 0x54) == 0;
        let frame = |i: usize| {
            let b = &c.inputs[7 + if inline { 0 } else { i }];
            let f = |at: usize| f32::from_bits(word(b, at));
            LinkFrame {
                axes: [[f(0xE0), f(0xE4), f(0xE8)], [f(0xF0), f(0xF4), f(0xF8)], [f(0x100), f(0x104), f(0x108)]],
                place: [f(0x110), f(0x114), f(0x118)],
            }
        };
        let count_in = word(rec_in, 0);
        let mut rec = CableSnapshot { count: count_in, points: Vec::new() };
        if count_in != 0 && word(rec_in, 4) != 0 {
            let buf = &c.inputs[11];
            rec.points = (0..buf.len() / 12).map(|i| [0, 4, 8].map(|k| f32::from_bits(word(buf, 12 * i + k)))).collect();
        }
        let exe_count = word(&c.outputs[0], 0);
        let exe_ptr = word(&c.outputs[0], 4);
        winch.snapshot(&mut rec, &frame, 0x3F80_0000).unwrap_or_else(|e| panic!("case {}: {e}", c.index));
        assert_eq!(rec.count, exe_count, "case {} count", c.index);
        let snan = {
            let mut bits: Vec<u32> = (0..3).map(|k| word(w, 0x1DC + 4 * k)).collect();
            for b in &c.inputs[7..11] {
                bits.extend((0..12).map(|k| word(b, 0xE0 + 4 * k)));
            }
            snan_row(&bits)
        };
        if winch.segments < 2 {
            // The free: a record with a count and a pointer loses the pointer; with a count of 0 nothing is touched.
            assert_eq!(rec.count, 0, "case {}", c.index);
            assert_eq!(exe_ptr == 0, count_in != 0, "case {} pointer: the exe clears it exactly when it had a count", c.index);
            assert!(rec.points.is_empty(), "case {} the port's list is freed", c.index);
            freed += usize::from(count_in != 0);
            continue;
        }
        if winch.part == 0.0 {
            zero_part += 1;
        }
        let exe_block: &[u8] = if count_in == 0 {
            allocated += 1;
            let size = 12 * (winch.max_segments as usize + 1);
            assert!(v.via(c.index).iter().any(|s| *s == format!("block 0x0C000000+{size}")), "case {} allocation size {size}", c.index);
            assert_eq!(rec.points.len(), winch.max_segments as usize + 1, "case {} block length", c.index);
            assert_eq!(exe_ptr, 0x0C00_0000, "case {} allocated block", c.index);
            &c.outputs[2][..size]
        } else {
            reused += 1;
            assert_eq!(exe_ptr, word(rec_in, 4), "case {} reused block", c.index);
            &c.outputs[1][..12 * rec.points.len()]
        };
        assert_eq!(exe_block.len(), 12 * rec.points.len(), "case {}", c.index);
        for (i, p) in rec.points.iter().enumerate() {
            for (k, value) in p.iter().enumerate() {
                let exe = word(exe_block, 12 * i + 4 * k);
                assert!(same_word(value.to_bits(), exe, snan), "case {} point {i}.{k}: port {:#010x}, exe {exe:#010x}", c.index, value.to_bits());
            }
        }
    }
    assert!(allocated > 50 && reused >= 3 && freed >= 3 && zero_part >= 5, "{allocated} allocated, {reused} reused, {freed} freed, {zero_part} with part 0");
}
