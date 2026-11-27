//! Gates of `mercs2_engine::projection` (render distance §A) against the executable (pc-v10) and the
//! five v1.0 captures. Tables in `gate_data/n12_distance/`, written by
//! [`A_tables.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/render_distance/gate/A_tables.py)
//! and [`A_near_table.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/render_distance/gate/A_near_table.py):
//!
//! - `A_proj.tsv`: every built viewport of the five captures and 48 synthetic inputs, each with the
//!   slot `FUN_00858F30` wrote (the capture's, which the emulated bytes reproduce; the emulated bytes
//!   for the synthetic rows).
//! - `A_vd.tsv`: `FUN_007140B0` executed on 1,009 ViewDistance values with the far sentinel and on six
//!   pass-through far inputs.
//! - `A_blend.tsv`: `0x70B100` executed on the 15 captured channels and 16 synthetic blends.
//! - `A_near.tsv`: the near tail of `0x713A40` executed on synthetic (d, v) pairs.

mod n12_distance;

use mercs2_engine::projection::{self, BlendChannel, Viewport, ViewRecord, RECORD_START};
use n12_distance::rows;

/// Gate A1: the projection builder reproduces all 23 slot words of every row, bit for bit.
#[test]
fn the_projection_equals_the_executables_on_every_row() {
    let table = rows("A_proj.tsv");
    let (mut captured, mut synthetic) = (0, 0);
    for r in &table {
        let vp = Viewport {
            rect: [r.i("rect_x") as i32, r.i("rect_y") as i32, r.i("rect_w") as i32, r.i("rect_h") as i32],
            back_buffer: [r.i("w0") as i32, r.i("h0") as i32],
            scale: r.f("k"),
            aspect: [r.f("a_term"), r.f("b_term")],
        };
        let rec = (r.i("has_rec") == 1).then(|| ViewRecord {
            near: r.f("rec_near"),
            far: r.f("rec_far"),
            fov: r.f("rec_fov"),
            params: [0.0; 5],
            e74: r.f("rec_e74"),
        });
        let p = projection::build(&vp, rec.as_ref());
        let got = [p.sx, p.sy, p.near, p.far, p.inv_near, p.lod_k, p.e74];
        for (name, v) in ["sx", "sy", "near", "far", "inv_near", "e70", "e74"].iter().zip(got) {
            assert_eq!(v.to_bits(), r.bits(name), "line {} ({}): {name}", r.line, r.s("source"));
        }
        for (k, v) in p.rows.iter().enumerate() {
            let col = format!("p{}{}", k / 4 + 1, k % 4 + 1);
            assert_eq!(v.to_bits(), r.bits(&col), "line {} ({}): {col}", r.line, r.s("source"));
        }
        if r.s("source").starts_with("syn") {
            synthetic += 1;
        } else {
            captured += 1;
        }
    }
    assert_eq!((captured, synthetic), (10, 48), "rows of A_proj.tsv");
}

/// Control for gate A1: a closed-form tangent in place of the table lookup does not give the bits of
/// every row, so the table is what makes the gate pass.
#[test]
fn a_closed_form_tangent_misses_rows() {
    let mut missed = 0;
    for r in rows("A_proj.tsv").iter().filter(|r| r.i("has_rec") == 1) {
        let a = r.f("a_term");
        let t = (r.f("rec_fov") * 0.75 * a * 0.5).tan();
        let sy = (1.0 / a) * t;
        if (1.0 / sy).to_bits() != r.bits("p22") {
            missed += 1;
        }
    }
    assert!(missed > 0, "a closed-form tangent reproduced every row's _22");
}

/// Gate A4: `FUN_007140B0`'s far plane at the main thread's precision (PC53) on every row.
#[test]
fn the_view_distance_far_plane_equals_the_executables() {
    let mut n = 0;
    for r in rows("A_vd.tsv").iter().filter(|r| r.i("x87_pc") == 53) {
        let got = projection::view_distance_far(r.i("vd") as i32, r.f("far_in"));
        assert_eq!(got.to_bits(), r.bits("far_out"), "line {}: vd {} far {:08x}", r.line, r.i("vd"), r.bits("far_in"));
        n += 1;
    }
    assert_eq!(n, 1009 + 6, "PC53 rows of A_vd.tsv");
}

