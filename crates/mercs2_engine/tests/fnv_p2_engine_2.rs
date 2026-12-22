//! Vector tests of public `mercs2_engine` items of the pass-2 lane `p2_engine_2`. Each vectors file was run by
//! `mercs2_probe fn-vectors` on the exe's bytes (PC v1.0, `mercs2_unpacked.exe`); every returned row is compared.

use mercs2_engine::camera::CameraCollision;
use mercs2_formats::fn_vectors::{End, Vectors};

/// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

fn u32_at(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn f32_at(b: &[u8], off: usize) -> f32 {
    f32::from_bits(u32_at(b, off))
}

fn put_f32(b: &mut [u8], off: usize, v: f32) {
    b[off..off + 4].copy_from_slice(&v.to_bits().to_le_bytes());
}

/// NaN rule (b) of the pass-2 brief: the invalid-operation NaN is `0xFFC00000` on the exe and `0x7FC00000` in the
/// port. The exe's `fsqrt` of a NaN input keeps that input's sign (`0xFFC00000` from an SSE inf − inf), and the port's
/// `len53` gives `f32::NAN` for a NaN input. Both are NaN; the sign is the only difference. Used by
/// `fn_007106b0_grow_near_rectangle` (its near sizes, `+0x4D0` and `+0x4D4`).
fn same_invalid_op_nan(exe: u32, port: u32) -> bool {
    exe == port || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
}

/// `FUN_0070FC40` (`CameraCollision` reset, vtable `+4`), the `thiscall` on a `0x520`-byte object. The port's
/// [`CameraCollision::default`] models the fields `+0x4D0` (near diagonal), `+0x4D4` (near height), `+0x4D8`
/// (pull), `+0x4DC` (occluder cached), `+0x508` (under water) and `+0x50C` (above water); those six are compared.
/// Not compared: the exe's other writes (`+0x30` counter `+= 1`, and `+0x24..+0x3C`, `+0x40`, `+0x64..+0x7C`,
/// `+0x4EC..+0x514` zeroed or set), which the port's struct has no field for, and the occluder point `+0x4E0..+0x4E8`,
/// which the exe leaves as it was.
#[test]
fn fn_0070fc40_reset() {
    let v = Vectors::parse(include_str!("fn_vectors/0070fc40.vec")).expect("vectors file parses");
    assert_eq!(v.header("function"), Some("0x0070fc40"), "vectors file is for another function");
    assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
    assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row returned");
    assert_eq!(v.cases.len(), 133);
    let reset = CameraCollision::default();
    for c in &v.cases {
        let out = &c.outputs[0];
        assert_eq!(f32_at(out, 0x4D0).to_bits(), reset.near_diagonal.to_bits(), "case {} +0x4D0", c.index);
        assert_eq!(f32_at(out, 0x4D4).to_bits(), reset.near_height.to_bits(), "case {} +0x4D4", c.index);
        assert_eq!(f32_at(out, 0x4D8).to_bits(), reset.pull.to_bits(), "case {} +0x4D8", c.index);
        assert_eq!(out[0x4DC] != 0, reset.occluder.cached, "case {} +0x4DC", c.index);
        assert_eq!(f32_at(out, 0x508).to_bits(), reset.under_water.to_bits(), "case {} +0x508", c.index);
        assert_eq!(f32_at(out, 0x50C).to_bits(), reset.above_water.to_bits(), "case {} +0x50C", c.index);
    }
}

/// `FUN_007106B0` (`CameraCollision::grow_near_rectangle`), `stdcall` with 4 bytes popped: `this` (`0x520` bytes),
/// the root global `[0xDFC2F8]` (the pointer to the render frame) and the frame (`0x10E0` bytes). The exe copies
/// `0x218` bytes of the frame from `+0xEC8` to a stack local and reads the near corners in it at `+0xED4` (`c0`),
/// `+0xEE0` (`c1`) and `+0xEEC` (`c2`); it writes only `this+0x4D0` and `this+0x4D4`, so the whole `this` buffer is
/// compared.
#[test]
fn fn_007106b0_grow_near_rectangle() {
    let v = Vectors::parse(include_str!("fn_vectors/007106b0.vec")).expect("vectors file parses");
    assert_eq!(v.header("function"), Some("0x007106b0"), "vectors file is for another function");
    assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
    assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row returned");
    assert_eq!(v.cases.len(), 345);
    for c in &v.cases {
        let this = &c.inputs[0];
        let frame = &c.inputs[2];
        assert_eq!(this.len(), 0x520, "case {} this size", c.index);
        assert_eq!(frame.len(), 0x10E0, "case {} frame size", c.index);
        let corners: Vec<[f32; 3]> = [0xED4, 0xEE0, 0xEEC]
            .iter()
            .map(|&o| [f32_at(frame, o), f32_at(frame, o + 4), f32_at(frame, o + 8)])
            .collect();
        let mut cc = CameraCollision {
            near_diagonal: f32_at(this, 0x4D0),
            near_height: f32_at(this, 0x4D4),
            ..Default::default()
        };
        cc.grow_near_rectangle(&corners);
        let mut got = this.clone();
        put_f32(&mut got, 0x4D0, cc.near_diagonal);
        put_f32(&mut got, 0x4D4, cc.near_height);
        let exe = &c.outputs[0];
        for off in [0x4D0, 0x4D4] {
            let (e, p) = (u32_at(exe, off), u32_at(&got, off));
            assert!(same_invalid_op_nan(e, p), "case {} +{off:#x}: exe {e:08x} port {p:08x}", c.index);
        }
        let mut exe_rest = exe.clone();
        exe_rest[0x4D0..0x4D8].copy_from_slice(&got[0x4D0..0x4D8]);
        assert_eq!(exe_rest, got, "case {} the rest of this", c.index);
    }
}
