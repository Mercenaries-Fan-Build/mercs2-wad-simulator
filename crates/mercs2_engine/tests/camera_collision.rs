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
//! - `cast_table_1.tsv` … `cast_table_3.tsv`: `FUN_007112E0` (the nine world rays, the remembered occluder
//!   and the followed actor's depth) on 1,505 rows, written by
//!   [`gate_cast.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/camera_collision/gates/gate_cast.py)
//!   with `TABLE` set: the five captures' cameras, then random states, the two casts injected.
//!
//! A NaN result is compared as NaN of either sign: the x86 SSE unit makes 0xFFC00000 where AArch64 makes
//! 0x7FC00000 for a NaN the operation creates. Every other value is compared bit for bit.

#[path = "n12_distance/mod.rs"]
mod tables;

use mercs2_core::glam::Vec3;
use mercs2_engine::camera::{collision_cast, pull_in, CameraCasts, CameraRayHit, CastFrame, CastGlobals, FollowedActor, Occluder, RayLink};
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

/// The injected casts of one `cast_table` row, handed out in call order, recording what the port asked.
struct Injected<'a> {
    row: &'a tables::Row,
    world: usize,
    followed: usize,
    aabbs: Vec<(Vec3, Vec3)>,
}

fn v(r: &tables::Row, x: &str, y: &str, z: &str) -> Vec3 {
    Vec3::new(r.f(x), r.f(y), r.f(z))
}

impl CameraCasts for Injected<'_> {
    fn world(&mut self, aabb: (Vec3, Vec3), _from: Vec3, _to: Vec3) -> Result<Option<CameraRayHit>, String> {
        let (r, i) = (self.row, self.world);
        self.world += 1;
        self.aabbs.push(aabb);
        if r.i(&format!("w{i}_hit")) == 0 {
            return Ok(None);
        }
        let point = v(r, &format!("w{i}_x"), &format!("w{i}_y"), &format!("w{i}_z"));
        let link = (r.i(&format!("w{i}_link")) == 1).then(|| RayLink {
            mass: (r.i(&format!("w{i}_body")) == 1).then(|| r.f(&format!("w{i}_mass"))),
            owner_kind: Some(r.i(&format!("w{i}_type"))).filter(|&t| t >= 0).map(|t| t as i32),
        });
        Ok(Some(CameraRayHit { point, link }))
    }

    fn followed(&mut self, _from: Vec3, _to: Vec3) -> Result<Option<f32>, String> {
        let (r, j) = (self.row, self.followed);
        self.followed += 1;
        Ok((r.i(&format!("a{j}_hit")) == 1).then(|| r.f(&format!("a{j}_frac"))))
    }
}

/// G3: `FUN_007112E0` executed from the exe's bytes on the five captures' cameras and random states, its
/// two casts injected (`gate_cast.py`, 1,505 rows in three tables): the port asks the same nine (eye side,
/// focus side) pairs over the same box and the same nine followed-actor (from, to) pairs, and answers the
/// same clear distance, flag, out and remembered occluder, bit for bit.
#[test]
fn the_collision_cast_equals_the_executables_on_every_row() {
    let mut count = 0;
    let mut coverage = [0usize; 4];
    for name in ["cast_table_1.tsv", "cast_table_2.tsv", "cast_table_3.tsv"] {
        for r in &rows(name) {
            count += 1;
            let frame = CastFrame {
                eye: v(r, "ex", "ey", "ez"),
                focus: v(r, "fx", "fy", "fz"),
                rotation: [r.f("qx"), r.f("qy"), r.f("qz"), r.f("qw")],
                near_diagonal: r.f("w"),
                near_height: r.f("h"),
            };
            let globals = CastGlobals { corner_a: r.f("a"), corner_b: r.f("b"), inv_tau: r.f("inv_tau") };
            let mut occluder = Occluder { cached: r.i("cflag") == 1, point: v(r, "cx", "cy", "cz") };
            let actor = (r.i("atype") >= 0).then(|| FollowedActor { kind: r.i("atype") as i32, box_min: v(r, "bnx", "bny", "bnz"), box_max: v(r, "bxx", "bxy", "bxz") });
            let mut casts = Injected { row: r, world: 0, followed: 0, aabbs: Vec::new() };
            let got = collision_cast(&frame, &mut occluder, actor.as_ref(), &globals, &mut casts).unwrap_or_else(|e| panic!("line {}: {e}", r.line));
            let bits = |p: Vec3| [p.x.to_bits(), p.y.to_bits(), p.z.to_bits()];
            for i in 0..9 {
                assert_eq!(bits(got.eye_side[i]), bits(v(r, &format!("p{i}_x"), &format!("p{i}_y"), &format!("p{i}_z"))), "line {}: eye side {i}", r.line);
                assert_eq!(bits(got.focus_side[i]), bits(v(r, &format!("q{i}_x"), &format!("q{i}_y"), &format!("q{i}_z"))), "line {}: focus side {i}", r.line);
            }
            let aabb = (v(r, "mnx", "mny", "mnz"), v(r, "mxx", "mxy", "mxz"));
            assert_eq!((bits(got.aabb.0), bits(got.aabb.1)), (bits(aabb.0), bits(aabb.1)), "line {}: box", r.line);
            assert_eq!(casts.aabbs.len(), 9, "line {}: world casts", r.line);
            assert!(casts.aabbs.iter().all(|b| *b == got.aabb), "line {}: every ray is cast over the one box", r.line);
            assert_eq!(got.followed_rays.len() as i64, r.i("nrays"), "line {}: followed casts", r.line);
            for (j, (from, to)) in got.followed_rays.iter().enumerate() {
                assert_eq!(bits(*from), bits(v(r, &format!("rf{j}_x"), &format!("rf{j}_y"), &format!("rf{j}_z"))), "line {}: followed from {j}", r.line);
                assert_eq!(bits(*to), bits(v(r, &format!("rt{j}_x"), &format!("rt{j}_y"), &format!("rt{j}_z"))), "line {}: followed to {j}", r.line);
            }
            assert!(same(got.clear, r.bits("ret")), "line {}: clear got {:08X} want {:08X}", r.line, got.clear.to_bits(), r.bits("ret"));
            assert_eq!(got.inside, r.i("hit") == 1, "line {}: hit", r.line);
            assert!(same(got.out, r.bits("out")), "line {}: out got {:08X} want {:08X}", r.line, got.out.to_bits(), r.bits("out"));
            assert_eq!(occluder.cached, r.i("oflag") == 1, "line {}: occluder flag", r.line);
            assert_eq!(bits(occluder.point), bits(v(r, "ox", "oy", "oz")), "line {}: occluder point", r.line);
            coverage[0] += usize::from(got.inside);
            coverage[1] += usize::from(r.i("cflag") == 1 && occluder.cached);
            coverage[2] += usize::from(r.i("cflag") == 0 && occluder.cached);
            coverage[3] += usize::from(actor.is_some_and(|a| a.kind == 1));
        }
    }
    assert_eq!(count, 1505);
    println!("[camera-cast] {count} rows; hit byte set {}, occluder kept {}, occluder written {}, human actors {}", coverage[0], coverage[1], coverage[2], coverage[3]);
    assert!(coverage.iter().all(|&c| c > 0), "a branch the gate covers is missing: {coverage:?}");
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
