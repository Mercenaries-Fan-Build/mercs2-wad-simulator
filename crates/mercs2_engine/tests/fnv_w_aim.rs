//! The exe's own bytes (`tests/fn_vectors/<va>.vec`, from `mercs2_probe fn-vectors`) for the public items of the human camera's
//! aim group (job `w_aim`). Private items are tested in `human_camera.rs`, `mod fn_vectors_w_aim`.

use mercs2_engine::human_camera;
use mercs2_formats::fn_vectors::{End, Vectors};

mod support {
    use super::*;

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row returned");
        v
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// A signalling NaN: exponent all ones, mantissa not zero, top mantissa bit clear.
    pub fn is_snan(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 && bits & 0x0040_0000 == 0
    }

    /// The signalling-NaN rule and the invalid-operation NaN rule of `handoff/parity/lanes/BRIEF_LANE.md`, in one named helper. On a row
    /// with a signalling-NaN float input the top mantissa bit of every NaN word is set on both sides (a real x87 quiets a signalling NaN
    /// at the load, the harness's emulator keeps its bits, and the port follows the processor). On any row the exe's `0xFFC00000` (what an
    /// invalid operation gives on every x86) and the port's `0x7FC00000` (what this arm64 machine gives for the same Rust) compare equal.
    /// Every other word compares bit for bit.
    pub fn same_floats(exe: &[u8], port: &[u8], snan_row: bool) -> bool {
        assert_eq!(exe.len(), port.len());
        (0..exe.len() / 4).all(|i| {
            let (mut a, mut b) = (word(exe, 4 * i), word(port, 4 * i));
            let nan = |w: u32| w & 0x7F80_0000 == 0x7F80_0000 && w & 0x007F_FFFF != 0;
            if snan_row {
                if nan(a) {
                    a |= 0x0040_0000;
                }
                if nan(b) {
                    b |= 0x0040_0000;
                }
            }
            a == b || (a == 0xFFC0_0000 && b == 0x7FC0_0000)
        })
    }
}
use support::*;

/// One row of `0x71E5D0` against [`human_camera::crouch_shake`]: the camera, entity, pose block, row byte, velocity and random state the row
/// gave the exe, the pose block (64 bytes), the random state and the number of vtable-slot calls the exe made, all compared.
/// `row_present`: the pool row stub answered with a row (`0071e5d0.yaml`) or NULL (`0071e5d0_nullrow.yaml`).
fn shake_rows(v: &Vectors, row_present: bool) -> (usize, usize) {
    use mercs2_core::glam::Vec3;
    use mercs2_core::random::Lcg;
    use std::cell::Cell;
    let (mut shaken, mut left_alone) = (0, 0);
    for c in &v.cases {
        let camera = &c.inputs[0];
        let pose = &c.inputs[3];
        let f = |o: usize| f32::from_bits(word(pose, o));
        let crouch = camera[2013] != 0;
        let row_flags = row_present.then(|| c.inputs[4][0]);
        let (vx, vz) = (f32::from_bits(word(&c.inputs[5], 0)), f32::from_bits(word(&c.inputs[5], 4)));
        let calls = Cell::new(0u32);
        let read = || {
            calls.set(calls.get() + 1);
            Vec3::new(vx, 0.0, vz)
        };
        let entity: Option<&dyn Fn() -> Vec3> = if c.inputs[1].is_empty() { None } else { Some(&read) };
        let mut rng = Lcg::new(word(&c.inputs[6], 0));
        let mut offset = Vec3::new(f(0x30), f(0x34), f(0x38));
        human_camera::crouch_shake(entity, crouch, row_flags, &mut rng, Vec3::new(f(0x10), f(0x14), f(0x18)), &mut offset);
        let mut want = pose.clone();
        for (i, x) in [offset.x, offset.y, offset.z].iter().enumerate() {
            want[0x30 + 4 * i..0x34 + 4 * i].copy_from_slice(&x.to_bits().to_le_bytes());
        }
        let snan_row = [vx, vz, f(0x10), f(0x14), f(0x18), f(0x30), f(0x34), f(0x38)].iter().any(|x| is_snan(x.to_bits()));
        assert!(same_floats(&c.outputs[0], &want, snan_row), "case {}: exe {:02x?} port {:02x?}", c.index, c.outputs[0], want);
        assert_eq!(rng.state, word(&c.outputs[1], 0), "case {} [0xDFCBAC]", c.index);
        // The recorded calls: the pool lookup when there is an entity and Crouch is held, then the vtable slot.
        let pool_calls = u32::from(!c.inputs[1].is_empty() && crouch);
        assert_eq!(pool_calls + calls.get(), word(&c.outputs[2], 0), "case {} stub calls", c.index);
        if rng.state != word(&c.inputs[6], 0) {
            shaken += 1;
        } else {
            left_alone += 1;
        }
    }
    (shaken, left_alone)
}

/// `0x71E5D0` with the pool row present: the exe's whole run, every row.
#[test]
fn fn_0071e5d0_crouch_shake() {
    let v = load(include_str!("fn_vectors/0071e5d0.vec"), "0x0071e5d0");
    let (shaken, left_alone) = shake_rows(&v, true);
    assert!(shaken > 100 && left_alone >= 3, "shaken {shaken}, left alone {left_alone}");
}

/// `0x71E5D0` with the pool row lookup answering NULL: nothing is written and the random state is not drawn.
#[test]
fn fn_0071e5d0_crouch_shake_null_row() {
    let v = load(include_str!("fn_vectors/0071e5d0_nullrow.vec"), "0x0071e5d0");
    let (shaken, left_alone) = shake_rows(&v, false);
    assert_eq!((shaken, left_alone), (0, v.cases.len()));
}

