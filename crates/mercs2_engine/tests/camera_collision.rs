//! Gates of the camera collision's tail (`mercs2_engine::camera::pull_in`, `mercs2_engine::projection::near_plane`)
//! and of the retention smoother (`mercs2_core::retention::smooth`) against the executable (pc-v10). Tables in
//! `gate_data/camera_collision/`, written by
//! [`gate_tail.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/camera_collision/gates/gate_tail.py),
//! which executes the exe's own bytes:
//!
//! - `smooth_table.tsv`: `FUN_00714D90` on 2,853 inputs (retentions 0..1 and past it, steps around 1/60 s
//!   and 16.67 s, values under the snap tolerance, NaN and infinity).
//! - `toward_table.tsv`: `0x713C57`–`0x713D17` of `FUN_00713A40` (the distance to the focus and the
//!   direction toward it through `0x401630`) on 1,004 inputs.
//! - `tail_table.tsv`: `0x713D31`–`0x713E44` of `FUN_00713A40` (the pull, its smoothing through the real
//!   `0x714D90`, the eye move and the near plane) on 2,619 inputs.
//!
//! A NaN result is compared as NaN of either sign: the x86 SSE unit makes 0xFFC00000 where AArch64 makes
//! 0x7FC00000 for a NaN the operation creates. Every other value is compared bit for bit.

#[path = "n12_distance/mod.rs"]
mod tables;

use mercs2_core::glam::Vec3;
use mercs2_engine::camera::pull_in;
use mercs2_engine::projection::near_plane;

/// Every row of `gate_data/camera_collision/<name>`, read with the render-distance gates' table reader
/// (which names files relative to `gate_data/n12_distance/`).
fn rows(name: &str) -> Vec<tables::Row> {
    tables::rows(&format!("../camera_collision/{name}"))
}

/// `got` equals the table's `want` bits (any NaN for a NaN).
fn same(got: f32, want: u32) -> bool {
    let w = f32::from_bits(want);
    if w.is_nan() {
        got.is_nan()
    } else {
        got.to_bits() == want
    }
}

#[test]
fn the_smoother_equals_the_executables_on_every_row() {
    let table = rows("smooth_table.tsv");
    assert_eq!(table.len(), 2853);
    for r in &table {
        let got = mercs2_core::retention::smooth(r.f("cur"), r.f("tgt"), r.f("f"), r.f("dt"));
        assert!(same(got, r.bits("result")), "line {}: got {:08X} want {:08X}", r.line, got.to_bits(), r.bits("result"));
    }
}

#[test]
fn the_distance_and_direction_to_the_focus_equal_the_executables_on_every_row() {
    let table = rows("toward_table.tsv");
    assert_eq!(table.len(), 1004);
    for r in &table {
        let focus = Vec3::new(r.f("fx"), r.f("fy"), r.f("fz"));
        let eye = Vec3::new(r.f("ex"), r.f("ey"), r.f("ez"));
        let (len, n) = mercs2_engine::camera::toward_focus(eye, focus);
        for (name, got) in [("len", len), ("nx", n.x), ("ny", n.y), ("nz", n.z)] {
            assert!(same(got, r.bits(name)), "line {}: {name} got {:08X} want {:08X}", r.line, got.to_bits(), r.bits(name));
        }
    }
}

#[test]
fn the_pull_and_the_near_equal_the_executables_on_every_row() {
    let table = rows("tail_table.tsv");
    assert_eq!(table.len(), 2619);
    for r in &table {
        let n = Vec3::new(r.f("nx"), r.f("ny"), r.f("nz"));
        let eye = Vec3::new(r.f("ex"), r.f("ey"), r.f("ez"));
        let (pull, eye) = pull_in(r.f("clear"), r.f("len"), r.f("pull"), r.i("hit") == 1, n, eye, r.f("dt"));
        let near = near_plane(r.f("out"), pull);
        for (name, got) in [("pull_out", pull), ("ex_out", eye.x), ("ey_out", eye.y), ("ez_out", eye.z), ("near", near)] {
            assert!(same(got, r.bits(name)), "line {}: {name} got {:08X} want {:08X}", r.line, got.to_bits(), r.bits(name));
        }
    }
}
