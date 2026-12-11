//! Bit-exact gate of `FUN_008CFDA0` (`swept_transforms`, `0x8CFDA0`..`0x8D0510`) against the listing
//! interpreter: `gate_data/aabb_swept/swept_transforms.txt`, 153 rows (branch A, the single path,
//! branch B with 2 to 4 samples, com1.w = 0, NaN deltaAngle, and seeded random rows). Every expected
//! word is what the interpreter left in memory after running the exe's listing (pc-v10, sha256
//! `8c179a99…bc7ba`); the generator, its stubs (the SecuROM receiver at `0x8CFDB3`, `_CIsqrt`) and the
//! cross-check are described in the data file's header. The data file holds each case's name on a
//! `# case` line above its row.

use super::aabb::swept_transforms;
use super::motion::Motion;
use super::shape_gate_n5::{gate_with, Cursor};

const INDEX: &str = include_str!("gate_data/aabb_swept/index.txt");
const DATA: &str = include_str!("gate_data/aabb_swept/swept_transforms.txt");
const FILE: &str = "swept_transforms.txt";
/// The intermediate slots a row carries (`buf + 0x10 + 0x40·k`, k < 4); slots past the count are zero.
const SLOTS: usize = 4;

/// The 37 input words of a row, in the file's header order: the motion state's transform (16 words:
/// rotation columns, translation at +0x30), com0, com1, rot0, rot1, comLocal (4 words each) and
/// deltaAngle.w.
fn motion(c: &mut Cursor) -> Motion {
    let mut m = Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2);
    let mut tr = [0.0f32; 16];
    for x in &mut tr {
        *x = c.f();
    }
    for k in 0..3 {
        m.rotation[k].copy_from_slice(&tr[4 * k..4 * k + 4]);
    }
    m.translation.copy_from_slice(&tr[12..16]);
    m.com0 = c.v4();
    m.com1 = c.v4();
    m.rot0 = c.v4();
    m.rot1 = c.v4();
    m.com_local = c.v4();
    m.delta_angle = [0.0, 0.0, 0.0, c.f()];
    m
}

/// The 97 output words: T0 (buf+0x120), T1⁻¹ (buf+0x160), the count (buf+0x110), and the four slots.
fn outputs(m: &Motion) -> Vec<u32> {
    let sw = swept_transforms(m);
    let mut out: Vec<u32> = sw.t0.iter().map(|v| v.to_bits()).collect();
    out.extend(sw.t1_inverse.iter().map(|v| v.to_bits()));
    out.push(sw.intermediate.len() as u32);
    for k in 0..SLOTS {
        match sw.intermediate.get(k) {
            Some(t) => out.extend(t.iter().map(|v| v.to_bits())),
            None => out.extend([0u32; 16]),
        }
    }
    out
}

#[test]
fn swept_transforms_matches_the_exe_bit_for_bit() {
    gate_with(INDEX, &[], FILE, DATA, |c| outputs(&motion(c)));
}

/// Negative control: one bit of the crash case's first expected word is flipped; the gate must reject
/// the table.
#[test]
fn swept_transforms_gate_rejects_a_flipped_expected_word() {
    let flipped = DATA.replacen("| bf3f16dd ", "| bf3f16dc ", 1);
    assert_ne!(flipped, DATA, "the control's word is in the table");
    let result = std::panic::catch_unwind(|| gate_with(INDEX, &[], FILE, &flipped, |c| outputs(&motion(c))));
    assert!(result.is_err(), "the flipped table passed the gate");
}
