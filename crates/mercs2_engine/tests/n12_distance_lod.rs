//! Gates of `mercs2_engine::render_state`'s distance LOD and fade (render distance §B) against the five
//! v1.0 captures. Tables in `gate_data/n12_distance/`, written by
//! [`B_tables.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/render_distance/gate/B_tables.py),
//! which requires the section's Python transcription to reproduce every captured value first:
//!
//! - `B_select.tsv`: every selected (render object, view) of the model class `0xBAB0F0`, at the slot's
//!   k or the water reflection's: the captured metric and model fields, and the per-view block
//!   `0x470740` and the selector wrote.
//! - `B_metric.tsv`: every view-1 selection's metric `B(1)+0x36C` and the world matrix, view, box,
//!   eye and position it came from.
//! - `B_fade.tsv`: every view-1 selection's fade `B(1)+0x364` and the alphas of its three records.
//! - `B_faderange.tsv`: every model-class object's fade range `ro+0x1B0/+0x1B4` with the writer that
//!   explains it.

mod n12_distance;

use mercs2_engine::render_state::{self as rs, ViewLod};
use n12_distance::rows;

/// Gate B stage 1: the per-view block from the captured metric, bit for bit, on all 565 rows.
#[test]
fn the_selector_equals_the_captures() {
    let table = rows("B_select.tsv");
    for r in &table {
        let spread = (r.bits("f12_hex") >> 9) & 1 == 1;
        let got: ViewLod = rs::select(r.f("metric"), r.f("k"), r.i("m7c") as i32, r.i("m80") as i32, r.f("m84"), spread);
        let want = (r.i("w34c"), r.i("w34e"), r.i("w350"), r.i("w352"), r.i("w354"));
        let have = (i64::from(got.this_rung), i64::from(got.finer_rung), i64::from(got.coarser_rung), i64::from(got.view_state), i64::from(got.rung as u16));
        assert_eq!(have, want, "line {} ({} {})", r.line, r.s("cap"), r.s("key"));
        assert_eq!(got.frac.to_bits(), r.bits("f358"), "line {} ({} {}): +0x358", r.line, r.s("cap"), r.s("key"));
    }
    assert_eq!(table.len(), 565, "rows of B_select.tsv");
}

/// Control for stage 1: twice the model's LOD unit misses rows.
#[test]
fn a_doubled_lod_unit_misses_selector_rows() {
    let missed = rows("B_select.tsv")
        .iter()
        .filter(|r| {
            let got = rs::select(r.f("metric"), r.f("k"), r.i("m7c") as i32, r.i("m80") as i32, r.f("m84") * 2.0, (r.bits("f12_hex") >> 9) & 1 == 1);
            i64::from(got.rung as u16) != r.i("w354")
        })
        .count();
    assert!(missed > 0, "the doubled unit reproduced every rung");
}

fn array<const N: usize>(r: &n12_distance::Row, prefix: &str) -> [f32; N] {
    std::array::from_fn(|i| r.f(&format!("{prefix}{i}")))
}

/// Gate B stage 2: the metric from the geometry, bit for bit, on all 512 rows: the box path's
/// pairwise D3DX sums and the sphere path's distance.
#[test]
fn the_metric_equals_the_captures() {
    let table = rows("B_metric.tsv");
    let (mut boxes, mut spheres) = (0, 0);
    for r in &table {
        let got = match r.s("path") {
            "box" => {
                boxes += 1;
                rs::metric_box(&array::<16>(r, "world"), &array::<16>(r, "view"), array(r, "bmin"), array(r, "bmax"))
            }
            "sphere" => {
                spheres += 1;
                rs::metric_sphere(array(r, "eye"), array(r, "pos"))
            }
            p => panic!("line {}: path {p}", r.line),
        };
        assert_eq!(got.to_bits(), r.bits("metric"), "line {} ({} {} {})", r.line, r.s("cap"), r.s("key"), r.s("path"));
    }
    assert_eq!((boxes, spheres), (464, 48), "rows of B_metric.tsv");
}

/// Control for stage 2: the view moved 1 m in depth gives none of the box metrics.
#[test]
fn a_moved_view_misses_every_box_metric() {
    let table = rows("B_metric.tsv");
    let hits = table
        .iter()
        .filter(|r| r.s("path") == "box")
        .filter(|r| {
            let mut view = array::<16>(r, "view");
            view[14] -= 1.0;
            rs::metric_box(&array::<16>(r, "world"), &view, array(r, "bmin"), array(r, "bmax")).to_bits() == r.bits("metric")
        })
        .count();
    assert_eq!(hits, 0, "box metrics survived a 1 m view move");
}

/// Gate B fade: the fade and the three record alphas on all 512 rows. The one `tree_grown` row (MM, a
/// tree entity whose tracker grew R by 1.01 after the fade was taken, section D) is checked by that
/// explanation: the R its captured fade implies is R/1.01 to 1e-6.
#[test]
fn the_fade_and_record_alphas_equal_the_captures() {
    let table = rows("B_fade.tsv");
    let (mut exact, mut grown) = (0, 0);
    for r in &table {
        let at = format!("line {} ({} {})", r.line, r.s("cap"), r.s("key"));
        let fade = rs::fade(r.f("metric"), r.f("start"), r.f("rng"), r.i("smooth") == 1);
        let captured = r.f("fade");
        match r.s("class") {
            "exact" => {
                exact += 1;
                assert_eq!(fade.to_bits(), captured.to_bits(), "{at}: fade");
            }
            "tree_grown" => {
                grown += 1;
                let (metric, start) = (f64::from(r.f("metric")), f64::from(r.f("start")));
                assert!((f64::from(r.f("rng")) * 3.0 - start).abs() <= 1e-4 * start, "{at}: not the tree form R, R/3");
                let implied = (3.0 * metric / (4.0 - f64::from(captured))) / start;
                assert!((implied - 1.0 / 1.01).abs() <= 1e-6, "{at}: implied R ratio {implied}");
            }
            c => panic!("{at}: class {c}"),
        }
        let a = rs::record_alphas(r.f("frac"), r.f("m88"), r.f("a19c"), captured);
        assert_eq!(a.coarser.to_bits(), r.bits("r35e"), "{at}: +0x35E");
        assert_eq!(a.finer.to_bits(), r.bits("r35c"), "{at}: +0x35C");
        assert_eq!(a.shared.to_bits(), r.bits("r360"), "{at}: +0x360");
    }
    assert_eq!((exact, grown), (511, 1), "rows of B_fade.tsv");
}

/// Gate B fade range: every row the steady-state writer explains is reproduced bit for bit from its
/// wake radius, grid scale and radius (`0x466AC7`–`0x466B03`).
#[test]
fn the_steady_fade_range_equals_the_captures() {
    let mut n = 0;
    for r in rows("B_faderange.tsv").iter().filter(|r| r.s("writer") == "steady") {
        let wake = rs::wake_radius(r.i("wake_u16") as u16, r.f("gridk"));
        let (start, range) = rs::fade_range(wake, r.f("radius"));
        assert_eq!((start.to_bits(), range.to_bits()), (r.bits("b1b0"), r.bits("b1b4")), "line {} ({} {})", r.line, r.s("cap"), r.s("key"));
        n += 1;
    }
    assert_eq!(n, 1079, "steady rows of B_faderange.tsv");
}