/// One row of `0x71C090` against [`human_camera::modifier_block`]: the camera buffer (own record at `+0x9A0`, rows at `+0xA08`), the byte
/// flag and the pool record the stub answered with; the 12 floats the exe wrote and the number of calls it made to its stubs, compared.
/// `row_present`: the pool row stub answered with the record (`0071c090.yaml`) or NULL (`0071c090_nullrow.yaml`).
fn modifier_rows(v: &Vectors, row_present: bool) -> (usize, usize) {
    use human_camera::ModifierRecord;
    let (mut looked, mut own) = (0, 0);
    for c in &v.cases {
        let camera = &c.inputs[1];
        let f = |o: usize| f32::from_bits(word(camera, o));
        let flag = word(&c.inputs[2], 0);
        let rows: [[f32; 12]; 3] = std::array::from_fn(|r| std::array::from_fn(|w| if w < 8 { f(0xA08 + 0x30 * r + 4 * w) } else { 0.0 }));
        let own_rec = ModifierRecord { x: f(0x9A0), y: f(0x9A4), z: f(0x9B0), b_kind: word(camera, 0x9C0), a_kind: word(camera, 0x9C4), tail: [f(0x9C8), f(0x9CC), f(0x9D0), f(0x9D4)] };
        let pool = row_present.then(|| {
            let r = &c.inputs[3];
            let g = |o: usize| f32::from_bits(word(r, o));
            ModifierRecord { x: g(0), y: g(4), z: g(8), b_kind: word(r, 12), a_kind: word(r, 16), tail: [g(20), g(24), g(28), g(32)] }
        });
        let mut asked = 0;
        let got = human_camera::modifier_block(&rows, &own_rec, flag & 0xFF != 0, &mut || {
            asked += 1;
            pool
        });
        let want: Vec<u8> = got.iter().flat_map(|x| x.to_bits().to_le_bytes()).collect();
        let mut snan_row = [f(0x9A0), f(0x9A4), f(0x9B0)].iter().any(|x| is_snan(x.to_bits()));
        snan_row |= (0..8).any(|w| (0..3).any(|r| is_snan(word(camera, 0xA08 + 0x30 * r + 4 * w))));
        snan_row |= (0..4).any(|t| is_snan(word(camera, 0x9C8 + 4 * t))) || c.inputs.get(3).is_some_and(|r| (0..9).any(|i| is_snan(word(r, 4 * i))));
        assert!(same_floats(&c.outputs[1], &want, snan_row), "case {}: exe {:02x?} port {:02x?}", c.index, c.outputs[1], want);
        // The exe's stub calls: with the byte flag clear, the first lookup, 0x526F30 when its row is missing or holds no equipped primary
        // weapon (row +0 == 0), then the second lookup.
        let exe_calls = if flag & 0xFF != 0 {
            0
        } else if row_present {
            2 + u32::from(word(&c.inputs[3], 0) == 0)
        } else {
            3
        };
        assert_eq!(word(&c.outputs[2], 0), exe_calls, "case {} stub calls", c.index);
        assert_eq!(asked, u32::from(flag & 0xFF == 0), "case {} the lookup is asked once with the flag clear", c.index);
        if flag & 0xFF != 0 {
            own += 1;
        } else {
            looked += 1;
        }
    }
    (looked, own)
}

/// `0x71C090` with the pool answering a record: every row.
#[test]
fn fn_0071c090_modifier_block() {
    let v = load(include_str!("fn_vectors/0071c090.vec"), "0x0071c090");
    let (looked, own) = modifier_rows(&v, true);
    assert!(looked > 50 && own > 10, "looked up {looked}, own {own}");
}

/// `0x71C090` with the pool answering NULL: the camera's own record is used.
#[test]
fn fn_0071c090_modifier_block_null_row() {
    let v = load(include_str!("fn_vectors/0071c090_nullrow.vec"), "0x0071c090");
    let (looked, own) = modifier_rows(&v, false);
    assert!(looked >= 3 && own >= 1,"looked up {looked}, own {own}");
}

/// `0x71C220`: two 12-float rows behind `ecx` (`target`) and `edx` (`x`), `dt` on the stack; the 12 floats the exe writes to its out
/// pointer against [`human_camera::ease_row`], and `eax` = the out pointer.
#[test]
fn fn_0071c220_ease_row() {
    let v = load(include_str!("fn_vectors/0071c220.vec"), "0x0071c220");
    assert!(v.cases.len() >= 300, "{} rows", v.cases.len());
    for c in &v.cases {
        let row = |b: &[u8]| -> [f32; 12] { std::array::from_fn(|i| f32::from_bits(word(b, 4 * i))) };
        let (target, x) = (row(&c.inputs[0]), row(&c.inputs[1]));
        let dt = c.input_f32(3);
        let got = human_camera::ease_row(&x, &target, dt);
        let want: Vec<u8> = got.iter().flat_map(|f| f.to_bits().to_le_bytes()).collect();
        let snan_row = is_snan(dt.to_bits()) || (0..12).any(|i| is_snan(word(&c.inputs[0], 4 * i)) || is_snan(word(&c.inputs[1], 4 * i)));
        assert!(same_floats(&c.outputs[1], &want, snan_row), "case {} dt {dt:e}: exe {:02x?} port {:02x?}", c.index, c.outputs[1], want);
    }
}