/// Control for gate A4: single precision (PC24) is not what runs; it differs from the table's PC53
/// answer on some values.
#[test]
fn single_precision_misses_view_distance_rows() {
    let missed = rows("A_vd.tsv")
        .iter()
        .filter(|r| r.i("x87_pc") == 53 && r.bits("far_in") == projection::FAR_SENTINEL.to_bits())
        .filter(|r| {
            let v = r.i("vd") as i32;
            let single = (((v as u32 as f32) * f32::from_bits(0x3C23_D70A)) * 2000.0) + 400.0;
            single.to_bits() != r.bits("far_out")
        })
        .count();
    assert!(missed > 0, "f32 arithmetic reproduced every PC53 row");
}

/// The table's parameter order (the exe's) as indices of [`projection::RecordParams`].
const ORDER: [(&str, usize); 10] =
    [("40", 0), ("44", 1), ("48", 2), ("60", 8), ("64", 9), ("4c", 3), ("50", 4), ("54", 5), ("58", 6), ("5c", 7)];

/// Gate A3: one `0x70B100` call on every row gives the executable's elapsed time and output.
#[test]
fn the_blend_channel_equals_the_executables() {
    let table = rows("A_blend.tsv");
    for r in &table {
        let read = |p: &str| {
            let mut v = RECORD_START;
            for (off, k) in ORDER {
                v[k] = r.f(&format!("{p}{off}"));
            }
            v
        };
        let mut c = BlendChannel {
            target: read("o"),
            from: read("f"),
            out: RECORD_START,
            elapsed: r.f("el"),
            duration: r.f("dur"),
            overridden: r.i("flag") == 1,
        };
        c.tick(&read("i"), r.f("dt"));
        assert_eq!(c.elapsed.to_bits(), r.bits("new_el"), "line {} ({}): elapsed", r.line, r.s("source"));
        for (off, k) in ORDER {
            assert_eq!(c.out[k].to_bits(), r.bits(&format!("out{off}")), "line {} ({}): +0x{off}", r.line, r.s("source"));
        }
    }
    assert_eq!(table.len(), 31, "rows of A_blend.tsv");
}

/// Gate D far plane: the billboard far plane from each capture's view-1 slot (camera-to-world, far,
/// bias) equals the one the capture's `FUN_004A0570` copy holds, bit for bit
/// ([`D_tables.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/render_distance/gate/D_tables.py)).
#[test]
fn the_billboard_far_plane_equals_the_captures() {
    let table = rows("D_farplane.tsv");
    for r in &table {
        let m: [f32; 16] = std::array::from_fn(|k| r.f(&format!("m{}{}", k / 4 + 1, k % 4 + 1)));
        let c1 = projection::billboard_far_plane(&m, r.f("far"), r.f("bias"));
        let want = [r.bits("n0x"), r.bits("n0y"), r.bits("n0z"), r.bits("d0")];
        assert_eq!(c1.map(f32::to_bits), want, "line {} ({})", r.line, r.s("cap"));
    }
    assert_eq!(table.len(), 5, "rows of D_farplane.tsv");
}

/// The billboard fade of every sampled emitted tree from its capture's far plane, in the table's f32
/// order (the shader's dot order is not fixed by the bytes: this checks the port's function against
/// the generator's statement of `PgBillboardTreeVP_3`, not against GPU bits).
#[test]
fn the_billboard_fade_equals_the_table() {
    let planes: std::collections::HashMap<String, [f32; 4]> =
        rows("D_farplane.tsv").iter().map(|r| (r.s("cap").to_string(), [r.f("n0x"), r.f("n0y"), r.f("n0z"), r.f("d0")])).collect();
    let table = rows("D_fade.tsv");
    for r in &table {
        let c1 = planes[r.s("cap")];
        let fade = projection::billboard_fade(c1, [r.f("x"), r.f("y"), r.f("z")]);
        assert_eq!(fade.to_bits(), r.bits("fade"), "line {} ({})", r.line, r.s("cap"));
    }
    assert_eq!(table.len(), 1971 + 1476 + 1998 + 1, "rows of D_fade.tsv");
}

/// Gate A2: the near plane of `0x713A40` on every row.
#[test]
fn the_near_plane_equals_the_executables() {
    for r in rows("A_near.tsv") {
        let got = projection::near_plane(r.f("d"), r.f("v"));
        assert_eq!(got.to_bits(), r.bits("near"), "line {}: d {:08x} v {:08x}", r.line, r.bits("d"), r.bits("v"));
    }
}
