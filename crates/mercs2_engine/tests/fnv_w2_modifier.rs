//! The exe's own bytes (`tests/fn_vectors/<va>.vec`, from `mercs2_probe fn-vectors`) for the human camera's modifier state
//! and field of view (job `w2_modifier`).

use mercs2_engine::human_camera;
use mercs2_formats::fn_vectors::{End, Vectors};

/// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

fn load(text: &str, function: &str) -> Vectors {
    let v = Vectors::parse(text).expect("vectors file parses");
    assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
    assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
    assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row returned");
    v
}

fn word(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn put(b: &mut [u8], off: usize, w: u32) {
    b[off..off + 4].copy_from_slice(&w.to_le_bytes());
}

/// `0x71EB10`: the camera buffer behind `eax` (random bytes) with [`human_camera::CameraModifiers::new`]'s record, block and
/// rows written at `+0x9A0`, `+0x9D8` and `+0xA08`; the whole 0xAA0 bytes compare.
#[test]
fn fn_0071eb10_camera_modifiers() {
    let v = load(include_str!("fn_vectors/0071eb10.vec"), "0x0071eb10");
    assert!(v.cases.len() >= 10, "{} rows", v.cases.len());
    let m = human_camera::CameraModifiers::new();
    for c in &v.cases {
        let mut want = c.inputs[0].clone();
        assert_eq!(want.len(), 0xAA0);
        for (i, w) in m.record.iter().enumerate() {
            put(&mut want, 0x9A0 + 4 * i, *w);
        }
        for (i, f) in m.block.iter().enumerate() {
            put(&mut want, 0x9D8 + 4 * i, f.to_bits());
        }
        for (r, row) in m.rows.iter().enumerate() {
            for (i, f) in row.iter().enumerate() {
                put(&mut want, 0xA08 + 0x30 * r + 4 * i, f.to_bits());
            }
        }
        assert_eq!(c.outputs[0], want, "case {}", c.index);
    }
}

/// `0x71C220` with the default block as both rows, against [`human_camera::ease_row`]: the exe does not keep a word's bits at
/// every frame time (the retention smoother blends `f·x + (1 − f)·x` in single precision), and the port does the same.
#[test]
fn fn_0071c220_default_block_drifts() {
    let v = load(include_str!("fn_vectors/0071c220_default.vec"), "0x0071c220");
    assert_eq!(v.cases.len(), 6);
    let row0 = human_camera::CameraModifiers::new().block;
    let mut moved = 0;
    for c in &v.cases {
        let row = |b: &[u8]| -> [f32; 12] { std::array::from_fn(|i| f32::from_bits(word(b, 4 * i))) };
        assert_eq!(row(&c.inputs[0]).map(f32::to_bits), row0.map(f32::to_bits), "case {}", c.index);
        let got = human_camera::ease_row(&row(&c.inputs[1]), &row(&c.inputs[0]), c.input_f32(3));
        let want: Vec<u8> = got.iter().flat_map(|f| f.to_bits().to_le_bytes()).collect();
        assert_eq!(c.outputs[0], want, "case {} dt {:e}", c.index, c.input_f32(3));
        moved += usize::from(got.map(f32::to_bits) != row0.map(f32::to_bits));
    }
    assert!(moved >= 1, "no case moved a word");
}

/// The field of view's part of `0x71ADF0` (the word `+0x5E8`) against [`human_camera::field_of_view`], every row. The
/// control points `+0x718`..`+0x75F` and `+0x7A0`..`+0x7AB`, which the function also writes, are not compared; every other
/// byte of the camera is as it was.
#[test]
fn fn_0071adf0_field_of_view_word() {
    let v = load(include_str!("fn_vectors/0071adf0.vec"), "0x0071adf0");
    assert!(v.cases.len() >= 60, "{} rows", v.cases.len());
    let (mut held, mut released) = (0, 0);
    for c in &v.cases {
        let camera = &c.inputs[0];
        let fov = f32::from_bits(word(camera, 0x5E8));
        let crouch = camera[0x7DD] != 0;
        let mut block = [0.0f32; 12];
        block[8] = f32::from_bits(word(camera, 0x9F8));
        block[9] = f32::from_bits(word(camera, 0x9FC));
        let dt = c.input_f32(1);
        let got = human_camera::field_of_view(fov, crouch, &block, dt).to_bits();
        let want = word(&c.outputs[0], 0x5E8);
        // The NaN rules of `handoff/parity/lanes/BRIEF_LANE.md`: on a row with a signalling-NaN float input the top mantissa
        // bit of a NaN is set on both sides (a real x87 quiets it at the load, the emulator keeps it); the exe's
        // `0xFFC00000` and the port's `0x7FC00000` (an invalid operation on x86 and on arm64) are equal. Else bit for bit.
        let snan = |w: u32| w & 0x7F80_0000 == 0x7F80_0000 && w & 0x007F_FFFF != 0 && w & 0x0040_0000 == 0;
        let nan = |w: u32| f32::from_bits(w).is_nan();
        let row_snan = [fov, block[8], block[9], dt].iter().any(|f| snan(f.to_bits()));
        let same = got == want || (row_snan && nan(got) && nan(want) && got | 0x0040_0000 == want | 0x0040_0000) || (want == 0xFFC0_0000 && got == 0x7FC0_0000);
        assert!(same, "case {} fov {fov:e} dt {dt:e} crouch {crouch} scales {:e} {:e}: exe {want:08x} port {got:08x}", c.index, block[8], block[9]);
        let elsewhere = |at: usize| !(0x5E8..0x5EC).contains(&at) && !(0x718..0x760).contains(&at) && !(0x7A0..0x7AC).contains(&at);
        let changed: Vec<usize> = (0..camera.len()).filter(|&at| elsewhere(at) && camera[at] != c.outputs[0][at]).collect();
        assert_eq!((camera.len(), c.outputs[0].len(), changed), (0xA00, 0xA00, Vec::new()), "case {}: bytes changed outside the words above", c.index);
        if crouch {
            held += 1;
        } else {
            released += 1;
        }
    }
    assert!(held >= 5 && released >= 5, "Crouch held on {held} rows, released on {released}");
}
